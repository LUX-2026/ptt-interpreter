//! 发言链路的组合根接线（W7）：`SpeakEvents`→IPC 事件、`PipelineHandle` 视图、真实引擎的惰性适配。
//!
//! 状态机权威（FT-72）：发言 actor 是发言链路唯一的状态机；它的 `Notice`（相位、输出锁定、确认请求、横幅…）
//! 经 [`AppSpeakEvents::notice`] 镜像进 `AppState`（`SpeakObs`）并转成 IPC 事件。全停热键经 `panic_requested`
//! 走 `AppState::panic_stop`（同时停旁听、发 `output_lock`，并由链路句柄给发言 actor 投 `PanicStop`）。

use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use ptt_audio::{Segmenter, VadConfig};
use ptt_core::interpreter::{Interpreter as _, LinkPhase, LocalInterpreter};
use ptt_core::quick_phrase::CacheStatus;
use ptt_core::{Action, Chain, Config, ErrorCode, Phase};
use ptt_store::{ChainKind, NewUtterance, Stage};

use super::pipeline::PipelineHandle;
use super::session::SpeakObs;
use crate::ipc::AppState;
use crate::ipc_events as ev;
use crate::listen::glue::{ApplySend, OutSend};
use crate::listen::ports::{
    BacklogEvent, PatchField as ListenPatchField, PatchStatus, Secret, SubtitlePatch, VadFactory,
};
use crate::speak::events::{
    phrase_state_str, BacklogLevelEvent, PatchField, PlaybackBacklogEvent, SpeakEvents,
    SubtitlePatchEvent as SpeakPatch,
};
use crate::speak::gate::EchoGate;
use crate::speak::live::{SentenceCutter, VadCutter};
use crate::speak::runtime::SpeakRuntime;
use crate::speak::{Input, Notice, SpeakCfg};

// ───────────── 事件槽（AppState 晚于发言运行时创建） ─────────────

