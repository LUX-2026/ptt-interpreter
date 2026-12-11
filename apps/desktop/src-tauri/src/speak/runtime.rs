//! 发言链路的运行时装配：把 actor、定时器、热键、通知泵、快捷短语调度串成一个可启停的整体。
//!
//! 组合根（lib.rs，协调者负责）只需要：构造 [`RuntimeDeps`]（真实端口：`synth::EngineSynth`、
//! `outputs::GatedOutput` 包 `vmic::PcmSink`、platform 的 `HotkeyService`、翻译器、事件发送实现）→ [`SpeakRuntime::start`]。
//! 命令层（`commands.rs`）只拿 `&SpeakRuntime`。
//!
//! 这里补上的“接线”：
//! - `spawn_ticker`：按住上限兜底（PttTracker 的 `max_hold_ms`）此前无调用方，现在启动时就接上；
//!   时钟与热键 `now_ms` 同源（同一个 `Clock`）；
//! - 热键：常驻键 + 确认期临时键（`Notice::ConfirmKeys` 驱动），注册失败/冲突经 `SpeakEvents::hotkey_failed` 上报；
//! - 通知泵：独占 `SpeakHandle.notices`，先处理热键相关通知，再转发给 `SpeakEvents::notice`；
//! - 快捷短语预翻译调度（`phrases::PhraseScheduler`）。

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ptt_core::state::Trigger;
use ptt_core::{Config, Phase};
use ptt_platform::HotkeyService;
use ptt_translate::Clock;
use tokio::task::JoinHandle;

use super::events::SpeakEvents;
use super::gate::GateCfg;
use super::hotkeys::{Dispatched, SpeakHotkeys, HK_HOLD};
use super::live::live_gate_cfg;
use super::phrases::PhraseScheduler;
use super::quick_speak::QuickSpeak;
use super::{spawn, Input, Notice, SpeakCfg, SpeakDeps, SpeakHandle};

/// 按住上限兜底的轮询间隔（毫秒级精度无意义：上限是秒级，250ms 足够，且开销可忽略）。
pub const TICK_EVERY: Duration = Duration::from_millis(250);

/// 由配置得到回声门控参数：`audio.cooldown_ms` 为系统声音路径冷却（默认 400）；live 强制麦克风半双工。
pub fn gate_cfg_from_config(cfg: &Config, trigger: Trigger) -> GateCfg {
    let base = GateCfg {
        system_cooldown_ms: cfg
            .get_i64("audio.cooldown_ms")
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(400),
        ..GateCfg::default()
    };
    if trigger == Trigger::Live {
        live_gate_cfg(base)
    } else {
        base
    }
}

pub struct RuntimeDeps {
    pub speak: SpeakDeps,
    pub cfg: SpeakCfg,
    /// 用于读取热键配置（`hotkeys.*`）。
    pub config: Config,
    pub hotkey: Arc<dyn HotkeyService>,
    pub quick: Arc<QuickSpeak>,
    pub events: Arc<dyn SpeakEvents>,
    /// 与 actor 同一个时钟（热键打戳与 ticker 都用它）。
    pub clock: Arc<dyn Clock>,
}