/// 后绑定的 `SpeakEvents`：发言运行时启动时（注册热键、预热）就会发事件，而 `AppState` 还没建好。
/// 绑定前的 `hotkey_failed`/`error` 缓冲，绑定时补发（热键冲突不能因为装配顺序而丢）；其余事件绑定前丢弃。
#[derive(Default)]
pub struct SpeakEventsSlot {
    inner: RwLock<Option<Arc<dyn SpeakEvents>>>,
    pending_hotkeys: Mutex<Vec<(String, ErrorCode)>>,
    pending_errors: Mutex<Vec<(ErrorCode, &'static str)>>,
}

impl SpeakEventsSlot {
    pub fn bind(&self, e: Arc<dyn SpeakEvents>) {
        *self.inner.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&e));
        let hk = std::mem::take(
            &mut *self
                .pending_hotkeys
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for (k, c) in hk {
            e.hotkey_failed(&k, c);
        }
        let errs = std::mem::take(
            &mut *self
                .pending_errors
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for (c, d) in errs {
            e.error(c, d);
        }
    }

    fn get(&self) -> Option<Arc<dyn SpeakEvents>> {
        self.inner
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl SpeakEvents for SpeakEventsSlot {
    fn phrase_cache(&self, id: &str, state: CacheStatus) {
        if let Some(e) = self.get() {
            e.phrase_cache(id, state);
        }
    }
    fn backlog_level(&self, e: &BacklogLevelEvent) {
        if let Some(s) = self.get() {
            s.backlog_level(e);
        }
    }
    fn subtitle_patch(&self, e: &SpeakPatch) {
        if let Some(s) = self.get() {
            s.subtitle_patch(e);
        }
    }
    fn playback_backlog(&self, e: &PlaybackBacklogEvent) {
        if let Some(s) = self.get() {
            s.playback_backlog(e);
        }
    }
    fn tts_skipped(&self, utt_id: u64, reason: &'static str) {
        if let Some(s) = self.get() {
            s.tts_skipped(utt_id, reason);
        }
    }
    fn error(&self, code: ErrorCode, detail: &'static str) {
        match self.get() {
            Some(s) => s.error(code, detail),
            None => self
                .pending_errors
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((code, detail)),
        }
    }
    fn perf_warning(&self, kind: &'static str, value: Option<f64>, threshold: Option<f64>) {
        if let Some(s) = self.get() {
            s.perf_warning(kind, value, threshold);
        }
    }
    fn hotkey_failed(&self, key: &str, code: ErrorCode) {
        match self.get() {
            Some(s) => s.hotkey_failed(key, code),
            None => self
                .pending_hotkeys
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((key.to_string(), code)),
        }
    }
    fn notice(&self, n: &Notice) {
        if let Some(s) = self.get() {
            s.notice(n);
        }
    }
    fn toast(&self, key: &'static str, arg: Option<String>) {
        if let Some(s) = self.get() {
            s.toast(key, arg);
        }
    }
    fn panic_requested(&self) -> bool {
        self.get().is_some_and(|s| s.panic_requested())
    }
    fn enable_run(&self) -> bool {
        self.get().is_some_and(|s| s.enable_run())
    }
}

// ───────────── SpeakEvents → AppState / IPC ─────────────

/// 相位变化钩子（旁路：设备管理“PTT 期间不切麦”等）。
pub type PhaseHook = Arc<dyn Fn(Phase, Phase) + Send + Sync>;

/// 发言静音镜像钩子（`SpeakMuteChanged`，参数 = 是否静音）。
pub type MuteHook = Arc<dyn Fn(bool) + Send + Sync>;

/// 输出锁定镜像钩子（`OutputLocked`/`OutputUnlocked`，参数 = 是否锁定）。
pub type LockHook = Arc<dyn Fn(bool) + Send + Sync>;

/// 麦克风采集开关钩子（`Notice::Capture`）。
pub type CaptureHook = Arc<dyn Fn(bool) + Send + Sync>;

/// 生产实现：把发言侧的一切对外信号转成 `AppState` 的镜像更新与 IPC 事件。
pub struct AppSpeakEvents {
    pub state: AppState,
    /// 发送单个事件。
    pub send: OutSend,
    /// 发送一次状态变化的结果（事件广播 + 托盘刷新）。
    pub apply: ApplySend,
    last_phase: Mutex<Phase>,
    /// 当前这句发言收到过取消/撤回终态（`Notice::Outcome`）：用来区分“送出成功”与“被取消的 Outputting→Idle”（N-281）。
    outcome_seen: std::sync::atomic::AtomicBool,
    hooks: Mutex<Vec<PhaseHook>>,
    capture_hooks: Mutex<Vec<CaptureHook>>,
    mute_hooks: Mutex<Vec<MuteHook>>,
    lock_hooks: Mutex<Vec<LockHook>>,
    /// 已落库的（会话, 句, 是否云端发言）：避免本地自增 `utt_id` 与云腿独立 `utt_id` 在同会话撞键（M8）。
    persisted: Mutex<std::collections::HashMap<(u64, u64, bool), i64>>,
    /// 虚拟麦写失败先于落库到达的句（N-1330/fix-02）：`persist_text` 插入后补标 `send_failed`。
    send_failed_pending: Mutex<std::collections::HashSet<u64>>,
    /// 「热键自动开运行」的写配置出口（需要 `AppHandle`，装配末尾由 app 层注入；未注入 = 只提示、不开）。
    run_enable: Mutex<Option<RunEnableHook>>,
    /// 方案端口（ADR-0020 B0）：装配末尾注入本地腿；未注入 = 不向端口转发（测试/旧装配零影响）。
    link: Mutex<Option<Arc<LocalInterpreter>>>,
}

/// 写 `run.enabled=true` 并广播 `config://changed`；返回 true = 已生效（票 10 / U-36）。
pub type RunEnableHook = Arc<dyn Fn() -> bool + Send + Sync>;

impl AppSpeakEvents {
    pub fn new(state: AppState, send: OutSend, apply: ApplySend) -> Self {
        Self {
            state,
            send,
            apply,
            last_phase: Mutex::new(Phase::Idle),
            outcome_seen: std::sync::atomic::AtomicBool::new(false),
            hooks: Mutex::new(Vec::new()),
            capture_hooks: Mutex::new(Vec::new()),
            mute_hooks: Mutex::new(Vec::new()),
            lock_hooks: Mutex::new(Vec::new()),
            persisted: Mutex::new(std::collections::HashMap::new()),
            send_failed_pending: Mutex::new(std::collections::HashSet::new()),
            run_enable: Mutex::new(None),
            link: Mutex::new(None),
        }
    }

    /// 注入方案端口的本地腿（ADR-0020 B0；装配末尾调用一次）。
    pub fn set_link(&self, link: Arc<LocalInterpreter>) {
        *self.link.lock().unwrap_or_else(PoisonError::into_inner) = Some(link);
    }

    fn link(&self) -> Option<Arc<LocalInterpreter>> {
        self.link
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 注入「热键自动开运行」的写配置出口（装配末尾，app 层有 `AppHandle` 时）。
    pub fn set_run_enable(&self, h: RunEnableHook) {
        *self
            .run_enable
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(h);
    }

    /// 订阅“麦克风应开/关”（发言 actor 的 `StartCapture/StopCapture`）。
    pub fn on_capture(&self, h: CaptureHook) {
        self.capture_hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(h);
    }

    /// 订阅“发言静音/恢复”（原声直通据此暂停，P2 路径审核）。
    pub fn on_mute(&self, h: MuteHook) {
        self.mute_hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(h);
    }

    /// 订阅“输出锁定/解除”（一键全停后原声直通据此暂停/恢复，N-140）。
    pub fn on_output_lock(&self, h: LockHook) {
        self.lock_hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(h);
    }

    pub fn on_phase(&self, h: PhaseHook) {
        self.hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(h);
    }

    fn observe(&self, o: SpeakObs) {
        let a = self.state.speak_observe(o);
        (self.apply)(&a);
    }

    fn speak_out(&self, f: impl FnOnce(ev::Env) -> ev::UiOut) {
        (self.send)(&self.state.ui_out(Chain::Speak, f));
    }

    fn listen_out(&self, f: impl FnOnce(ev::Env) -> ev::UiOut) {
        (self.send)(&self.state.ui_out(Chain::Listen, f));
    }

    fn global_out(&self, f: impl FnOnce(ev::Env) -> ev::UiOut) {
        (self.send)(&self.state.global_out(f));
    }
}

impl SpeakEvents for AppSpeakEvents {
    fn phrase_cache(&self, id: &str, state: CacheStatus) {
        self.global_out(|env| ev::phrase_cache_event(env, id, phrase_state_str(state)));
    }

    fn backlog_level(&self, e: &BacklogLevelEvent) {
        let b = BacklogEvent {
            level: e.level,
            prev: e.prev,
            reason: e.reason,
            q_t: e.q_t,
            q_s: e.q_s,
            lag_sub_s: e.lag_sub_s,
            lag_tts_s: e.lag_tts_s,
        };
        self.listen_out(|env| ev::backlog_event(env, b));
    }

    fn subtitle_patch(&self, e: &SpeakPatch) {
        let p = SubtitlePatch {
            utt_id: e.utt_id,
            field: match e.field {
                PatchField::Raw => ListenPatchField::Raw,
                PatchField::Translated => ListenPatchField::Translated,
            },
            text: Secret(e.text.clone()),
            // 发言链不产出说话人补丁；发言定稿没有逃生口，patch 恒为回填成功。
            status: PatchStatus::Done,
            speaker_uncertain: None,
            ext: crate::listen::ports::SubtitleExtras::default(),
        };
        self.listen_out(|env| ev::patch_event(env, p));
    }

    fn playback_backlog(&self, e: &PlaybackBacklogEvent) {
        self.listen_out(|env| {
            ev::playback_backlog_event(env, e.depth, e.rate, e.skipped_utt_ids.clone())
        });
    }

    fn tts_skipped(&self, utt_id: u64, reason: &'static str) {
        self.listen_out(|env| ev::tts_skipped_event(env, utt_id, reason));
    }

    fn error(&self, code: ErrorCode, detail: &'static str) {
        (self.send)(&self.state.error_out(code, Some(detail)));
    }

    fn perf_warning(&self, kind: &'static str, value: Option<f64>, threshold: Option<f64>) {
        let hint = None;
        let out = self.state.global_out(|env| {
            ev::UiOut::PerfWarning(ev::PerfWarningEvent::new(
                env,
                ev::PerfWarningData {
                    kind: kind.to_string(),
                    value,
                    threshold,
                    hint,
                },
            ))
        });
        (self.send)(&out);
    }

    fn hotkey_failed(&self, key: &str, code: ErrorCode) {
        // `key` 是配置键名（hold/toggle/panic/replay/phrase_N/confirm），不含用户文本。
        (self.send)(&self.state.error_out(code, Some(&format!("hotkey:{key}"))));
    }

    fn enable_run(&self) -> bool {
        self.run_enable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|f| f())
    }

    fn panic_requested(&self) -> bool {
        // 已经全停时再按 = 恢复（用户 2026-11-02 裁定，N-140；产品文档：用按钮、再按 ⌃⌥X 或下一次说话键恢复）。
        if self.state.tray_inputs().emergency_stop {
            // G08：恢复 = 解锁 + 一次还原全停前的发言方式/记录/字幕。
            let (r, a) = self.state.panic_resume();
            if r.resumed {
                (self.apply)(&a);
                self.toast("output_resumed", None);
                return true;
            }
        }
        let a = self.state.panic_stop();
        (self.apply)(&a);
        true
    }

    fn toast(&self, key: &'static str, arg: Option<String>) {
        (self.send)(&crate::ipc::Outbound::QuickToast(crate::quick::toast_for(
            key,
            arg.as_deref(),
        )));
    }

    fn notice(&self, n: &Notice) {
        match n {
            Notice::Phase(p) => {
                let prev = std::mem::replace(
                    &mut *self
                        .last_phase
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner),
                    *p,
                );
                // 方案端口（B0）：本地腿相位由既有状态机派生，不新增行为。
                // 只锁存到 live：契约是「idle → 首个字幕事件 live」，一句结束不回落 idle
                // （回落会让 `link_state` 每句抖动）；「停止」由卡 05 接运行状态补 `stopped`。
                if prev != *p {
                    if let Some(link) = self.link() {
                        if link.link_state().phase == LinkPhase::Idle {
                            link.set_phase(LinkPhase::Live, None);
                        }
                    }
                }
                // 一句发言“送出成功”的边沿（N-281）：播完（Outputting→Idle）且这句没被取消/撤回 → 托盘图标短暂 ✓。
                if matches!(p, Phase::Capturing | Phase::Locked) {
                    self.outcome_seen
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                }
                if prev == Phase::Outputting
                    && *p == Phase::Idle
                    && !self.outcome_seen.load(std::sync::atomic::Ordering::SeqCst)
                {
                    self.state.services().quick.mark_sent();
                }
                self.observe(SpeakObs::Phase(*p));
                let hooks: Vec<PhaseHook> = self
                    .hooks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                for h in hooks {
                    h(prev, *p);
                }
            }
            Notice::Ui(u) => {
                // 票 14：确认队列深度/当前 ready 句镜像进 `AppState`（`tray_state.speak`）。
                if let ptt_core::UiEvent::ConfirmQueue { depth, utt_id } = u {
                    self.state.set_speak_confirm(utt_id.map(|u| u.0), *depth);
                }
                // 先通知静音钩子（同步暂停直通），再走状态镜像，避免静音生效前多漏一个块。
                if let ptt_core::UiEvent::SpeakMuteChanged { muted } = u {
                    // G50：静音态变化（`speak_mute` 成功后）广播 `mute_state{on}`，与 `TrayState.muted`/`hotkey_busy{muted}` 同源。
                    let on = *muted;
                    self.speak_out(|env| ev::mute_state_event(env, on));
                    let hooks: Vec<MuteHook> = self
                        .mute_hooks
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone();
                    for h in hooks {
                        h(*muted);
                    }
                }
                if let ptt_core::UiEvent::OutputLocked | ptt_core::UiEvent::OutputUnlocked = u {
                    let locked = matches!(u, ptt_core::UiEvent::OutputLocked);
                    let hooks: Vec<LockHook> = self
                        .lock_hooks
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone();
                    for h in hooks {
                        h(locked);
                    }
                }
                // 票 15：一直说路的降级/失败事实——图标留痕（WD-2）与直通暂停原因（IA-1）都以此为唯一事实源。
                match u {
                    ptt_core::UiEvent::MicFallback => {
                        self.state.set_speak_mic_failed(false);
                        if let Some(p) = self.state.services().passthrough.get() {
                            p.set_mic_fallback(true);
                        }
                    }
                    ptt_core::UiEvent::MicLive => {
                        self.state.set_speak_mic_failed(false);
                        if let Some(p) = self.state.services().passthrough.get() {
                            p.set_mic_fallback(false);
                        }
                    }
                    ptt_core::UiEvent::MicFailed => self.state.set_speak_mic_failed(true),
                    _ => {}
                }
                self.observe(SpeakObs::Ui(u.clone()));
            }
            Notice::Banner(code) => {
                // LA-2（2026-11-11 裁定，票 48）：录音无时长上限，不再有 `max_record` 终态事件；
                // `E_REC_TOO_LONG` 保留码位做兼容，但不会再产生。
                self.observe(SpeakObs::Banner(*code))
            }
            Notice::GenBumped => self.observe(SpeakObs::GenBumped),
            Notice::ConfirmRequest {
                utt_id,
                src,
                dst,
                engine,
                forced,
                highlights,
                est_seconds,
                voice,
                rate,
            } => {
                let (raw, translated) = (src.0.clone(), dst.0.clone());
                let hl: Vec<String> = highlights.iter().map(|h| h.0.clone()).collect();
                let extras = (*est_seconds, voice.clone(), *rate);
                self.speak_out(|env| {
                    ev::confirm_request_event(
                        env,
                        utt_id.0,
                        raw,
                        translated,
                        engine.clone(),
                        *forced,
                        hl,
                        extras,
                    )
                });
            }
            Notice::SpeakOffPrompt { show } => {
                self.speak_out(|env| ev::speak_off_prompt_event(env, *show));
            }
            Notice::SpeakSrc { utt_id, src } => {
                let raw = src.0.clone();
                if let Some(link) = self.link() {
                    super::link::publish_speak_src(&link, utt_id.0, &raw);
                }
                self.speak_out(|env| {
                    ev::speak_draft_event(env, utt_id.0, Some(raw), None, "draft")
                });
            }
            Notice::SpeakDelta {
                utt_id,
                text,
                reset,
            } => {
                let t = text.0.clone();
                let stage = "stable";
                let reset = *reset;
                if let Some(link) = self.link() {
                    super::link::publish_speak_delta(&link, utt_id.0, &t, reset);
                }
                self.speak_out(|env| {
                    ev::speak_draft_event(
                        env,
                        utt_id.0,
                        None,
                        Some(if reset { String::new() } else { t }),
                        stage,
                    )
                });
            }
            Notice::SpeakFinal {
                utt_id,
                src,
                dst,
                engine,
            } => {
                // 定稿（`dst=None` = 译文缺失/失败）：一律发 `subtitle_final`，译文位显示「这句没翻成」。
                // 真正的取消/丢弃走 `UiEvent::Discarded` → `subtitle_draft{stage:"cancel"}`，不经本通知。
                let raw = src.0.clone();
                let tr = dst.as_ref().map(|d| d.0.clone());
                if let Some(link) = self.link() {
                    super::link::publish_speak_final(
                        &link,
                        utt_id.0,
                        &raw,
                        tr.as_deref(),
                        engine.as_deref(),
                    );
                }
                if tr.is_some() {
                    // WB-1：本次运行有定稿字幕内容（发言侧）。
                    self.state.mark_subtitle_seen();
                }
                self.speak_out(|env| ev::speak_final_event(env, utt_id.0, raw, tr, engine.clone()));
            }
            Notice::Backtranslation { utt_id, text } => {
                let text = text.as_ref().map(|t| t.0.clone());
                self.speak_out(|env| ev::confirm_backtranslation_event(env, utt_id.0, text));
            }
            Notice::UndoWindow { ms } => self.speak_out(|env| ev::undo_window_event(env, *ms)),
            Notice::DisclosureAsk => self.speak_out(ev::disclosure_ask_event),
            Notice::LangHint {
                expected,
                detected,
                swap,
            } => {
                let h = crate::listen::ports::LangHintEvent {
                    expected: expected.clone(),
                    detected: detected.clone(),
                    swap: *swap,
                };
                self.speak_out(|env| ev::lang_hint_event(env, h));
            }
            Notice::ListenTtsPaused(p) => self.state.listen_tts_paused(*p),
            // N-1127 / Q98：试听让路走独立的旁听消息（停当前朗读、暂存续播），不混同 GA-1 的 yield。
            Notice::PreviewTtsPaused(p) => self.state.listen_preview_paused(*p),
            // 字幕行内「听」起播：旁听侧清掉该句「未念 ▶」（只有真正起播才清）。
            Notice::LocalListenStarted { utt_id } => self.state.listen_mark_spoken(utt_id.0),
            // 字幕行内「听」失败：发句级事件，字幕窗就地提示；不动该行文字与未念标记。
            Notice::LocalListenFailed { utt_id } => {
                self.speak_out(|env| ev::tts_listen_failed_event(env, utt_id.0))
            }
            // N-1128：一直说路写麦失败的失败句随 `speak_mic_state{failed}` 一起下发，
            // 前端红叹号据此走 `speak_retry`（与单次 `failed` 同一入口）。
            Notice::MicFailedSentence { utt_id, src, dst } => self.speak_out(|env| {
                ev::speak_mic_failed_event(
                    env,
                    utt_id.0,
                    &src.0,
                    dst.as_ref().map(|d| d.0.as_str()),
                )
            }),
            Notice::TtsDegraded => {
                // 克隆声合成失败已改用系统声音（E_TTS_FAIL 文案即“已改用系统声音”）。
                (self.send)(
                    &self
                        .state
                        .error_out(ErrorCode::TtsFail, Some("voice_degraded")),
                );
            }
            Notice::Capture(on) => {
                // N-038：开始采集 = 麦克风“准备中”（ready:false）；第一个采样块到达才发 ready:true（见 `Notice::MicReady`）。
                if *on {
                    self.speak_out(|env| ev::mic_ready_event(env, false));
                }
                let hooks: Vec<CaptureHook> = self
                    .capture_hooks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                for h in hooks {
                    h(*on);
                }
            }
            Notice::MicReady => self.speak_out(|env| ev::mic_ready_event(env, true)),
            Notice::Outcome { utt_id, outcome } => {
                self.outcome_seen
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                self.mark_outcome(utt_id.0, outcome);
            }
            Notice::SendFailed { utt_id } => self.mark_send_failed(utt_id.0, true),
            Notice::SendOk { utt_id } => self.mark_send_failed(utt_id.0, false),
            Notice::PersistText {
                utt_id,
                src,
                dst,
                source,
                drain,
            } => {
                self.persist_text(
                    utt_id.0,
                    &src.0,
                    dst.as_ref().map(|d| d.0.as_str()),
                    *source,
                    *drain,
                );
            }
            // 确认期热键由运行时的通知泵处理；`Persist` 本身不带文本，落库由其前一条 `PersistText` 完成。
            Notice::ConfirmKeys(_) | Notice::Persist(_) => {}
            // 运行总闸（票 10）：关着按热键就地提示；关运行丢弃在途句 / 已在送出的句子按 WB-1 告知。
            Notice::RunOffPrompt => self.toast("run_off", None),
            Notice::LiveNotResumed => self.toast("live_not_resumed", None),
            Notice::RunDiscarded => self.toast("run_discarded", None),
            Notice::RunPartialDiscarded => self.toast("run_partial_discarded", None),
        }
    }
}

impl AppSpeakEvents {
    /// G19：一句被取消/撤回 → 发 `pipeline_stage{outcome}`；该句已入库则在库里标 `cancelled`
    /// （库：`cancelled` 列 + v4 `undone` 列，见 spec/db.sql）。
    fn mark_outcome(&self, utt: u64, outcome: &'static str) {
        let svc = self.state.services();
        let sid = svc
            .session_marker
            .load(std::sync::atomic::Ordering::Relaxed);
        let row = self
            .persisted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(sid, utt, false))
            .copied()
            .filter(|id| *id > 0);
        if let Some(id) = row {
            let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
            let r = if outcome == "undone" {
                store.set_undone(id)
            } else {
                store.set_cancelled(id)
            };
            if let Err(e) = r {
                tracing::warn!(target: "ptt::app", err = %e, "mark utterance outcome failed");
            }
        }
        self.speak_out(|env| {
            crate::ipc_events::stage_outcome_event(
                env,
                crate::ipc::ChainTag::Speak,
                utt,
                "confirm",
                outcome,
            )
        });
    }

    /// N-1330/fix-02：虚拟麦写失败/重发成功 → 库内句 `send_failed`。失败通知通常先于落库到达
    /// （状态机先发 `SpeakFailed`/`PlaybackEnd`，再 `PersistUtterance`），此时记到 pending，由
    /// [`Self::persist_text`] 插入后补标；已入库的句（live 句、重发）直接更新。
    fn mark_send_failed(&self, utt: u64, failed: bool) {
        {
            let mut pending = self
                .send_failed_pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if failed {
                pending.insert(utt);
            } else {
                pending.remove(&utt);
            }
        }
        let svc = self.state.services();
        let sid = svc
            .session_marker
            .load(std::sync::atomic::Ordering::Relaxed);
        let row = self
            .persisted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(sid, utt, false))
            .copied()
            .filter(|id| *id > 0);
        let Some(id) = row else { return };
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(e) = store.set_send_failed(id, failed) {
            tracing::warn!(target: "ptt::app", err = %e, "mark send_failed failed");
        }
    }

    /// 发言句落库（`ChainKind::Speak`）。同一句在不同状态点可能多次 `Persist`：按（会话, 句, 是否云端）去重，
    /// 之后若译文才到则不覆盖（库没有按句更新接口；状态机只在句终态/取消时落库，通常一次到位）。
    /// 无会话（`session_marker==0`）或库写失败时只记日志标签，不含文本（`E_DB` 提示留给历史页统一处理）。
    /// `drain`（全停/会话结束的排队句）按刚结束的会话落库：其时 marker 已清零（N-1317）。
    fn persist_text(
        &self,
        utt: u64,
        src: &str,
        dst: Option<&str>,
        source: Option<ptt_core::interpreter::SpeakSource>,
        drain: bool,
    ) {
        let svc = self.state.services();
        let cell = if drain {
            &svc.drain_session
        } else {
            &svc.session_marker
        };
        let sid = cell.load(std::sync::atomic::Ordering::Relaxed);
        if sid == 0 {
            return;
        }
        let is_cloud = source.is_some_and(|s| s.scheme == ptt_core::interpreter::Scheme::Cloud);
        {
            let mut seen = self
                .persisted
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if seen.insert((sid, utt, is_cloud), -1).is_some() {
                return;
            }
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or(0);
        let mut row =
            NewUtterance::new(i64::try_from(sid).unwrap_or(0), ChainKind::Speak, src, now);
        row.translated = dst.map(str::to_string);
        row.tr_status = if dst.is_some() {
            Stage::Done
        } else {
            Stage::Pending
        };
        // 票 17 + M8：云端确认句优先采用定稿快照来源（`scheme=cloud` + 真实 provider/mode），
        // 本地句回落本地腿标注或 `local`（不再受旁听腿或后续 fallback 状态污染）。
        if let Some(src_meta) = source {
            row.source = match src_meta.scheme {
                ptt_core::interpreter::Scheme::Cloud => ptt_store::SourceTag {
                    scheme: ptt_store::UtteranceScheme::Cloud,
                    provider: src_meta.provider.map(|p| p.as_str().to_string()),
                    mode: src_meta.mode.map(|m| m.as_str().to_string()),
                },
                ptt_core::interpreter::Scheme::Local => ptt_store::SourceTag::local(),
            };
        } else if let Some(link) = self.link() {
            row.source = super::link::source_tag_of(&link.link_state());
        }
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        match store.add_utterance(row) {
            Ok(id) => {
                self.persisted
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert((sid, utt, is_cloud), id);
                // 虚拟麦写失败先于落库到达：插入后补标（云端句不走本地播放，不会有该通知）。
                if !is_cloud
                    && self
                        .send_failed_pending
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&utt)
                {
                    if let Err(e) = store.set_send_failed(id, true) {
                        tracing::warn!(target: "ptt::app", err = %e, "mark send_failed failed");
                    }
                }
            }
            Err(e) => {
                tracing::warn!(target: "ptt::app", err = %e, "persist speak utterance failed");
            }
        }
    }
}