pub struct SpeakRuntime {
    pub handle: Arc<SpeakHandle>,
    pub quick: Arc<QuickSpeak>,
    pub phrases: PhraseScheduler,
    pub events: Arc<dyn SpeakEvents>,
    pub clock: Arc<dyn Clock>,
    hotkeys: Arc<Mutex<SpeakHotkeys>>,
    tasks: Vec<JoinHandle<()>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SpeakRuntime {
    /// 启动整条发言运行时。必须在 tokio 运行时内调用。热键配置非法（保存前应已被设置页拦截）时返回 Err。
    pub fn start(deps: RuntimeDeps) -> Result<Self, ptt_platform::hotkey_logic::SpecError> {
        let RuntimeDeps {
            speak,
            cfg,
            config,
            hotkey,
            quick,
            events,
            clock,
        } = deps;
        let trigger = cfg.step.trigger;
        let mut handle = spawn(speak, cfg);
        // 运行关着时按热键自动开运行需要事件出口（票 10；U-36）。
        handle.send(Input::AttachEvents(crate::speak::EventsHandle(
            Arc::clone(&events) as Arc<dyn SpeakEvents>,
        )));

        // 1) 独占通知接收端（SpeakHandle 的字段换成一个永远空的接收端）。
        let notices = std::mem::replace(
            &mut handle.notices,
            tokio::sync::mpsc::unbounded_channel().1,
        );
        let handle = Arc::new(handle);

        // 2) 按住上限兜底定时器。
        let ticker = {
            let svc = Arc::clone(&hotkey);
            let clock = Arc::clone(&clock);
            handle.spawn_ticker(
                TICK_EVERY,
                move || clock.now_ms(),
                move || svc.pressed().map(|v| v.contains(&HK_HOLD)),
            )
        };

        // 3) 热键：注册 + 上报失败。
        let (mut hk, failures) = SpeakHotkeys::register(Arc::clone(&hotkey), &config, trigger)?;
        {
            // 全停热键优先交给上层（`SpeakEvents::panic_requested`），未接管时才直接停发言链路。
            let (h, ev) = (Arc::clone(&handle), Arc::clone(&events));
            hk.set_panic_handler(Arc::new(move || {
                if !ev.panic_requested() {
                    h.send(Input::PanicStop);
                }
            }));
        }
        for f in &failures {
            events.hotkey_failed(&f.detail_tag(), f.code);
        }
        let hotkeys = Arc::new(Mutex::new(hk));

        // 4) 热键事件循环。
        let hk_task = {
            let (hk, h, q, c) = (
                Arc::clone(&hotkeys),
                Arc::clone(&handle),
                Arc::clone(&quick),
                Arc::clone(&clock),
            );
            let svc = Arc::clone(&hotkey);
            let ev = Arc::clone(&events);
            let mut rx = hotkey.events();
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(evt) => {
                            // 先放锁再调全停处理器：处理器可能重入 `apply_config`（再锁 `hotkeys`）。
                            let (d, panic) = lock(&hk).dispatch_deferred(&evt, c.now_ms(), &h, &q);
                            if let Some(f) = panic {
                                f();
                            }
                            // 发言方式不是「按住说话」时按了按住说话键——不静默。
                            // 关闭（票 11）：交给 actor 弹一次性三选一面板（不采集、不翻译）；
                            // 一直说：给一行白话提示，告诉先切回来。
                            match d {
                                Dispatched::SpeakOffHold => h.send(Input::OffPromptOpen),
                                Dispatched::SpeakLiveHold => ev.toast("speak_live_hold", None),
                                _ => {}
                            }
                        }
                        // 事件积压丢了一些（T-06）：hold 键是状态型，按平台“当前按住集合”补发一次，
                        // 免得“松开”丢了、麦克风一直录到上限。平台不支持查询（`None`）或非 hold 模式时
                        // 无从重同步，退回 PttTracker 的按住上限兜底。toggle/live 是边沿型，补发会重复翻转，不做。
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            if let Some(pressed) = svc.pressed() {
                                let held = pressed.contains(&HK_HOLD);
                                let panic = lock(&hk).resync_hold(held, c.now_ms(), &h, &q);
                                if let Some(f) = panic {
                                    f();
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            })
        };

        // 5) 通知泵。
        let pump = {
            let (hk, ev) = (Arc::clone(&hotkeys), Arc::clone(&events));
            let mut notices = notices;
            tokio::spawn(async move {
                let mut prev_phase = Phase::Idle;
                while let Some(n) = notices.recv().await {
                    if let Notice::ConfirmKeys(on) = &n {
                        for f in lock(&hk).set_confirm_keys(*on) {
                            ev.hotkey_failed(&f.detail_tag(), f.code);
                        }
                    }
                    // 撤回窗口（Holding）内临时注册 ⌃⌥N = 撤回（N-351）；离开窗口即注销。
                    // 窗口 = `UndoWindow` 通知起（与合成并行，此时相位可能还是 Synthesizing）到相位离开 Synthesizing/Holding 止。
                    let undo_key = match &n {
                        Notice::UndoWindow { .. } => Some(true),
                        Notice::Phase(p) if !matches!(p, Phase::Synthesizing | Phase::Holding) => {
                            Some(false)
                        }
                        _ => None,
                    };
                    if let Some(on) = undo_key {
                        let failed = lock(&hk).set_undo_key(on);
                        if let Some(f) = failed {
                            ev.hotkey_failed(&f.detail_tag(), f.code);
                        }
                    }
                    // 取消键只在录音/锁定录音期间临时注册，离开该阶段（含取消、全停、会话结束）即注销。
                    if let Notice::Phase(p) = &n {
                        let recording = matches!(p, Phase::Capturing | Phase::Locked);
                        let was_recording = matches!(prev_phase, Phase::Capturing | Phase::Locked);
                        let failed = lock(&hk).set_cancel_key(recording);
                        if failed.is_some() {
                            // P3-v1-02-3：取消键没注册上只给这一行白话 toast（带出路），不再同时发 `E_HOTKEY_CONFLICT`
                            // 错误事件（此前一件事报两次）；同一个坏键位只提示一次，见 `set_cancel_key`。
                            ev.toast("cancel_key_failed", None);
                        }
                        // 进入锁定录音：告诉用户“再按一次结束，XX 取消”（含轻点转锁定与「仅此一次」直入锁定）。
                        if *p == Phase::Locked && prev_phase != Phase::Locked {
                            let key = lock(&hk).cancel_display();
                            ev.toast("rec_locked", Some(key));
                        }
                        // 用取消键结束录音：确认“已取消”（正常结束/全停不提示）。
                        if was_recording && !recording && lock(&hk).take_cancel_pressed() {
                            ev.toast("rec_cancelled", None);
                        }
                        prev_phase = *p;
                    }
                    ev.notice(&n);
                }
            })
        };

        let phrases = PhraseScheduler::spawn(Arc::clone(&quick), Arc::clone(&events));
        Ok(Self {
            handle,
            quick,
            phrases,
            events,
            clock,
            hotkeys,
            tasks: vec![ticker, hk_task, pump],
        })
    }

    /// 配置变更：触发模式同步到热键层；常用语/缓存环境重载（`model` 见 `PhraseScheduler::apply_config`）。
    pub fn apply_config(
        &self,
        cfg: &Config,
        model: Option<&str>,
    ) -> Result<(), ptt_core::quick_phrase::PhraseError> {
        let failures = {
            let mut hk = lock(&self.hotkeys);
            hk.set_trigger(SpeakCfg::from_config(cfg).step.trigger);
            // 运行中改 `hotkeys.*` 立即生效（旧键注销、新键注册，失败回滚并上报冲突）。
            hk.reload(cfg)
        };
        for f in &failures {
            self.events.hotkey_failed(&f.detail_tag(), f.code);
        }
        self.phrases.apply_config(cfg, model)
    }

    /// 当前触发模式（命令层的 `speak_toggle` 据此选择 toggle/live 语义）。
    pub fn trigger(&self) -> Trigger {
        lock(&self.hotkeys).trigger()
    }

    /// 当前输入时钟（毫秒）。
    pub fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    /// 会话结束：取消在途任务并清空私有音频、注销全部热键。
    pub fn end_session(&self) {
        self.handle.send(Input::SessionEnd);
        lock(&self.hotkeys).unregister_all();
    }

    /// 退出：停掉所有后台任务与 actor。
    pub fn shutdown(&self) {
        self.handle.send(Input::Shutdown);
        lock(&self.hotkeys).unregister_all();
        self.phrases.shutdown();
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// 退出时给 actor 的优雅收尾宽限（T-11）：投了 `Shutdown` 后最多等这么久再强杀后台任务。
/// 只在多线程运行时上等——单线程运行时的阻塞等待会与 actor 抢同一个执行线程，反而退不出去。
const SHUTDOWN_GRACE: Duration = Duration::from_millis(200);

impl Drop for SpeakRuntime {
    fn drop(&mut self) {
        // T-11：先请 actor 有序退出（在途输入按现有顺序处理），而不是直接 abort 后台任务。
        self.handle.send(Input::Shutdown);
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                let deadline = std::time::Instant::now() + SHUTDOWN_GRACE;
                tokio::task::block_in_place(|| {
                    while !self.handle.task.is_finished() && std::time::Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                });
                // A-06：宽限到点 actor 仍未结束 → 显式中止它。否则 `self.tasks` 只 abort 后台三个任务，
                // actor 会作为半关闭任务继续存活（队列里还有未处理输入）。强杀路径不再执行 `run()` 的有序收尾。
                if !self.handle.task.is_finished() {
                    tracing::warn!(
                        target: "ptt::speak",
                        stage = "shutdown_grace_timeout",
                        "actor 未在宽限内结束，强杀"
                    );
                    self.handle.task.abort();
                }
            }
        }
        for t in &self.tasks {
            t.abort();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::meeting_ux::{HK_CONFIRM_DISCARD, HK_CONFIRM_SEND};
    use crate::speak::events::RecordingEvents;
    use crate::speak::fakes::{FakeAsr, FakeSynth, TokioSleeper, WavSink};
    use crate::speak::gate::EchoGate;
    use crate::speak::hotkeys::{phrase_hotkey_id, HK_HOLD};
    use crate::speak::MonotonicClock;
    use ptt_asr::AsrEngine;
    use ptt_core::{ErrorCode, Phase, UiEvent};
    use ptt_platform::{mock, HotkeyEvent, HotkeyId};
    use ptt_translate::fake::{FakeTranslator, Step};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Rig {
        rt: SpeakRuntime,
        events: Arc<RecordingEvents>,
        sink: Arc<WavSink>,
        /// 试听出口（`speak_preview`）：真实装配里是耳机 `PcmSink`，与虚拟麦完全分开。
        preview: Arc<WavSink>,
        /// 合成器（断言合成的文本长度/音色覆盖）。
        synth: Arc<FakeSynth>,
        mock: mock::MockHandles,
    }

    fn rig(cfg: SpeakCfg, config: Config, preload: &[(HotkeyId, ptt_platform::KeyCombo)]) -> Rig {
        rig_with_cutter(cfg, config, preload, None)
    }

    /// 同 [`rig`]，但可注入 live 切句器（A-06：用能阻塞 actor 的切句器制造“退出时 actor 未结束”）。
    fn rig_with_cutter(
        cfg: SpeakCfg,
        config: Config,
        preload: &[(HotkeyId, ptt_platform::KeyCombo)],
        cutter: Option<Box<dyn crate::speak::live::SentenceCutter>>,
    ) -> Rig {
        rig_with_synth(
            cfg,
            config,
            preload,
            cutter,
            Arc::new(FakeSynth::new(24_000, 500)),
        )
    }

    /// 同 [`rig_with_cutter`]，但可注入合成器（TTS 失败 → `speak_failed` → `speak_retry` 的真实装配）。
    fn rig_with_synth(
        cfg: SpeakCfg,
        config: Config,
        preload: &[(HotkeyId, ptt_platform::KeyCombo)],
        cutter: Option<Box<dyn crate::speak::live::SentenceCutter>>,
        synth: Arc<FakeSynth>,
    ) -> Rig {
        let (svc, mock) = mock::build();
        for (id, c) in preload {
            svc.hotkey.register(*id, c.clone()).unwrap();
        }
        let sink = Arc::new(WavSink::new(ptt_platform::OutFormat {
            sample_rate: 48_000,
            channels: 2,
        }));
        let preview = Arc::new(WavSink::new(ptt_platform::OutFormat {
            sample_rate: 48_000,
            channels: 2,
        }));
        let tr = Arc::new(
            FakeTranslator::new(vec![Step::ok("Hello"), Step::ok("Hello")])
                .with_sleeper(Box::new(TokioSleeper)),
        );
        let clock = Arc::new(MonotonicClock::new());
        let asr: Arc<Mutex<dyn AsrEngine + Send>> =
            Arc::new(Mutex::new(FakeAsr::new(vec![Ok("你好")])));
        let speak = SpeakDeps {
            asr,
            translator: tr.clone(),
            tts: synth.clone(),
            sink: sink.clone(),
            preview: preview.clone(),
            clock: clock.clone(),
            gate: Arc::new(EchoGate::new(gate_cfg_from_config(
                &config,
                cfg.step.trigger,
            ))),
            cutter,
            cloud: None,
            cloud_gate: None,
        };
        let quick = Arc::new(QuickSpeak::new(tr, clock.clone()));
        let events = Arc::new(RecordingEvents::default());
        let rt = SpeakRuntime::start(RuntimeDeps {
            speak,
            cfg,
            config,
            hotkey: svc.hotkey.clone(),
            quick,
            events: events.clone(),
            clock,
        })
        .unwrap();
        Rig {
            rt,
            events,
            sink,
            preview,
            synth,
            mock,
        }
    }

    async fn settle() {
        for _ in 0..60 {
            tokio::task::yield_now().await;
        }
    }

    /// 等到事件接收端出现满足条件的通知（真实装配里通知泵异步转发，不能只 `settle`）。
    async fn wait_notice(events: &RecordingEvents, pred: impl Fn(&Notice) -> bool) {
        for _ in 0..400 {
            if events.notices.lock().unwrap().iter().any(&pred) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("未等到期望通知；seen={:?}", events.notices.lock().unwrap());
    }

    /// 等确认窗弹出并取出本句 `utt_id`（N-1121 的试听/重发都按它定位）。
    async fn wait_confirm_utt(r: &Rig) -> u64 {
        for _ in 0..400 {
            if let Some(u) = r
                .events
                .notices
                .lock()
                .unwrap()
                .iter()
                .find_map(|n| match n {
                    Notice::ConfirmRequest { utt_id, .. } => Some(utt_id.0),
                    _ => None,
                })
            {
                return u;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("确认窗未弹出；seen={:?}", r.events.notices.lock().unwrap());
    }

    /// 走完一次按住说话到确认窗（真实热键 + 真实时钟）。
    async fn speak_to_confirm(r: &Rig) -> u64 {
        r.mock.hotkey.press(HK_HOLD, 0);
        settle().await;
        r.rt.handle.send(Input::MicFrame {
            samples: vec![0.3; 16_000].into(),
            sample_rate: 16_000,
            channels: 1,
        });
        tokio::time::sleep(Duration::from_millis(800)).await;
        r.mock.hotkey.release(HK_HOLD, 0);
        tokio::time::sleep(Duration::from_secs(2)).await;
        settle().await;
        wait_confirm_utt(r).await
    }

    /// 票 01 全链路：按住说话 → 松手 → `AwaitConfirm` → 模拟按全局 ⌃⌥Y → 句子真的送出（写虚拟麦）。
    #[tokio::test(start_paused = true)]
    async fn confirm_send_hotkey_after_hold_release_sends_the_sentence() {
        let r = rig(SpeakCfg::new("zh", "en"), Config::default(), &[]);
        let _utt = speak_to_confirm(&r).await;
        assert!(r.sink.samples().is_empty(), "确认前不得送出");
        assert!(
            r.mock.hotkey.press(HK_CONFIRM_SEND, 0),
            "确认期必须已注册 ⌃⌥Y"
        );
        for _ in 0..200 {
            if !r.sink.samples().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !r.sink.samples().is_empty(),
            "按 ⌃⌥Y 后必须真的把这一句送进虚拟麦"
        );
        wait_notice(&r.events, |n| matches!(n, Notice::ConfirmKeys(false))).await;
        assert!(
            !r.mock.hotkey.press(HK_CONFIRM_SEND, 0),
            "离开确认态后临时键注销"
        );
    }

    /// 票 01 全链路：按住说话 → 松手 → 模拟按全局 ⌃⌥N → 放弃，不写一帧虚拟麦。
    #[tokio::test(start_paused = true)]
    async fn confirm_discard_hotkey_after_hold_release_discards_without_sending() {
        let r = rig(SpeakCfg::new("zh", "en"), Config::default(), &[]);
        let _utt = speak_to_confirm(&r).await;
        assert!(
            r.mock.hotkey.press(HK_CONFIRM_DISCARD, 0),
            "确认期必须已注册 ⌃⌥N"
        );
        wait_notice(&r.events, |n| matches!(n, Notice::ConfirmKeys(false))).await;
        settle().await;
        assert!(r.sink.samples().is_empty(), "放弃的句子一帧都不得写虚拟麦");
        assert!(
            !r.mock.hotkey.press(HK_CONFIRM_DISCARD, 0),
            "离开确认态后临时键注销"
        );
    }

    /// 票 01：⌃⌥Y 被占用——失败按真实配置键名上报一次，⌃⌥N 仍可用，按钮路径不受影响。
    #[tokio::test(start_paused = true)]
    async fn confirm_send_conflict_reports_real_key_and_discard_still_works() {
        let occupied = ptt_platform::hotkey_logic::parse_hotkey("Ctrl+Alt+Y").unwrap();
        let r = rig(
            SpeakCfg::new("zh", "en"),
            Config::default(),
            &[(HotkeyId(998), occupied)],
        );
        let _utt = speak_to_confirm(&r).await;
        for _ in 0..200 {
            if r.events
                .hotkey_failures
                .lock()
                .unwrap()
                .iter()
                .any(|(k, _)| k.starts_with("confirm_send"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let failures = r.events.hotkey_failures.lock().unwrap().clone();
        assert_eq!(
            failures
                .iter()
                .filter(|(k, _)| k.starts_with("confirm_send"))
                .count(),
            1,
            "{failures:?}"
        );
        assert_eq!(failures[0].0, "confirm_send:register_failed");
        assert!(
            r.mock.hotkey.press(HK_CONFIRM_DISCARD, 0),
            "⌃⌥Y 被占用不影响 ⌃⌥N"
        );
        wait_notice(&r.events, |n| matches!(n, Notice::ConfirmKeys(false))).await;
    }

    /// N-1121：`speak_preview` 命令走真实装配——独立合成、只写耳机出口、不写虚拟麦、不打断核对态。
    /// 破坏性自检：把 `commands::preview` 改成空实现，本用例必红。
    #[tokio::test(start_paused = true)]
    async fn speak_preview_command_plays_only_on_headphone_sink() {
        let r = rig(SpeakCfg::new("zh", "en"), Config::default(), &[]);
        let utt = speak_to_confirm(&r).await;
        // 未点发送：还没有任何正式合成/虚拟麦写入
        assert!(r.sink.samples().is_empty());
        let ctx =
            r.rt.handle
                .preview_ctx(utt)
                .expect("核对态应能取到试听快照");
        crate::speak::commands::preview(&r.rt, ctx, None);
        wait_notice(&r.events, |n| {
            matches!(n, Notice::Ui(UiEvent::PreviewStarted { .. }))
        })
        .await;
        wait_notice(&r.events, |n| {
            matches!(n, Notice::Ui(UiEvent::PreviewEnded { .. }))
        })
        .await;
        assert!(
            !r.preview.samples().is_empty(),
            "试听必须真的出声（耳机出口）"
        );
        assert!(r.sink.samples().is_empty(), "试听绝不写虚拟麦");
        assert!(
            r.events
                .notices
                .lock()
                .unwrap()
                .iter()
                .any(|n| matches!(n, Notice::Phase(Phase::AwaitConfirm))),
            "试听不打断核对态"
        );
        // 不存在的句子没有快照（IPC 侧据此返回 rejected:utt_gone）
        assert!(r.rt.handle.preview_ctx(u64::MAX).is_none());
    }

    /// 设备试音（`voice_test_tone`）：只写耳机试听出口，绝不写虚拟麦；返回时已播完。
    #[tokio::test(start_paused = true)]
    async fn test_tone_command_plays_only_on_headphone_sink() {
        let r = rig(SpeakCfg::new("zh", "en"), Config::default(), &[]);
        crate::speak::commands::test_tone(&r.rt)
            .await
            .expect("试音应成功");
        assert!(!r.preview.samples().is_empty(), "试音必须真的写耳机出口");
        assert!(r.sink.samples().is_empty(), "试音绝不写虚拟麦");
    }

    /// N-1129：核对态改过译文后试听——`speak_preview{text}` 用当前编辑后的译文合成，不用旧稿。
    /// 破坏性自检：让 `commands::preview` 忽略 `text`，本用例必红。
    #[tokio::test(start_paused = true)]
    async fn speak_preview_with_edited_text_synthesizes_the_current_text() {
        let r = rig(SpeakCfg::new("zh", "en"), Config::default(), &[]);
        let utt = speak_to_confirm(&r).await;
        let ctx =
            r.rt.handle
                .preview_ctx(utt)
                .expect("核对态应能取到试听快照");
        assert_eq!(ctx.text.0, "Hello");
        crate::speak::commands::preview(&r.rt, ctx, Some("hi there".into()));
        wait_notice(&r.events, |n| {
            matches!(n, Notice::Ui(UiEvent::PreviewEnded { .. }))
        })
        .await;
        let lens = r.synth.text_lens.lock().unwrap().clone();
        assert!(
            lens.contains(&"hi there".chars().count()),
            "试听必须合成当前编辑后的译文；实际 {:?}",
            lens
        );
        assert!(
            !lens.contains(&"Hello".chars().count()),
            "不得再合成旧稿；实际 {:?}",
            lens
        );
    }

    /// N-1121：`speak_failed` 后按句重发走真实 `speak_retry` 命令——复用失败上下文与同一 `utt_id`。
    /// 破坏性自检：把 `commands::retry_failed` 改成空实现，本用例必红。
    #[tokio::test(start_paused = true)]
    async fn speak_failed_then_speak_retry_command_resends_same_utterance() {
        let r = rig_with_synth(
            SpeakCfg::new("zh", "en"),
            Config::default(),
            &[],
            None,
            Arc::new(FakeSynth::new(24_000, 500).with_failures(vec![true, true])),
        );
        let utt = speak_to_confirm(&r).await;
        crate::speak::commands::confirm_send(&r.rt, Some(utt), None);
        wait_notice(&r.events, |n| {
            matches!(
                n,
                Notice::Ui(UiEvent::SpeakFailed {
                    stage: "synth",
                    retryable: true,
                    ..
                })
            )
        })
        .await;
        let ctx = r.rt.handle.retry_ctx(utt).expect("失败句应保留重发上下文");
        assert_eq!(ctx.src.0, "你好");
        assert_eq!(ctx.dst.as_ref().map(|d| d.0.as_str()), Some("Hello"));
        crate::speak::commands::retry_failed(&r.rt, ctx);
        for _ in 0..300 {
            if !r.sink.samples().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!r.sink.samples().is_empty(), "重发必须真正出声（虚拟麦）");
        assert!(r.preview.samples().is_empty(), "正式重发不写试听出口");
        assert!(
            r.rt.handle.retry_ctx(utt).is_none(),
            "重发受理后上下文清掉，非当前失败句不可再重发"
        );
    }

    /// 审核 P1：失败态**改了译文**再重发——必须用编辑后的译文合成，不能再用失败瞬间的旧稿。
    /// 生产路径 = IPC `speak_retry{utt_id,src,dst}` → `commands::retry_edited` → `retry_failed`。
    #[tokio::test(start_paused = true)]
    async fn speak_retry_after_editing_translation_synthesizes_the_edited_text() {
        let synth = Arc::new(FakeSynth::new(24_000, 500).with_failures(vec![true, true]));
        let r = rig_with_synth(
            SpeakCfg::new("zh", "en"),
            Config::default(),
            &[],
            None,
            Arc::clone(&synth),
        );
        let utt = speak_to_confirm(&r).await;
        crate::speak::commands::confirm_send(&r.rt, Some(utt), None);
        wait_notice(&r.events, |n| {
            matches!(n, Notice::Ui(UiEvent::SpeakFailed { stage: "synth", .. }))
        })
        .await;

        let edited = "A much longer edited translation";
        let ctx = crate::speak::commands::retry_edited(&r.rt, utt, Some("你好"), Some(edited))
            .expect("失败句应可重发");
        assert_eq!(ctx.src.0, "你好", "原文没改时保留原句");
        assert_eq!(
            ctx.dst.as_ref().map(|d| d.0.as_str()),
            Some(edited),
            "重发上下文必须采用用户编辑后的译文"
        );
        crate::speak::commands::retry_failed(&r.rt, ctx);
        for _ in 0..300 {
            if !r.sink.samples().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!r.sink.samples().is_empty(), "重发必须真正出声（虚拟麦）");
        let lens = synth.text_lens.lock().unwrap();
        assert_eq!(
            lens.last().copied(),
            Some(edited.chars().count()),
            "最后一次合成必须是编辑后的译文（不是失败前的旧译文）"
        );
    }

    /// 审核 P1：失败态**改了原文**再重发——先按新原文重翻，再合成新译文。
    /// 用真实 `RetryFailed` 输入（`dst=None` 即“原文已改”路径）。
    #[tokio::test(start_paused = true)]
    async fn speak_retry_after_editing_source_translates_again_before_synthesizing() {
        let r = rig_with_synth(
            SpeakCfg::new("zh", "en"),
            Config::default(),
            &[],
            None,
            Arc::new(FakeSynth::new(24_000, 500).with_failures(vec![true, true])),
        );
        let utt = speak_to_confirm(&r).await;
        crate::speak::commands::confirm_send(&r.rt, Some(utt), None);
        wait_notice(&r.events, |n| {
            matches!(n, Notice::Ui(UiEvent::SpeakFailed { stage: "synth", .. }))
        })
        .await;

        // 用户改了原文：合并后 dst 必须被清空（先重翻）。
        let ctx = crate::speak::commands::retry_edited(
            &r.rt,
            utt,
            Some("大家好，这是新的一句"),
            Some("stale translation"),
        )
        .expect("失败句应可重发");
        assert_eq!(ctx.src.0, "大家好，这是新的一句");
        assert!(
            ctx.dst.is_none(),
            "原文改了，重发必须先重新翻译，不能沿用旧译文"
        );
        crate::speak::commands::retry_failed(&r.rt, ctx);
        // 新原文先进入翻译（真实状态机 `StartTranslate`）；翻译成功后回到确认窗（不带旧译文）。
        let mut confirms = 0;
        for _ in 0..300 {
            confirms = r
                .events
                .notices
                .lock()
                .unwrap()
                .iter()
                .filter(|n| matches!(n, Notice::ConfirmRequest { .. }))
                .count();
            if confirms >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            confirms, 2,
            "改原文后重发必须先重翻并回到核对，而不是直接念旧译文"
        );
    }

    /// 评审 P1 #1：全停处理器里重入 `apply_config`（真实装配里 `panic_stop → configure → apply_config`）不得死锁。
    #[test]
    fn panic_handler_may_reenter_apply_config_without_deadlock() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::OnceLock;

        struct ReEnter {
            slot: Arc<OnceLock<Arc<SpeakRuntime>>>,
            done: Arc<AtomicBool>,
        }
        impl SpeakEvents for ReEnter {
            fn panic_requested(&self) -> bool {
                if let Some(rt) = self.slot.get() {
                    let _ = rt.apply_config(&Config::default(), None);
                }
                self.done.store(true, Ordering::SeqCst);
                true
            }
        }

        let done = Arc::new(AtomicBool::new(false));
        let d2 = Arc::clone(&done);
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let (svc, mock) = mock::build();
                let sink = Arc::new(WavSink::new(ptt_platform::OutFormat {
                    sample_rate: 48_000,
                    channels: 2,
                }));
                let tr = Arc::new(FakeTranslator::new(vec![Step::ok("Hello")]));
                let clock = Arc::new(MonotonicClock::new());
                let config = Config::default();
                let cfg = SpeakCfg::new("zh", "en");
                let asr: Arc<Mutex<dyn AsrEngine + Send>> =
                    Arc::new(Mutex::new(FakeAsr::new(vec![Ok("你好")])));
                let speak = SpeakDeps {
                    asr,
                    translator: tr.clone(),
                    tts: Arc::new(FakeSynth::new(24_000, 500)),
                    sink: sink.clone(),
                    preview: sink,
                    clock: clock.clone(),
                    gate: Arc::new(EchoGate::new(gate_cfg_from_config(
                        &config,
                        cfg.step.trigger,
                    ))),
                    cutter: None,
                    cloud: None,
                    cloud_gate: None,
                };
                let slot = Arc::new(OnceLock::new());
                let events = Arc::new(ReEnter {
                    slot: Arc::clone(&slot),
                    done: Arc::clone(&d2),
                });
                let quick = Arc::new(QuickSpeak::new(tr, clock.clone()));
                let rt = Arc::new(
                    SpeakRuntime::start(RuntimeDeps {
                        speak,
                        cfg,
                        config,
                        hotkey: svc.hotkey.clone(),
                        quick,
                        events,
                        clock,
                    })
                    .unwrap(),
                );
                let _ = slot.set(Arc::clone(&rt));
                mock.hotkey.press(crate::speak::hotkeys::HK_PANIC, 0);
                tokio::time::sleep(Duration::from_millis(500)).await;
            });
        });
        for _ in 0..40 {
            if done.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("全停处理器重入 apply_config 死锁");
    }

    #[test]
    fn gate_cfg_live_forces_mic_half_duplex_and_reads_cooldown() {
        let mut root = Config::default().as_value().clone();
        root["audio"]["cooldown_ms"] = serde_json::json!(650);
        let c = Config::from_value(root).unwrap();
        let g = gate_cfg_from_config(&c, Trigger::Hold);
        assert_eq!(g.system_cooldown_ms, 650);
        let l = gate_cfg_from_config(&c, Trigger::Live);
        assert!(l.mute_mic && l.mic_cooldown_ms >= 100);
    }

    #[tokio::test(start_paused = true)]
    async fn start_registers_keys_wires_ticker_and_reports_conflicts() {
        let r = rig(
            SpeakCfg::new("zh", "en"),
            Config::default(),
            &[(
                HotkeyId(999),
                ptt_platform::hotkey_logic::quick_phrase_combo(2).unwrap(),
            )],
        );
        assert_eq!(r.mock.hotkey.registered(), 1 + 9);
        let f = r.events.hotkey_failures.lock().unwrap().clone();
        assert_eq!(
            f,
            vec![(
                "phrase_2:register_failed".to_string(),
                ErrorCode::HotkeyConflict
            )],
            "B380：异步上报的冲突也带原因标签（mock 的错误未分类 → register_failed）"
        );
        // ticker 已接上：任务存在且运行中
        assert!(r.rt.tasks.iter().all(|t| !t.is_finished()));
        r.rt.shutdown();
        settle().await;
        assert_eq!(r.mock.hotkey.registered(), 1, "退出注销全部常驻键");
    }

    #[tokio::test(start_paused = true)]
    async fn hold_cap_ticker_recovers_lost_release_via_pressed_state_end_to_end() {
        // 票 06：真实松开事件丢失（平台按住集合已清、但没有 Released 事件）。ticker 通过
        // `HotkeyService::pressed()` 发现“已松开”，按真实松开收尾；链路不能永久卡在按住。
        // 注意：不能只“按住不放”——平台报告仍按住时，正常长按不得被上限结束（LA-2），见 PttTracker 单测。
        let mut cfg = SpeakCfg::new("zh", "en");
        cfg.ptt.max_hold_ms = 2_000;
        cfg.step.confirm = false;
        cfg.step.undo_window_ms = 0;
        let r = rig(cfg, Config::default(), &[]);
        r.mock.hotkey.press(HK_HOLD, 0);
        settle().await;
        r.rt.handle.send(Input::MicFrame {
            samples: vec![0.3; 16_000].into(),
            sample_rate: 16_000,
            channels: 1,
        });
        // 物理键已松开，但事件丢了。
        r.mock.hotkey.release_without_event(HK_HOLD);
        tokio::time::sleep(Duration::from_millis(3_000)).await;
        settle().await;
        tokio::time::sleep(Duration::from_millis(3_000)).await;
        settle().await;
        assert!(
            !r.sink.samples().is_empty(),
            "丢失的松开被补回后应走完整条链路"
        );
        let _ = Phase::Idle;
    }

    /// T-06/A-04：热键广播**真实**积压（`RecvError::Lagged`）时必须按平台“当前按住集合”重同步 hold 键。
    /// 场景：按下/松开 hold 的同时一连串无关热键事件把广播缓冲冲掉，接收端跳过了 Pressed/Released。
    /// 没有 resync 分支时，运行时只会重放缓冲里的无关事件，按住/松开都不会生效——
    /// 本用例对“删掉 `Lagged` 分支（改成空 arm）”必红。`MockHotkey::press/release` 是同步发送，
    /// 在 `start_paused` 的单线程 runtime 上，同步连发期间接收任务不会被调度，积压必然发生。
    #[tokio::test(start_paused = true)]
    async fn hotkey_lagged_resyncs_hold_press_and_release_without_duplicates() {
        let mut cfg = SpeakCfg::new("zh", "en");
        cfg.step.confirm = false;
        // LA-2：录音无时长上限，长按兜底用 PttTracker 默认值（测试期间不会走到）。
        let probe = ptt_platform::hotkey_logic::parse_hotkey("Ctrl+Shift+9").unwrap();
        let r = rig(cfg, Config::default(), &[(HotkeyId(77), probe)]);
        let flood = || {
            for _ in 0..(ptt_platform::EVENT_CHANNEL_CAP * 3) {
                // 无关键：dispatch 时 `Dispatched::Ignored`，只用来把缓冲冲满。
                r.mock.hotkey.press(HotkeyId(77), 0);
            }
        };
        // ① 按下 hold 后立刻洪泛：Pressed(HK_HOLD) 被跳过，平台“当前按住集合”仍有 hold。
        r.mock.hotkey.press(HK_HOLD, 0);
        flood();
        settle().await;
        assert!(
            r.events
                .notices
                .lock()
                .unwrap()
                .iter()
                .any(|n| matches!(n, Notice::Phase(Phase::Capturing))),
            "Lagged 后必须按平台按住集合补发 Pressed（麦克风开始录音）：{:?}",
            r.events.notices.lock().unwrap()
        );
        r.events.notices.lock().unwrap().clear();
        // ② 松开后再洪泛：Released(HK_HOLD) 被跳过，平台集合已不含 hold → 必须补发 Released 结束录音。
        r.mock.hotkey.release(HK_HOLD, 0);
        flood();
        settle().await;
        let notices = r.events.notices.lock().unwrap().clone();
        assert!(
            !notices
                .iter()
                .any(|n| matches!(n, Notice::Phase(Phase::Capturing))),
            "Lagged 后必须按平台按住集合补发 Released（离开录音）：{notices:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn confirm_keys_follow_notice_and_phrase_key_reaches_actor() {
        let mut root = Config::default().as_value().clone();
        root["speak"]["phrases"] = serde_json::json!([
            {"id": "a", "label": "稍等", "text": "请稍等一下", "lang": "auto"}
        ]);
        let config = Config::from_value(root).unwrap();
        let r = rig(SpeakCfg::new("zh", "en"), config.clone(), &[]);
        r.rt.apply_config(&config, Some("m/1")).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        settle().await;
        // 预翻译完成：phrase_cache 事件已发出 ready
        assert!(r
            .events
            .phrase
            .lock()
            .unwrap()
            .contains(&("a".to_string(), ptt_core::quick_phrase::CacheStatus::Ready)));
        // ⌃⌥1 命中缓存 → 直发（跳过翻译与确认，进入撤回窗口/合成）
        r.mock.hotkey.press(phrase_hotkey_id(1), 0);
        tokio::time::sleep(Duration::from_secs(1)).await;
        settle().await;
        let seen = r.events.notices.lock().unwrap().clone();
        assert!(
            seen.iter().any(|n| matches!(n, Notice::UndoWindow { .. })),
            "{seen:?}"
        );
        assert!(!seen
            .iter()
            .any(|n| matches!(n, Notice::ConfirmRequest { .. })));
    }

    /// N-351：撤回窗口内临时注册 ⌃⌥N（`hotkeys.confirm_discard`）= 撤回；离开窗口即注销。
    #[tokio::test(start_paused = true)]
    async fn undo_window_registers_discard_key_that_undoes_and_unregisters_after() {
        let mut root = Config::default().as_value().clone();
        root["speak"]["phrases"] = serde_json::json!([
            {"id": "a", "label": "稍等", "text": "请稍等一下", "lang": "auto"}
        ]);
        let config = Config::from_value(root).unwrap();
        let r = rig(SpeakCfg::new("zh", "en"), config.clone(), &[]);
        r.rt.apply_config(&config, Some("m/1")).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(r.mock.hotkey.registered(), 10, "平时不注册撤回键");
        r.mock.hotkey.press(phrase_hotkey_id(1), 0);
        tokio::time::sleep(Duration::from_millis(50)).await;
        settle().await;
        let in_window = r
            .events
            .notices
            .lock()
            .unwrap()
            .iter()
            .any(|n| matches!(n, Notice::UndoWindow { .. }));
        assert!(in_window, "常用语直发应进入撤回窗口");
        assert_eq!(r.mock.hotkey.registered(), 11, "撤回窗口内：⌃⌥N 已注册");
        assert!(
            r.mock
                .hotkey
                .press(crate::meeting_ux::HK_CONFIRM_DISCARD, 0),
            "⌃⌥N 命中临时键"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(r.mock.hotkey.registered(), 10, "撤回后注销");
        assert!(r
            .events
            .notices
            .lock()
            .unwrap()
            .iter()
            .any(|n| matches!(n, Notice::Outcome { outcome, .. } if *outcome == "undone")));
    }

    #[tokio::test(start_paused = true)]
    async fn confirm_keys_register_in_confirm_phase_and_unregister_on_leaving() {
        let r = rig(SpeakCfg::new("zh", "en"), Config::default(), &[]);
        r.mock.hotkey.press(HK_HOLD, 0);
        settle().await;
        r.rt.handle.send(Input::MicFrame {
            samples: vec![0.3; 16_000].into(),
            sample_rate: 16_000,
            channels: 1,
        });
        settle().await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        r.mock.hotkey.release(HK_HOLD, 0);
        tokio::time::sleep(Duration::from_secs(2)).await;
        settle().await;
        // 进入确认态：临时键 Y/N/R 已注册（10 常驻 + 3）
        assert!(r
            .events
            .notices
            .lock()
            .unwrap()
            .iter()
            .any(|n| matches!(n, Notice::ConfirmRequest { .. })));
        assert_eq!(r.mock.hotkey.registered(), 13);
        // 面板按钮放弃 → 离开确认态立即注销
        r.rt.handle.send(Input::Discard { utt_id: None });
        tokio::time::sleep(Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(r.mock.hotkey.registered(), 10);
        let _ = HotkeyEvent::Snapshot;
    }

    /// T-0051：取消键随阶段通知临时注册（录音中），取消/离开后立即注销；取消不翻译不发声。
    #[tokio::test(start_paused = true)]
    async fn cancel_key_follows_recording_phase_and_discards_without_speaking() {
        let r = rig(SpeakCfg::new("zh", "en"), Config::default(), &[]);
        assert_eq!(r.mock.hotkey.registered(), 10, "平时不注册取消键");
        assert!(!r.mock.hotkey.press(crate::speak::hotkeys::HK_CANCEL, 0));
        r.mock.hotkey.press(HK_HOLD, 0);
        settle().await;
        assert_eq!(r.mock.hotkey.registered(), 11, "录音中：取消键已注册");
        // 取消键按下：丢弃本次录音
        assert!(r.mock.hotkey.press(crate::speak::hotkeys::HK_CANCEL, 0));
        tokio::time::sleep(Duration::from_millis(500)).await;
        settle().await;
        assert_eq!(r.mock.hotkey.registered(), 10, "取消后立即注销");
        let seen = r.events.notices.lock().unwrap().clone();
        assert!(!seen
            .iter()
            .any(|n| matches!(n, Notice::ConfirmRequest { .. })));
        assert!(seen.iter().any(|n| matches!(
            n,
            Notice::Ui(ptt_core::UiEvent::HotkeyBusy {
                reason: ptt_core::state::BusyReason::Cancelled
            })
        )));
        assert!(r.sink.samples().is_empty(), "取消不发声");
        // 用取消键结束录音：给一行“已取消本次录音”（用户可见反馈）
        let toasts = r.events.toasts.lock().unwrap().clone();
        assert_eq!(toasts, vec![("rec_cancelled", None)], "{toasts:?}");
    }

    /// 发言方式关着时按按住说话键不静默——runtime 交给 actor 弹一次性三选一面板，
    /// 而且**每次按下都弹**（第二次按不能像坏了）；全程不录音、不发声。
    #[tokio::test(start_paused = true)]
    async fn hold_key_while_off_opens_the_off_panel_on_every_press() {
        let mut speak = SpeakCfg::new("zh", "en");
        speak.step.trigger = Trigger::Off;
        let r = rig(speak, Config::default(), &[]);
        r.mock.hotkey.press(HK_HOLD, 0);
        wait_notice(&r.events, |n| {
            matches!(n, Notice::SpeakOffPrompt { show: true })
        })
        .await;
        let toasts = r.events.toasts.lock().unwrap().clone();
        assert!(toasts.is_empty(), "关着不再走旧 toast：{toasts:?}");
        // 松开再按：仍然弹面板。
        r.mock.hotkey.release(HK_HOLD, 0);
        settle().await;
        r.mock.hotkey.press(HK_HOLD, 100);
        settle().await;
        let shown = r
            .events
            .notices
            .lock()
            .unwrap()
            .iter()
            .filter(|n| matches!(n, Notice::SpeakOffPrompt { show: true }))
            .count();
        assert_eq!(shown, 2, "每次按下都弹");
        assert!(r.sink.samples().is_empty(), "关着不录音、不发声");
    }

    /// 一直说开着时按按住说话键：给一行「先切回来」提示，不采集、不发声。
    #[tokio::test(start_paused = true)]
    async fn hold_key_while_live_gives_inline_toast() {
        let mut speak = SpeakCfg::new("zh", "en");
        speak.step.trigger = Trigger::Live;
        let r = rig(speak, Config::default(), &[]);
        r.mock.hotkey.press(HK_HOLD, 0);
        settle().await;
        let toasts = r.events.toasts.lock().unwrap().clone();
        assert_eq!(toasts, vec![("speak_live_hold", None)], "{toasts:?}");
        r.mock.hotkey.release(HK_HOLD, 0);
        settle().await;
        r.mock.hotkey.press(HK_HOLD, 100);
        settle().await;
        let again = r.events.toasts.lock().unwrap().clone();
        assert_eq!(
            again.iter().filter(|t| t.0 == "speak_live_hold").count(),
            2,
            "{again:?}"
        );
    }

    /// 三种发言方式按按住说话键都有可见反馈：关闭 → 一次性三选一面板；
    /// 一直说 → 一条 toast；按住说话 → 进入采集（说话条由窗口层显示，不靠 toast）。
    #[tokio::test(start_paused = true)]
    async fn hold_key_has_visible_feedback_in_every_mode() {
        for trigger in [Trigger::Off, Trigger::Live, Trigger::Hold] {
            let mut speak = SpeakCfg::new("zh", "en");
            speak.step.trigger = trigger;
            let r = rig(speak, Config::default(), &[]);
            r.mock.hotkey.press(HK_HOLD, 0);
            settle().await;
            match trigger {
                Trigger::Off => {
                    wait_notice(&r.events, |n| {
                        matches!(n, Notice::SpeakOffPrompt { show: true })
                    })
                    .await;
                }
                Trigger::Live => {
                    let toasts = r.events.toasts.lock().unwrap().clone();
                    assert_eq!(toasts, vec![("speak_live_hold", None)], "{toasts:?}");
                }
                Trigger::Hold => {
                    wait_notice(&r.events, |n| matches!(n, Notice::Capture(true))).await;
                }
                _ => {}
            }
            if trigger != Trigger::Hold {
                assert!(r.sink.samples().is_empty(), "{trigger:?} 不该发声");
            }
        }
    }

    /// 取消键被占用：录音中给一次用户可见提示（走 toast），同一个坏键位不在每次录音时重复。
    #[tokio::test(start_paused = true)]
    async fn cancel_key_conflict_gives_one_user_visible_toast() {
        let r = rig(SpeakCfg::new("zh", "en"), Config::default(), &[]);
        // 别的应用已占用 ⌃⌥C
        ptt_platform::HotkeyService::register(
            &*r.mock.hotkey,
            ptt_platform::HotkeyId(999),
            ptt_platform::hotkey_logic::parse_hotkey("Ctrl+Alt+C").unwrap(),
        )
        .unwrap();
        r.mock.hotkey.press(HK_HOLD, 0);
        settle().await;
        let toasts = r.events.toasts.lock().unwrap().clone();
        assert_eq!(toasts, vec![("cancel_key_failed", None)], "{toasts:?}");
        // 松开结束，再录一次：同一个坏键位不再重复提示
        r.mock.hotkey.release(HK_HOLD, 0);
        tokio::time::sleep(Duration::from_millis(500)).await;
        settle().await;
        r.mock.hotkey.press(HK_HOLD, 0);
        settle().await;
        let again = r.events.toasts.lock().unwrap().clone();
        assert_eq!(
            again.iter().filter(|t| t.0 == "cancel_key_failed").count(),
            1,
            "{again:?}"
        );
    }

    /// 锁定录音（toggle 模式点一下）不提示；Capturing→Locked 才提示“再按一次结束，XX 取消”（带取消键显示串）。
    #[tokio::test(start_paused = true)]
    async fn tap_to_lock_gives_locked_toast_with_cancel_key_display() {
        // S1：tap_to_lock 默认 false；本用例验证锁定提示，显式打开。
        let mut speak = SpeakCfg::new("zh", "en");
        speak.step.tap_to_lock = true;
        let r = rig(speak, Config::default(), &[]);
        // 轻点（按下后很快松开）= 转锁定录音
        r.mock.hotkey.press(HK_HOLD, 0);
        settle().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        r.mock.hotkey.release(HK_HOLD, 0);
        settle().await;
        let toasts = r.events.toasts.lock().unwrap().clone();
        let locked: Vec<_> = toasts.iter().filter(|t| t.0 == "rec_locked").collect();
        assert_eq!(locked.len(), 1, "{toasts:?}");
        assert_eq!(locked[0].1.as_deref(), Some("⌃⌥C"));
    }

    /// T-11：Drop 先投 `Input::Shutdown` 让 actor 有序退出，而不是直接 abort 后台任务把它晾在原地。
    #[tokio::test(start_paused = true)]
    async fn drop_sends_shutdown_to_the_actor_first() {
        let r = rig(SpeakCfg::new("zh", "en"), Config::default(), &[]);
        let handle = Arc::clone(&r.rt.handle);
        drop(r.rt);
        // 单线程运行时上 Drop 不等（会与 actor 抢线程），但 Shutdown 已入队。
        settle().await;
        assert!(
            handle.task.is_finished(),
            "actor 应收到 Input::Shutdown 并退出"
        );
    }

    /// 卡住 actor 的切句器：`push` 里阻塞 `ms` 毫秒（A-06 用例用；`hit` 表示已进入阻塞）。
    struct BlockingCutter {
        hit: Arc<AtomicBool>,
        ms: u64,
    }

    impl crate::speak::live::SentenceCutter for BlockingCutter {
        fn push(&mut self, _samples: &[f32]) -> Vec<Vec<f32>> {
            self.hit.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(self.ms));
            Vec::new()
        }
        fn flush(&mut self) -> Vec<Vec<f32>> {
            Vec::new()
        }
    }

    fn live_cfg() -> SpeakCfg {
        let mut c = SpeakCfg::new("zh", "en");
        c.step.trigger = Trigger::Live;
        c
    }

    async fn wait_capturing(events: &RecordingEvents) {
        for _ in 0..200 {
            if events
                .notices
                .lock()
                .unwrap()
                .iter()
                .any(|n| matches!(n, Notice::Phase(Phase::Capturing)))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("live 未进入 Capturing");
    }

    async fn wait_hit(hit: &AtomicBool) {
        for _ in 0..200 {
            if hit.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("actor 未进入 live 切句路径");
    }

    /// A-06（审计轮复核）：T-11 的 200 ms 宽限只在**多线程**运行时执行（`start_paused` 的单线程用例走不到
    /// `block_in_place`）。真实多线程运行时下让 actor 正卡在阻塞调用里约 20 ms（远小于宽限 200 ms）：Drop 必须等它
    /// 处理完 `Shutdown` 并完成有序收尾（`sink.clear()`）后才返回。删掉 `Drop` 里的宽限块后 Drop 立即返回，
    /// actor 来不及处理 `Shutdown`，本用例即红。
    #[test]
    fn drop_grace_runs_on_a_multi_thread_runtime_and_lets_the_actor_finish() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let hit = Arc::new(AtomicBool::new(false));
            let rig = rig_with_cutter(
                live_cfg(),
                Config::default(),
                &[],
                Some(Box::new(BlockingCutter {
                    hit: Arc::clone(&hit),
                    ms: 20,
                })),
            );
            let Rig {
                rt, events, sink, ..
            } = rig;
            rt.handle.send(Input::LiveToggle);
            wait_capturing(&events).await;
            rt.handle.send(Input::MicFrame {
                samples: vec![0.3; 16_000 / 10].into(),
                sample_rate: 16_000,
                channels: 1,
            });
            wait_hit(&hit).await;
            let handle = Arc::clone(&rt.handle);
            let t0 = std::time::Instant::now();
            drop(rt);
            let elapsed = t0.elapsed();
            assert!(
                elapsed < Duration::from_millis(400),
                "Drop 必须有时间上界（宽限 200 ms + 余量），实测 {elapsed:?}"
            );
            assert!(
                handle.task.is_finished(),
                "actor 应在宽限内处理完 Shutdown 退出"
            );
            assert!(
                sink.clear_count() >= 1,
                "actor 的有序收尾（sink.clear）必须在 Drop 返回前执行；实测 {} 次",
                sink.clear_count()
            );
        });
    }

    /// A-06：actor 在宽限（200 ms）内结束不了时，Drop 不能无限等——到点即返回并 `warn` + 显式 abort
    /// actor，避免把 actor 任务留成半关闭泄漏。删掉宽限循环里的时间上界（改成一直等 actor 结束），
    /// 本用例的 Drop 耗时会超过 500 ms 而变红。
    #[test]
    fn drop_is_bounded_and_aborts_an_actor_stuck_beyond_the_grace() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let hit = Arc::new(AtomicBool::new(false));
            let rig = rig_with_cutter(
                live_cfg(),
                Config::default(),
                &[],
                Some(Box::new(BlockingCutter {
                    hit: Arc::clone(&hit),
                    ms: 600,
                })),
            );
            let Rig { rt, events, .. } = rig;
            rt.handle.send(Input::LiveToggle);
            wait_capturing(&events).await;
            rt.handle.send(Input::MicFrame {
                samples: vec![0.3; 16_000 / 10].into(),
                sample_rate: 16_000,
                channels: 1,
            });
            wait_hit(&hit).await;
            let handle = Arc::clone(&rt.handle);
            let t0 = std::time::Instant::now();
            drop(rt);
            let elapsed = t0.elapsed();
            assert!(
                elapsed < Duration::from_millis(500),
                "Drop 不应等满 actor 的阻塞（宽限到点即返回），实测 {elapsed:?}"
            );
            // 阻塞返回后 actor 任务必须被中止（JoinHandle 完成），而不是继续留在运行中的任务表里。
            for _ in 0..200 {
                if handle.task.is_finished() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                handle.task.is_finished(),
                "超时分支必须显式 abort actor，避免半关闭泄漏"
            );
        });
    }
}