// ───────────── PipelineHandle 视图 ─────────────

/// 发言配置：状态机参数 + 语言 + 前导静音 + 预告语/数字归一化 + 今日日期（本机时区，翻译 prompt 用）。
pub fn speak_cfg_of(cfg: &Config) -> SpeakCfg {
    let mut c = SpeakCfg::from_config(cfg);
    // 性能包 A/C：译文流式显示、句级合成流水线（默认开，spec/config.schema.json）。
    c.trans_stream = cfg.get_bool("subtitle.trans_stream").unwrap_or(true);
    c.chunked_send = cfg.get_bool("speak.chunked_send").unwrap_or(true);
    // 句级流水线的句首预缓冲（N-745；audio-pipeline §7.5/§7.9）。
    c.jitter_ms = cfg
        .get_i64("audio.jitter_buffer_ms")
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(120);
    // V2-15/G38 逐句判方向与 `lang.uncertain`（语种统计模型 ptt-langid，仅 zh/en；其余语对退回文字系粗判）。
    c.per_sentence = cfg.get_bool("lang.per_sentence").unwrap_or(false);
    c.lang_uncertain =
        crate::speak::lang_dir::Uncertain::parse(cfg.get_str("lang.uncertain").unwrap_or("ask"));
    // 增量识别（audio-pipeline §2f）：`speak.incremental_asr` on/off 在这里直接取；auto 取档位，由 `SpeakPipeline::configure`
    // 用运行时调参（`Tune::incremental_asr`）覆盖（这里不知道档位）。
    c.incremental = cfg.get_str("speak.incremental_asr") == Some("on");
    if c.per_sentence {
        // 语言模型随首次判定才载入；开着逐句判方向时在后台预热，第一句不卡。
        static WARM: std::sync::Once = std::sync::Once::new();
        WARM.call_once(|| {
            std::thread::spawn(ptt_langid::warm);
        });
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);
    c.ux.today = Some(ptt_core::ptt_ux::today::civil_date(
        now,
        super::usage::local_tz_offset_min(),
    ));
    c
}

/// 快捷短语预翻译的“缓存环境”标识：翻译主后端 + 模型（换了就清缓存重译）。
pub fn phrase_model_of(cfg: &Config) -> Option<String> {
    let primary = cfg.get_str("llm.tasks.translate.primary")?;
    let model = cfg
        .get("llm.backends")
        .and_then(|b| b.get(primary))
        .and_then(|b| b.get("model"))
        .and_then(|m| m.as_str())?;
    Some(format!("{primary}/{model}"))
}

/// 发言运行时的链路句柄视图：全停/会话结束/配置快照投给发言 actor；**不执行任何状态机动作**（发言 actor 自己执行）。
pub struct SpeakPipeline {
    rt: Arc<SpeakRuntime>,
    /// 回声门控（与旁听共用同一实例）：`audio.cooldown_ms` 热更新。
    gate: Arc<EchoGate>,
    last: Mutex<Option<Config>>,
    /// 运行时调参（档位/内存 → `incremental_asr` 的 auto 取值）；组合根装配末尾才绑定，之后 [`Self::retune`] 重推一次。
    tune: Arc<crate::listen::draft::RuntimeTune>,
    /// 上次推给发言 actor 的增量识别开关（调参变了要重推）。
    last_inc: std::sync::atomic::AtomicBool,
    /// 应用已常开（`live_started`）：记录起止不再启停发言链路。
    live: std::sync::atomic::AtomicBool,
    /// 自听（`speak.self_monitor`，N-1166）：配置热更新写 `desired`；是否真的出声由设备守卫的 `allowed` 决定。
    self_monitor: Arc<crate::speak::outputs::SelfMonitorStatus>,
}

impl SpeakPipeline {
    pub fn new(
        rt: Arc<SpeakRuntime>,
        gate: Arc<EchoGate>,
        tune: Arc<crate::listen::draft::RuntimeTune>,
        self_monitor: Arc<crate::speak::outputs::SelfMonitorStatus>,
    ) -> Self {
        Self {
            rt,
            gate,
            last: Mutex::new(None),
            tune,
            last_inc: std::sync::atomic::AtomicBool::new(false),
            live: std::sync::atomic::AtomicBool::new(false),
            self_monitor,
        }
    }
}

impl SpeakPipeline {
    /// 增量识别此刻是否启用：`on`/`off` 直接取；`auto` 看运行时调参（档位 A/B 开）。
    fn incremental_now(&self, cfg: &Config) -> bool {
        match cfg.get_str("speak.incremental_asr") {
            Some("on") => true,
            Some("off") => false,
            _ => self.tune.get().incremental_asr,
        }
    }

    /// 调参来源绑定之后（组合根末尾）重推一次配置：`auto` 的取值此前读不到档位。
    pub fn retune(&self) {
        let cfg = self
            .last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(c) = cfg {
            self.configure(&c);
        }
    }
}

impl PipelineHandle for SpeakPipeline {
    fn run_actions(&self, _chain: Chain, _actions: &[Action]) {}

    fn panic_stop(&self) {
        self.rt.handle.send(Input::PanicStop);
    }

    fn session_started(&self, _session_id: u64) {
        // 常开后发言不以记录为前提：`SessionStart` 已在 `live_started` 发过（模式 B 自动监听不依赖记录）。
        if !self.live.load(std::sync::atomic::Ordering::Acquire) {
            self.rt.handle.send(Input::SessionStart);
        }
    }

    fn live_started(&self) {
        self.live.store(true, std::sync::atomic::Ordering::Release);
        self.rt.handle.send(Input::SessionStart);
    }

    /// 会话结束：取消在途并清空私有音频/译音缓存。热键**保持注册**（应用生命周期内常驻，否则第二场会议没有 PTT）。
    /// 常开后记录结束不动发言链路（不取消在途、不关自动监听）。
    fn session_ended(&self, _session_id: u64) {
        if !self.live.load(std::sync::atomic::Ordering::Acquire) {
            self.rt.handle.send(Input::SessionEnd);
        }
    }

    fn configure(&self, cfg: &Config) {
        // 自听开关（N-1166）：先写 desired，再去重——设备守卫（allowed）由平台泵维护，
        // 这里只表达用户意图，外放时 `GatedOutput` 仍不会写监听口。
        self.self_monitor
            .set_desired(cfg.get_bool("speak.self_monitor").unwrap_or(true));
        {
            let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
            // 配置没变且增量识别的 auto 取值也没变 → 不重复推。
            if last.as_ref() == Some(cfg)
                && self.incremental_now(cfg)
                    == self.last_inc.load(std::sync::atomic::Ordering::Acquire)
            {
                return;
            }
            *last = Some(cfg.clone());
        }
        self.gate.set_system_cooldown_ms(
            cfg.get_i64("audio.cooldown_ms")
                .and_then(|n| u64::try_from(n).ok())
                .unwrap_or(400),
        );
        let mut sc = speak_cfg_of(cfg);
        sc.incremental = self.incremental_now(cfg);
        self.last_inc
            .store(sc.incremental, std::sync::atomic::Ordering::Release);
        self.rt.handle.send(Input::Configure(Box::new(sc)));
        if self
            .rt
            .apply_config(cfg, phrase_model_of(cfg).as_deref())
            .is_err()
        {
            tracing::warn!(target: "ptt::app", "quick phrases config rejected");
        }
    }
}

// ───────────── 真实引擎的惰性适配 ─────────────
// 发言识别引擎见 `composition/asr_hub.rs`（`HubSpeakAsr`：惰性加载/语种重建/省内存共享与卸载）。

/// live 模式的切句器：第一次送入音频时才创建 VAD（模型可能晚于启动才下载完）；创建失败 5 秒内不重试，
/// 期间不出句（live 没有 VAD 无法切句，字幕/确认照常，不 panic）。
pub struct LazyCutter {
    factory: Arc<dyn VadFactory>,
    cfg: VadConfig,
    seg: Option<VadCutter<crate::listen::ports::DynVad>>,
    failed_at: Option<Instant>,
    /// 改 VAD 参数时冲出来的半句（R-A4）：`reconfigure` 不能返回句子，留到下一次 `push`/`flush` 一并交出。
    carry: Vec<Vec<f32>>,
    /// 增量识别的停顿切点（独立的 VAD 实例，与 live 切句互不干扰）；第一次用时才建。
    pause: Option<ptt_audio::PauseSplitter<crate::listen::ports::DynVad>>,
    /// 停顿切分器出错后本次录音内不再用（下一次 `pause_reset` 恢复）。
    pause_dead: bool,
    /// 最近一次的切点终点（切分器中途出错后仍能给出正确的尾段起点）。
    pause_committed: usize,
    /// 本次录音已送来的样本数：切分器必须从第 0 个样本起看全（区间是相对录音起点的位置）；
    /// 中途才建成/重建的切分器没见过前面的样本，位置会错位，所以这次录音不再增量。
    pause_seen: usize,
}

impl LazyCutter {
    pub fn new(factory: Arc<dyn VadFactory>, cfg: VadConfig) -> Self {
        Self {
            factory,
            cfg,
            seg: None,
            failed_at: None,
            carry: Vec::new(),
            pause: None,
            pause_dead: false,
            pause_committed: 0,
            pause_seen: 0,
        }
    }

    /// 停顿切分器：第一次用时才建（同样 5 秒内不重试失败的建立）。
    fn ensure_pause(
        &mut self,
    ) -> Option<&mut ptt_audio::PauseSplitter<crate::listen::ports::DynVad>> {
        if self.pause_dead {
            return None;
        }
        if self.pause.is_none() {
            if self
                .failed_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
            {
                return None;
            }
            match self.factory.create() {
                Ok(e) => {
                    let vad =
                        ptt_audio::SmoothedVad::new(crate::listen::ports::DynVad(e), &self.cfg);
                    self.pause = Some(ptt_audio::PauseSplitter::new(
                        vad,
                        self.cfg.sample_rate,
                        ptt_audio::PauseCfg::default(),
                    ));
                }
                Err(_) => {
                    self.failed_at = Some(Instant::now());
                    return None;
                }
            }
        }
        self.pause.as_mut()
    }

    fn ensure(&mut self) -> Option<&mut VadCutter<crate::listen::ports::DynVad>> {
        if self.seg.is_none() {
            if self
                .failed_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
            {
                return None;
            }
            let built = self.factory.create().ok().and_then(|v| {
                Segmenter::new(crate::listen::ports::DynVad(v), self.cfg.clone()).ok()
            });
            match built {
                Some(s) => {
                    self.failed_at = None;
                    self.seg = Some(VadCutter(s));
                }
                None => {
                    self.failed_at = Some(Instant::now());
                    return None;
                }
            }
        }
        self.seg.as_mut()
    }
}

impl SentenceCutter for LazyCutter {
    /// 参数变了就换掉现有切句器，下次送音频时按新参数重建；**先冲出进行中的半句**（R-A4，不丢说到一半的话），
    /// 暂存到 `carry`，由下一次 `push`/`flush` 交出。
    fn reconfigure(&mut self, vad: &VadConfig) {
        if self.cfg != *vad {
            self.cfg = vad.clone();
            if let Some(old) = self.seg.as_mut() {
                self.carry.extend(SentenceCutter::flush(old));
            }
            self.seg = None;
            self.pause = None; // 按新参数重建（threshold/平滑）；录音中途换参极少，下次按键本来就会 reset
            self.failed_at = None;
        }
    }
    fn pause_push(&mut self, samples: &[f32]) -> Vec<std::ops::Range<usize>> {
        let seen_before = self.pause_seen;
        self.pause_seen += samples.len();
        if self.pause.is_none() && seen_before > 0 {
            self.pause_dead = true; // 前面的样本它没见过（见 `pause_seen`）
        }
        let Some(p) = self.ensure_pause() else {
            return Vec::new();
        };
        match p.push(samples) {
            Ok(r) => {
                self.pause_committed = p.committed();
                r
            }
            Err(_) => {
                // VAD 出错：这次录音不再增量（已切出的段仍有效；尾段起点保持最近一次切点）。
                self.pause_dead = true;
                Vec::new()
            }
        }
    }
    fn pause_committed(&self) -> usize {
        self.pause_committed
    }
    fn pause_reset(&mut self) {
        self.pause_dead = false;
        self.pause_committed = 0;
        self.pause_seen = 0;
        if let Some(p) = self.pause.as_mut() {
            p.reset();
        }
    }
    fn push(&mut self, samples: &[f32]) -> Vec<Vec<f32>> {
        let mut out = std::mem::take(&mut self.carry);
        out.extend(self.ensure().map(|c| c.push(samples)).unwrap_or_default());
        out
    }
    fn flush(&mut self) -> Vec<Vec<f32>> {
        let mut out = std::mem::take(&mut self.carry);
        out.extend(
            self.seg
                .as_mut()
                .map(SentenceCutter::flush)
                .unwrap_or_default(),
        );
        out
    }
}

/// 对方（旁听）的文本/语音时长绑到发言 actor（外放串音比对 + 礼让）。未绑定时旁听侧静默丢弃。
pub fn bind_peer(peer: &crate::listen::ports::PeerBus, rt: &Arc<SpeakRuntime>) {
    let h = Arc::clone(&rt.handle);
    peer.bind_text(Arc::new(move |text| {
        h.send(Input::PeerText {
            text: crate::speak::SecretText(text),
        });
    }));
    let h = Arc::clone(&rt.handle);
    peer.bind_speech(Arc::new(move |dur_ms| {
        h.send(Input::PeerSpeech { dur_ms });
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speak::events::RecordingEvents;
    use ptt_core::state::RiskReason;
    use ptt_core::{UiEvent, UtteranceId};

    #[test]
    fn slot_buffers_hotkey_failures_and_errors_until_bound() {
        let slot = SpeakEventsSlot::default();
        slot.hotkey_failed("phrase_2", ErrorCode::HotkeyConflict);
        slot.error(ErrorCode::ModelMissing, "tts_model_missing");
        slot.phrase_cache("a", CacheStatus::Ready); // 绑定前的普通事件丢弃
        let rec = Arc::new(RecordingEvents::default());
        slot.bind(rec.clone());
        assert_eq!(
            rec.hotkey_failures.lock().unwrap().as_slice(),
            &[("phrase_2".to_string(), ErrorCode::HotkeyConflict)]
        );
        assert_eq!(
            rec.errors.lock().unwrap().as_slice(),
            &[(ErrorCode::ModelMissing, "tts_model_missing")]
        );
        assert!(rec.phrase.lock().unwrap().is_empty());
        // 绑定后直通
        slot.phrase_cache("b", CacheStatus::Pending);
        assert_eq!(rec.phrase.lock().unwrap().len(), 1);
        assert!(!slot.panic_requested(), "RecordingEvents 不接管全停");
    }

    fn rig() -> (
        AppState,
        Arc<AppSpeakEvents>,
        Arc<Mutex<Vec<crate::ipc::Outbound>>>,
    ) {
        let state = AppState::new();
        let out: Arc<Mutex<Vec<crate::ipc::Outbound>>> = Arc::new(Mutex::new(Vec::new()));
        let (o1, o2) = (Arc::clone(&out), Arc::clone(&out));
        let ev = Arc::new(AppSpeakEvents::new(
            state.clone(),
            Arc::new(move |o| o1.lock().unwrap().push(o.clone())),
            Arc::new(move |a| o2.lock().unwrap().extend(a.events.iter().cloned())),
        ));
        (state, ev, out)
    }

    /// 票 12：发言 actor 的采集开关必须经 `on_capture` 钩子到达窗口宿主（说话条显隐）。
    /// 这条保护“热键 → actor → 采集开关 → 说话条窗口”的中间一环；窗口真实创建由 `windows.rs` 的同批用例覆盖。
    #[test]
    fn capture_notice_reaches_registered_hooks() {
        let (_state, ev, _out) = rig();
        let seen: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        ev.on_capture(Arc::new(move |on| sink.lock().unwrap().push(on)));
        ev.notice(&Notice::Capture(true));
        ev.notice(&Notice::Capture(false));
        assert_eq!(*seen.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn notices_become_ipc_events_with_envelopes() {
        let (state, ev, out) = rig();
        state.session_start().unwrap();
        out.lock().unwrap().clear();
        ev.notice(&Notice::Phase(Phase::Capturing));
        ev.notice(&Notice::ConfirmRequest {
            utt_id: UtteranceId(7),
            src: crate::speak::SecretText("你好".into()),
            dst: crate::speak::SecretText("hello 3".into()),
            engine: None,
            forced: Some(RiskReason::Number),
            highlights: vec![crate::speak::SecretText("3".into())],
            est_seconds: Some(1.5),
            voice: Some("固定音色".into()),
            rate: Some(1.0),
        });
        ev.notice(&Notice::UndoWindow { ms: 1500 });
        ev.notice(&Notice::DisclosureAsk);
        ev.phrase_cache("p1", CacheStatus::Failed);
        ev.tts_skipped(9, "expired");
        ev.hotkey_failed("phrase_3", ErrorCode::HotkeyConflict);
        let got = out.lock().unwrap().clone();
        use crate::ipc::Outbound as O;
        use crate::ipc_events::UiOut as U;
        assert!(got
            .iter()
            .any(|o| matches!(o, O::State(e) if e.data.state == crate::ipc::PhaseDto::Capturing && e.chain == crate::ipc::ChainTag::Speak)));
        let cr = got
            .iter()
            .find_map(|o| match o {
                O::Ui(U::ConfirmRequest(e)) => Some(e),
                _ => None,
            })
            .expect("confirm_request");
        assert_eq!(cr.data.utt_id, 7);
        assert_eq!(cr.data.forced.as_deref(), Some("number"));
        assert_eq!(cr.data.highlights, vec!["3".to_string()]);
        assert_eq!(cr.data.dir, "mine_to_peer");
        assert!(got
            .iter()
            .any(|o| matches!(o, O::Ui(U::UndoWindow(e)) if e.data.remaining_ms == 1500)));
        assert!(got.iter().any(|o| matches!(o, O::Ui(U::DisclosureAsk(_)))));
        assert!(got.iter().any(|o| matches!(o, O::Ui(U::PhraseCache(e))
            if e.data.id == "p1" && e.data.state == "failed" && e.chain == crate::ipc::ChainTag::Global)));
        assert!(got
            .iter()
            .any(|o| matches!(o, O::Ui(U::TtsSkipped(e)) if e.data.reason == "expired")));
        let err = got
            .iter()
            .find_map(|o| match o {
                O::Error(e) if e.data.code == "E_HOTKEY_CONFLICT" => Some(e),
                _ => None,
            })
            .expect("E_HOTKEY_CONFLICT 错误事件");
        assert_eq!(err.data.detail.as_deref(), Some("hotkey:phrase_3"));
        // seq 全局单调
        let seqs: Vec<u64> = got
            .iter()
            .filter_map(|o| match o {
                O::State(e) => Some(e.seq),
                O::Error(e) => Some(e.seq),
                O::Ui(U::ConfirmRequest(e)) => Some(e.seq),
                O::Ui(U::UndoWindow(e)) => Some(e.seq),
                _ => None,
            })
            .collect();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");
    }

    #[test]
    fn listen_side_signals_from_speak_events_use_listen_envelope_and_spec_fields() {
        use crate::ipc::Outbound as O;
        use crate::ipc_events::UiOut as U;
        let (_s, ev, out) = rig();
        ev.backlog_level(&BacklogLevelEvent {
            level: ptt_core::backlog::BacklogLevel::L2,
            prev: ptt_core::backlog::BacklogLevel::L0,
            reason: "queue_deep",
            q_t: 1,
            q_s: 3,
            lag_sub_s: 1.5,
            lag_tts_s: 7.0,
        });
        ev.subtitle_patch(&SpeakPatch {
            utt_id: 4,
            field: PatchField::Translated,
            text: "补译".into(),
        });
        ev.playback_backlog(&PlaybackBacklogEvent {
            depth: 3,
            rate: 1.2,
            skipped_utt_ids: vec![1, 2],
        });
        let got = out.lock().unwrap().clone();
        assert!(got.iter().any(|o| matches!(o, O::Ui(U::BacklogLevel(e))
            if e.data.level == "L2" && e.data.prev == "L0" && e.data.q_s == 3 && e.chain == crate::ipc::ChainTag::Listen)));
        assert!(got.iter().any(|o| matches!(o, O::Ui(U::SubtitlePatch(e))
            if e.data.utt_id == 4 && e.data.field == "translated" && e.data.status == "done")));
        assert!(got.iter().any(|o| matches!(o, O::Ui(U::PlaybackBacklog(e))
            if e.data.depth == 3 && e.data.skipped_utt_ids == vec![1, 2])));
    }

    #[test]
    fn output_lock_notices_mirror_into_app_state_once() {
        let (state, ev, out) = rig();
        state.session_start().unwrap();
        out.lock().unwrap().clear();
        ev.notice(&Notice::Ui(UiEvent::OutputLocked));
        ev.notice(&Notice::Ui(UiEvent::OutputLocked));
        assert!(state.tray_inputs().emergency_stop);
        ev.notice(&Notice::Ui(UiEvent::OutputUnlocked));
        assert!(!state.tray_inputs().emergency_stop);
        let locks: Vec<(crate::ipc::ChainTag, bool)> = out
            .lock()
            .unwrap()
            .iter()
            .filter_map(|o| match o {
                crate::ipc::Outbound::OutputLock(e) => Some((e.chain, e.data.locked)),
                _ => None,
            })
            .collect();
        // 发言侧：重复锁定去重，只发一次锁定；PTT 解锁发一次。
        // 旁听侧：随解锁补发一次 `OutputUnlocked`（两条链路各自宣告，云腿/actor 靠它清闸）。
        assert_eq!(
            locks
                .iter()
                .filter(|(c, _)| *c == crate::ipc::ChainTag::Speak)
                .copied()
                .collect::<Vec<_>>(),
            vec![
                (crate::ipc::ChainTag::Speak, true),
                (crate::ipc::ChainTag::Speak, false)
            ],
            "重复锁定去重"
        );
        assert_eq!(
            locks
                .iter()
                .filter(|(c, _)| *c == crate::ipc::ChainTag::Listen)
                .copied()
                .collect::<Vec<_>>(),
            vec![(crate::ipc::ChainTag::Listen, false)],
            "旁听随发言解锁补发一次"
        );
    }

    #[test]
    fn phase_hooks_see_previous_and_current_phase() {
        let (_s, ev, _out) = rig();
        let seen: Arc<Mutex<Vec<(Phase, Phase)>>> = Arc::new(Mutex::new(Vec::new()));
        let s2 = Arc::clone(&seen);
        ev.on_phase(Arc::new(move |a, b| s2.lock().unwrap().push((a, b))));
        ev.notice(&Notice::Phase(Phase::Capturing));
        ev.notice(&Notice::Phase(Phase::Idle));
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &[
                (Phase::Idle, Phase::Capturing),
                (Phase::Capturing, Phase::Idle)
            ]
        );
    }

    /// X-19：live 切句跟随 `listen.vad.*`，改配置后（`reconfigure`）下次出句按新参数。
    #[test]
    fn lazy_cutter_follows_vad_config_and_reconfigure_rebuilds_it() {
        use crate::listen::fakes::EnergyVadFactory;
        let tone = vec![0.3_f32; 16_000 * 8 / 10];
        let gap = vec![0.0_f32; 16_000 * 6 / 10];
        let run = |c: &mut LazyCutter| {
            let mut n = c.push(&tone).len();
            n += c.push(&gap).len();
            n
        };
        // N-1111：默认 end_grace_ms=400 叠加 min_silence 0.4s，0.6s 停顿不再切句。
        let mut c = LazyCutter::new(Arc::new(EnergyVadFactory), VadConfig::default());
        assert_eq!(run(&mut c), 0, "默认 0.4+0.4s 静音才出句：0.6s 停顿不切");

        let legacy = VadConfig {
            end_grace_ms: 0,
            ..VadConfig::default()
        };
        let mut c = LazyCutter::new(Arc::new(EnergyVadFactory), VadConfig::default());
        c.reconfigure(&legacy);
        assert_eq!(run(&mut c), 1, "end_grace_ms=0 回到旧行为：0.4s 静音即出句");

        let slow = VadConfig {
            min_silence_s: 1.0,
            ..VadConfig::default()
        };
        let mut c = LazyCutter::new(Arc::new(EnergyVadFactory), VadConfig::default());
        c.reconfigure(&slow);
        assert_eq!(run(&mut c), 0, "要求 1.0s 静音：0.6s 停顿不切句");
        // 配置来源：listen.vad.* → VadConfig
        let cfg =
            Config::from_value(serde_json::json!({"listen": {"vad": {"min_silence_s": 1.0}}}))
                .unwrap();
        assert!((crate::speak::vad_config_of(&cfg).min_silence_s - 1.0).abs() < 1e-6);
    }

    /// 增量识别的停顿切分器必须从录音第 0 个样本起看全：中途才建成的（VAD 先失败后恢复）这次录音不再增量。
    #[test]
    fn pause_splitter_created_mid_recording_goes_dead_instead_of_misaligning() {
        use crate::listen::fakes::EnergyVadFactory;
        use ptt_audio::VadError;
        struct FailOnce(std::sync::atomic::AtomicBool);
        impl crate::listen::ports::VadFactory for FailOnce {
            fn create(&self) -> Result<Box<dyn ptt_audio::VadEngine + Send>, VadError> {
                if self.0.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    EnergyVadFactory.create()
                } else {
                    Err(VadError::Engine("model not ready".into()))
                }
            }
        }
        let mut c = LazyCutter::new(
            Arc::new(FailOnce(std::sync::atomic::AtomicBool::new(false))),
            VadConfig::default(),
        );
        let tone = vec![0.3_f32; 16_000 * 3];
        let gap = vec![0.0_f32; 16_000];
        assert!(c.pause_push(&tone).is_empty(), "第一次建 VAD 失败");
        // 5 秒内不重试；即便之后建成，也因为没见过前 3 秒而放弃这次录音
        c.failed_at = None;
        assert!(c.pause_push(&gap).is_empty(), "建成了但错过了开头：不增量");
        assert_eq!(c.pause_committed(), 0);
        // 下一次录音恢复
        c.pause_reset();
        assert!(c.pause_push(&tone).is_empty());
        let cuts = c.pause_push(&gap);
        assert_eq!(cuts.len(), 1, "新录音从头看全，正常切点：{cuts:?}");
        assert_eq!(cuts[0].start, 0);
    }

    /// R-A4：说话中途改 VAD 参数，缓冲的半句不丢，换配置后随下一次送入一并交出。
    #[test]
    fn lazy_cutter_reconfigure_keeps_the_half_sentence() {
        use crate::listen::fakes::EnergyVadFactory;
        let mut c = LazyCutter::new(Arc::new(EnergyVadFactory), VadConfig::default());
        assert!(
            c.push(&vec![0.3_f32; 16_000 / 2]).is_empty(),
            "还在说，未出句"
        );
        c.reconfigure(&VadConfig {
            min_silence_s: 1.0,
            ..VadConfig::default()
        });
        let out = c.push(&[0.0_f32; 160]);
        assert_eq!(out.len(), 1, "半句在换配置后被保留并交出");
        assert!(out[0].len() >= 16_000 / 2 / 2);
        assert!(c.flush().is_empty());
    }

    #[test]
    fn phrase_model_combines_primary_backend_and_model() {
        assert_eq!(
            phrase_model_of(&Config::default()).as_deref(),
            Some("deepseek/deepseek-chat")
        );
    }
}
