//! 发言链路（T-0010）：麦克风 → ASR → 翻译 → TTS → 虚拟麦。
//!
//! 结构：`step()`（ptt-core 纯状态机）是唯一的决策者；本模块的 `Actor` 只做两件事——
//! 把外部输入/异步结果翻译成 `Event` 喂给 `step`，以及把返回的 `Action` 落成 IO（起任务、写虚拟麦、发通知）。
//! 各实现 crate（asr/translate/tts/platform）互不依赖，经本模块的 trait 端口在 app 层组装（spec/engineering.md §1）。
//!
//! 并发模型：单个 tokio 任务串行处理一个 mpsc 队列（输入与各子任务的结果都投递到这里），
//! 因此状态机无需加锁；子任务带 `Tag{gen, utt}`，回到队列时与当前代际/句不符即丢弃（见 docs/pitfalls.md 第 6 条）。
//!
//! 默认不自动发送：`StepCfg.confirm=true` 时译文停在 AwaitConfirm，等 `Input::Confirm`。
//! 回声自环：`gate::EchoGate` 在播放期间及冷却内把麦克风/系统声音样本置零。
//!
//! 日志与通知的 Debug 不含识别/翻译文本（`SecretText`）。

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod aec_ref;
pub mod audio;
/// 暴露给 IPC 的命令函数（无 Tauri 类型；注册点归协调者）。
pub mod commands;
pub mod cue;
/// 发言侧向 UI 的事件发送端（`phrase_cache`/`backlog_level`/`subtitle_patch`…）。
pub mod events;
#[doc(hidden)]
pub mod fakes;
pub mod gate;
/// 全局热键：常驻键 + 确认期 ⌃⌥Y/N/R + 快捷短语 ⌃⌥1–6 的注册与分发。
pub mod hotkeys;
/// 发言按住期间的增量识别（audio-pipeline §2f）：停顿处切段、后台识别，松键后只补尾巴。
pub mod incremental;
/// 句级流水线句首抖动缓冲与欠载自适应（`audio.jitter_buffer_ms`，N-745）。
pub mod jitter;
/// 逐句判方向（V2-15/G38，`lang.per_sentence`）：目标语言句原样发出，判不准按 `lang.uncertain`。
pub mod lang_dir;
/// 连续（live）发言的 VAD 切句抽象与半双工门控配置。
pub mod live;
/// 发声出口统一门控（演练模式不出声，`Rehearsal::gate`）。
pub mod outputs;
/// 原声直通（spec/audio-pipeline.md §14，U7）：状态判定、控制器、引擎。
pub mod passthrough;
/// 快捷短语预翻译调度（配置加载/网络恢复/退避到期）。
pub mod phrases;
pub mod ports;
/// 试听（`speak_preview{utt_id}`，N-1121）：独立合成 → 只写本机耳机，绝不进虚拟麦/正式发送队列。
pub mod preview;
/// 运行时装配：actor + 定时器 + 热键 + 通知泵 + 预翻译调度。
pub mod runtime;
/// `SpeechSynth` 真实实现：ptt-tts 引擎降级链（Kokoro → 系统朗读）。
pub mod synth;
#[doc(hidden)]
pub mod testkit;
/// 句级流水线合成任务：首块就绪即交给 actor（`Msg::TtsFirst`），其余块继续经通道到达播放任务。
/// 取消：`tok` 取消时 `synth_stream` 自己结束合成并返回，通道关闭；这里不再发任何消息（同整句路径）。
async fn run_tts_pipeline(
    tts: Arc<dyn SpeechSynth>,
    req: SynthReq,
    tok: CancellationToken,
    tx: mpsc::UnboundedSender<Msg>,
    tag: Tag,
) {
    let utt = tag.utt.0;
    let t0 = tokio::time::Instant::now();
    // 开播门槛的引擎预判（只用于 `jitter::needs_second_chunk`，不触发合成）。
    let engine = tts.pipeline_engine(&req);
    let (ctx, mut crx) = mpsc::unbounded_channel::<ptt_platform::TtsChunk>();
    let synth = tts.synth_stream(req, tok.clone(), ctx);
    tokio::pin!(synth);
    let mut done: Option<Result<(), SpeakError>> = None;
    let first = tokio::select! {
        biased;
        c = crx.recv() => c,
        r = &mut synth => {
            done = Some(r);
            crx.try_recv().ok()
        }
    };
    let ms = |t: tokio::time::Instant| u32::try_from(t.elapsed().as_millis()).unwrap_or(u32::MAX);
    let Some(first) = first else {
        if tok.is_cancelled() {
            return;
        }
        let res = match done {
            Some(Err(e)) => Err(e),
            _ => Err(SpeakError::Tts("empty".into())),
        };
        let _ = tx.send(Msg::TtsDone {
            tag,
            res: res.map(|()| Vec::new()),
        });
        return;
    };
    tracing::info!(target: "ptt::speak", stage = "latency_speak_synth_first_chunk", utt, ms = ms(t0), "latency");
    if tx
        .send(Msg::TtsFirst {
            tag,
            first,
            rest: crx,
            engine,
        })
        .is_err()
    {
        return;
    }
    let r = match done {
        Some(r) => r,
        None => synth.await,
    };
    tracing::info!(target: "ptt::speak", stage = "latency_speak_synth", utt, ms = ms(t0), "latency");
    if r.is_err() && !tok.is_cancelled() {
        // 后续块失败：已播的保留，播放在已有块处结束（audio-pipeline §7.9 ⑥）；只记阶段名。
        tracing::warn!(target: "ptt::speak", stage = "tts_tail_failed", utt, "tts tail failed");
    }
}

/// 播放写出的领先量节拍（N-863：写入端稳定领先播放头，吸收调度抖动，修合成声卡顿）。
pub mod pacing;
/// 常用语直发/未命中现翻/重播入口（T-0043）。
pub mod quick_speak;
#[cfg(test)]
mod mic_queue_tests {
    use super::*;

    fn frame(v: f32) -> MicFrame {
        MicFrame {
            samples: vec![v].into(),
            sample_rate: 16_000,
            channels: 1,
        }
    }

    #[test]
    fn full_queue_drops_oldest_and_counts() {
        let q = MicFrameQueue::new();
        for i in 0..(MIC_QUEUE_CAP + 1) {
            let dropped = q.push(frame(i as f32));
            assert_eq!(dropped, i >= MIC_QUEUE_CAP, "只在第 cap+1 帧开始丢弃");
        }
        assert_eq!(q.dropped(), 1);
        // 最旧的 0 被丢，留下 1..=cap，且仍按采集顺序。
        let got: Vec<f32> = std::iter::from_fn(|| q.pop())
            .map(|f| f.samples[0])
            .collect();
        assert_eq!(
            got,
            (1..=MIC_QUEUE_CAP).map(|v| v as f32).collect::<Vec<_>>()
        );
    }

    #[test]
    fn flush_into_keeps_audio_before_control_message() {
        let q = Arc::new(MicFrameQueue::new());
        let (tx, mut rx) = mpsc::unbounded_channel();
        q.push(frame(1.0));
        q.push(frame(2.0));
        q.flush_into(&tx);
        // 允许丢弃：test-only 发送端仍在作用域内，接收端未关闭；这里只验证入队顺序。
        let _ = tx.send(Msg::In(Input::Cancel));
        match rx.try_recv() {
            Ok(Msg::In(Input::MicFrame { samples, .. })) => assert_eq!(&*samples, &[1.0]),
            _ => panic!("expected first mic frame first"),
        }
        match rx.try_recv() {
            Ok(Msg::In(Input::MicFrame { samples, .. })) => assert_eq!(&*samples, &[2.0]),
            _ => panic!("expected second mic frame second"),
        }
        assert!(matches!(rx.try_recv(), Ok(Msg::In(Input::Cancel))));
    }

    /// 回归（PR #105 M1）：ticker 不得把已排队音频搬进无界控制通道。
    ///
    /// actor 停滞（不消费 `rx`）时，音频只能停在有界队列里按「丢最旧」受控；若 ticker 每次 Tick
    /// 先 `flush_into`，每 250ms 就能搬走 cap 帧进无界通道，停滞越久积压越大，8 帧上界失效。
    #[tokio::test]
    async fn ticker_never_moves_stalled_audio_into_the_unbounded_channel() {
        let q = Arc::new(MicFrameQueue::new());
        let (tx, mut rx) = mpsc::unbounded_channel();
        // 10ms 一次 Tick（缩短测试时长；关键在「每次 Tick 都会 flush」）。
        let task = ticker(tx.clone(), Duration::from_millis(10), || 0, || None);
        // actor 停滞 200ms：持续有新帧到达，跨过约 20 个 Tick。
        for i in 0..200 {
            q.push(frame(i as f32));
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        task.abort();
        drop(tx);
        let mut moved = 0;
        while let Ok(msg) = rx.try_recv() {
            if matches!(msg, Msg::In(Input::MicFrame { .. })) {
                moved += 1;
            }
        }
        assert_eq!(
            moved, 0,
            "actor 停滞时 ticker 把 {moved} 帧搬进了无界控制通道；有界队列不再是积压上限"
        );
        assert!(
            q.frames.lock().map(|q| q.len()).unwrap_or(0) <= MIC_QUEUE_CAP,
            "有界队列本身不得超过 cap"
        );
    }

    /// 构造一个「actor 永不消费」的句柄：`spawn` 把 `rx` 移进 actor 任务，测试拿不到；
    /// 这里按 `mk_actor_sink` 的既有做法直接组装句柄，保留接收端以断言投递内容。
    fn stalled_handle() -> (SpeakHandle, mpsc::UnboundedReceiver<Msg>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (_ntx, nrx) = mpsc::unbounded_channel();
        let preview = Arc::new(super::fakes::WavSink::new(ptt_platform::OutFormat {
            sample_rate: 48_000,
            channels: 2,
        }));
        let h = SpeakHandle {
            tx,
            mic: Arc::new(MicFrameQueue::new()),
            send_lock: Mutex::new(()),
            notices: nrx,
            gate: Arc::new(EchoGate::new(super::gate::GateCfg::default())),
            replayable: Arc::new(Mutex::new(Vec::new())),
            retryable: Arc::new(Mutex::new(None)),
            previewable: Arc::new(Mutex::new(None)),
            preview: preview as Arc<dyn VirtualMicSink>,
            probe: Arc::new(super::fakes::FakeSynth::new(24_000, 500)),
            press_hook: std::sync::OnceLock::new(),
            task: tokio::spawn(std::future::pending::<()>()),
        };
        (h, rx)
    }

    /// 回归（PR #105 m4）：actor 停滞时，积压不得绕过有界队列——ticker 与控制消息都不得把
    /// 超过 cap 的音频搬进无界控制通道，控制消息本身不得被丢帧逻辑连坐或换序。
    #[tokio::test(start_paused = true)]
    async fn stalled_actor_backlog_never_bypasses_the_bounded_mic_queue() {
        let (h, mut rx) = stalled_handle();
        // 真实 ticker 是高频路径：actor 不消费时，它也不得替 actor 搬音频。
        let ticker = h.spawn_ticker(Duration::from_millis(10), || 0, || None);
        h.send(Input::Cancel); // 控制 #1：此刻队列为空
        for i in 0..200u32 {
            h.send(Input::MicFrame {
                samples: vec![i as f32].into(),
                sample_rate: 16_000,
                channels: 1,
            });
            if i % 20 == 19 {
                tokio::time::advance(Duration::from_millis(10)).await;
            }
        }
        // 控制 #2 会把当时排队的 ≤cap 帧按序送进去；#3 时队列已空。
        h.send(Input::HotkeyPressed { now_ms: 1 });
        h.send(Input::HotkeyReleased { now_ms: 2 });
        ticker.abort();

        let mut frames = 0usize;
        let mut controls = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::In(Input::MicFrame { .. }) => frames += 1,
                Msg::In(Input::Cancel) => controls.push("Cancel"),
                Msg::In(Input::HotkeyPressed { .. }) => controls.push("HotkeyPressed"),
                Msg::In(Input::HotkeyReleased { .. }) => controls.push("HotkeyReleased"),
                _ => {}
            }
        }
        assert!(
            frames <= MIC_QUEUE_CAP,
            "actor 停滞时 {frames} 帧绕过了 {MIC_QUEUE_CAP} 帧的有界队列"
        );
        assert_eq!(
            h.mic_frames_dropped(),
            200 - MIC_QUEUE_CAP as u64,
            "有界队列应丢最旧、只留 cap 帧"
        );
        assert_eq!(
            controls,
            ["Cancel", "HotkeyPressed", "HotkeyReleased"],
            "控制消息不得被丢帧逻辑连坐或换序"
        );
    }

    /// 评审批次（并发顺序）：两个生产者并发发控制消息时，「flush + 发控制」必须是一步串行，
    /// 否则一方的 flush 可能把另一方的帧挤到控制消息之后——帧序被打乱。
    #[tokio::test]
    async fn concurrent_control_senders_do_not_reorder_mic_frames() {
        let (h, mut rx) = stalled_handle();
        h.mic.push(frame(0.0));
        h.mic.push(frame(1.0));
        let first = Arc::new(AtomicBool::new(true));
        let (popped_tx, popped_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let go_rx = Mutex::new(go_rx);
        // 让 A 在「已取出第 1 帧、尚未发送」处停住，交给 B 去抢第 2 帧。
        h.mic.set_flush_hook(Some(Arc::new(move || {
            if first.swap(false, Ordering::SeqCst) {
                popped_tx.send(()).expect("signal popped");
                go_rx.lock().expect("go lock").recv().expect("go signal");
            }
        })));
        let h = Arc::new(h);
        let a = {
            let h = Arc::clone(&h);
            std::thread::spawn(move || h.send(Input::Cancel))
        };
        popped_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("A 应取到第一帧");
        let (b_enter_tx, b_enter_rx) = std::sync::mpsc::channel();
        let (b_done_tx, b_done_rx) = std::sync::mpsc::channel();
        let b = {
            let h = Arc::clone(&h);
            std::thread::spawn(move || {
                // 先握手「B 即将进入 send」：主线程据此确认 B 已被调度，超时才真正代表「被锁住」。
                b_enter_tx.send(()).expect("signal B enter");
                h.send(Input::HotkeyReleased { now_ms: 1 });
                b_done_tx.send(()).expect("signal B done");
            })
        };
        b_enter_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("B 应在 5s 内进入 send 前");
        // 修复前 B 会在 A 停顿期间先送出第 2 帧；修复后 B 被 send_lock 拦在 flush 之前。
        // 允许丢弃：只给 B 一个抢跑窗口；修复后这里必然超时，超时本身是预期结果。
        let _ = b_done_rx.recv_timeout(Duration::from_secs(1));
        go_tx.send(()).expect("release A");
        a.join().expect("A");
        b.join().expect("B");

        let mut frames = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let Msg::In(Input::MicFrame { samples, .. }) = msg {
                frames.push(samples[0]);
            }
        }
        assert_eq!(frames, [0.0, 1.0], "并发控制消息不得打乱麦克风帧的采集顺序");
    }
}

#[cfg(test)]
mod tests;
/// 会中体验粘合（T-0032）：串音窗口、预告语、数字读法归一化。
pub mod ux;
#[cfg(test)]
mod ux_tests;
/// `VirtualMicSink` 真实实现：platform `VirtualMicOpener` 写入端。
pub mod vmic;
#[cfg(test)]
mod wiring_tests;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_asr::{AsrEngine, AsrError, CratePinyin, HotwordConfig, HotwordCorrector, Transcription};
use ptt_core::interpreter::{Interpreter, LinkPhase, Scheme, SpeakSource};
use ptt_core::state::{BusyReason, RiskReason, SlotStage, Trigger};
use ptt_core::{
    step, Action, AppError, Chain, ChainState, Config, ErrorCode, Event, Lang, Phase, StepCfg,
    UiEvent, UtteranceId, VoiceKind,
};
use ptt_platform::hotkey_logic::{PttConfig, PttSignal, PttTracker};
use ptt_translate::prompt::{build_request, Hotword, PromptOptions};
use ptt_translate::{Clock, TranslateError, Translator};
use ptt_tts::engine::EngineId;
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

use gate::{EchoGate, GatePath};
use ports::{SpeakError, SpeechSynth, SynthReq, VirtualMicSink};

/// TTS/写入错误 → AppError：detail 只放固定标签，不携带 SpeakError 文本（可能含译文）。
fn tts_error(e: &SpeakError) -> AppError {
    AppError::with_detail(e.error_code(), "tts")
}

/// 兜底：长按上限（`PttTracker::max_hold_ms`）只负责「松开事件丢失」时合成松开，
/// 与录音时长无关（LA-2：录音无时长上限）。
/// ASR 输入采样率（audio-pipeline §1）。
const ASR_RATE: u32 = 16_000;
/// 峰值低于此值视为静音：不送 ASR，直接 AsrEmpty（含被回声门控置零的录音）。
const SILENCE_PEAK: f32 = 1e-4;
/// 翻译失败最多重试次数（与 core 的 RETRY_BACKOFF_MS 两档对应）。
const TR_MAX_RETRIES: u32 = 2;
/// 播放分块时长（毫秒）：打断/淡出的粒度。
const PLAY_BLOCK_MS: u64 = 100;
/// 按键前保留的最近音频（毫秒，N-050）：直通让麦克风常开时，`Capture` 通知前到达的帧先在内存里留这么久，
/// 按下发言键时并进本次录音，避免首字被吞。只保留最近一段、不落盘（见 spec/audio-pipeline §14.9）。
const PRE_ROLL_MS: u64 = 300;
/// 前导环容量（16kHz 样本数）。
const PRE_ROLL_SAMPLES: usize = (ASR_RATE as usize * PRE_ROLL_MS as usize) / 1000;
/// 前导环超过这么久没有新帧就丢弃：麦克风关过一段时间后再按发言键，不把上次开麦的旧音频并进本次录音。
const PRE_ROLL_MAX_AGE_MS: u64 = 500;
/// live 单句合成的兜底 deadline（审计 A-05）。
/// 依据引擎契约的「合成请求分级超时」：单句合成总超时
/// `total_for(chars) = min(max(20s, 90s), 20s + chars × 100ms)`，封顶 90 s。
/// speak 层取同一上限：不早于引擎自身超时（不误杀合法长句），又能让阻塞式引擎永久挂起时
/// 在有限时间内终局（超时 → `synth_failed` → `PlaybackEnd`），避免 T-01 句序屏障把后续句一起永久堵死。
const LIVE_TTS_DEADLINE: Duration = Duration::from_secs(90);

/// 包装文本，Debug 只显示字符数。
#[derive(Clone, PartialEq, Eq)]
pub struct SecretText(pub String);

impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<{} chars>", self.0.chars().count())
    }
}

/// 本句指定的音色（确认窗下拉）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UttVoice {
    Fixed,
    System,
}

/// 本句音色/语速覆盖（V2-5，只影响这一句，不写配置）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UttOverride {
    pub voice: Option<UttVoice>,
    /// 0.7–1.5，替换 `voice.speed`。
    pub rate: Option<f32>,
}

/// 本句音色/语速覆盖的取值不合法（IPC 入口据此返回 `rejected:confirm_*_invalid`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadOverride;

impl UttOverride {
    /// 解析 IPC 的 `voice` 串：缺省/空 = 按设置；`fixed`/`system`；其余 `Err(BadOverride)`。
    pub fn parse_voice(s: Option<&str>) -> Result<Option<UttVoice>, BadOverride> {
        match s.map(str::trim) {
            None | Some("") => Ok(None),
            Some("fixed") => Ok(Some(UttVoice::Fixed)),
            Some("system") => Ok(Some(UttVoice::System)),
            _ => Err(BadOverride),
        }
    }

    /// 校验语速：缺省 = 按设置；有限数且在 0.7–1.5 内才接受。
    pub fn parse_rate(r: Option<f64>) -> Result<Option<f32>, BadOverride> {
        match r {
            None => Ok(None),
            Some(v) if v.is_finite() && (0.7..=1.5).contains(&v) => Ok(Some(v as f32)),
            Some(_) => Err(BadOverride),
        }
    }

    fn is_empty(&self) -> bool {
        self.voice.is_none() && self.rate.is_none()
    }
}

/// 发往 UI/上层的通知。
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Phase(Phase),
    Ui(UiEvent),
    Banner(ErrorCode),
    ConfirmRequest {
        utt_id: UtteranceId,
        src: SecretText,
        dst: SecretText,
        /// 逐句翻译引擎：`Some("system_mt")` = 系统翻译；LLM 译文为 `None`。
        engine: Option<String>,
        forced: Option<RiskReason>,
        /// 数字校验差异值（原文有译文无 + 译文有原文无，规范化数值串），确认面板据此高亮（T-0032）。
        highlights: Vec<SecretText>,
        /// 预计朗读秒数 / 将用的音色来源标签 / 有效语速（V2 G17；输出不含声音时都为 `None`；标签不含任何文本）。
        est_seconds: Option<f64>,
        voice: Option<String>,
        rate: Option<f64>,
    },
    /// 识别完成、热词校正后的原文（性能包 A：原文先上屏，`subtitle_draft{chain:"speak",raw}`）。
    SpeakSrc {
        utt_id: UtteranceId,
        src: SecretText,
    },
    /// 译文流式增量（`reset=true`：之前的增量作废，清空译文行）。只用于显示，整句仍以 `TrOk` 为准。
    SpeakDelta {
        utt_id: UtteranceId,
        text: SecretText,
        reset: bool,
    },
    /// 这一句发言字幕行收尾：`dst=Some` → `subtitle_final`；`None`（取消/失败）→ 撤掉草稿行。
    SpeakFinal {
        utt_id: UtteranceId,
        src: SecretText,
        dst: Option<SecretText>,
        /// 该句实际翻译引擎（`system_mt` 时字幕标「系统翻译」）。
        engine: Option<String>,
    },
    /// 确认窗回译核对的结果（`Input::Backtranslate`）：`text=None` = 失败/被顶替，前端静默回退为无回译。
    Backtranslation {
        utt_id: UtteranceId,
        text: Option<SecretText>,
    },
    /// 确认期快捷键（Enter/Esc 等）应注册/注销。
    ConfirmKeys(bool),
    Persist(UtteranceId),
    /// 与 `Persist` 同时（先于它）发出：这一句的原文/译文（`SecretText`，不进日志），供组合根落库。
    /// 译文缺失（翻译未完成就被取消/失败）为 `None`；live 模式按句各自保存（`Actor::live_sent`），同样按句发本通知。
    PersistText {
        utt_id: UtteranceId,
        src: SecretText,
        dst: Option<SecretText>,
        /// 云端发言定稿的真实来源快照（M8）；本地路径为 `None`。
        source: Option<SpeakSource>,
        /// 全停/会话结束（`cancel_all` 的排队句落库）：组合根须按「刚结束的会话」落库，而非当前 marker（已清零）。
        drain: bool,
    },
    /// 一句的终态（G19）：取消 → `cancelled`；撤回窗口内撤回 → `undone`。组合根转 `pipeline_stage{outcome}` 并在库里标记。
    Outcome {
        utt_id: UtteranceId,
        outcome: &'static str,
    },
    /// 虚拟麦写入失败：这一句没有完整送出（N-1330/fix-02）。组合根在库内句上标 `send_failed=true`。
    /// 落在 `Msg::PlayDone` 的 `Err`（`PcmSink::write` 打不开/中途设备丢失）；状态机同一条
    /// `Outputting` 例外语义把整句按失败处理（剩余音频不再送），不做半句标记。
    SendFailed {
        utt_id: UtteranceId,
    },
    /// 一次完整播放成功（含失败后的重发）：组合根清除 `send_failed`，让标记与“这一句现在是否送达”一致。
    SendOk {
        utt_id: UtteranceId,
    },
    /// 麦克风采集应开/关（`Action::StartCapture/StopCapture`）：按住说话期间才开麦，松开/全停/会话结束必关。
    /// 组合根据此开关平台麦克风采集并把帧喂回 `Input::MicFrame`。
    Capture(bool),
    /// 本次采集的**第一个**麦克风采样块已到达发言 actor（N-038/S1）：此前是“准备中”（麦克风冷启动），此后才是真在录。
    /// 每次 `StartCapture` 后只发一次；组合根转成 IPC `mic_ready{ready:true}`（`Capture(true)` 同时发 `ready:false`）。
    MicReady,
    ListenTtsPaused(bool),
    /// 试听让路（N-1127 / Q98）：与 `ListenTtsPaused` 的通用 yield 分开——旁听侧要停掉当前朗读、
    /// 把被打断的句与试听期间到句暂存，试听结束后续播（不标 `tts_skipped`）。
    PreviewTtsPaused(bool),
    /// 字幕行内「听」真正起播（`subtitle_listen`）：旁听侧据此把该句从「未念」缓冲清掉。
    LocalListenStarted {
        utt_id: UtteranceId,
    },
    /// 字幕行内「听」合成/播放失败：发一条句级失败事件（字幕窗就地提示），不弹全局横幅。
    LocalListenFailed {
        utt_id: UtteranceId,
    },
    /// 一直说路写入虚拟麦失败时的失败句快照（N-1128）：随 `speak_mic_state{failed}` 下发，
    /// 让红色感叹号用 `speak_retry{utt_id,src,dst}` 重发（与单次 `failed` 同一入口）。
    MicFailedSentence {
        utt_id: UtteranceId,
        src: SecretText,
        dst: Option<SecretText>,
    },
    /// 已降级为固定音色。
    TtsDegraded,
    /// 撤回窗口开始（与合成并行）：状态条显示“将发送 ▮▮▮ [撤回 Esc]”，`ms` 为窗口时长（T-0032）。
    UndoWindow {
        ms: u32,
    },
    /// 克隆声预告语：非模态询问“要不要先播一句说明”（不自动播放，T-0032）。
    DisclosureAsk,
    /// 语种非模态提示（只含语言代码，不含文本）：模式 B 逐句判定为 `Uncertain`（`swap=false`），
    /// 或判定为 `Target`（这句已是对方语言，设置可能设反；`swap=true`，前端给 [互换] 入口，N-200）。
    LangHint {
        expected: String,
        detected: String,
        swap: bool,
    },
    /// 发言链路代际号 +1（`Action::BumpGen(Speak)`）：组合根据此推进 IPC 事件的 speak `gen`（W7：发言 actor 是发言链路的
    /// 唯一状态机，`AppState` 只做镜像，代际号也由 actor 的动作驱动）。
    GenBumped,
    /// 运行关着按说话热键：就地提示「运行已关闭 · 打开面板 › 运行」（WC-16 / UX-13），不采集、不送出。
    RunOffPrompt,
    /// 关闭态按发言热键的一次性三选一面板（票 11）：`show=false` 收起。
    SpeakOffPrompt {
        show: bool,
    },
    /// 重开运行不自动恢复一直说（WD-13，票 15）：给一句提示，要连续说需用户重新开一直说。
    LiveNotResumed,
    /// 关运行丢弃在途句：按 WB-1 告知「这一句没送出去」（LC-1）。
    RunDiscarded,
    /// 关运行遇到正在送出的句子：已写进虚拟麦的部分保留，提示「这一句只送出了一部分」。
    RunPartialDiscarded,
}

/// 关闭态按发言热键弹出的一次性三选一（票 11）。`always` 的配置写入由 IPC 侧完成。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffPromptChoice {
    /// 翻译这一句（仅此一次）：不写配置，立刻开始一句锁定录音。
    Once,
    /// 以后都翻译：`speak.mode` 已由 IPC 写成 `hold`，同时开始这一句。
    Always,
    /// 保持关闭：本次会话不再弹这个面板（下次开会/重启恢复）。
    Keep,
}

/// 外部输入。
#[derive(Debug, Clone)]
pub enum Input {
    HotkeyPressed {
        now_ms: u64,
    },
    HotkeyReleased {
        now_ms: u64,
    },
    /// 定时调用，驱动 PttTracker 的最长按住兜底。`held` = 平台报告的发言键是否物理按住
    /// （`HotkeyService::pressed()`；`None` = 后端不支持查询）。
    Tick {
        now_ms: u64,
        held: Option<bool>,
    },
    /// 松键后的尾音宽限到期（内部消息）：`token` 防止旧任务延迟结束新一次按住。
    ReleaseDue {
        token: u64,
    },
    MicFrame {
        /// 平台采集帧本身就是 `Arc<[f32]>`（`ptt_platform::AudioFrame`）：这里只克隆引用，
        /// 少一次整段复制；actor 每帧仍会在 `audio::downmix_mono` 复制一次。
        samples: Arc<[f32]>,
        sample_rate: u32,
        channels: u16,
    },
    /// `text_dst=None` 表示采用翻译结果；Some 为用户编辑后的译文。`utt_id` 必须匹配当前确认句。
    Confirm {
        utt_id: Option<UtteranceId>,
        text_dst: Option<String>,
    },
    /// 云端发言腿定稿（15b/票 79）：由运行时桥从云腿 `subtitle_final{speak}` 转入。
    /// 确认开启时进入 `AwaitConfirm` 并暂存译音；未开启时仅为记账（译音已直通）。
    CloudFinal {
        utt_id: u64,
        src: String,
        dst: Option<String>,
        source: SpeakSource,
    },
    Discard {
        utt_id: Option<UtteranceId>,
    },
    /// 关闭态（`speak.mode=off`）按发言热键（票 11）：弹一次性三选一面板，不采集、不请求翻译。
    /// 「仅此一次」录音进行中再按一次 = 结束这句。
    OffPromptOpen,
    /// 关闭态一次性三选一面板的选择（票 11）。
    OffPromptChoose(OffPromptChoice),
    /// 确认窗“重录”：丢弃本句并回到待说话（见 spec/state-machine 的 `ConfirmRerecord`）。
    Rerecord {
        utt_id: Option<UtteranceId>,
    },
    /// 试听（`speak_preview{utt_id}`，N-1121）：独立合成、只写 `SpeakDeps::preview`（本机耳机），
    /// 不碰状态机相位、不占正式发送队列；失败只报错、绝不自动重发。
    Preview(PreviewCtx),
    /// 设备试音开始（`voice_test_tone`）：先作废在途试听、暂停旁听朗读，再在回执通道上确认；不是错误，不报横幅。
    ToneStart(tokio::sync::mpsc::UnboundedSender<()>),
    /// 设备试音结束：恢复旁听朗读（与 `ToneStart` 配对）。
    ToneEnd,
    /// 整句重发（`speak_retry{utt_id}`，N-1121）：失败句上下文由 actor 保留，这里带着它重走发送阶段。
    RetryFailed(RetryCtx),
    /// 本句音色/语速覆盖（确认窗下拉，`confirm_send` 在 `Confirm` 之前发）：在该句 `StartTts` 时一次性消费，
    /// `Confirm` 处理完/丢弃/重录/重译/取消即清除；不写配置。
    SetUttOverride(UttOverride),
    /// 回译核对（确认窗，`speak.backtranslate` 打开时）：把 `text` 经同一翻译通道译回我方语言，异步返回
    /// `Notice::Backtranslation`；新请求作废在途旧请求。
    Backtranslate {
        utt_id: u64,
        text: SecretText,
    },
    Retranslate {
        utt_id: Option<UtteranceId>,
        text_src: String,
    },
    Cancel,
    StopPlayback,
    PanicStop,
    PeerSpeech {
        dur_ms: u32,
    },
    Replay,
    /// 重播某一句已说出口的译音（`tts_replay{utt_id}`，T-0031）：走与 `Replay` 相同的路径（重发给会议，
    /// 沿用 spec 与 open-questions T-0043 的结论）；缓存里没有该句（已被淘汰/不是发言句）时忽略。
    ReplayUtt {
        utt_id: u64,
    },
    /// 连续（live）模式的开关键：`speak.trigger=live` 时按一次开始、再按一次结束（`LiveStart/LiveStop`）。
    LiveToggle,
    /// 用户显式重开「一直说」（票 06，2026-12-03）：三态控件点已是选中态的「一直说」也发它。
    /// 与 `LiveToggle` 不同：只负责“开始”（不切换成关闭），保留 `mic_failed/mic_fallback` 的显式恢复语义。
    LiveResume,
    /// 确认期热键 ⌃⌥R：用当前待确认的原文重新翻译（原文只在 actor 内存里，热键层拿不到）。
    RetranslatePending,
    /// 对方（旁听）刚识别出的文本，只进内存里 5s 窗口，用于外放串音比对（T-0032）。
    PeerText {
        text: SecretText,
    },
    /// 用户回答克隆声预告语询问（T-0032）：`play=true` 则下一句合成前置说明。
    DisclosureAnswer {
        play: bool,
    },
    /// 常用语未命中预翻译缓存（T-0043）：从翻译阶段起走本链路。
    PhraseLive {
        text: SecretText,
    },
    /// 常用语命中预翻译缓存直发（T-0043）：跳过翻译与确认；`risk` 为预翻译时的数字校验结果。
    Phrase {
        text_src: SecretText,
        text_dst: SecretText,
        risk: Option<RiskReason>,
    },
    /// 发言静音（T-0048，运行态，不是配置）：静音时 Idle 的按键/打字/短语/重播被忽略并提示 `hotkey_busy{muted}`，
    /// 在途一句走完。状态机里的标志是唯一真源，`AppState` 只经 `Notice::Ui(SpeakMuteChanged)` 镜像（FT-72）。
    SpeakMute {
        muted: bool,
    },
    /// 发言静音取反：以状态机里的权威值为准（`AppState` 镜像有滞后，连点两次会读到同一个旧值）。
    SpeakMuteToggle,
    /// 会话开始（模式 B 据此自动开始连续监听，U7b）。
    SessionStart,
    /// 会话结束：取消在途任务并清空录音/译音缓存（隐私）。
    SessionEnd,
    /// 解除一键全停造成的输出锁定（`Event::OutputUnlock`）。PTT 再按由状态机自行解除；本输入给“无 PTT 可解锁”等外部场景。
    OutputUnlock,
    /// 配置变更：更新状态机参数、语言、前导静音、预告语/数字归一化与重播缓存容量（`PttTracker` 与进行中的句不动）。
    Configure(Box<SpeakCfg>),
    /// 接上事件出口：actor 需要它处理「热键自动开运行」（`hotkeys.auto_open_run=true` 时写 `run.enabled` 并广播）。
    AttachEvents(EventsHandle),
    /// 运行总闸翻转（票 10）：关 → 立即停采集、丢弃在途句并提示；开 → 不自动恢复连续/一直说（WD-13）。
    RunChanged {
        enabled: bool,
    },
    /// 外部事件直接喂发言状态机（网络/睡眠唤醒/热管理/后端切换/预算上限等，由组合根转发；
    /// 发言状态机是唯一决策者，见 `composition::session` 的“状态机权威”说明）。
    External(Box<Event>),
    Shutdown,
}

/// `SpeakEvents` 的调试安全包装：`Input` 派生 `Debug`，而 trait 对象不实现 `Debug`。
#[derive(Clone)]
pub struct EventsHandle(pub Arc<dyn events::SpeakEvents>);

impl std::fmt::Debug for EventsHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventsHandle")
    }
}

/// 在播这一句的样本缓冲（流水线时随块到达增长）：播放任务写、取消/重播读。
type PlayBuf = Arc<std::sync::Mutex<Vec<f32>>>;

/// 在播句的上下文：取消/撤回时据此补 20ms 淡出尾（N-029，同旁听侧 X-16）。
struct PlayCtx {
    buf: PlayBuf,
    started: tokio::time::Instant,
    /// 真实播放头（毫秒，相对 `started`）：最近一次写入后由播放任务更新 = 已写毫秒 − 在途领先量（`pacer.ahead_ms`，T-07）。
    played_ms: Arc<std::sync::atomic::AtomicU64>,
    /// `played_ms` 的采样时刻（毫秒，相对 `started`）；取消时按墙钟再推进一步。
    played_at_ms: Arc<std::sync::atomic::AtomicU64>,
    /// 已写入出口的总毫秒（播放头的上界；欠载时播放头不会超过它）。
    written_ms: Arc<std::sync::atomic::AtomicU64>,
    /// 流水线句：结束时把已渲染的全部块记为“上一句”（重播用）。
    pipeline_utt: Option<UtteranceId>,
    /// 是否已经往出口写过第一块：句首预缓冲期间被取消 = 什么都没播出，不补淡出尾（否则会凭空吐出一小段句首音）。
    wrote: Arc<AtomicBool>,
}

/// 流水线句的后续块来源（首块之后）。
struct TailFeed {
    renderer: audio::ProgressiveRenderer,
    rx: mpsc::UnboundedReceiver<ptt_platform::TtsChunk>,
    /// 本句语言槽预判的引擎（只用于开播门槛与预缓冲日志，不含文本）。
    engine: Option<EngineId>,
    /// 首块就绪后是否仍需等第二块：由 `jitter::needs_second_chunk` 按引擎 RTF 与首块时长算出（N-1148 的
    /// 固定「等两块」只对 Kokoro/系统朗读保留）。
    second_chunk: bool,
}

/// 翻译流的增量接收端：转成 `Msg::TrDelta` 发回 actor（只入队，不阻塞）；只记阶段名与毫秒，不记文本。
struct ActorSink {
    tx: mpsc::UnboundedSender<Msg>,
    tag: Tag,
    t0: tokio::time::Instant,
    utt: u64,
    /// `subtitle.trans_stream`：关闭时不向 UI 转发增量（计时日志照打）。
    show: bool,
    first: std::sync::atomic::AtomicBool,
    /// 第一个增量前先发一次清空（同一句重试/重译）。
    reset_first: bool,
    reset_sent: std::sync::atomic::AtomicBool,
}

impl ptt_translate::StreamSink for ActorSink {
    fn delta(&self, text: &str) {
        if !self.first.swap(true, Ordering::SeqCst) {
            let ms = u32::try_from(self.t0.elapsed().as_millis()).unwrap_or(u32::MAX);
            tracing::info!(target: "ptt::speak", stage = "latency_speak_translate_first_delta", utt = self.utt, ms, "latency");
        }
        if self.show {
            if self.reset_first && !self.reset_sent.swap(true, Ordering::SeqCst) {
                let _ = self.tx.send(Msg::TrDelta {
                    tag: self.tag,
                    text: String::new(),
                    reset: true,
                });
            }
            let _ = self.tx.send(Msg::TrDelta {
                tag: self.tag,
                text: text.to_string(),
                reset: false,
            });
        }
    }
    fn reset(&self) {
        let ms = u32::try_from(self.t0.elapsed().as_millis()).unwrap_or(u32::MAX);
        tracing::info!(target: "ptt::speak", stage = "latency_speak_translate_retry", utt = self.utt, ms, "latency");
        self.first.store(false, Ordering::SeqCst);
        if self.show {
            let _ = self.tx.send(Msg::TrDelta {
                tag: self.tag,
                text: String::new(),
                reset: true,
            });
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Tag {
    gen: u64,
    utt: UtteranceId,
}

enum Msg {
    In(Input),
    AsrDone {
        tag: Tag,
        res: Result<Transcription, AppError>,
    },
    TrDone {
        tag: Tag,
        src: String,
        res: Result<ptt_translate::TranslateResponse, TranslateError>,
    },
    /// 句级流水线：首块已合成（后续块经 `rest` 继续到达）。`engine` 是语言槽预判的引擎（开播门槛用）。
    TtsFirst {
        tag: Tag,
        first: ptt_platform::TtsChunk,
        rest: mpsc::UnboundedReceiver<ptt_platform::TtsChunk>,
        engine: Option<EngineId>,
    },
    /// 译文流式增量（`reset=true` 清空）。
    TrDelta {
        tag: Tag,
        text: String,
        reset: bool,
    },
    TtsDone {
        tag: Tag,
        res: Result<Vec<ptt_platform::TtsChunk>, SpeakError>,
    },
    /// live/后台句的 90 s 兜底 deadline 到点（引擎挂起）：不是引擎失败，按未朗读处理，不进 `mic-failed`。
    LiveTtsTimeout {
        tag: Tag,
    },
    PlayDone {
        tag: Tag,
        seq: u64,
        res: Result<(), SpeakError>,
    },
    Undo(Tag),
    Retry(Tag),
    /// 增量识别：按住期间切出的某一段（或松键后的尾段）识别完成。`epoch` 与 `Actor::inc` 的代际不符 = 过期，丢弃。
    IncDone {
        tag: Tag,
        epoch: u64,
        seq: usize,
        res: Result<Transcription, AppError>,
    },
    /// 逐句判方向（`lang.per_sentence`）：这一句已是目标语言，跳过翻译、原文直接作译文（单句链路）。
    SameLangSingle {
        tag: Tag,
        src: String,
    },
    /// 模式 B：这一句已是目标语言，跳过翻译，原文直接作译文（U7b）。
    SameLang {
        tag: Tag,
        src: String,
    },
    /// 模式 B 确认窗口到时（该句自动放行）。
    HoldExpire(Tag),
    /// 回译核对完成（`seq` 与 `Actor::backtr_seq` 不符 = 已被新请求顶替，丢弃）。
    BackTrDone {
        utt_id: u64,
        seq: u64,
        res: Option<String>,
    },
    /// 试听开始出声（`seq` 与 `Actor::preview_seq` 不符 = 已被新试听/取消顶替，丢弃）。
    PreviewStarted {
        utt_id: u64,
        seq: u64,
    },
    /// 试听结束（`started=false`：合成失败或被取消，没出过声）；`code` 非空时出一次横幅。
    PreviewDone {
        utt_id: u64,
        seq: u64,
        started: bool,
        code: Option<ptt_core::ErrorCode>,
    },
}

/// 注入的外部依赖。
/// 云端发言译音的放行闸（15b/票 79）：由方案层实现，actor 在确认/放弃时调用。
/// 只做「暂存译音放行 / 丢弃」，不涉及采集与字幕。
pub trait CloudVoiceGate: Send + Sync {
    /// 用户确认发送：把本句已暂存的译音写入虚拟麦，之后到达的帧继续直通。
    fn release(&self);
    /// 按句确认发送（M10-C）：只放行指定 `utt_id` 的暂存译音。
    fn release_utt(&self, utt_id: u64);
    /// 用户放弃/静音/全停/新句顶替：丢弃本句已暂存译音，本句不再出声。
    fn discard(&self);
    /// 按句丢弃（M10-C）：只丢弃指定 `utt_id` 的译音，不得误清其它句的暂存音频。
    fn discard_utt(&self, utt_id: u64);
    /// 本句是否还有译音待写/在写（actor 停采集时据此决定「发言忙」是否已解除）。
    fn active(&self) -> bool;
    /// 采集开始/结束：与译音一起构成「发言忙」，直通据此暂停原声（P1-2）。
    fn set_capture(&self, on: bool);
}

/// 云端发言腿的一句定稿（确认面板用；含文本，不派生 `Debug`）。
struct CloudPending {
    utt_id: UtteranceId,
    src: String,
    dst: String,
    source: SpeakSource,
}

pub struct SpeakDeps {
    pub asr: Arc<Mutex<dyn AsrEngine + Send>>,
    pub translator: Arc<dyn Translator>,
    pub tts: Arc<dyn SpeechSynth>,
    pub sink: Arc<dyn VirtualMicSink>,
    /// 试听出口（N-1121）：本机耳机/系统输出，**绝不是虚拟麦**。与正式发送的 `sink` 分开，
    /// 保证试听不影响会议输出、不占正式发送队列。
    pub preview: Arc<dyn VirtualMicSink>,
    pub clock: Arc<dyn Clock>,
    pub gate: Arc<EchoGate>,
    /// live 模式的 VAD 切句器；`None` 时 `Input::LiveToggle` 被忽略（没有 VAD 无法切句）。
    pub cutter: Option<Box<dyn live::SentenceCutter>>,
    /// 发言方向云端腿（15b）。`Some` 且 `cfg.cloud_speak` 且该腿当前方案为 cloud 时：
    /// 麦克风 16k 直接 `feed_audio` 给云腿，**不经过本地 ASR/翻译/TTS**（避免双份出声与「没听清」误报）。
    /// 云腿生命周期由组合根 `CloudLifecycle` 负责，actor 只负责采集开关与上行音频。
    pub cloud: Option<Arc<dyn Interpreter>>,
    /// 云端发言译音闸（15b/票 79）：`cloud` 为 Some 且 `speak.confirm` 生效时，同一个对象也装配在云腿播放线程上。
    pub cloud_gate: Option<Arc<dyn CloudVoiceGate>>,
}

/// 可试听的一句（`speak_preview{utt_id}` 的校验快照，IPC 侧同步读取）。
/// 内含译文，不派生 `Debug`、不进日志。
#[derive(Clone, Debug)]
pub struct PreviewCtx {
    pub utt_id: u64,
    pub text: SecretText,
    pub voice: VoiceKind,
    pub speed: Option<f32>,
    /// 声音列表试听（`voice_preview`）的目标语种；`None` = 当前发言目标语种（`speak_preview`）。
    pub lang: Option<Lang>,
    /// 声音列表试听的显式来源/音色；`None` = 按当前槽配置合成（`speak_preview`）。
    pub source: Option<preview::PreviewSource>,
    /// 字幕行内「听」（`subtitle_listen`）所属链路：`Some` = 本次只自听、不重发。
    /// `lang` 为 `None` 时据此取目标语言（listen → `lang.mine`，speak → `lang.peer`）。
    pub chain: Option<Chain>,
}

/// 可整句重发的一句（`speak_retry{utt_id}` 的校验快照，IPC 侧同步读取）。
/// `dst=None` 表示译文缺失（翻译失败），重发时先按 `src` 重新翻译。
#[derive(Clone, Debug)]
pub struct RetryCtx {
    pub utt_id: u64,
    pub src: SecretText,
    pub dst: Option<SecretText>,
}

/// 松键后尾音宽限（Cicada `SpeakEngine.swift:504-513`：松键后 0.25s 再收尾，陆续到达的尾音仍进本段）。
pub const SPEAK_TAIL_GRACE_MS: u32 = 250;

#[derive(Clone, Debug)]
pub struct SpeakCfg {
    pub step: StepCfg,
    pub src_lang: Lang,
    pub dst_lang: Lang,
    /// 播放前置静音（毫秒，对方侧自动增益/VAD 起跳余量，audio-pipeline §7）。
    pub lead_in_ms: u32,
    /// 每句响度归一（`audio.target_dbfs` / `audio.peak_limit_dbfs`，spec §7.3）。
    pub loudness: audio::Loudness,
    /// live 切句的 VAD 参数（`listen.vad.*`，与旁听同源；热更新经 `SentenceCutter::reconfigure`）。
    pub vad: ptt_audio::VadConfig,
    pub ptt: PttConfig,
    /// 会中体验参数（预告语/数字归一化/今日日期，T-0032）。
    pub ux: ux::UxCfg,
    /// 重播缓存句数（`audio.replay_cache_n`，默认 5）。
    pub replay_n: usize,
    /// 我方热词（`hotwords.mine`，N-026）：`(词, 期望译法)`；`hotwords.enabled` 关则为空。
    pub hotwords: Vec<(String, String)>,
    /// `hotwords.pinyin`：识别后校正是否启用拼音近音匹配。
    pub hotwords_pinyin: bool,
    /// 发言工作模式（有效模式，U7b）：`Auto` 时会话中自动连续监听（audio-pipeline §15）。
    pub mode: ptt_core::SpeakMode,
    /// 模式 B 的发出前确认窗口秒数（0=无窗口）。
    pub auto_confirm_s: f64,
    /// `voice.speed`（0.7–1.5）：确认窗显示的有效语速与时长估算的基准（V2 G17）。
    pub voice_speed: f32,
    /// 会议背景（`llm.tasks.translate.use_background` 开且 `background.fixed` 非空时的固定段，已按 ADR-0007 净化截断；
    /// 注入发言翻译提示词，N-381）。
    pub background: Option<String>,
    /// `subtitle.trans_stream`：译文增量显示（原文先上屏恒开，不受此键控制）。
    pub trans_stream: bool,
    /// `speak.chunked_send`：句级合成流水线（首块即播，audio-pipeline §7.9）。
    pub chunked_send: bool,
    /// `lang.per_sentence`：逐句判方向（G38）。关 = 沿用旧“按方向”行为（`classify_sentence` 仅作设反告警）。
    pub per_sentence: bool,
    /// `lang.uncertain`：判不准语种时的处理。
    pub lang_uncertain: lang_dir::Uncertain,
    /// `audio.jitter_buffer_ms`：流水线句开播前的预缓冲毫秒（默认 120）。
    pub jitter_ms: u32,
    /// 增量识别（`speak.incremental_asr`，已按档位解析成布尔）：按住期间停顿处切段后台识别，松键只补尾段。
    pub incremental: bool,
    /// 运行总闸（`run.enabled`，票 10）：关着时 speak 链路不启动采集/识别/翻译/合成/发送。
    pub run_enabled: bool,
    /// 运行关着时按说话热键是否自动开运行（`hotkeys.auto_open_run`，默认 `false`；WC-16 / U-36）。
    pub auto_open_run: bool,
    /// 松键后尾音宽限（毫秒）：保持采集这么久再收尾合成，避免切掉最后一个音节。
    /// 生产由 [`SPEAK_TAIL_GRACE_MS`]（250，移植 Cicada `SpeakEngine.swift:504-513`）；测试夹具 [`SpeakCfg::new`] 取 0。
    pub tail_grace_ms: u32,
    /// 发言方向方案是否为云端（`link.speak.scheme=cloud`，15b）。是否真的走云还要看 `SpeakDeps::cloud`
    /// 与该腿当前 `link_state`（降级回本地后自动为 false）。
    pub cloud_speak: bool,
}

/// 读一侧热词（`hotwords.<side>`）：`hotwords.enabled` 关闭、条目 `on=false` 或词为空都略过。
pub fn parse_hotwords(c: &Config, side: &str) -> Vec<(String, String)> {
    if !c.get_bool("hotwords.enabled").unwrap_or(true) {
        return Vec::new();
    }
    let Some(arr) = c
        .get(&format!("hotwords.{side}"))
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };
    arr.iter()
        .filter(|h| {
            h.get("on")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true)
        })
        .filter_map(|h| {
            let term = h.get("term")?.as_str()?.trim().to_string();
            let target = h
                .get("target")
                .and_then(|t| t.as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
            (!term.is_empty()).then_some((term, target))
        })
        .collect()
}

impl SpeakCfg {
    /// 用默认配置与指定语言（测试/占位用）。发言模式固定为按键翻译（`hold`）：全新安装默认是 `off`（V2 G01），
    /// 但本构造器服务的是“按键翻译链路”的测试夹具，不随安装默认变化。
    pub fn new(src: &str, dst: &str) -> Self {
        let mut c = Self::from_config(&Config::default());
        c.mode = ptt_core::SpeakMode::Hold;
        c.step.trigger = Trigger::Hold;
        c.src_lang = Lang::new(src);
        c.dst_lang = Lang::new(dst);
        // 测试夹具默认不等尾音宽限；要测宽限的用例显式改成 `SPEAK_TAIL_GRACE_MS`。
        c.tail_grace_ms = 0;
        c
    }

    /// 从已校验的配置读取：状态机参数（`Config::step_cfg`）、`audio.lead_in_ms`、
    /// 语言（`lang.mine` 为说话语言、`lang.peer` 为译文语言），
    /// 以及 PttTracker 兜底（`max_hold_ms` 只做「松开事件丢失」的兜底，与录音时长无关；LA-2）。
    pub fn from_config(cfg: &Config) -> Self {
        let step = cfg.step_cfg();
        let lead_in_ms = cfg
            .get_i64("audio.lead_in_ms")
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(200);
        let lang = |p: &str, d: &str| Lang::new(cfg.get_str(p).unwrap_or(d));
        let ptt = PttConfig::default();
        Self {
            step,
            src_lang: lang("lang.mine", "zh"),
            dst_lang: lang("lang.peer", "en"),
            lead_in_ms,
            loudness: audio::Loudness {
                target_dbfs: cfg
                    .get_f64("audio.target_dbfs")
                    .map_or(-20.0, |v| (v as f32).clamp(-30.0, -12.0)),
                peak_limit_dbfs: cfg
                    .get_f64("audio.peak_limit_dbfs")
                    .map_or(-1.0, |v| (v as f32).clamp(-12.0, 0.0)),
            },
            vad: vad_config_of(cfg),
            ptt,
            ux: ux::UxCfg::from_config(cfg),
            replay_n: cfg
                .get_i64("audio.replay_cache_n")
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(5)
                .max(1),
            hotwords: parse_hotwords(cfg, "mine"),
            hotwords_pinyin: cfg.get_bool("hotwords.pinyin").unwrap_or(true),
            background: ptt_translate::prompt::background_of(cfg),
            mode: cfg.speak_mode(),
            auto_confirm_s: ptt_core::speak_mode::auto_confirm_s(cfg),
            voice_speed: cfg
                .get_f64("voice.speed")
                .filter(|v| v.is_finite())
                .map_or(1.0, |v| v.clamp(0.7, 1.5)) as f32,
            // 默认开；真实读取在 `composition::speak_wiring::speak_cfg_of`（本文件 tests 之后的代码不计入读者扫描）。
            trans_stream: true,
            chunked_send: true,
            // 真实读取在 `composition::speak_wiring::speak_cfg_of`。
            per_sentence: false,
            lang_uncertain: lang_dir::Uncertain::Ask,
            jitter_ms: 120,
            incremental: false,
            run_enabled: cfg.get_bool("run.enabled").unwrap_or(true),
            auto_open_run: cfg.get_bool("hotkeys.auto_open_run").unwrap_or(false),
            tail_grace_ms: SPEAK_TAIL_GRACE_MS,
            cloud_speak: cfg.get_str("link.speak.scheme").unwrap_or("local") == "cloud",
        }
    }
}

/// 由配置里的我方热词构建识别后校正器与翻译提示词热词。
fn build_hotwords(c: &SpeakCfg) -> (Option<Arc<HotwordCorrector<CratePinyin>>>, Vec<Hotword>) {
    let terms: Vec<String> = c.hotwords.iter().map(|(t, _)| t.clone()).collect();
    let corrector = (!terms.is_empty()).then(|| {
        Arc::new(HotwordCorrector::new(
            CratePinyin,
            &terms,
            HotwordConfig {
                pinyin: c.hotwords_pinyin,
                ..HotwordConfig::default()
            },
        ))
    });
    let prompt = c
        .hotwords
        .iter()
        .map(|(term, target)| Hotword {
            term: term.clone(),
            target: target.clone(),
        })
        .collect();
    (corrector, prompt)
}

/// `listen.vad.*` → `VadConfig`（旁听 `listen::actor::Cfg` 与发言 live 切句同口径；X-19）。
pub fn vad_config_of(c: &Config) -> ptt_audio::VadConfig {
    let mut vad = ptt_audio::VadConfig::default();
    let f = |p: &str, d: f32| c.get_f64(p).map_or(d, |v| v as f32);
    vad.threshold = f("listen.vad.threshold", vad.threshold);
    vad.min_silence_s = f("listen.vad.min_silence_s", vad.min_silence_s);
    vad.end_grace_ms = c
        .get_i64("listen.vad.end_grace_ms")
        .and_then(|v| u32::try_from(v.max(0)).ok())
        .unwrap_or(vad.end_grace_ms);
    vad.max_speech_s = f("listen.vad.max_speech_s", vad.max_speech_s);
    vad.speech_pad_s = f("listen.vad.speech_pad_s", vad.speech_pad_s);
    vad
}

/// 写虚拟麦失败的错误类别 → 横幅错误码；只有虚拟麦类别才有意义，其它按“驱动未生效”兜底。
fn vmic_code(e: &SpeakError) -> ErrorCode {
    match e.error_code() {
        c @ (ErrorCode::DriverAbsent | ErrorCode::DriverNotLoaded | ErrorCode::DeviceLost) => c,
        _ => ErrorCode::DriverNotLoaded,
    }
}

/// 确认窗口里的一句 live 译文。
struct LiveHold {
    src: String,
    tag: Tag,
    text: String,
    engine: Option<String>,
    risk: Option<RiskReason>,
}

/// live 一句的翻译上下文（见 `Actor::live_sent`）。
struct LiveSent {
    src: String,
    dst: Option<String>,
    attempts: u32,
}

/// 非 live 的后台句（被新句顶到后台、仍按 `utt_id` 识别/翻译/合成的句子）上下文。
/// 票 14：全局 `phase` 只代表当前句，后台句的原文/译文/合成/播放各自保存。
struct BgSent {
    src: String,
    dst: Option<String>,
    engine: Option<String>,
    tr_phrase_live: bool,
    corr_pending: bool,
    same_lang: bool,
    tr_attempts: u32,
    highlights: Vec<SecretText>,
    /// 后补识别重试用（parked 时仍是这一句的 PCM）。
    pcm: Vec<f32>,
    /// 原文是否已上屏（决定落库时是否补 `SpeakFinal`）。
    src_shown: bool,
    tts_speed: Option<f32>,
    /// 合成前的朗读文本（`StartTts` 时消费；固定音色重试用）。
    tts_text: String,
}

/// 单调毫秒时钟（tokio 时间；测试里随虚拟时间推进）。
pub struct MonotonicClock {
    start: tokio::time::Instant,
}

impl MonotonicClock {
    pub fn new() -> Self {
        Self {
            start: tokio::time::Instant::now(),
        }
    }
}

impl Default for MonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for MonotonicClock {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// 麦克风帧进入 actor 前的有界缓冲（帧数；20ms/帧 → 160ms）。
///
/// 音频可以丢最旧的一帧——控制消息（按键、取消、子任务结果）仍走无界控制队列，绝不丢。
/// 队列满只说明 actor 没跟上采集节奏；保留最旧的音频反而让“正在说的话”延迟变大，所以丢最旧。
const MIC_QUEUE_CAP: usize = 8;

struct MicFrame {
    samples: Arc<[f32]>,
    sample_rate: u32,
    channels: u16,
}

/// 有界麦克风帧队列（生产端是采集泵线程，消费端是 actor）。
///
/// 用 `Mutex<VecDeque>` + `Notify` 而不是 tokio 有界 mpsc：后者满了只能丢“新到”的帧，
/// 这里要的是明确的“丢最旧”。锁只保护一次入队/出队，不做跨 `await` 持有。
struct MicFrameQueue {
    frames: Mutex<VecDeque<MicFrame>>,
    notify: Notify,
    dropped: AtomicU64,
    /// 测试注入：`flush_into` 取出一帧、发送前调用，用于稳定复现并发生产者的乱序窗口。
    #[cfg(test)]
    flush_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl MicFrameQueue {
    fn new() -> Self {
        Self {
            frames: Mutex::new(VecDeque::with_capacity(MIC_QUEUE_CAP)),
            notify: Notify::new(),
            dropped: AtomicU64::new(0),
            #[cfg(test)]
            flush_hook: Mutex::new(None),
        }
    }

    #[cfg(test)]
    fn set_flush_hook(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        *self
            .flush_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
    }

    /// 入队一帧；队列已满时先丢最旧的一帧。返回本次是否发生了丢弃。
    fn push(&self, frame: MicFrame) -> bool {
        let dropped = {
            let mut q = self
                .frames
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let dropped = if q.len() >= MIC_QUEUE_CAP {
                q.pop_front();
                self.dropped.fetch_add(1, Ordering::Relaxed);
                true
            } else {
                false
            };
            q.push_back(frame);
            dropped
        };
        self.notify.notify_one();
        dropped
    }

    /// 等到至少有一帧可取。`Notified::enable` 先注册再检查，避免“检查为空后才入队”丢唤醒。
    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.has_frames() {
                return;
            }
            notified.await;
        }
    }

    fn has_frames(&self) -> bool {
        !self
            .frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    /// 取最旧的一帧（保持采集顺序；N-050 的前导环语义由 actor 的 `on_mic_frame` 维持）。
    fn pop(&self) -> Option<MicFrame> {
        self.frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
    }

    fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// 把当前已排队的帧按顺序转进控制通道。
    ///
    /// 控制消息入队前调用：保证“先到 actor 的音频”不会被同一条生产者路径上后发的控制消息插队
    /// （例如按下 → 帧 → 松键必须仍按这个顺序处理）。新到的帧继续进有界队列。
    fn flush_into(&self, tx: &mpsc::UnboundedSender<Msg>) {
        loop {
            let frame = self
                .frames
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front();
            match frame {
                Some(f) => {
                    #[cfg(test)]
                    {
                        let hook = self
                            .flush_hook
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone();
                        if let Some(hook) = hook {
                            hook();
                        }
                    }
                    if tx
                        .send(Msg::In(Input::MicFrame {
                            samples: f.samples,
                            sample_rate: f.sample_rate,
                            channels: f.channels,
                        }))
                        .is_err()
                    {
                        break;
                    }
                }
                None => break,
            }
        }
    }
}

/// 调用方持有的句柄。
pub struct SpeakHandle {
    tx: mpsc::UnboundedSender<Msg>,
    /// 麦克风帧专用有界队列（控制消息仍走 `tx`，见 [`MicFrameQueue`]）。
    mic: Arc<MicFrameQueue>,
    /// 只串行化 `send` 的「flush 已排队帧 + 发控制消息」这一段，不是整条 `send`：
    /// `press_hook` 在拿锁**之前**执行（`HotkeyPressed` 先调 hook，再进下面的 `other` 分支）。
    /// 专用锁，不复用帧队列的锁（避免与采集线程 `push` 争用同一把锁放大延迟）；
    /// Tick 不参与（它不碰音频）。
    send_lock: Mutex<()>,
    pub notices: mpsc::UnboundedReceiver<Notice>,
    gate: Arc<EchoGate>,
    /// 当前可重播的句 id（最近 `replay_n` 句已出声的译音；actor 维护）。
    replayable: Arc<Mutex<Vec<u64>>>,
    /// 当前可整句重发的一句（`speak_retry` 的同步校验快照；actor 维护）。
    retryable: Arc<Mutex<Option<RetryCtx>>>,
    /// 当前可试听的一句（`speak_preview` 的同步校验快照；actor 维护）。
    previewable: Arc<Mutex<Option<PreviewCtx>>>,
    /// 试听出口（`speak_preview` / 设备试音 `voice_test_tone`）：本机耳机/系统输出，绝不写虚拟麦。
    preview: Arc<dyn VirtualMicSink>,
    /// 合成端口（`voice_preview` 的同步可用性探测；与 actor 同一实例）。
    probe: Arc<dyn SpeechSynth>,
    /// 发言键按下的同步钩子（原声直通在入队前同步静音，§14.3）；只设一次。
    press_hook: std::sync::OnceLock<Arc<dyn Fn() + Send + Sync>>,
    pub task: tokio::task::JoinHandle<()>,
}

impl SpeakHandle {
    /// 某句译音是否还在重播缓存里（`tts_replay` 先问它再决定走发言链路还是旁听链路）。
    pub fn can_replay(&self, utt_id: u64) -> bool {
        self.replayable
            .lock()
            .map(|v| v.contains(&utt_id))
            .unwrap_or(false)
    }

    /// 重播缓存里是否有可重播的译音（`TrayState.can_replay`；会话结束/取消/全停会清空）。
    pub fn has_replay(&self) -> bool {
        self.replayable
            .lock()
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    }

    /// `speak_retry{utt_id}` 的同步校验：只有当前这条失败句可重发；返回快照给 actor。
    pub fn retry_ctx(&self, utt_id: u64) -> Option<RetryCtx> {
        self.retryable
            .lock()
            .ok()
            .and_then(|v| v.clone())
            .filter(|c| c.utt_id == utt_id)
    }

    /// `speak_preview{utt_id}` 的同步校验：只有当前这句（ready）可试听。
    pub fn preview_ctx(&self, utt_id: u64) -> Option<PreviewCtx> {
        self.previewable
            .lock()
            .ok()
            .and_then(|v| v.clone())
            .filter(|c| c.utt_id == utt_id)
    }

    /// `voice_preview{engine,lang}` 的同步可用性探测：该来源在这门语言下现在能不能出声。
    /// 缺模型（如 Kokoro 未下载）时为 `false`，IPC 侧据此返回 `rejected:voice_unavailable`。
    pub fn preview_available(&self, source: &str, lang: &str) -> bool {
        self.probe.preview_available(source, lang)
    }

    /// 试听出口（设备试音 `voice_test_tone` 直接写它；与 `speak_preview` 同一个耳机 sink，绝不写虚拟麦）。
    pub fn preview_sink(&self) -> Arc<dyn VirtualMicSink> {
        Arc::clone(&self.preview)
    }

    /// 登记按键同步钩子（`HotkeyPressed` 入队前在**调用线程上**同步执行，须极快、不阻塞）。
    pub fn set_press_hook(&self, h: Arc<dyn Fn() + Send + Sync>) {
        let _ = self.press_hook.set(h);
    }

    /// 投递输入；链路已退出时静默丢弃。
    ///
    /// 麦克风帧走有界音频队列（满了丢最旧并计数），其余输入走无界控制队列：控制消息绝不因音频积压被丢。
    pub fn send(&self, input: Input) {
        if matches!(input, Input::HotkeyPressed { .. }) {
            if let Some(h) = self.press_hook.get() {
                h();
            }
        }
        match input {
            Input::MicFrame {
                samples,
                sample_rate,
                channels,
            } => {
                let dropped = self.mic.push(MicFrame {
                    samples,
                    sample_rate,
                    channels,
                });
                if dropped {
                    let total = self.mic.dropped();
                    // 只报首次与每 100 帧一次，避免持续过载时刷屏。
                    if total == 1 || total.is_multiple_of(100) {
                        tracing::warn!(
                            target: "ptt::speak",
                            dropped = total,
                            cap = MIC_QUEUE_CAP,
                            "mic frame queue full; dropping oldest audio frame"
                        );
                    }
                }
            }
            other => {
                // 只锁「flush + 控制消息」这一段（`press_hook` 已在锁外执行完）：多个生产者
                // 并发调用时，不能让 A 的 flush 与 B 的控制消息交错，把帧挤到控制消息之后
                // （打乱采集顺序）。
                let _guard = self
                    .send_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // 先把已排队的音频按序送进控制通道，再发控制消息（保持“按下 → 帧 → 松键”的原有顺序）。
                self.mic.flush_into(&self.tx);
                let _ = self.tx.send(Msg::In(other));
            }
        }
    }

    /// 本链路启动以来因音频队列满而丢弃的麦克风帧数（诊断/测试）。
    pub fn mic_frames_dropped(&self) -> u64 {
        self.mic.dropped()
    }
    /// 回声门控：系统声音采集路径也须经它过滤（`gate_samples(GatePath::System, ..)`）。
    pub fn gate(&self) -> Arc<EchoGate> {
        Arc::clone(&self.gate)
    }
    /// 启动定时器：每隔 `every` 投递一次 `Input::Tick{now_ms, held}`，驱动长按兜底与按住态重同步。
    /// `now` 必须与 `HotkeyPressed/Released` 的 `now_ms` 同一时钟；`held` 返回平台报告的发言键
    /// 是否物理按住（`None` = 后端不支持查询）。接线（间隔与时钟来源）由上层决定；链路退出后任务自行结束。
    pub fn spawn_ticker(
        &self,
        every: Duration,
        now: impl Fn() -> u64 + Send + 'static,
        held: impl Fn() -> Option<bool> + Send + 'static,
    ) -> tokio::task::JoinHandle<()> {
        ticker(self.tx.clone(), every, now, held)
    }
}

fn ticker(
    tx: mpsc::UnboundedSender<Msg>,
    every: Duration,
    now: impl Fn() -> u64 + Send + 'static,
    held: impl Fn() -> Option<bool> + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut iv = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            iv.tick().await;
            // Tick 只驱动长按兜底与按住态重同步，不依赖音频位置：绝不把已排队的麦克风帧搬进
            // 无界控制通道，否则 actor 停滞时积压会绕过 `MicFrameQueue` 的 8 帧上界。
            if tx
                .send(Msg::In(Input::Tick {
                    now_ms: now(),
                    held: held(),
                }))
                .is_err()
            {
                break;
            }
        }
    })
}

/// 启动发言链路。必须在 tokio 运行时内调用。
pub fn spawn(deps: SpeakDeps, cfg: SpeakCfg) -> SpeakHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    let (ntx, nrx) = mpsc::unbounded_channel();
    let gate = Arc::clone(&deps.gate);
    let probe: Arc<dyn SpeechSynth> = Arc::clone(&deps.tts);
    let preview = Arc::clone(&deps.preview);
    let retryable = Arc::new(Mutex::new(None));
    let previewable = Arc::new(Mutex::new(None));
    let mic = Arc::new(MicFrameQueue::new());
    let actor = Actor::new(
        deps,
        cfg,
        tx.clone(),
        ntx,
        Arc::clone(&mic),
        Arc::clone(&retryable),
        Arc::clone(&previewable),
    );
    let replayable = Arc::clone(&actor.replayable);
    let task = tokio::spawn(actor.run(rx));
    SpeakHandle {
        tx,
        mic,
        send_lock: Mutex::new(()),
        notices: nrx,
        gate,
        replayable,
        retryable,
        previewable,
        preview,
        probe,
        press_hook: std::sync::OnceLock::new(),
        task,
    }
}

struct Pending {
    src: String,
    dst: String,
    engine: Option<String>,
}

/// 尾音宽限到点：只认当前 token（先比对再取）。旧计时器不能把新一次按住的 pending release 一起丢掉。
fn take_release_due(pending: &mut Option<(u64, u32)>, token: u64) -> Option<u32> {
    if pending.as_ref().is_some_and(|(t, _)| *t == token) {
        pending.take().map(|(_, held)| held)
    } else {
        None
    }
}

#[derive(Default)]
struct CaptureDiag {
    raw_peak: f32,
    raw_sq_sum: f64,
    raw_samples: usize,
    gated_peak: f32,
    gated_sq_sum: f64,
    gated_samples: usize,
    muted_frames: u64,
    total_frames: u64,
    pre_roll_samples: usize,
    pre_roll_peak: f32,
    pre_roll_rms: f32,
}

impl CaptureDiag {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn record_frame(
        &mut self,
        raw_peak: f32,
        raw_sq: f64,
        gated_peak: f32,
        gated_sq: f64,
        n: usize,
        muted: bool,
    ) {
        self.raw_peak = self.raw_peak.max(raw_peak);
        self.raw_sq_sum += raw_sq;
        self.raw_samples += n;
        self.gated_peak = self.gated_peak.max(gated_peak);
        self.gated_sq_sum += gated_sq;
        self.gated_samples += n;
        self.total_frames += 1;
        if muted {
            self.muted_frames += 1;
        }
    }

    fn rms(sq_sum: f64, n: usize) -> f32 {
        if n == 0 {
            0.0
        } else {
            (sq_sum / n as f64).sqrt() as f32
        }
    }
}

fn peak_and_sq(samples: &[f32]) -> (f32, f64) {
    let mut peak = 0.0_f32;
    let mut sq = 0.0_f64;
    for &s in samples {
        peak = peak.max(s.abs());
        sq += f64::from(s) * f64::from(s);
    }
    (peak, sq)
}

fn peak_and_rms(samples: &[f32]) -> (f32, f32) {
    let (peak, sq) = peak_and_sq(samples);
    (peak, CaptureDiag::rms(sq, samples.len()))
}

struct Actor {
    deps: SpeakDeps,
    cfg: SpeakCfg,
    /// 我方热词识别后校正器与翻译提示词热词（N-026；随 `Configure` 重建）。
    corrector: Option<Arc<HotwordCorrector<CratePinyin>>>,
    prompt_hotwords: Vec<Hotword>,
    st: ChainState,
    ptt: PttTracker,
    tx: mpsc::UnboundedSender<Msg>,
    /// 有界麦克风帧队列：`run` 在控制消息之外单独取它，保证音频积压有上限。
    mic_frames: Arc<MicFrameQueue>,
    /// 测试计数：`on_mic_frame` 累计处理的帧数（断言释放前的排队帧没有被丢）。
    #[cfg(test)]
    mic_frames_seen: usize,
    notices: mpsc::UnboundedSender<Notice>,
    /// 运行关着时按热键自动开运行的唯一出口（`hotkeys.auto_open_run=true` 时才调用；票 10）。
    events: Option<Arc<dyn events::SpeakEvents>>,
    capturing: bool,
    /// 发言方向云端采集是否开着（15b）：只表示「麦克风 16k 正在喂云腿」，与本地 `capturing` 互斥。
    cloud_capturing: bool,
    /// 云端「一直说」是否已开启（15b）：持续把麦克风帧喂云腿，直到再按一次/会话结束/运行关闭。
    cloud_live: bool,
    /// 云端确认态的一句（票 79）。含文本，不派生 `Debug`；`CloudSend/CloudDiscard` 后清空。
    cloud_pending: Option<CloudPending>,
    /// 按住期间已到的云端定稿：松手后再弹确认（不打断用户说话）。
    cloud_waiting: Option<CloudPending>,
    /// 本次云端采集是否真的送出过音频：忽略建连/热身阶段的空回合定稿。
    cloud_fed: bool,
    /// 云端按住/确认等待是否已要求旁听朗读让路（票 12）。云端路径不派发本地 `PressStart`，
    /// 状态机不会产出 `PauseListenTts`，由 actor 按 `cloud_capturing || cloud_pending` 自行收敛。
    listen_tts_yielded: bool,
    /// 本次采集是否已报过 `Notice::MicReady`（`StartCapture` 时复位）。
    mic_ready_sent: bool,
    /// Toggle 模式第一次按下的输入时钟（与 `HotkeyPressed.now_ms` 同源）。
    toggle_start_ms: u64,
    /// 松键尾音宽限：`(token, held_ms)`，到期后派发 `PressRelease`。`token` 防旧任务误触新按住。
    pending_release: Option<(u64, u32)>,
    release_token: u64,
    buf: Vec<f32>,
    /// 麦克风 → 16k 的持久状态重采样器（每次开始录音 reset；设备采样率变化时重建）与复用的输出暂存区。
    mic_rs: Option<audio::StreamResampler>,
    mic_out: Vec<f32>,
    /// 按键前的最近音频（16kHz 单声道；只在未采集时积累，`StartCapture` 时并入 `buf`，见 [`PRE_ROLL_MS`]）。
    pre_roll: Vec<f32>,
    /// 前导环最后一帧的到达时刻（单调毫秒）：太久没新帧就丢弃，避免沿用上次开麦的旧音频。
    pre_roll_ms: Option<u64>,
    capture_diag: CaptureDiag,
    last_pcm: Vec<f32>,
    job: CancellationToken,
    rec: CancellationToken,
    play: Option<CancellationToken>,
    /// 关闭态一次性面板是否已在本次会话选了「保持关闭」（票 11；开会/重启后恢复）。
    off_prompt_kept: bool,
    /// 「仅此一次」录音是否正在进行（票 11）：再按一次发言键结束它。
    once_recording: bool,
    /// 在播这一句的全部样本与开播时刻：取消/撤回时据此补 20ms 淡出尾（N-029，同旁听侧 X-16）。
    play_ctx: Option<PlayCtx>,
    /// 句级流水线：首块已渲染进 `staged`，其余块的接收端与渲染器（`OpenGate` 时交给播放任务）。
    staged_tail: Option<TailFeed>,
    play_seq: u64,
    fade: Arc<AtomicBool>,
    pending: Option<Pending>,
    tr_src: String,
    /// 已打过「首译上屏」时间点的句子（每句只记第一次译文草稿，重试不清零：首译指第一次真的出现在屏幕上的译文）。
    tr_draft_logged: std::collections::HashSet<UtteranceId>,
    /// 正在分发全停/会话结束（`Event::PanicStop`/`SessionEnd`）：其间产生的落库通知标 `drain`。
    draining: bool,
    /// live 并行句各自的原文/译文/重试次数（单句链路用 `tr_src`/`pending`/`tr_attempts`，live 多句并行会互相覆盖）。
    /// 不派生 Debug：内含原文译文。`PersistUtterance`/取消时清理。
    live_sent: std::collections::HashMap<UtteranceId, LiveSent>,
    /// N-1128：live 句译完即落库并移出 `live_sent`，但写麦失败发生在播放阶段，重发上下文须另行保留到播放结束。
    /// 键为句 id，最多保留 32 条（旧的先出）；成功播完/新 live 会话/会话结束清。不派生 Debug：含原文译文。
    live_retry: std::collections::BTreeMap<u64, RetryCtx>,
    /// live 句在途合成的（朗读文本, 所用音色）：克隆声合成失败时据此降级固定音色重试一次（与单句链路 `tts_failed` 同口径）。
    live_tts: std::collections::HashMap<UtteranceId, (String, VoiceKind)>,
    /// live 句首次进入链路时的代际（审计 A-05）：`pump_live_play` 的等待集合按 `(gen, utt)` 过滤，
    /// 代际已翻篇的残留条目不参与等待。取消/全停/会话结束本已清空在途集合，这里是防新增终局路径漏清的兜底。
    live_gen: std::collections::HashMap<UtteranceId, u64>,
    /// 模式 B 确认窗口里等待放行的 live 句（先进先出；`speak.auto_confirm_s>0`）。不派生 Debug：含译文。
    live_hold: std::collections::VecDeque<LiveHold>,
    /// 非 live 的后台句上下文（票 14）：被新句顶掉、仍在识别/翻译/合成/等播放的句子，按 `utt_id` 保存。
    /// 不派生 Debug：含原文/译文。
    bg_sent: std::collections::HashMap<UtteranceId, BgSent>,
    /// 会话是否在进行（`Input::SessionStart/SessionEnd`）：模式 B 只在会话中自动开始连续监听。
    session_active: bool,
    /// 切入模式 B 时发言状态机正忙（录音/确认中）：回到 Idle 后再自动开始连续监听（一次性）。
    auto_live_pending: bool,
    /// 用户显式要求开「一直说」但状态机正忙（票 06，2026-12-03）：回到 Idle 后用
    /// `request_live_start` 真正开始（与自动拉起不同，用户显式意图要清掉降级/失败残留并给可见反馈）。
    auto_live_resume_pending: bool,
    /// 语种不确定提示的冷却门（30s，`lang_hint`）。
    hint_gate: ptt_core::ptt_ux::guards::LangHintGate,
    /// 本句翻译的原文来自键盘（打字发言）：跳过串音判定。
    tr_phrase_live: bool,
    /// 正在派发 `Input::PhraseLive`（仅在这次 dispatch 内为真，用来标记 `StartTranslate` 的来源）。
    phrase_live_next: bool,
    tr_attempts: u32,
    tts_text: String,
    voice_degraded: bool,
    /// 延迟分段计时起点：松开发言键 / live VAD 句尾（只有时间戳，不含文本；见 `lat` 日志）。
    lat_t0: Option<tokio::time::Instant>,
    /// 本次开始采集（按下发言键）的时刻：到首个采样块的耗时打点 `latency_speak_mic_first_block`（H，只记数字）。
    press_t0: Option<tokio::time::Instant>,
    /// 确认窗给本句指定的音色/语速（`Input::SetUttOverride`，`StartTts` 时消费）。
    utt_override: Option<UttOverride>,
    /// 本句（非 live）合成用的语速覆盖：克隆失败降级固定音色重试时沿用。
    tts_speed: Option<f32>,
    /// 回译请求序号：只认最新一次的结果；同时是在途回译的取消句柄。
    backtr_seq: u64,
    backtr_tok: Option<CancellationToken>,
    staged: Option<Vec<f32>>,
    /// 已为哪一句发过 `SpeakSrc`（发言字幕行存在）：译文增量/收尾只对这一句转发（live/键入发言没有原文先出的行）。
    src_shown_utt: Option<UtteranceId>,
    /// 上次 LLM 连接预热时刻（同一后端 10 s 内只预热一次）。
    last_warm: Option<tokio::time::Instant>,
    last_played: Option<Vec<f32>>,
    /// 串音窗口、预告语、数字归一化（T-0032）。
    ux: ux::MeetingUx,
    /// 当前句数字校验差异值，随 `ConfirmRequest` 发出供面板高亮（T-0032）。
    highlights: Vec<SecretText>,
    /// 本句翻译前置“更正前缀”（`StartTranslate.correction_prefix`，合成时朗读前缀，字幕不带）。
    corr_pending: bool,
    /// 最近出声的译音（渲染后的样本），供 `tts_replay{utt_id}`；容量 `cfg.replay_n`，仅内存、会话结束清空。
    played: std::collections::VecDeque<(u64, Vec<f32>)>,
    /// 共享给 `SpeakHandle::can_replay` 的 id 视图。
    replayable: Arc<Mutex<Vec<u64>>>,
    /// 共享给 `SpeakHandle::retry_ctx` 的失败句快照（N-1121）。
    retryable: Arc<Mutex<Option<RetryCtx>>>,
    /// 共享给 `SpeakHandle::preview_ctx` 的可试听句快照（N-1121）。
    previewable: Arc<Mutex<Option<PreviewCtx>>>,
    /// 一直说路写虚拟麦失败时这一句的快照（N-1128）：主状态机 `MicFailed` 不带文本，
    /// actor 在失败点捕获后随事件下发，供红叹号走 `speak_retry`。
    mic_fail_ctx: Option<RetryCtx>,
    /// 在途试听（新试听/PTT/停止播放会取消它）。
    preview: Option<CancellationToken>,
    preview_seq: u64,
    /// 本次试听是字幕行内「听」（`subtitle_listen`）：起播时清旁听未念标记、失败时不弹全局横幅，
    /// 改为发一条句级失败事件。
    preview_local_listen: bool,
    /// 正处于“重播”的开闸（不把重播产生的新句 id 再记进 `played`）。
    replaying: bool,
    /// live：VAD 切句器与待播放的整句译音队列（核心状态机对 live 句不发 `TtsChunkReady`，由 actor 顺序播放）。
    /// 按 `utt_id` 有序存放：并发合成谁先完成都按句序播出（T-01），而不是按合成完成顺序。
    cutter: Option<Box<dyn live::SentenceCutter>>,
    live_play: std::collections::BTreeMap<UtteranceId, (Tag, Vec<f32>)>,
    /// 增量识别账本（`speak.incremental_asr`；audio-pipeline §2f）：按住期间切出的各段与它们的识别结果。
    inc: incremental::Inc,
    /// 本次录音是否启用增量识别：**按下时**定（`cfg.incremental` 录音中途被改，切分器没见过前面的样本，位置会错位）。
    inc_on: bool,
    /// 本句已判为“目标语言，原样发出”（`lang.per_sentence`）：`on_translated` 不做译文清洗、不报“语种设反”。
    same_lang_utt: Option<UtteranceId>,
    /// 逐句语种标签（09c）：识别完成时记下引擎内置 LID（SenseVoice `language=auto`），供随后的
    /// `lang.per_sentence` 方向判定用（核心状态机的 `StartTranslate` 只带文本）。只留最近几十句。
    utt_lang: std::collections::BTreeMap<UtteranceId, String>,
    /// 句级流水线的句首预缓冲与欠载自适应（会话内有效，`SessionStart` 恢复）。
    jitter: Arc<Mutex<jitter::JitterGate>>,
}

impl Actor {
    fn new(
        mut deps: SpeakDeps,
        cfg: SpeakCfg,
        tx: mpsc::UnboundedSender<Msg>,
        notices: mpsc::UnboundedSender<Notice>,
        mic_frames: Arc<MicFrameQueue>,
        retryable: Arc<Mutex<Option<RetryCtx>>>,
        previewable: Arc<Mutex<Option<PreviewCtx>>>,
    ) -> Self {
        let ux = ux::MeetingUx::new(&cfg.dst_lang);
        let cutter = deps.cutter.take();
        let (corrector, prompt_hotwords) = build_hotwords(&cfg);
        Self {
            corrector,
            prompt_hotwords,
            ux,
            highlights: Vec::new(),
            corr_pending: false,
            played: std::collections::VecDeque::new(),
            replayable: Arc::new(Mutex::new(Vec::new())),
            retryable,
            previewable,
            preview: None,
            preview_seq: 0,
            preview_local_listen: false,
            mic_fail_ctx: None,
            replaying: false,
            cutter,
            live_play: std::collections::BTreeMap::new(),
            inc: incremental::Inc::default(),
            inc_on: false,
            same_lang_utt: None,
            utt_lang: std::collections::BTreeMap::new(),
            jitter: Arc::new(Mutex::new(jitter::JitterGate::new(cfg.jitter_ms))),
            ptt: PttTracker::new(cfg.ptt),
            deps,
            cfg,
            st: ChainState::new(Chain::Speak),
            tx,
            mic_frames,
            #[cfg(test)]
            mic_frames_seen: 0,
            notices,
            events: None,
            capturing: false,
            cloud_capturing: false,
            cloud_live: false,
            cloud_pending: None,
            cloud_waiting: None,
            cloud_fed: false,
            listen_tts_yielded: false,
            mic_ready_sent: false,
            toggle_start_ms: 0,
            pending_release: None,
            release_token: 0,
            buf: Vec::new(),
            mic_rs: None,
            mic_out: Vec::new(),
            pre_roll: Vec::new(),
            pre_roll_ms: None,
            capture_diag: CaptureDiag::default(),
            last_pcm: Vec::new(),
            job: CancellationToken::new(),
            rec: CancellationToken::new(),
            play: None,
            off_prompt_kept: false,
            once_recording: false,
            play_seq: 0,
            play_ctx: None,
            staged_tail: None,
            fade: Arc::new(AtomicBool::new(false)),
            pending: None,
            tr_src: String::new(),
            tr_draft_logged: std::collections::HashSet::new(),
            draining: false,
            live_sent: std::collections::HashMap::new(),
            live_retry: std::collections::BTreeMap::new(),
            live_tts: std::collections::HashMap::new(),
            live_gen: std::collections::HashMap::new(),
            live_hold: std::collections::VecDeque::new(),
            bg_sent: std::collections::HashMap::new(),
            session_active: false,
            auto_live_pending: false,
            auto_live_resume_pending: false,
            hint_gate: ptt_core::ptt_ux::guards::LangHintGate::new(),
            tr_phrase_live: false,
            phrase_live_next: false,
            tr_attempts: 0,
            tts_text: String::new(),
            voice_degraded: false,
            lat_t0: None,
            press_t0: None,
            utt_override: None,
            tts_speed: None,
            backtr_seq: 0,
            backtr_tok: None,
            staged: None,
            src_shown_utt: None,
            last_warm: None,
            last_played: None,
        }
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Msg>) {
        let mic_frames = Arc::clone(&self.mic_frames);
        loop {
            // 控制消息优先（`biased`）：取消/全停/子任务结果不必排在音频后面；
            // 麦克风帧来自有界队列，一次取一帧、按采集顺序处理，积压由 `MicFrameQueue` 的丢最旧兜底。
            tokio::select! {
                biased;
                m = rx.recv() => match m {
                    Some(msg) => {
                        if !self.handle(msg) {
                            break;
                        }
                    }
                    None => break,
                },
                _ = mic_frames.wait() => {
                    if let Some(f) = mic_frames.pop() {
                        self.on_mic_frame(&f.samples, f.sample_rate, f.channels);
                    }
                }
            }
        }
        self.job.cancel();
        self.rec.cancel();
        if let Some(p) = self.play.take() {
            p.cancel();
        }
        self.wipe_audio(true);
        self.deps.sink.clear();
        self.deps.gate.end_playback(self.deps.clock.now_ms(), false);
    }

    fn notify(&self, n: Notice) {
        let _ = self.notices.send(n);
    }

    /// 确认窗发送：模式 B 确认窗口里的 live 句立即放行最老一句，否则确认当前待确认句（可带编辑后的译文）。
    fn on_confirm(&mut self, utt_id: Option<UtteranceId>, text_dst: Option<String>) {
        // 票 79：云端确认句——译音由方案层暂存，这里只放行并落库（不走本地 TTS，不允许改文本重合成）。
        if let Some(cp) = self.cloud_pending.take() {
            if utt_id.is_some_and(|u| u != cp.utt_id) {
                // 不是当前确认句：放回去，避免误放行。
                self.cloud_pending = Some(cp);
                return;
            }
            // 票 13：先让状态机过发送前置门（服务 / 虚拟麦）。门被拦下时状态停在 `AwaitConfirm`，
            // 不放行译音、不落库，`cloud_pending` 原样放回——用户处理完安装卡后仍可再点发送重试。
            let accepted = self.dispatch(Event::CloudSend { utt_id: cp.utt_id });
            if !accepted || self.st.phase == Phase::AwaitConfirm {
                self.cloud_pending = Some(cp);
                return;
            }
            self.pending = None;
            self.cloud_fed = false;
            if let Some(g) = self.deps.cloud_gate.as_ref() {
                g.release_utt(cp.utt_id.0);
            }
            self.notify(Notice::PersistText {
                utt_id: cp.utt_id,
                src: SecretText(cp.src),
                dst: Some(SecretText(cp.dst)),
                source: Some(cp.source),
                drain: false,
            });
            return;
        }
        if !self.live_hold.is_empty() {
            self.release_hold(text_dst, false);
            return;
        }
        let Some(utt_id) = utt_id.or(self.st.utt) else {
            return;
        };
        if let Some(p) = &self.pending {
            let dst = text_dst.unwrap_or_else(|| p.dst.clone());
            let src = p.src.clone();
            self.dispatch(Event::ConfirmSend {
                utt_id,
                text_src: src,
                text_dst: dst,
            });
        }
    }

    /// 确认请求里的预计时长/音色来源标签/有效语速（V2 G17）；输出不含声音时全为 `None`。
    /// 估算按本句将用的语速；标签只是来源（“我的声音”/“固定音色”），不含文本。
    fn confirm_extras(&self, dst: &str) -> (Option<f64>, Option<String>, Option<f64>) {
        if !self.cfg.step.speak_output.has_voice() {
            return (None, None, None);
        }
        let rate = f64::from(self.cfg.voice_speed);
        let label = "固定音色";
        (
            Some(ptt_core::speak_est::est_speak_seconds(dst, rate)),
            Some(label.to_string()),
            Some(rate),
        )
    }

    /// 有效音色/语速：确认窗指定的优先（用户明说的，不受“已降级”粘性状态影响；热降级关克隆仍压过克隆），
    /// 否则按设置（含降级）。
    fn effective_tts(
        &self,
        voice: VoiceKind,
        over: Option<UttOverride>,
    ) -> (VoiceKind, Option<f32>) {
        let o = over.unwrap_or_default();
        let v = match o.voice {
            Some(UttVoice::Fixed) => VoiceKind::Fixed,
            Some(UttVoice::System) => VoiceKind::System,
            None if self.voice_degraded => VoiceKind::Fixed,
            None => voice,
        };
        (v, o.rate)
    }

    /// 回译核对：把译文（可能已被用户编辑）从对方语言译回我方语言，只供确认窗核对，不发出。
    /// 新请求作废在途旧请求；失败/被顶替 → `Notice::Backtranslation{text:None}`（前端静默回退为无回译）。
    fn spawn_backtranslate(&mut self, utt_id: u64, text: String) {
        if let Some(t) = self.backtr_tok.take() {
            t.cancel();
        }
        self.backtr_seq += 1;
        let seq = self.backtr_seq;
        let tok = self.job.child_token();
        self.backtr_tok = Some(tok.clone());
        let (tr, tx) = (Arc::clone(&self.deps.translator), self.tx.clone());
        let req = build_request(
            UtteranceId(utt_id),
            Chain::Speak,
            self.cfg.dst_lang.clone(),
            self.cfg.src_lang.clone(),
            &text,
            None,
            &[],
            &PromptOptions {
                today: self.cfg.ux.today.as_deref(),
                ..PromptOptions::default()
            },
        );
        tokio::spawn(async move {
            let res = tokio::select! {
                r = tr.translate(&req) => r.ok().map(|r| r.text),
                () = tok.cancelled() => None,
            };
            let _ = tx.send(Msg::BackTrDone { utt_id, seq, res });
        });
    }

    fn now(&self) -> u64 {
        self.deps.clock.now_ms()
    }

    /// 代际或句不匹配 → 过期。
    fn stale(&self, tag: Tag) -> bool {
        if tag.gen != self.st.gen {
            return true;
        }
        // live：并行在途句（识别/翻译中）与排队等播的句也是有效的，不止当前 `utt`。
        let live_ok =
            self.st.inflight_ids.contains(&tag.utt) || self.st.live_tts_ids.contains(&tag.utt);
        // 票 14：后台槽（被新句顶掉的句）与已入确认队列的句也有效。
        let bg_ok = self.bg_sent.contains_key(&tag.utt)
            || self.st.slots.iter().any(|s| s.utt == tag.utt)
            || self.st.confirm_queue.iter().any(|q| q.utt == tag.utt);
        self.st.utt != Some(tag.utt) && !live_ok && !bg_ok
    }

    /// 该句是 live 模式的并行句（不走单句的确认/撤回/开闸流程）。
    fn is_live_utt(&self, utt: UtteranceId) -> bool {
        self.st.live_tts_ids.contains(&utt)
    }

    /// 该句是非 live 的后台句（被新句顶掉的句子）。
    fn is_bg_utt(&self, utt: UtteranceId) -> bool {
        self.bg_sent.contains_key(&utt) || self.st.slots.iter().any(|s| s.utt == utt)
    }

    /// 状态机把当前句顶到后台槽后，把单句上下文搬到该句的 `bg_sent`（票 14）。
    fn sync_parked(&mut self, was_utt: Option<UtteranceId>) {
        let Some(u) = was_utt else { return };
        if self.st.utt == Some(u) || self.bg_sent.contains_key(&u) {
            return;
        }
        if !self.st.slots.iter().any(|s| s.utt == u) {
            return;
        }
        let (src, dst, engine) = match self.pending.take() {
            Some(p) => (p.src, Some(p.dst), p.engine),
            None => (std::mem::take(&mut self.tr_src), None, None),
        };
        self.bg_sent.insert(
            u,
            BgSent {
                src,
                dst,
                engine,
                tr_phrase_live: std::mem::take(&mut self.tr_phrase_live),
                corr_pending: std::mem::take(&mut self.corr_pending),
                same_lang: self.same_lang_utt.take() == Some(u),
                tr_attempts: std::mem::take(&mut self.tr_attempts),
                highlights: std::mem::take(&mut self.highlights),
                pcm: self.last_pcm.clone(),
                src_shown: self.src_shown_utt.take() == Some(u),
                tts_speed: self.tts_speed.take(),
                tts_text: std::mem::take(&mut self.tts_text),
            },
        );
    }

    fn tag(&self, utt: UtteranceId) -> Tag {
        Tag {
            gen: self.st.gen,
            utt,
        }
    }

    /// 返回 false 表示退出。
    fn handle(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::In(Input::Shutdown) => return false,
            Msg::In(i) => {
                // 释放/收尾类输入会结束本次采集：先消化已排队的尾音，再走释放逻辑。
                if matches!(
                    i,
                    Input::HotkeyReleased { .. } | Input::ReleaseDue { .. } | Input::SessionEnd
                ) {
                    self.drain_queued_mic_frames();
                }
                self.on_input(i)
            }
            Msg::AsrDone { tag, res } => {
                if self.stale(tag) {
                    return true;
                }
                self.lat("latency_speak_asr_done", tag.utt);
                match res {
                    Ok(t) if t.text.trim().is_empty() => {
                        self.dispatch(Event::AsrEmpty { utt_id: tag.utt });
                    }
                    Ok(t) => {
                        // 我方热词后校正（N-026）：之后的原文、翻译与确认面板都用校正后的文本。
                        let text = self.correct_hotwords(t.text);
                        // 引擎内置语种标签（09c）：`lang.per_sentence` 下这条流水线的后续步骤（翻译/跳过）要用，
                        // 按键句记下来（核心状态机的 `StartTranslate` 只带文本）。
                        self.remember_lang(tag.utt, t.lang.clone());
                        // 逐句判方向（G38）：`lang.uncertain=drop` 且这句判不准语种 → 丢弃（不上屏原文、不翻译）。
                        // 只管话筒句（键入发言是用户明确打的字，不丢）；用 AsrEmpty 收尾（一条“没听清”横幅，句子回到 Idle）。
                        if self.cfg.per_sentence
                            && self.cfg.step.trigger != Trigger::Live
                            && lang_dir::decide_text_labeled(
                                &text,
                                t.lang.as_deref(),
                                &self.cfg.src_lang,
                                &self.cfg.dst_lang,
                                self.cfg.lang_uncertain,
                            ) == lang_dir::Decision::Drop
                        {
                            tracing::info!(target: "ptt::speak", stage = "lang_dropped", utt = tag.utt.0, "per-sentence drop");
                            self.dispatch(Event::AsrEmpty { utt_id: tag.utt });
                            return true;
                        }
                        // 性能包 A：识别一完成就把原文上屏（译文还在路上），不等翻译。单句链路才发（live 各句自有流程）。
                        if self.cfg.step.trigger != Trigger::Live {
                            // 票 14：后台句的“已上屏”记在该句自己的上下文里，不覆盖当前句。
                            if let Some(b) = self.bg_sent.get_mut(&tag.utt) {
                                b.src_shown = true;
                            } else {
                                self.src_shown_utt = Some(tag.utt);
                            }
                            self.notify(Notice::SpeakSrc {
                                utt_id: tag.utt,
                                src: SecretText(text.clone()),
                            });
                            self.lat("latency_speak_src_shown", tag.utt);
                        }
                        self.dispatch(Event::AsrOk {
                            utt_id: tag.utt,
                            text,
                            lang: self.cfg.src_lang.clone(),
                        });
                    }
                    Err(e) => {
                        if self.is_bg_utt(tag.utt) {
                            self.dispatch(Event::AsrErrFor {
                                utt_id: tag.utt,
                                err: e,
                            });
                        } else {
                            self.dispatch(Event::AsrErr(e));
                        }
                    }
                }
            }
            Msg::BackTrDone { utt_id, seq, res } => {
                // 只认最新一次的结果；被顶替的旧请求（含被取消的）不发任何通知。
                if seq == self.backtr_seq {
                    self.backtr_tok = None;
                    self.notify(Notice::Backtranslation {
                        utt_id: UtteranceId(utt_id),
                        text: res.filter(|t| !t.trim().is_empty()).map(SecretText),
                    });
                }
            }
            Msg::PreviewStarted { utt_id, seq } => {
                if seq != self.preview_seq {
                    return true;
                }
                self.notify(Notice::Ui(UiEvent::PreviewStarted {
                    utt_id: UtteranceId(utt_id),
                }));
                if self.preview_local_listen {
                    // 旁听侧据此清掉这一句的「未念 ▶」（播放真正起播才算成功）。
                    self.notify(Notice::LocalListenStarted {
                        utt_id: UtteranceId(utt_id),
                    });
                }
            }
            Msg::PreviewDone {
                utt_id,
                seq,
                started,
                code,
            } => {
                if seq != self.preview_seq {
                    return true;
                }
                self.preview = None;
                let local_listen = std::mem::take(&mut self.preview_local_listen);
                if started {
                    self.notify(Notice::Ui(UiEvent::PreviewEnded {
                        utt_id: UtteranceId(utt_id),
                    }));
                }
                if let Some(code) = code {
                    // 试听失败只报错，不自动重发、不碰正式发送队列（S15 / N-1121）。
                    // 行内「听」是字幕窗里的动作：发句级失败事件，把提示留在用户眼前；
                    // 其余试听沿用全局横幅。
                    if local_listen {
                        self.notify(Notice::LocalListenFailed {
                            utt_id: UtteranceId(utt_id),
                        });
                    } else {
                        self.notify(Notice::Banner(code));
                    }
                }
                // 试听结束，听译文继续（与 `PreviewTtsPaused(true)` 配对；旁听侧续播被打断/暂存的句子）。
                self.notify(Notice::PreviewTtsPaused(false));
            }
            Msg::IncDone {
                tag,
                epoch,
                seq,
                res,
            } => {
                if self.stale(tag) {
                    return true;
                }
                if self.inc.set(epoch, seq, res.map_err(|_| ())) {
                    self.poll_incremental(tag);
                }
            }
            Msg::SameLangSingle { tag, src } => {
                if !self.stale(tag) {
                    // 已是目标语言：原文就是“译文”。走与翻译完成相同的入口（数字校验/串音判定/确认窗/朗读照旧）。
                    self.lat("latency_speak_translated", tag.utt);
                    self.on_translated(tag, &src.clone(), Ok((src, None)));
                }
            }
            Msg::TrDone { tag, src, res } => {
                if self.stale(tag) {
                    return true;
                }
                self.lat("latency_speak_translated", tag.utt);
                self.on_translated(tag, &src, res.map(|r| (r.text, r.engine)));
            }
            Msg::TrDelta { tag, text, reset } => {
                let shown = self.src_shown_utt == Some(tag.utt)
                    || self.bg_sent.get(&tag.utt).is_some_and(|b| b.src_shown);
                if self.stale(tag) || !shown {
                    return true;
                }
                // 首译 = 第一段译文「草稿」真的上屏（不是翻译完成/定稿）。每句只记第一次；
                // 重试（reset）清掉的是屏上的半截，首译时间点仍以第一次真正出现的译文为准。
                if !reset && !text.trim().is_empty() && self.tr_draft_logged.insert(tag.utt) {
                    self.lat("latency_speak_translated_draft_first", tag.utt);
                }
                self.notify(Notice::SpeakDelta {
                    utt_id: tag.utt,
                    text: SecretText(text),
                    reset,
                });
            }
            Msg::TtsFirst {
                tag,
                first,
                rest,
                engine,
            } => {
                if self.stale(tag) {
                    return true;
                }
                let fmt = self.deps.sink.format();
                let mut renderer =
                    audio::ProgressiveRenderer::new(fmt, self.cfg.lead_in_ms, self.cfg.loudness);
                // 首块音频时长（毫秒）来自本块自己的采样率；上游 44.1k/22.05k 都可。只用于门槛估算，不落日志。
                let first_ms = if first.sample_rate == 0 {
                    0
                } else {
                    first.samples.len() as u64 * 1000 / u64::from(first.sample_rate)
                };
                let second_chunk = engine.is_none_or(|id| jitter::needs_second_chunk(id, first_ms));
                self.staged = Some(renderer.push(&first));
                self.staged_tail = Some(TailFeed {
                    renderer,
                    rx: rest,
                    engine,
                    second_chunk,
                });
                self.dispatch(Event::TtsChunkReady { utt_id: tag.utt });
            }
            Msg::TtsDone { tag, res } => {
                if self.stale(tag) {
                    return true;
                }
                // 票 14：live 并行句与后台句共用按句合成/排队播放。
                if self.is_live_utt(tag.utt) || self.is_bg_utt(tag.utt) {
                    self.on_live_tts_done(tag, res);
                    return true;
                }
                match res {
                    Ok(chunks) if !chunks.is_empty() => {
                        let fmt = self.deps.sink.format();
                        self.staged = Some(audio::render_for_sink_with(
                            &chunks,
                            fmt,
                            self.cfg.lead_in_ms,
                            self.cfg.loudness,
                        ));
                        self.dispatch(Event::TtsChunkReady { utt_id: tag.utt });
                    }
                    Ok(_) => {
                        self.dispatch(Event::TtsErr(AppError::with_detail(
                            ErrorCode::TtsFail,
                            "empty",
                        )));
                    }
                    // detail 只放固定标签，不携带 SpeakError 文本（可能含译文）。
                    Err(e) => {
                        self.dispatch(Event::TtsErr(tts_error(&e)));
                    }
                }
            }
            Msg::LiveTtsTimeout { tag } => {
                if !self.stale(tag) {
                    self.on_live_tts_skipped(tag);
                }
            }
            Msg::PlayDone { tag, seq, res } => {
                if seq != self.play_seq {
                    return true; // 已被打断/取消的旧播放
                }
                self.play = None;
                // N-1330/fix-02：写虚拟麦的结果落到句属性（`send_failed`）。失败先于落库到达时由组合根挂起，
                // 等这一句入库后补标；重发成功后发 `SendOk` 清标记。
                self.notify(if res.is_err() {
                    Notice::SendFailed { utt_id: tag.utt }
                } else {
                    Notice::SendOk { utt_id: tag.utt }
                });
                // 流水线句：播完后“上一句”= 已渲染的全部块（重播要整句，不只首块）。
                if let Some(ctx) = self.play_ctx.as_ref().filter(|c| c.pipeline_utt.is_some()) {
                    let full = ctx.buf.lock().map(|b| b.clone()).unwrap_or_default();
                    if let (Some(u), false) = (ctx.pipeline_utt, full.is_empty()) {
                        self.record_played(u.0, &full);
                        self.last_played = Some(full);
                    }
                }
                // 隐私（R-A5）：整句译音在正常播完后也不留（取消/撤回才需要它补淡出尾）。
                self.play_ctx = None;
                let now = self.now();
                self.deps.gate.end_playback(now, true);
                // live：先让下一句排队的译音接着播（门控在 start_playback 里重新置位），再处理本句结束。
                let live_done = self.is_live_utt(tag.utt) || self.is_bg_utt(tag.utt);
                if live_done && res.is_ok() {
                    // 已正常播完：这一句不再需要重发上下文。
                    self.live_retry.remove(&tag.utt.0);
                    self.dispatch(Event::PlaybackEnd { utt_id: tag.utt });
                    self.pump_live_play();
                    return true;
                }
                if live_done {
                    // 后台句写麦失败：放掉队列名额、终局落库（核心按 PlaybackEnd 摘槽），再出横幅。
                    if self.is_bg_utt(tag.utt) {
                        if let Err(e) = &res {
                            let code = vmic_code(e);
                            self.notify(Notice::Ui(ptt_core::UiEvent::TtsSkipped {
                                utt_id: tag.utt,
                                reason: "synth_failed",
                            }));
                            self.dispatch(Event::PlaybackEnd { utt_id: tag.utt });
                            self.notify(Notice::Banner(code));
                            self.pump_live_play();
                            return true;
                        }
                    }
                    // WC-5（票 15，取代旧的 X-03「只出横幅、采集继续」）：virtual mic 写不进去时原声同样出不去，
                    // 核心进 `mic-failed`（停一直说 + 一次事实/通知）。先放掉朗读名额，再由核心统一处理。
                    if let Err(e) = &res {
                        let code = vmic_code(e);
                        // N-1128：先抓失败句上下文再 `PlaybackEnd` 落库（落库会把 `live_sent` 摘掉）。
                        self.capture_mic_fail_ctx(tag.utt);
                        self.dispatch(Event::PlaybackEnd { utt_id: tag.utt });
                        self.dispatch(Event::VirtualMicUnavailable(code));
                    }
                    self.pump_live_play();
                    return true;
                }
                match res {
                    Ok(()) => {
                        self.dispatch(Event::PlaybackEnd { utt_id: tag.utt });
                    }
                    Err(e) => {
                        // N-1128：兜底路径同样先抓失败句上下文（helper 自己按 `live_sent` 守卫，
                        // 非 live 句无副作用），保证 `mic-failed` 事实能带原文/译文走 `speak_retry`。
                        self.capture_mic_fail_ctx(tag.utt);
                        self.dispatch(Event::VirtualMicUnavailable(vmic_code(&e)));
                    }
                }
            }
            Msg::Undo(tag) => {
                if !self.stale(tag) {
                    self.dispatch(Event::UndoExpired);
                }
            }
            Msg::SameLang { tag, src } => {
                if !self.stale(tag) {
                    self.on_live_translated(tag, &src.clone(), src, None);
                }
            }
            Msg::HoldExpire(tag) => {
                if !self.stale(tag) {
                    self.release_hold_utt(tag.utt);
                }
            }
            Msg::Retry(tag) => {
                if self.stale(tag) {
                    return true;
                }
                // 票 14：后台槽的退避重试按该句自己的阶段进行，不借用当前句的 phase。
                if let Some(stage) = self
                    .st
                    .slots
                    .iter()
                    .find(|s| s.utt == tag.utt)
                    .map(|s| s.stage)
                {
                    match stage {
                        SlotStage::Recognizing => {
                            let pcm = self
                                .bg_sent
                                .get(&tag.utt)
                                .map(|b| b.pcm.clone())
                                .unwrap_or_default();
                            self.spawn_asr(tag, pcm);
                        }
                        SlotStage::Translating => {
                            let src = self
                                .bg_sent
                                .get(&tag.utt)
                                .map(|b| b.src.clone())
                                .unwrap_or_default();
                            self.spawn_translate(tag, src);
                        }
                        SlotStage::Synthesizing => {
                            if let Some((text, voice)) = self.live_tts.get(&tag.utt).cloned() {
                                let (voice, speed) = self.effective_tts(voice, None);
                                self.spawn_tts(tag, text, voice, speed);
                            }
                        }
                    }
                    return true;
                }
                match self.st.phase {
                    Phase::Recognizing => self.spawn_asr(tag, self.last_pcm.clone()),
                    Phase::Translating => {
                        let src = self.tr_src.clone();
                        self.spawn_translate(tag, src);
                    }
                    // live：相位恒为 Capturing，在途句按各自保存的原文重译（X-02：不再静默丢句）。
                    _ => {
                        if let Some(src) = self.live_sent.get(&tag.utt).map(|e| e.src.clone()) {
                            self.spawn_translate(tag, src);
                        }
                    }
                }
            }
        }
        // 云端按住/确认等待与本地 `PauseListenTts` 同语义。云端不派发本地 `PressStart`，状态机不会
        // 产出该动作；在每条消息后按当前采集/确认态收敛一次（只在变化时发通知）。
        self.sync_listen_tts_yield();
        true
    }

    /// 同室收音互斥（ADR-0023）：room/both 下麦克风被旁听占用，发言“开始采集”一律不可用。
    /// 状态机里有同一判据兜底；这里用于不经状态机的入口（云端腿、关闭态三选一）。
    fn room_mic_block(&self) -> Option<BusyReason> {
        self.cfg.step.room_mic_block()
    }

    fn reject_room_mic(&mut self, reason: BusyReason) {
        self.notify(Notice::Ui(UiEvent::HotkeyBusy { reason }));
    }

    /// 云端发言腿被挂起时的拦截原因（M10-A）：
    /// - 尚未完成首次告知（`mark_pending`）→ `BusyReason::CloudConsent`
    /// - `fallback_local=false` 降级挂起（`LinkPhase::Degraded`）→ `BusyReason::CloudDegraded`
    fn cloud_block_reason(&self) -> Option<BusyReason> {
        if !self.cfg.cloud_speak {
            return None;
        }
        let leg = self.deps.cloud.as_ref()?;
        if !leg.suspended() {
            return None;
        }
        match leg.link_state().phase {
            LinkPhase::Degraded => Some(BusyReason::CloudDegraded),
            _ => Some(BusyReason::CloudConsent),
        }
    }

    fn reject_cloud_suspended(&mut self, reason: BusyReason) {
        self.notify(Notice::Ui(UiEvent::HotkeyBusy { reason }));
    }

    /// 本次发言是否走云端（15b）：配置选云 + 组合根建出了发言云腿 + 该腿当前没有降级回本地。
    /// 初始未启动时腿快照是 `local/idle`（不是降级），仍应按云端处理——否则第一次按键会误走本地 TTS。
    fn cloud_mode(&self) -> bool {
        if !self.cfg.cloud_speak {
            return false;
        }
        let Some(leg) = self.deps.cloud.as_ref() else {
            return false;
        };
        let s = leg.link_state();
        s.scheme == Scheme::Cloud || s.phase == LinkPhase::Idle
    }

    /// 云端按住/确认等待期间旁听朗读让路（票 12）：与本地 `pauses_listen_tts`
    /// （Capturing/Locked/AwaitConfirm）对齐——采集开或确认面板挂着即让路，其余恢复。
    /// 松手到确认弹板之间允许短暂恢复，与本地 Capturing→Translating→AwaitConfirm 的缝隙一致。
    fn sync_listen_tts_yield(&mut self) {
        let want = self.cloud_capturing || self.cloud_live || self.cloud_pending.is_some();
        if want == self.listen_tts_yielded {
            return;
        }
        self.listen_tts_yielded = want;
        self.notify(Notice::ListenTtsPaused(want));
    }

    /// 开始云端采集：只开麦克风，**不**派发本地 `PressStart`。本地状态机保持 Idle，
    /// 松键时不会因为空录音产生 `AsrEmpty`「没听清」，也不会启动本地 TTS。
    fn start_cloud_capture(&mut self) {
        if self.cloud_capturing {
            return;
        }
        // M10-A：云端腿挂起（待告知 / 无回退降级）时绝对不开麦。
        if self.cloud_block_reason().is_some() {
            return;
        }
        // 票 79：静音/全停期间云端也不得开始上行（与本地 `PressStart` 的闸一致）。
        if self.st.speak_muted || self.st.output_locked {
            return;
        }
        self.cloud_capturing = true;
        self.mic_ready_sent = false;
        self.cloud_fed = false;
        self.cloud_waiting = None;
        // P1-2：采集一开始就置「发言忙」，直通立即让路——不等 1s 按键守卫过期。
        if let Some(g) = self.deps.cloud_gate.as_ref() {
            g.set_capture(true);
        }
        self.notify(Notice::Capture(true));
    }

    fn stop_cloud_capture(&mut self) {
        self.cloud_live = false;
        if !self.cloud_capturing {
            return;
        }
        self.cloud_capturing = false;
        if let Some(g) = self.deps.cloud_gate.as_ref() {
            // 译音还在播时 `active()` 仍为真，gate 自己维持忙直到本句播完。
            g.set_capture(false);
        }
        self.notify(Notice::Capture(false));
    }

    /// 云端确认是否生效（票 79）：`speak.confirm` 只对单次路生效；live 按既有口径无确认窗口。
    fn cloud_confirm_on(&self) -> bool {
        self.cfg.step.confirm && self.cfg.step.trigger != Trigger::Live
    }

    /// 云端一句定稿：确认开启且当前可确认时弹面板；否则译音已在放行，不另做动作。
    /// 被静音/全停/其它句占着（非 Idle）时丢弃暂存译音，绝不在用户没确认时出声。
    fn enter_cloud_confirm(&mut self, cp: CloudPending) {
        if !self.cloud_confirm_on() {
            return;
        }
        if self.st.speak_muted || self.st.output_locked {
            self.discard_cloud_voice();
            return;
        }
        if self.st.phase != Phase::Idle || !self.cloud_mode() {
            if let Some(g) = self.deps.cloud_gate.as_ref() {
                g.discard_utt(cp.utt_id.0);
            }
            return;
        }
        self.pending = Some(Pending {
            src: cp.src.clone(),
            dst: cp.dst.clone(),
            engine: None,
        });
        self.cloud_pending = Some(cp);
        let utt = self
            .cloud_pending
            .as_ref()
            .map_or(UtteranceId(0), |p| p.utt_id);
        self.dispatch(Event::CloudConfirmReady { utt_id: utt });
        // 状态机没接（被闸/非 Idle）：只撤掉本句暂存，别误清其它句。
        if self.st.phase != Phase::AwaitConfirm {
            self.discard_cloud_confirm(Some(utt));
        }
    }

    /// 松手后把按住期间已到的定稿补弹确认（票 79）。
    fn flush_cloud_final(&mut self) {
        if self.cloud_capturing {
            return;
        }
        if let Some(cp) = self.cloud_waiting.take() {
            self.enter_cloud_confirm(cp);
        }
    }

    /// 丢弃云端暂存译音（不写虚拟麦、不落库）；有挂着的确认句时通知状态机撤行。
    fn discard_cloud_voice(&mut self) {
        self.cloud_waiting = None;
        self.cloud_fed = false;
        let cp = self.cloud_pending.take();
        if cp.is_some() {
            self.pending = None;
        }
        if let Some(g) = self.deps.cloud_gate.as_ref() {
            g.discard();
        }
        if let Some(cp) = cp {
            self.dispatch(Event::CloudDiscard { utt_id: cp.utt_id });
        }
    }

    /// 放弃当前云端确认句并回到空闲（发 `Discarded`，前端撤行）。
    fn discard_cloud_confirm(&mut self, utt_id: Option<UtteranceId>) {
        let Some(cp) = self.cloud_pending.take() else {
            return;
        };
        if utt_id.is_some_and(|u| u != cp.utt_id) {
            // 不是当前句：放回去，避免误伤。
            self.cloud_pending = Some(cp);
            return;
        }
        self.pending = None;
        self.cloud_fed = false;
        if let Some(g) = self.deps.cloud_gate.as_ref() {
            g.discard_utt(cp.utt_id.0);
        }
        self.dispatch(Event::CloudDiscard { utt_id: cp.utt_id });
    }

    /// 停止云端采集并把这一轮所有暂存/确认状态清掉（静音、全停、会话结束用）。
    fn abort_cloud_speak(&mut self) {
        self.stop_cloud_capture();
        self.discard_cloud_voice();
    }

    /// 把重采样后的 16k 单声道帧转成 `pcm_s16le` 喂发言云腿。不进门控、不进本地 ASR。
    fn feed_cloud(&mut self) {
        let Some(leg) = self.deps.cloud.as_ref() else {
            return;
        };
        let pcm: Vec<i16> = self
            .mic_out
            .iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
            .collect();
        if !pcm.is_empty() {
            leg.feed_audio(&pcm);
            // 票 79：真的送出过音频才认这一轮定稿；建连/热身阶段的空回合不弹确认。
            if self.cloud_capturing {
                self.cloud_fed = true;
            }
        }
    }

    /// 云端一句定稿（由运行时桥从云腿 `subtitle_final{speak}` 转入）。
    /// 确认开启时暂存并进入确认；按住期间先排队，松手后再弹（不打断说话）。
    fn on_cloud_final(
        &mut self,
        utt_id: u64,
        src: String,
        dst: Option<String>,
        source: SpeakSource,
    ) {
        if !self.cloud_mode() {
            return;
        }
        // 静音/全停：直接丢弃，绝不提示也不出声。
        if self.st.speak_muted || self.st.output_locked {
            if let Some(g) = self.deps.cloud_gate.as_ref() {
                g.discard();
            }
            return;
        }
        if !self.cloud_confirm_on() {
            return;
        }
        let Some(dst) = dst else {
            // 译文缺失：只丢弃这一句，不得清掉正在等确认的前一句。
            if let Some(g) = self.deps.cloud_gate.as_ref() {
                g.discard_utt(utt_id);
            }
            return;
        };
        // 没有真正送出音频的定稿（建连/热身）不弹确认。
        if !self.cloud_fed && !self.cloud_capturing && !self.cloud_live {
            if let Some(g) = self.deps.cloud_gate.as_ref() {
                g.discard_utt(utt_id);
            }
            return;
        }
        let cp = CloudPending {
            utt_id: UtteranceId(utt_id),
            src,
            dst,
            source,
        };
        if self.cloud_capturing {
            // 按住期间到句：先记最老一句，松手后补弹；多句只留第一句（仅按句丢弃第 2+ 句，绝不波及第 1 句）。
            if self.cloud_waiting.is_none() {
                self.cloud_waiting = Some(cp);
            } else if let Some(g) = self.deps.cloud_gate.as_ref() {
                g.discard_utt(utt_id);
            }
            return;
        }
        self.enter_cloud_confirm(cp);
    }

    fn on_input(&mut self, input: Input) {
        match input {
            Input::HotkeyPressed { now_ms } => {
                // 上一次松键的尾音宽限还没到：先把上一句收尾（音频已收进本段），再处理这次按下。
                if let Some((_, held_ms)) = self.pending_release.take() {
                    if self.cloud_capturing {
                        self.stop_cloud_capture();
                        self.flush_cloud_final();
                    } else {
                        self.dispatch(Event::PressRelease { held_ms });
                    }
                }
                // 运行关着按说话热键：默认不采集、就地提示；只有 `hotkeys.auto_open_run=true` 才自动开运行（U-36）。
                if !matches!(self.cfg.step.trigger, Trigger::Live | Trigger::Off)
                    && !self.run_may_start(true)
                {
                    return;
                }
                // M10-A：云端发言腿挂起（待首次告知 / fallback_local=false 降级）时，按住/切一下绝不开麦、绝不滑进本地 TTS。
                if !matches!(self.cfg.step.trigger, Trigger::Live | Trigger::Off) {
                    if let Some(reason) = self.cloud_block_reason() {
                        if self.cloud_capturing {
                            self.abort_cloud_speak();
                        }
                        self.reject_cloud_suspended(reason);
                        return;
                    }
                }
                // 同室收音互斥（ADR-0023）：room/both 下麦克风被旁听占用。只拦“开始采集”的按下：
                // 本地 Locked/Capturing 的再按是结束（放行）；云端按住/切一下只有未在采集时才是“开始”。
                let starts_room_blocked = match self.cfg.step.trigger {
                    Trigger::Hold | Trigger::Toggle if self.cloud_mode() => !self.cloud_capturing,
                    Trigger::Hold | Trigger::Toggle => {
                        matches!(self.st.phase, Phase::Idle | Phase::AwaitConfirm)
                    }
                    Trigger::Live | Trigger::Off => false,
                };
                if starts_room_blocked {
                    if let Some(reason) = self.room_mic_block() {
                        self.reject_room_mic(reason);
                        return;
                    }
                }
                if let Some(PttSignal::Pressed) = self.ptt.on_pressed(now_ms) {
                    // 15b：发言方向走云端 → 麦克风直接上云，本地 ASR/翻译/TTS 全不启动
                    // （避免双份出声；也不派发 PressStart，松键不会误报「没听清」）。
                    if self.cloud_mode() && self.cfg.step.trigger != Trigger::Off {
                        // 票 79：确认面板还挂着时再按发言键 = 放弃上一句、开始新一句（与本地「新句顶替」一致）。
                        if self.cloud_pending.is_some() {
                            self.discard_cloud_confirm(None);
                        }
                        match self.cfg.step.trigger {
                            Trigger::Hold => self.start_cloud_capture(),
                            Trigger::Toggle => {
                                if self.cloud_capturing {
                                    self.stop_cloud_capture();
                                } else {
                                    self.start_cloud_capture();
                                }
                            }
                            // 一直说由 `LiveToggle` 开关，按下键本身不动作。
                            Trigger::Live | Trigger::Off => {}
                        }
                        return;
                    }
                    // T1：按键瞬间按发言方向（译文语言）预热本地 TTS。按键到松手有几百毫秒到数秒窗口，
                    // 松手后的首句不再吃冷加载；预热失败不影响合成路径（见 `TtsHub::warm_lang`）。
                    self.deps.tts.warm_lang(&self.cfg.dst_lang);
                    match self.cfg.step.trigger {
                        Trigger::Hold => {
                            self.dispatch(Event::PressStart);
                        }
                        Trigger::Toggle => {
                            // Idle 的首次按下是“开始”，held 恒为 0 并记起点；之后的按下用起点算时长。
                            let held = if self.st.phase == Phase::Idle {
                                self.toggle_start_ms = now_ms;
                                0
                            } else {
                                now_ms.saturating_sub(self.toggle_start_ms)
                            };
                            self.dispatch(Event::Toggle {
                                held_ms: u32::try_from(held).unwrap_or(u32::MAX),
                            });
                        }
                        Trigger::Live | Trigger::Off => {}
                    }
                }
            }
            Input::HotkeyReleased { now_ms } => {
                let sig = self.ptt.on_released(now_ms);
                self.on_release_signal(sig);
            }
            Input::Tick { now_ms, held } => {
                // 只有 hold 模式的 PttTracker 才需要按住态；其它模式（live/toggle）的事件不走它。
                let held = if self.cfg.step.trigger == Trigger::Hold {
                    held
                } else {
                    None
                };
                let sig = self.ptt.poll(now_ms, held);
                self.on_release_signal(sig);
            }
            Input::ReleaseDue { token } => {
                if let Some(held_ms) = take_release_due(&mut self.pending_release, token) {
                    if self.cloud_capturing {
                        self.stop_cloud_capture();
                        self.flush_cloud_final();
                    } else {
                        self.dispatch(Event::PressRelease { held_ms });
                    }
                }
            }
            Input::MicFrame {
                samples,
                sample_rate,
                channels,
            } => self.on_mic_frame(&samples, sample_rate, channels),
            Input::CloudFinal {
                utt_id,
                src,
                dst,
                source,
            } => self.on_cloud_final(utt_id, src, dst, source),
            Input::Confirm { utt_id, text_dst } => {
                self.on_confirm(utt_id, text_dst);
                // 本句音色/语速覆盖只在这一次发送里有效（`StartTts` 在上面的 dispatch 里同步消费过了）。
                self.utt_override = None;
            }
            Input::Discard { utt_id } => {
                self.utt_override = None;
                if self.cloud_pending.is_some() {
                    self.discard_cloud_confirm(utt_id);
                    return;
                }
                if let Some(waiting) = self.cloud_waiting.take() {
                    if utt_id.is_some_and(|u| u != waiting.utt_id) {
                        self.cloud_waiting = Some(waiting);
                        return;
                    }
                    if let Some(g) = self.deps.cloud_gate.as_ref() {
                        g.discard_utt(waiting.utt_id.0);
                    }
                    return;
                }
                if self.live_hold.is_empty() {
                    if let Some(utt_id) = utt_id.or(self.st.utt) {
                        self.dispatch(Event::ConfirmDiscard { utt_id });
                    }
                } else {
                    self.release_hold(None, true);
                }
            }
            Input::OffPromptOpen => self.on_off_prompt_open(),
            Input::OffPromptChoose(choice) => self.on_off_prompt_choose(choice),
            Input::Preview(ctx) => self.start_preview(ctx),
            Input::ToneStart(ack) => {
                self.cancel_preview();
                // 与试听同一套「试听优先」：测试音期间旁听朗读让路，结束后续播。
                self.notify(Notice::PreviewTtsPaused(true));
                let _ = ack.send(());
            }
            Input::ToneEnd => self.notify(Notice::PreviewTtsPaused(false)),
            Input::RetryFailed(ctx) => {
                // 重发是用户显式动作：本条失败上下文用完即清，新一句开始时再清（见 `dispatch`）。
                *self
                    .retryable
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                self.mic_fail_ctx = None;
                self.utt_override = None;
                self.pending = Some(Pending {
                    src: ctx.src.0.clone(),
                    dst: ctx.dst.as_ref().map(|d| d.0.clone()).unwrap_or_default(),
                    engine: None,
                });
                self.tr_src = ctx.src.0;
                self.dispatch(Event::RetryFailed {
                    utt_id: UtteranceId(ctx.utt_id),
                    text_src: self.tr_src.clone(),
                    text_dst: ctx.dst.map(|d| d.0),
                });
            }
            Input::SetUttOverride(o) => {
                self.utt_override = (!o.is_empty()).then_some(o);
                self.publish_previewable();
            }
            Input::Backtranslate { utt_id, text } => self.spawn_backtranslate(utt_id, text.0),
            Input::Rerecord { utt_id } => {
                self.utt_override = None;
                if self.live_hold.is_empty() {
                    if let Some(utt_id) = utt_id.or(self.st.utt) {
                        self.dispatch(Event::ConfirmRerecord { utt_id });
                    }
                } else {
                    // 模式 B 确认窗口：丢弃队首（只留字幕不朗读）；连续监听本来就在继续，不需要另开录音。
                    self.release_hold(None, true);
                }
            }
            Input::Retranslate { utt_id, text_src } => {
                self.utt_override = None;
                if let Some(utt_id) = utt_id.or(self.st.utt) {
                    self.dispatch(Event::Retranslate { utt_id, text_src });
                }
            }
            Input::Cancel => {
                self.utt_override = None;
                // 票 79：云端采集/确认中的取消 = 停上行 + 丢弃暂存译音（不进虚拟麦）。
                if self.cloud_capturing
                    || self.cloud_live
                    || self.cloud_pending.is_some()
                    || self.cloud_waiting.is_some()
                {
                    self.abort_cloud_speak();
                    return;
                }
                self.dispatch(Event::Cancel);
            }
            Input::StopPlayback => {
                self.dispatch(Event::StopPlayback);
            }
            Input::PanicStop => {
                // 票 79：全停必须连云端一起停——停上行、丢弃暂存/确认句，之后不得自动恢复上传。
                self.abort_cloud_speak();
                // 用户按了全停：之前排队中的“开一直说”作废；解锁后由 `resume_auto_after_user_resume` 统一恢复。
                self.auto_live_resume_pending = false;
                self.dispatch(Event::PanicStop);
                // V2（G08）：全停保持到用户明确恢复——⌃⌥X 再按/[恢复]/`cmd.stop.resume`/打字发送都会解锁，
                // `speak.trigger=off`（全新安装默认「不翻译」）也不再“立即解锁”，否则全停形同虚设、`prev` 快照无从还原。
            }
            Input::OutputUnlock => {
                self.dispatch(Event::OutputUnlock);
                self.resume_auto_after_user_resume();
            }
            Input::External(ev) => {
                self.dispatch(*ev);
            }
            Input::Configure(c) => self.reconfigure(*c),
            Input::AttachEvents(e) => self.events = Some(e.0),
            Input::RunChanged { enabled } => self.apply_run_flag(enabled),
            Input::PeerSpeech { dur_ms } => {
                self.dispatch(Event::PeerSpeech { dur_ms });
            }
            Input::Replay => {
                // 没有可重播的译音（未说过/已被取消或会话结束清空）：不进入 Outputting。
                if self.last_played.is_some() && self.run_may_start(false) {
                    self.dispatch(Event::ReplayLast);
                }
            }
            Input::ReplayUtt { utt_id } => {
                // 只重播已出声过的句（译音缓存里有）；重播后它成为“上一句”。
                let samples = if self.run_may_start(false) {
                    self.played
                        .iter()
                        .find(|(id, _)| *id == utt_id)
                        .map(|(_, samples)| samples.clone())
                } else {
                    None
                };
                if let Some(samples) = samples {
                    let prev = self.last_played.replace(samples);
                    let before = self.st.phase;
                    self.dispatch(Event::ReplayLast);
                    // 状态机拒绝（非 Idle/输出被锁）时恢复原来的“上一句”。
                    if self.st.phase == before {
                        self.last_played = prev;
                    }
                }
            }
            Input::LiveToggle => {
                if self.cfg.step.trigger != Trigger::Live {
                    return;
                }
                // 已在录（本地或云端）：这一按是“停”。
                if self.st.live_active {
                    self.dispatch(Event::LiveStop);
                    return;
                }
                if self.cloud_live || self.cloud_capturing {
                    self.stop_cloud_capture();
                    return;
                }
                // 开启：与 UI 的显式「一直说」共用同一条路（运行总闸/前置门/降级恢复都带可见反馈）。
                self.request_live_start(true);
            }
            Input::LiveResume => {
                // 三态控件点已选中的「一直说」（含字幕窗底栏）：显式重开，不是切换成关闭。
                self.request_live_start(false);
            }
            Input::RetranslatePending => {
                if let (Some(utt_id), Some(p)) = (self.st.utt, &self.pending) {
                    let text_src = p.src.clone();
                    self.dispatch(Event::Retranslate { utt_id, text_src });
                }
            }
            Input::PhraseLive { text } => {
                // 运行关着：不启动翻译/合成/发送（票 10，speak 链路整链不启动）。
                if !self.run_may_start(false) {
                    return;
                }
                // 常用语原文不是麦克风识别结果，不做串音判定（见 on_translated）。
                self.phrase_live_next = true;
                self.dispatch(Event::PhraseLive { text_src: text.0 });
                self.phrase_live_next = false;
            }
            Input::Phrase {
                text_src,
                text_dst,
                risk,
            } => {
                // 运行关着：常用语也不直接合成/发送（票 10）。
                if !self.run_may_start(false) {
                    return;
                }
                // 仅 Idle 才会受理：此时才暂存原文/译文（强制确认面板要用），忙时不得覆盖在途句的 pending。
                let idle = self.st.phase == Phase::Idle;
                if idle {
                    self.pending = Some(Pending {
                        src: text_src.0.clone(),
                        dst: text_dst.0.clone(),
                        engine: None,
                    });
                }
                self.dispatch(Event::QuickPhraseSend {
                    text_src: text_src.0,
                    text_dst: text_dst.0,
                    risk,
                });
                if idle && self.st.phase == Phase::Idle {
                    self.pending = None;
                }
            }
            Input::PeerText { text } => {
                let now = self.now();
                self.ux.note_peer_text(now, &text.0);
            }
            Input::DisclosureAnswer { play } => self.ux.answer_disclosure(play),
            Input::SpeakMute { muted } => {
                // 票 79：静音对云端同样生效——立即停上行并丢弃暂存/确认句（在途确认按放弃处理）。
                if muted {
                    self.abort_cloud_speak();
                    self.auto_live_resume_pending = false;
                }
                self.dispatch(Event::SpeakMute { muted });
                if !muted {
                    self.resume_auto_after_user_resume();
                }
            }
            Input::SpeakMuteToggle => {
                let muted = !self.st.speak_muted;
                if muted {
                    self.abort_cloud_speak();
                    self.auto_live_resume_pending = false;
                }
                self.dispatch(Event::SpeakMute { muted });
                if !muted {
                    self.resume_auto_after_user_resume();
                }
            }
            Input::SessionStart => {
                self.session_active = true;
                // 票 11：「保持关闭」只在一次会议内有效，新会议重新问。
                self.off_prompt_kept = false;
                self.maybe_auto_live();
            }
            Input::SessionEnd => {
                self.abort_cloud_speak();
                if let Ok(mut j) = self.jitter.lock() {
                    j.reset_session();
                }
                self.session_active = false;
                self.auto_live_pending = false;
                self.auto_live_resume_pending = false;
                if !self.live_hold.is_empty() {
                    self.live_hold.clear();
                    self.notify(Notice::ConfirmKeys(false));
                }
                self.ux.session_end();
                self.off_prompt_kept = false;
                self.dispatch(Event::SessionEnd);
                self.play_ctx = None; // R-A5：会话结束不留整句译音
            }
            Input::Shutdown => self.abort_cloud_speak(),
        }
    }

    /// 关闭态按发言热键（票 11）：弹一次性三选一面板，不采集、不请求翻译，也不改 `speak.mode`。
    fn on_off_prompt_open(&mut self) {
        // 「仅此一次」录音中再按一次 = 结束这句（与锁定录音再按同义）。
        if self.once_recording && self.st.phase == Phase::Locked {
            self.once_recording = false;
            self.dispatch(Event::PressStart);
            return;
        }
        // 配置在处理途中切走了：按新模式的既有路径处理，不弹旧面板。
        if self.cfg.step.trigger != Trigger::Off {
            return;
        }
        // 同室收音互斥（ADR-0023）：三选一里「翻译这一句」同样要开麦，面板也不该打开；
        // 未录音时的再按（结束）已在上面的 `once_recording` 分支返回。
        if let Some(reason) = self.room_mic_block() {
            self.reject_room_mic(reason);
            return;
        }
        match self.st.phase {
            Phase::Idle | Phase::AwaitConfirm => {}
            _ => {
                // 在途一句还在处理：沿用「上一句还在处理」提示（不覆盖、不排队）。
                self.dispatch(Event::PressStart);
                return;
            }
        }
        if !self.run_may_start(true) {
            return;
        }
        if self.off_prompt_kept {
            // 票 11：本会话已选「保持关闭」→ 不再弹面板，但按发言键必须有可见反馈（任何时刻都不静默）；
            // 一行 toast 带「重新选择」入口，用户点它可再次打开三选一。面板与 toast 不同时出现。
            if let Some(ev) = self.events.as_ref() {
                ev.toast("speak_off_hold", None);
            }
            return;
        }
        self.notify(Notice::SpeakOffPrompt { show: true });
    }

    /// 一次性三选一的选择（票 11）：`always` 的 `speak.mode=hold` 已由 IPC 侧写入；
    /// 这里只负责收起面板，并按选择开始这一句或本会话不再问。
    fn on_off_prompt_choose(&mut self, choice: OffPromptChoice) {
        self.notify(Notice::SpeakOffPrompt { show: false });
        if choice == OffPromptChoice::Keep {
            self.off_prompt_kept = true;
            return;
        }
        if !self.run_may_start(true) {
            return;
        }
        self.dispatch(Event::OnceStart);
        if self.st.phase == Phase::Locked {
            self.once_recording = true;
        }
    }

    /// 运行总闸是否允许开始一次发言（票 10）：关着时默认拒绝并就地提示「运行已关闭 · 打开面板 › 运行」；
    /// 只有热键触发（`hotkey=true`）且 `hotkeys.auto_open_run=true` 才自动开运行后继续（WC-16 / U-36）。
    fn run_may_start(&mut self, hotkey: bool) -> bool {
        let gate =
            ptt_core::run::hotkey_run_gate(self.cfg.run_enabled, hotkey && self.cfg.auto_open_run);
        match gate {
            ptt_core::run::HotkeyRunGate::Proceed => true,
            ptt_core::run::HotkeyRunGate::EnableThenProceed => {
                let enabled = self.events.as_ref().is_some_and(|e| e.enable_run());
                if enabled {
                    // 组合根写配置并广播 `config://changed`；本次触发随即照常执行（spec/ipc 运行总闸）。
                    self.cfg.run_enabled = true;
                    true
                } else {
                    self.notify(Notice::RunOffPrompt);
                    false
                }
            }
            ptt_core::run::HotkeyRunGate::Refuse => {
                self.notify(Notice::RunOffPrompt);
                false
            }
        }
    }

    /// 用户显式开启「一直说」（票 06，2026-12-03 裁定）：热键 `LiveToggle`、三态控件点已选中的
    /// 「一直说」（`LiveResume`）、切回 auto（`reconfigure`）都走这里。
    ///
    /// 与 `maybe_auto_live` 的区别：那是**自动**拉起，降级/失败后不恢复；这里是**用户明确动作**，
    /// 必须离开降级/失败相位（core `LiveStart` 会清零 `mic_fallback/mic_failed/streak`），
    /// 且任何拦住开启的原因都要有可见反馈（运行总闸/同室收音/云端挂起/模型缺失/静音/全停）。
    fn request_live_start(&mut self, hotkey: bool) -> bool {
        self.auto_live_pending = false;
        self.auto_live_resume_pending = false;
        // 生产里 trigger=Live 由 `speak.mode=auto` 折算而来；这里看 trigger 即可
        // （测试夹具常用 mode=Hold + trigger=Live 只测链路）。
        if self.cfg.step.trigger != Trigger::Live {
            return false;
        }
        if self.st.live_active || self.cloud_live {
            return true;
        }
        if self.st.phase != Phase::Idle {
            // 上一句还在识别/翻译/合成/确认：等它走完再开（一次性）。不抢占在途句（spec §15 A→B）。
            self.auto_live_resume_pending = true;
            return false;
        }
        if !self.run_may_start(hotkey) {
            return false;
        }
        // 静音：常驻「已静音」提示与恢复入口已可见；这里再给一次按键级反馈，绝不静默。
        if self.st.speak_muted {
            self.notify(Notice::Ui(UiEvent::HotkeyBusy {
                reason: BusyReason::Muted,
            }));
            return false;
        }
        // 全停后用户明确开「一直说」= 恢复输出（与按住说话键同口径：PTT 再按解除全停）。
        if self.st.output_locked {
            self.dispatch(Event::OutputUnlock);
        }
        // 15b + M10-A：云端「一直说」——挂起时不得开麦也不得滑进本地 VAD/TTS。
        if self.cloud_mode() || self.cloud_block_reason().is_some() {
            if let Some(reason) = self.cloud_block_reason() {
                self.reject_cloud_suspended(reason);
                return false;
            }
            if let Some(reason) = self.room_mic_block() {
                self.reject_room_mic(reason);
                return false;
            }
            self.cloud_live = true;
            self.start_cloud_capture();
            return true;
        }
        if self.cutter.is_none() {
            // 生产恒定有切句器；缺失时绝不静默（“点了没反应”），出模型缺失横幅与修复入口。
            self.notify(Notice::Banner(ErrorCode::ModelMissing));
            return false;
        }
        // T1：连续发言开始前按发言方向预热本地 TTS（VAD 切句到首句合成之间的窗口）。
        self.deps.tts.warm_lang(&self.cfg.dst_lang);
        // core `LiveStart`：先过完整前置门（麦克风/服务模型/虚拟麦），被拦时出横幅且不开始采集；
        // 通过时清降级/失败事实、开始采集并发 `MicLive`（WD-1：恢复只能经这里）。
        self.dispatch(Event::LiveStart);
        self.st.live_active || self.cloud_live
    }

    /// `run.enabled` 翻转（票 10）：关 → 立即停采集/识别/翻译/合成/发送（LC-1，不“启动后丢弃”）；
    /// 已经在播的句子按 WB-1 只保留已写进虚拟麦的部分并提示「这一句只送出了一部分」。
    fn apply_run_flag(&mut self, enabled: bool) {
        if self.cfg.run_enabled == enabled {
            return;
        }
        self.cfg.run_enabled = enabled;
        if !enabled {
            self.stop_for_run_off();
        } else if self.cfg.mode == ptt_core::SpeakMode::Auto
            && self.cfg.step.trigger == Trigger::Live
            && !self.st.live_active
        {
            // 开运行不自动恢复连续监听/一直说（WD-13）：由用户明确再按一次热键，并给一句提示。
            self.notify(Notice::LiveNotResumed);
        }
    }

    fn stop_for_run_off(&mut self) {
        // 15b：关运行 = 立即停喂并关麦（云端没有本地句可取消，但仍必须停采集、丢弃暂存/确认句）。
        self.abort_cloud_speak();
        let prior = self.st.phase;
        if prior == Phase::Idle {
            if self.st.live_active {
                self.dispatch(Event::LiveStop);
            }
            return;
        }
        let partial = prior == Phase::Outputting;
        self.dispatch(Event::Cancel);
        self.notify(if partial {
            Notice::RunPartialDiscarded
        } else {
            Notice::RunDiscarded
        });
    }

    /// 应用新的配置快照。`PttTracker`（按住状态机）与在途句的状态不动；目标语言变化时刷新读法风格。
    fn reconfigure(&mut self, c: SpeakCfg) {
        let run_before = self.cfg.run_enabled;
        let room_blocked_before = self.cfg.step.room_mic_block().is_some();
        let room_blocked_after = c.step.room_mic_block().is_some();
        if c.dst_lang != self.cfg.dst_lang {
            self.ux.set_dst(&c.dst_lang);
        }
        // 模式 B→A：先让进行中的连续监听收尾（`StopCapture` 要按连续模式的旧配置把切句器里的半句吐出来），再换配置。
        let mode_changed = self.cfg.mode != c.mode;
        let leaving_auto =
            self.cfg.mode == ptt_core::SpeakMode::Auto && c.mode != ptt_core::SpeakMode::Auto;
        let entering_auto =
            self.cfg.mode != ptt_core::SpeakMode::Auto && c.mode == ptt_core::SpeakMode::Auto;
        if mode_changed {
            // 2026-12-03 用户裁定「几个模式切换状态也要清理切换」：上一模式无意义的运行态一律清掉，
            // 不复用旧模式的残留（否则切回一直说会被 `mic_failed/mic_fallback` 静默挡住）。
            self.auto_live_pending = false;
            self.auto_live_resume_pending = false;
            self.once_recording = false;
            self.dispatch(Event::LiveReset);
        }
        if leaving_auto {
            if self.st.live_active {
                self.dispatch(Event::LiveStop);
            }
            // 云端一直说也随模式离开停掉：否则切到按住说话后麦克风仍持续上云（用户裁定：切模式清状态）。
            if self.cloud_live || self.cloud_capturing {
                self.stop_cloud_capture();
            }
        }
        let ptt = self.cfg.ptt;
        let vad_changed = c.vad != self.cfg.vad;
        if c.hotwords != self.cfg.hotwords || c.hotwords_pinyin != self.cfg.hotwords_pinyin {
            (self.corrector, self.prompt_hotwords) = build_hotwords(&c);
        }
        self.cfg = SpeakCfg { ptt, ..c };
        if room_blocked_after {
            // 同室收音互斥（ADR-0023）：切到 room/both 立即停连续发言（本地/云端），在途单句不打断。
            self.auto_live_pending = false;
            if self.st.live_active {
                self.dispatch(Event::LiveStop);
            }
            if self.cloud_live {
                self.stop_cloud_capture();
            }
        }
        // 15b：运行中把发言方案切回本地 → 立刻停云采集，下一次按键走本地链路。
        // （本地→云端的腿在 `compose` 时按启动配置建；运行中新建腿不在本卡范围，需重启生效。）
        if !self.cfg.cloud_speak {
            self.stop_cloud_capture();
        }
        if run_before && !self.cfg.run_enabled {
            // 配置热更新可能先于 `Input::RunChanged` 到达：这里同样立即停（`apply_run_flag` 到时是幂等的）。
            self.stop_for_run_off();
        }
        if let Ok(mut j) = self.jitter.lock() {
            j.set_base(self.cfg.jitter_ms);
        }
        if vad_changed {
            // 切句器在 `new` 里已从 `deps` 移到 `self.cutter`（`deps.cutter` 恒为 None，旧写法热更新从不生效）。
            if let Some(cut) = self.cutter.as_mut() {
                cut.reconfigure(&self.cfg.vad);
            }
        }
        if entering_auto {
            // 用户切回「一直说」= 显式开启（不是自动拉起）：即便之前降级/失败也必须真正开始；
            // 被运行总闸/前置门拦住时给出可见反馈（`request_live_start` 内统一处理）。
            // 不在会话中保持既有语义（会话开始再开），避免在会议外突然常开麦克风。
            if !self.session_active {
                self.auto_live_pending = false;
            } else if self.st.phase == Phase::Idle {
                self.request_live_start(false);
            } else {
                self.auto_live_resume_pending = true;
            }
        }
        if room_blocked_before && !room_blocked_after && self.cfg.mode == ptt_core::SpeakMode::Auto
        {
            // 切回 system：自动模式恢复连续发言（从头开始，不追补）；忙则等回 Idle 再开。
            if self.st.phase == Phase::Idle {
                self.maybe_auto_live();
            } else {
                self.auto_live_pending = true;
            }
        }
    }

    /// 模式 B：会话中且空闲 → 自动开始连续监听（等价于按一次 live 开关）。不抢占录音中的单句；
    /// 静音/一键全停锁定期间不自动开始（那是用户的明确意图）。
    fn maybe_auto_live(&mut self) {
        self.auto_live_pending = false;
        if self.cfg.run_enabled
            && self.cfg.mode == ptt_core::SpeakMode::Auto
            && self.cfg.step.trigger == Trigger::Live
            && self.session_active
            && self.cutter.is_some()
            && !self.st.live_active
            // 票 15（S5 / WC-5 / U-02）：降级或失败后**不自动恢复一直说**，只能由用户重新开。
            && !self.st.mic_fallback
            && !self.st.mic_failed
            && !self.st.speak_muted
            && !self.st.output_locked
            && self.st.phase == Phase::Idle
            // 同室收音互斥（ADR-0023）：听源 room/both 时不自动开始连续发言（也不给无动作的忙碌提示）。
            && self.room_mic_block().is_none()
        {
            self.dispatch(Event::LiveStart);
        }
    }

    /// 模式 B：用户明确“取消静音/恢复输出”后，连续监听要接着开（静音与一键全停会把它停掉，
    /// 之后没有人再按开关键，B 就成了“看着开着、实际不听”）。仍在忙就等回到 Idle 再开（一次性）。
    fn resume_auto_after_user_resume(&mut self) {
        if self.cfg.mode != ptt_core::SpeakMode::Auto || !self.session_active {
            return;
        }
        if self.st.phase == Phase::Idle {
            self.maybe_auto_live();
        } else {
            self.auto_live_pending = true;
        }
    }

    /// 模式 B 逐句语种判定：已是目标语言 → 跳过翻译（返回 true）；判不准 → 照常翻译并给一次轻提示。
    fn live_skip_translate(&mut self, utt: UtteranceId, text: &str) -> bool {
        if self.cfg.mode != ptt_core::SpeakMode::Auto {
            return false;
        }
        if self.cfg.per_sentence {
            // 逐句判方向（G38）：引擎内置标签优先（09c），其次语种统计模型 + `lang.uncertain`。live 句已在途、不能丢，
            // `drop` 在这里退化为“照常翻译并提示”（已登记，见 git 历史）。
            return match lang_dir::decide_text_labeled(
                text,
                self.lang_of(utt),
                &self.cfg.src_lang,
                &self.cfg.dst_lang,
                self.cfg.lang_uncertain,
            ) {
                lang_dir::Decision::Passthrough => true,
                lang_dir::Decision::Translate => false,
                lang_dir::Decision::TranslateAndHint | lang_dir::Decision::Drop => {
                    if self.hint_gate.should_show(self.now()) {
                        self.notify(Notice::LangHint {
                            expected: self.cfg.src_lang.0.to_string(),
                            detected: self.cfg.dst_lang.0.to_string(),
                            swap: false,
                        });
                    }
                    false
                }
            };
        }
        match ptt_core::classify_sentence(text, &self.cfg.src_lang, &self.cfg.dst_lang) {
            ptt_core::SentenceLang::Target => {
                // 旁路不翻译本身是对的（已是对方语言）；但若其实是“我的语言”设反了，用户会整场把原话发出去，
                // 所以同样给一次（30s 冷却）带 [互换] 的提示（N-200）。
                if self.hint_gate.should_show(self.now()) {
                    self.notify(Notice::LangHint {
                        expected: self.cfg.src_lang.0.to_string(),
                        detected: self.cfg.dst_lang.0.to_string(),
                        swap: true,
                    });
                }
                true
            }
            ptt_core::SentenceLang::Mine => false,
            ptt_core::SentenceLang::Uncertain => {
                if self.hint_gate.should_show(self.now()) {
                    self.notify(Notice::LangHint {
                        expected: self.cfg.src_lang.0.to_string(),
                        detected: self.cfg.dst_lang.0.to_string(),
                        swap: false,
                    });
                }
                false
            }
        }
    }

    /// live 一句译文（或同语种旁路的原文）就绪：直接放行；开了确认窗口则先进窗口等用户/计时。
    fn on_live_translated(&mut self, tag: Tag, src: &str, text: String, engine: Option<String>) {
        let now = self.now();
        let risk = self
            .ux
            .is_crosstalk(now, src)
            .then_some(RiskReason::CrossTalk);
        if let Some(e) = self.live_sent.get_mut(&tag.utt) {
            e.dst = Some(text.clone());
        }
        self.remember_live_retry(tag.utt, src, &text);
        let win = self.cfg.auto_confirm_s;
        let windowed = win > 0.0
            && self.cfg.mode == ptt_core::SpeakMode::Auto
            && risk.is_none()
            && self.cfg.step.speak_output.has_voice();
        if !windowed {
            self.dispatch(Event::TrOk {
                utt_id: tag.utt,
                text,
                risk,
            });
            return;
        }
        let was_empty = self.live_hold.is_empty();
        self.live_hold.push_back(LiveHold {
            src: src.to_string(),
            tag,
            text,
            engine,
            risk,
        });
        if was_empty {
            self.show_hold_head();
            self.notify(Notice::ConfirmKeys(true));
        }
        let (tok, tx) = (self.job.clone(), self.tx.clone());
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis((win * 1000.0) as u64)) => {
                    let _ = tx.send(Msg::HoldExpire(tag));
                }
                () = tok.cancelled() => {}
            }
        });
    }

    /// 把确认窗口队首那句发给既有确认面板（只读展示 + 可编辑/取消）。
    fn show_hold_head(&mut self) {
        if let Some(h) = self.live_hold.front() {
            let (est_seconds, voice, rate) = self.confirm_extras(&h.text);
            self.notify(Notice::ConfirmRequest {
                utt_id: h.tag.utt,
                src: SecretText(h.src.clone()),
                dst: SecretText(h.text.clone()),
                engine: h.engine.clone(),
                forced: None,
                highlights: Vec::new(),
                est_seconds,
                voice,
                rate,
            });
        }
    }

    /// 放行确认窗口里的一句：队首（面板操作）或指定句（计时到）。`discard`=用户取消：只留字幕不朗读。
    fn release_hold(&mut self, edited: Option<String>, discard: bool) {
        let Some(h) = self.live_hold.pop_front() else {
            return;
        };
        self.release_hold_entry(h, edited, discard);
    }

    fn release_hold_utt(&mut self, utt: UtteranceId) {
        if let Some(i) = self.live_hold.iter().position(|h| h.tag.utt == utt) {
            if let Some(h) = self.live_hold.remove(i) {
                self.release_hold_entry(h, None, false);
            }
        }
    }

    fn release_hold_entry(&mut self, h: LiveHold, edited: Option<String>, discard: bool) {
        let text = edited.filter(|t| !t.trim().is_empty()).unwrap_or(h.text);
        if let Some(e) = self.live_sent.get_mut(&h.tag.utt) {
            e.dst = Some(text.clone());
        }
        self.remember_live_retry(h.tag.utt, &h.src, &text);
        if self.live_hold.is_empty() {
            self.notify(Notice::ConfirmKeys(false));
        } else {
            self.show_hold_head();
        }
        self.dispatch(Event::TrOk {
            utt_id: h.tag.utt,
            text,
            risk: if discard {
                Some(RiskReason::Discarded)
            } else {
                h.risk
            },
        });
    }

    fn on_release_signal(&mut self, sig: Option<PttSignal>) {
        if let Some(PttSignal::Released { held_ms, .. }) = sig {
            // 15b：云端按住说话——松键停喂并关麦；尾音宽限与本地同一套（保持采集到宽限到期）。
            if self.cloud_capturing && self.cfg.step.trigger == Trigger::Hold {
                self.lat_t0 = Some(tokio::time::Instant::now());
                if self.cfg.tail_grace_ms == 0 {
                    self.stop_cloud_capture();
                    self.flush_cloud_final();
                    return;
                }
                self.release_token = self.release_token.wrapping_add(1);
                let token = self.release_token;
                self.pending_release = Some((token, held_ms));
                let tx = self.tx.clone();
                let grace = Duration::from_millis(u64::from(self.cfg.tail_grace_ms));
                tokio::spawn(async move {
                    tokio::time::sleep(grace).await;
                    let _ = tx.send(Msg::In(Input::ReleaseDue { token }));
                });
                return;
            }
            if self.cfg.step.trigger == Trigger::Hold {
                self.lat_t0 = Some(tokio::time::Instant::now());
                tracing::info!(target: "ptt::speak", stage = "latency_speak_release", ms = held_ms, "latency");
                // Cicada `SpeakEngine.pressEnded`：松键后再留 0.25s 麦，尾音仍收进本段。
                // 宽限为 0（测试夹具）时与旧行为一致，立即收尾。
                if self.cfg.tail_grace_ms == 0 {
                    self.dispatch(Event::PressRelease { held_ms });
                    return;
                }
                self.release_token = self.release_token.wrapping_add(1);
                let token = self.release_token;
                self.pending_release = Some((token, held_ms));
                let tx = self.tx.clone();
                let grace = Duration::from_millis(u64::from(self.cfg.tail_grace_ms));
                tokio::spawn(async move {
                    tokio::time::sleep(grace).await;
                    let _ = tx.send(Msg::In(Input::ReleaseDue { token }));
                });
            }
        }
    }

    /// 释放/收尾类输入会结束本次采集：先把已排队的麦克风帧按采集顺序交给 `on_mic_frame`，
    /// 避免 `rx` 的 `biased` 优先级让释放越过尾音（main 上两者同一条通道，天然有序）。
    fn drain_queued_mic_frames(&mut self) {
        while let Some(f) = self.mic_frames.pop() {
            self.on_mic_frame(&f.samples, f.sample_rate, f.channels);
        }
    }

    fn on_mic_frame(&mut self, samples: &[f32], sample_rate: u32, channels: u16) {
        #[cfg(test)]
        {
            self.mic_frames_seen += 1;
        }
        // 运行关着：麦克风采样一律不进链路（票 10，关运行 = 不采集，不是采集后丢弃）。
        if !self.cfg.run_enabled {
            return;
        }
        let mut mono = audio::downmix_mono(samples, channels);
        let cloud = self.cloud_mode();
        let cloud_blocked = self.cloud_block_reason().is_some();
        // 方案在采集途中降级/切回本地，或云腿挂起（待告知 / 无回退降级）：立即停云端采集，不喂云腿也不滑进本地链路。
        if (!cloud || cloud_blocked) && (self.cloud_capturing || self.cloud_live) {
            self.abort_cloud_speak();
        }
        if cloud_blocked {
            return;
        }
        let now = self.now();
        let (raw_peak, raw_sq) = if !cloud && self.capturing {
            peak_and_sq(&mono)
        } else {
            (0.0, 0.0)
        };
        // 回声门控：播放期间及冷却内置零（保持时间轴连续）。发言方向云端不经过扬声器（译音进虚拟麦），
        // 不存在回声回灌路径，故不套本地门控（否则旁听/本地播放的冷却会误吞发言人音频）。
        let gate_muted = if !cloud {
            self.deps.gate.gate_samples(GatePath::Mic, &mut mono, now)
        } else {
            false
        };
        if !cloud && self.capturing {
            let (gated_peak, gated_sq) = peak_and_sq(&mono);
            self.capture_diag.record_frame(
                raw_peak,
                raw_sq,
                gated_peak,
                gated_sq,
                mono.len(),
                gate_muted,
            );
        }
        if self
            .mic_rs
            .as_ref()
            .is_none_or(|r| r.in_rate() != sample_rate)
        {
            self.mic_rs = audio::StreamResampler::new(sample_rate, ASR_RATE, 20).ok();
        }
        let Some(rs) = self.mic_rs.as_mut() else {
            return;
        };
        self.mic_out.clear();
        rs.process(&mono, &mut self.mic_out);
        if cloud {
            // 票 79：静音/全停对云端同样生效——正在采集的立即停上行，本帧不送。
            if self.st.speak_muted || self.st.output_locked {
                if self.cloud_capturing || self.cloud_live {
                    self.abort_cloud_speak();
                }
                return;
            }
            // 15b：只喂云腿；不累积本地录音、不跑 VAD/ASR、不进前导环。
            if self.cloud_capturing || self.cloud_live {
                // P2（票 79）：云端采集同样要有「麦克风就绪」反馈，取本次采集的第一块时发一次。
                if !self.mic_ready_sent {
                    self.mic_ready_sent = true;
                    self.notify(Notice::MicReady);
                }
                self.feed_cloud();
            }
            return;
        }
        if !self.capturing {
            // 麦克风常开（直通）时按键前的帧先留在前导环里，`StartCapture` 时并入本次录音（N-050）。
            self.push_pre_roll();
            return;
        }
        if !self.mic_ready_sent {
            self.mic_ready_sent = true;
            if let Some(t0) = self.press_t0.take() {
                let ms = u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX);
                tracing::info!(target: "ptt::speak", stage = "latency_speak_mic_first_block", ms, "latency");
            }
            self.notify(Notice::MicReady);
        }
        self.push_capture();
    }

    /// 未采集时把本帧（已重采样到 16kHz）追加到前导环，只留最近 [`PRE_ROLL_MS`]。
    fn push_pre_roll(&mut self) {
        self.pre_roll.extend_from_slice(&self.mic_out);
        if self.pre_roll.len() > PRE_ROLL_SAMPLES {
            let cut = self.pre_roll.len() - PRE_ROLL_SAMPLES;
            self.pre_roll.drain(..cut);
        }
        self.pre_roll_ms = Some(self.now());
    }

    /// 取走前导环；太久没有新帧（麦克风关过）就丢弃，不把旧音频并进本次录音。
    fn take_pre_roll(&mut self) -> Vec<f32> {
        let recent = self
            .pre_roll_ms
            .take()
            .is_some_and(|at| self.now().saturating_sub(at) <= PRE_ROLL_MAX_AGE_MS);
        let pre = std::mem::take(&mut self.pre_roll);
        if recent {
            pre
        } else {
            Vec::new()
        }
    }

    /// 把重采样暂存区追加进录音缓冲（超过录音上限则整块丢弃，与原行为一致）。
    fn push_capture(&mut self) {
        // live：不累积整段录音，交给 VAD 切句器；每出一整句就走 `VadSentenceEnd`（并行识别/翻译，采集不中断）。
        if self.st.live_active && self.cutter.is_some() {
            let out = std::mem::take(&mut self.mic_out);
            let segs = self
                .cutter
                .as_mut()
                .map(|c| c.push(&out))
                .unwrap_or_default();
            self.mic_out = out;
            for s in segs {
                self.on_live_sentence(s);
            }
            return;
        }
        // LA-2（2026-11-11 裁定）：录音无时长上限，缓冲不再按 `speak.max_record_s` 截断。
        self.buf.extend_from_slice(&self.mic_out);
        self.feed_incremental();
    }

    /// 增量识别：把刚追加进 `buf` 的样本喂给停顿切分器，每切出一段就立刻送后台识别（说话还在继续）。
    fn feed_incremental(&mut self) {
        if !self.inc_on || self.inc.is_finalizing() {
            return;
        }
        let Some(cut) = self.cutter.as_mut() else {
            return;
        };
        let ranges = cut.pause_push(&self.mic_out);
        for r in ranges {
            self.spawn_inc_part(r);
        }
    }

    /// 把 `buf[range]` 作为一段送后台识别（按住期间的已完成段，或松键后的尾段）。
    fn spawn_inc_part(&mut self, range: std::ops::Range<usize>) {
        let Some(utt) = self.st.utt else { return };
        let end = range.end.min(self.buf.len());
        let start = range.start.min(end);
        let pcm = self.buf[start..end].to_vec();
        let loud = pcm.len() >= ASR_RATE as usize
            && pcm.iter().fold(0.0_f32, |m, s| m.max(s.abs())) >= SILENCE_PEAK;
        let seq = self.inc.add(start..end, loud);
        let tag = self.tag(utt);
        tracing::info!(target: "ptt::speak", stage = "latency_speak_inc_part", utt = utt.0, count = seq, ms = u32::try_from(pcm.len() * 1000 / ASR_RATE as usize).unwrap_or(u32::MAX), "latency");
        self.spawn_asr_job(tag, pcm, Some((self.inc.epoch(), seq)));
    }

    /// 松键后：已有增量段 → 只把尾段送识别并等全部回来；否则整句识别（原行为）。
    fn start_asr_for_release(&mut self, tag: Tag) {
        if self.inc_on && !self.inc.is_empty() {
            let from = self
                .cutter
                .as_ref()
                .map_or(0, |c| c.pause_committed())
                .min(self.last_pcm.len());
            // 尾段在 `buf` 里的位置：松键时 `buf` 已被 `last_pcm` 取走，这里直接用 `last_pcm`。
            let pcm = self.last_pcm[from..].to_vec();
            // 尾段的“明显有声”门槛比中间段低（0.3 s）：松键前最后一个短词（停顿后的“谢谢”）识别成空也不能当作没说。
            // 代价：松键时的按键噪声偶尔会触发一次整句回退（只多花一次整句识别，不影响结果）。
            let loud = pcm.len() >= ASR_RATE as usize * 3 / 10
                && pcm.iter().fold(0.0_f32, |m, s| m.max(s.abs())) >= SILENCE_PEAK;
            let seq = self.inc.add(from..self.last_pcm.len(), loud);
            self.inc.begin_finalize();
            tracing::info!(target: "ptt::speak", stage = "latency_speak_inc_tail", utt = tag.utt.0, count = self.inc.len(), ms = u32::try_from(pcm.len() * 1000 / ASR_RATE as usize).unwrap_or(u32::MAX), "latency");
            self.spawn_asr_job(tag, pcm, Some((self.inc.epoch(), seq)));
            return;
        }
        self.spawn_asr(tag, self.last_pcm.clone());
    }

    /// 增量账本有新结果：全部回来 → 合并成整句原文交给 `AsrDone`；失败/可疑 → 回退整句识别。
    fn poll_incremental(&mut self, tag: Tag) {
        match self.inc.poll() {
            incremental::Poll::Waiting => {}
            incremental::Poll::Ready(t) => {
                tracing::info!(target: "ptt::speak", stage = "latency_speak_inc_merged", utt = tag.utt.0, count = self.inc.len(), "latency");
                self.inc.reset();
                let _ = self.tx.send(Msg::AsrDone { tag, res: Ok(t) });
            }
            incremental::Poll::Fallback(why) => {
                tracing::warn!(target: "ptt::speak", stage = "latency_speak_inc_fallback", utt = tag.utt.0, reason = why, "incremental asr fell back to whole-utterance");
                self.inc.reset();
                self.spawn_asr(tag, self.last_pcm.clone());
            }
        }
    }

    /// live：VAD 切出一整句。把句子放进 `buf`（`StartAsr` 会取走它），再喂状态机 `VadSentenceEnd`。
    fn on_live_sentence(&mut self, seg: Vec<f32>) {
        let Some(utt) = self.st.utt else { return };
        if self.st.phase != Phase::Capturing || !self.st.live_active || seg.is_empty() {
            return;
        }
        self.buf = seg;
        self.lat_t0 = Some(tokio::time::Instant::now());
        self.live_gen.insert(utt, self.st.gen);
        self.dispatch(Event::VadSentenceEnd {
            utt_id: utt,
            pcm_ref: ptt_core::PcmRef(0),
        });
        self.buf = Vec::new();
    }

    /// live 句合成完成：渲染成出口格式后排队，按顺序一句句播放（核心状态机对 live 句不发 `TtsChunkReady`）。
    fn on_live_tts_done(&mut self, tag: Tag, res: Result<Vec<ptt_platform::TtsChunk>, SpeakError>) {
        match res {
            Ok(chunks) if !chunks.is_empty() => {
                self.live_tts.remove(&tag.utt);
                let fmt = self.deps.sink.format();
                let samples = audio::render_for_sink_with(
                    &chunks,
                    fmt,
                    self.cfg.lead_in_ms,
                    self.cfg.loudness,
                );
                self.live_play.insert(tag.utt, (tag, samples));
                self.pump_live_play();
            }
            // 合成没出音频（空块）：按“未朗读”处理，放掉队列名额，下一句继续。
            Ok(_) => self.on_live_tts_skipped(tag),
            // N-1135：引擎链耗尽（合成彻底失败）与写麦失败同义——这一句没送出去。
            // 先抓失败句上下文并放掉朗读名额，再由核心进 `mic-failed`（停一直说 + 一条事实）。
            // 后台句（非 live）不在此列：仍只标未朗读，不影响单次链路。
            Err(e) => {
                let live = self.is_live_utt(tag.utt);
                self.live_tts.remove(&tag.utt);
                if live {
                    self.capture_mic_fail_ctx(tag.utt);
                    self.dispatch(Event::PlaybackEnd { utt_id: tag.utt });
                    self.dispatch(Event::TtsErr(tts_error(&e)));
                } else {
                    self.on_live_tts_skip_notify(tag);
                }
            }
        }
    }

    /// 该句没合成出音频（空块 / deadline 兜底）：发“未朗读”、放掉队列名额，不改变一直说状态。
    fn on_live_tts_skipped(&mut self, tag: Tag) {
        self.live_tts.remove(&tag.utt);
        self.on_live_tts_skip_notify(tag);
    }

    fn on_live_tts_skip_notify(&mut self, tag: Tag) {
        self.notify(Notice::Ui(ptt_core::UiEvent::TtsSkipped {
            utt_id: tag.utt,
            reason: "synth_failed",
        }));
        self.dispatch(Event::PlaybackEnd { utt_id: tag.utt });
    }

    /// 空闲时播下一句排队的 live 译音——只取**最小未播句**，且更早的句都已有终局（T-01）。
    ///
    /// live 各句并行识别/翻译/合成，完成顺序与句序无关；按 `utt_id` 升序出队保证听众听到的句序不乱。
    /// 若某个更小的句还在 `inflight_ids`（识别/翻译中）或 `live_tts_ids`（合成/等播），先等它：
    /// 它终局时要么进入 `live_play`，要么（串音/失败/无朗读）不再需要播放，两种情况都会经 `dispatch`
    /// 或 `on_live_tts_done` 再调本函数，因此不会永久卡住。
    ///
    /// 取消/全停/会话结束：`CancelInflight` 清 `live_tts_ids`、`clear_replay` 清 `live_play`，代际也随
    /// `PanicStop` 递增；本函数开头顺带丢掉旧代际条目，不存在“等一个永远不会来的句”。
    fn pump_live_play(&mut self) {
        if self.play.is_some() {
            return;
        }
        let gen = self.st.gen;
        // A-05：等待集合按 `(gen, utt)` 过滤——代际已翻篇的残留条目不参与等待（不挡播新代际的句）。
        // 取消/全停/会话结束本已清空在途集合，这里兜底防新增终局路径漏清。
        self.live_gen.retain(|u, g| {
            *g == gen
                && (self.st.inflight_ids.contains(u)
                    || self.st.live_tts_ids.contains(u)
                    || self.st.slots.iter().any(|s| s.utt == *u))
        });
        let stale: Vec<UtteranceId> = self
            .live_play
            .iter()
            .filter(|(_, (tag, _))| tag.gen != self.st.gen)
            .map(|(u, _)| *u)
            .collect();
        for u in stale {
            self.live_play.remove(&u); // 被取消/全停的旧代际
        }
        let Some((&next, _)) = self.live_play.iter().next() else {
            return;
        };
        let waiting = self
            .st
            .inflight_ids
            .iter()
            .chain(self.st.live_tts_ids.iter())
            .chain(self.st.slots.iter().map(|s| &s.utt))
            .any(|u| *u < next && self.live_gen.get(u).copied().unwrap_or(gen) == gen);
        if waiting {
            return;
        }
        let Some((tag, samples)) = self.live_play.remove(&next) else {
            return;
        };
        self.record_played(tag.utt.0, &samples);
        self.start_playback(tag, samples, None);
    }

    /// 记一句已出声的译音（重播缓存，容量 `replay_n`）。
    fn record_played(&mut self, utt: u64, samples: &[f32]) {
        self.played.retain(|(id, _)| *id != utt);
        self.played.push_back((utt, samples.to_vec()));
        while self.played.len() > self.cfg.replay_n {
            self.played.pop_front();
        }
        if let Ok(mut v) = self.replayable.lock() {
            *v = self.played.iter().map(|(id, _)| *id).collect();
        }
    }

    /// 后台句翻译完成（票 14）：数字/串音风险与前台同一口径，原文/译文存回该句上下文。
    fn on_bg_translated(&mut self, tag: Tag, src: &str, text: String, engine: Option<String>) {
        let now = self.now();
        let nums = ptt_translate::numcheck::check_numbers(src, &text);
        let lang_swapped = !self.cfg.per_sentence
            && matches!(
                ptt_core::classify_sentence(src, &self.cfg.src_lang, &self.cfg.dst_lang),
                ptt_core::SentenceLang::Target
            );
        let tr_phrase_live = self.bg_sent.get(&tag.utt).is_some_and(|b| b.tr_phrase_live);
        let risk = if !tr_phrase_live && self.ux.is_crosstalk(now, src) {
            Some(RiskReason::CrossTalk)
        } else if lang_swapped {
            Some(RiskReason::LangMismatch)
        } else {
            nums.needs_confirm().then_some(RiskReason::Number)
        };
        let highlights: Vec<SecretText> = nums
            .missing
            .iter()
            .chain(nums.extra.iter())
            .map(|v| SecretText(v.clone()))
            .collect();
        if let Some(b) = self.bg_sent.get_mut(&tag.utt) {
            b.dst = Some(text.clone());
            b.engine = engine;
            b.highlights = highlights;
        }
        self.dispatch(Event::TrOk {
            utt_id: tag.utt,
            text,
            risk,
        });
    }

    fn on_translated(
        &mut self,
        tag: Tag,
        src: &str,
        res: Result<(String, Option<String>), TranslateError>,
    ) {
        // “原样发出”的句子（`lang.per_sentence`）：原文就是译文，不过翻译清洗（避免把用户自己的话当成模型前缀/注释改掉）。
        let live = self.live_sent.contains_key(&tag.utt);
        // 票 14：后台句的“原样发出”与类型标记存在该句自己的上下文里。
        let bg = !live && self.bg_sent.contains_key(&tag.utt);
        let same_lang = if bg {
            self.bg_sent
                .get_mut(&tag.utt)
                .is_some_and(|b| std::mem::take(&mut b.same_lang))
        } else {
            self.same_lang_utt.take() == Some(tag.utt)
        };
        let cleaned = if same_lang {
            // 原样发出没有翻译引擎：不把上一句/请求里的 engine 带进来。
            res.map(|(t, _)| (t, None))
        } else {
            res.and_then(|(t, engine)| {
                ptt_translate::clean::clean_output(&t, src).map(|text| (text, engine))
            })
        };
        match cleaned {
            Ok((text, engine)) if live => {
                // live 无单句确认：数字不一致无法拦（FT-64 口径），但串音（对方声音漏进麦）要拦——状态机据 risk 不再朗读，只留字幕。
                // 模式 B 开了 `speak.auto_confirm_s` 时先进确认窗口（见 `on_live_translated`）。
                self.on_live_translated(tag, src, text, engine);
            }
            Err(e) if live => {
                let attempts = self.live_sent.get_mut(&tag.utt).map_or(u32::MAX, |x| {
                    x.attempts += 1;
                    x.attempts
                });
                let cap = e.kind_retry_cap().unwrap_or(TR_MAX_RETRIES);
                // 与普通/当前句一致：`translate_speak` 已做过「流式→非流式」重试并把终局错误
                // 标成 budget，状态机不再叠加退避重试（评审 P2-7 同族缺陷）。
                let will_retry = e.is_retryable()
                    && attempts <= cap
                    && !ptt_translate::stream::is_final_speak_error(&e);
                self.dispatch(Event::TrErr {
                    utt_id: tag.utt,
                    err: e.to_app_error(),
                    will_retry,
                });
            }
            Err(e) if bg => {
                let attempts = self.bg_sent.get_mut(&tag.utt).map_or(u32::MAX, |x| {
                    x.tr_attempts += 1;
                    x.tr_attempts
                });
                let cap = e.kind_retry_cap().unwrap_or(TR_MAX_RETRIES);
                // 同上：终局错误（budget）不再被状态机叠加退避重试。
                let will_retry = e.is_retryable()
                    && attempts <= cap
                    && !ptt_translate::stream::is_final_speak_error(&e);
                self.dispatch(Event::TrErr {
                    utt_id: tag.utt,
                    err: e.to_app_error(),
                    will_retry,
                });
            }
            Ok((text, engine)) if bg => self.on_bg_translated(tag, src, text, engine),
            Ok((text, engine)) => {
                let now = self.now();
                // 串音（对方声音漏进麦）比数字不一致更需要拦：先判串音（T-0032 ⑥）。
                let nums = ptt_translate::numcheck::check_numbers(src, &text);
                self.highlights = nums
                    .missing
                    .iter()
                    .chain(nums.extra.iter())
                    .map(|v| SecretText(v.clone()))
                    .collect();
                // 语种设反（N-200）：这句按文字系是“对方语言”→ 译文多半原样返回，强制确认并提示互换（含键入发言）。
                // 开了逐句判方向（`lang.per_sentence`）则方向已由 `lang_dir` 逐句决定（目标语言句原样发出，不算“设反”）。
                let lang_swapped = !self.cfg.per_sentence
                    && matches!(
                        ptt_core::classify_sentence(src, &self.cfg.src_lang, &self.cfg.dst_lang),
                        ptt_core::SentenceLang::Target
                    );
                let risk = if !self.tr_phrase_live && self.ux.is_crosstalk(now, src) {
                    Some(RiskReason::CrossTalk)
                } else if lang_swapped {
                    Some(RiskReason::LangMismatch)
                } else {
                    nums.needs_confirm().then_some(RiskReason::Number)
                };
                self.pending = Some(Pending {
                    src: src.to_string(),
                    dst: text.clone(),
                    engine,
                });
                self.dispatch(Event::TrOk {
                    utt_id: tag.utt,
                    text,
                    risk,
                });
            }
            Err(e) => {
                self.tr_attempts += 1;
                let cap = e.kind_retry_cap().unwrap_or(TR_MAX_RETRIES);
                // 发言翻译已在 `translate_speak` 内做过“流式→非流式”重试并受 12 s 总预算约束：
                // 终局错误（预算耗尽/重试后仍失败）不再叠加状态机的退避重试。
                let will_retry = e.is_retryable()
                    && self.tr_attempts <= cap
                    && !ptt_translate::stream::is_final_speak_error(&e);
                self.dispatch(Event::TrErr {
                    utt_id: tag.utt,
                    err: e.to_app_error(),
                    will_retry,
                });
            }
        }
    }

    /// 喂事件给纯状态机并执行动作。
    /// 派发事件给核心状态机；返回是否被受理（`false` = 当前状态与事件不匹配，状态与动作未变）。
    fn dispatch(&mut self, ev: Event) -> bool {
        let prev = self.st.phase;
        let prev_utt = self.st.utt;
        let abort = matches!(ev, Event::Cancel | Event::PanicStop | Event::SessionEnd);
        let drain = matches!(ev, Event::PanicStop | Event::SessionEnd);
        // 新一句开始/取消/会话结束：上一句的失败重发上下文作废（`speak_retry` 必须拒绝旧 id）。
        let clears_retry = matches!(
            &ev,
            Event::PressStart
                | Event::Toggle { .. }
                | Event::LiveStart
                | Event::PhraseLive { .. }
                | Event::QuickPhraseSend { .. }
                | Event::ReplayLast
                | Event::Cancel
                | Event::PanicStop
                | Event::SessionEnd
        );
        // G19：取消时记下“这一句是撤回还是取消”（状态机清空前取）。
        let ending = (matches!(ev, Event::Cancel) && prev != Phase::Idle)
            .then(|| {
                self.st.utt.map(|u| {
                    let undone = prev == Phase::Holding
                        || (prev == Phase::Synthesizing && self.st.undo_pending);
                    (u, if undone { "undone" } else { "cancelled" })
                })
            })
            .flatten();
        let t = step(&self.st, ev, &self.cfg.step);
        if !t.handled {
            return false;
        }
        self.st = t.state;
        if self.st.phase != Phase::Locked {
            self.once_recording = false;
        }
        if clears_retry {
            self.clear_retryable();
            self.mic_fail_ctx = None;
        }
        if abort {
            self.cancel_preview();
        }
        // 试听快照与相位同步（`speak_preview` 的 IPC 侧同步校验）。
        self.publish_previewable();
        // 票 14：当前句被新句顶到后台槽时，把它在途的原文/译文/合成上下文按 utt_id 收好。
        self.sync_parked(prev_utt);
        // 全停/会话结束/取消：排队句先落库，再执行 `CancelInflight`（它清空后台槽 `bg_sent`）。
        // 与 `cancel_all` 的动作顺序一致；全停的动作表把 `CancelInflight` 排在前面，若不调序，排队句
        // 会在 `bg_sent` 被清后回落到当前句文本，既丢原句又错写内容（N-1317）。
        let mut actions = t.actions;
        if abort {
            actions.sort_by_key(|a| !matches!(a, Action::PersistUtterance(_)));
        }
        self.draining = drain;
        for a in actions {
            self.act(a);
        }
        self.draining = false;
        // 先落库（`PersistText`）再宣告终态，组合根才能在库里找到这一句去标记。
        if let Some((utt_id, outcome)) = ending {
            self.notify(Notice::Outcome { utt_id, outcome });
        }
        if self.st.phase != prev {
            self.notify(Notice::Phase(self.st.phase));
        }
        // 用户显式要开一直说但当时正忙：回到 Idle 后真正开始（一次性；门槛与反馈同 request_live_start）。
        // 必须优先于自动拉起：显式意图要清降级/失败残留，不能被 maybe_auto_live 的“不自动恢复”挡住。
        if self.auto_live_resume_pending && self.st.phase == Phase::Idle && !abort {
            self.request_live_start(false);
        } else if self.auto_live_pending && self.st.phase == Phase::Idle && !abort {
            // 切入模式 B 时正忙的单句走完回到 Idle：现在开始连续监听（一次性，见 `auto_live_pending`）。
            self.maybe_auto_live();
        }
        // 隐私：回到 Idle 即丢弃录音与句内缓存；取消/会话结束再丢弃“上一句译音”（Replay 来源）。
        if self.st.phase == Phase::Idle {
            self.wipe_audio(abort);
        } else if abort {
            self.clear_replay();
        }
        // live 排队句按序出队：任何让“更早的句”走到终局的状态推进（翻译失败/串音/ASR 空/确认窗放行）
        // 都可能让下一句变得可播。`play.is_some()` 时本调用直接返回，开销可忽略。
        self.pump_live_play();
        true
    }

    /// 清空录音与句内中间数据；`with_replay` 时一并清空上一句译音。
    fn wipe_audio(&mut self, with_replay: bool) {
        self.last_pcm = Vec::new();
        self.buf = Vec::new();
        self.staged = None;
        self.staged_tail = None;
        self.pending = None;
        self.highlights.clear();
        self.tr_src.clear();
        // live 在途句（识别/翻译/确认窗口/合成中）的上下文要等它们走完才清：LiveStop 后相位回 Idle 时它们还在跑。
        // 取消/全停/会话结束（`with_replay`）一律清。
        if with_replay
            || (self.st.inflight_ids.is_empty()
                && self.live_hold.is_empty()
                && self.st.live_tts_ids.is_empty()
                && self.st.slots.is_empty())
        {
            self.live_sent.clear();
            self.live_tts.clear();
            self.live_gen.clear();
            self.live_retry.clear();
        }
        if with_replay {
            self.bg_sent.clear();
        }
        self.tr_phrase_live = false;
        self.tts_text.clear();
        self.corr_pending = false;
        self.replaying = false;
        if with_replay {
            self.clear_replay();
        }
    }

    /// 隐私：清掉“上一句”与重播缓存、live 排队中的译音（取消/全停/会话结束/退出）。
    fn clear_replay(&mut self) {
        self.last_played = None;
        self.played.clear();
        self.live_play.clear();
        self.bg_sent.clear();
        if let Ok(mut v) = self.replayable.lock() {
            v.clear();
        }
    }

    fn act(&mut self, a: Action) {
        match a {
            Action::StartCapture => {
                // 新输入优先：开始录音即停掉试听（Q98 的“试听优先”只在核对态内成立）。
                self.cancel_preview();
                self.warm_llm();
                self.notify(Notice::Capture(true));
                self.capturing = true;
                self.press_t0 = Some(tokio::time::Instant::now());
                self.mic_ready_sent = false;
                self.buf.clear();
                self.capture_diag.reset();
                self.inc.reset();
                self.inc_on = self.cfg.incremental && self.cfg.step.trigger != Trigger::Live;
                if let Some(c) = self.cutter.as_mut() {
                    c.pause_reset();
                }
                if let Some(rs) = self.mic_rs.as_mut() {
                    rs.reset();
                }
                // N-050：按键前最近 ≤300ms 的帧并进本次录音（首字不丢）；太久没新帧（麦克风关过）则丢弃。
                let pre = self.take_pre_roll();
                if !pre.is_empty() {
                    let (pre_peak, pre_rms) = peak_and_rms(&pre);
                    self.capture_diag.pre_roll_samples = pre.len();
                    self.capture_diag.pre_roll_peak = pre_peak;
                    self.capture_diag.pre_roll_rms = pre_rms;
                    self.mic_out.clear();
                    self.mic_out.extend_from_slice(&pre);
                    self.push_capture();
                }
            }
            Action::StopCapture => {
                // 冲刷重采样器尾部（块缓冲里不足一块的余量），保证录音末尾不丢。
                if self.capturing {
                    if let Some(rs) = self.mic_rs.as_mut() {
                        self.mic_out.clear();
                        rs.finish(&mut self.mic_out);
                        self.push_capture();
                    }
                }
                // live：进行中的半句由切句器吐出，作为本次 `StartAsr` 的录音（没有则为空→AsrEmpty）。
                if self.cfg.step.trigger == Trigger::Live {
                    if let Some(c) = self.cutter.as_mut() {
                        self.buf = c.flush().concat();
                    }
                }
                self.capturing = false;
                self.rec.cancel();
                self.rec = CancellationToken::new();
                self.notify(Notice::Capture(false));
            }
            Action::StartAsr(utt) => {
                self.tr_phrase_live = false;
                self.last_pcm = std::mem::take(&mut self.buf);
                let head_end = self.last_pcm.len().min(PRE_ROLL_SAMPLES);
                let (head_peak, head_rms) = peak_and_rms(&self.last_pcm[..head_end]);
                let (tail_peak, tail_rms) = peak_and_rms(&self.last_pcm[head_end..]);
                tracing::info!(
                    target: "ptt::speak",
                    stage = "diag_speak_capture",
                    utt = utt.0,
                    pcm_len = self.last_pcm.len(),
                    pre_len = self.capture_diag.pre_roll_samples,
                    pre_peak = self.capture_diag.pre_roll_peak,
                    pre_rms = self.capture_diag.pre_roll_rms,
                    raw_peak = self.capture_diag.raw_peak,
                    raw_rms = CaptureDiag::rms(self.capture_diag.raw_sq_sum, self.capture_diag.raw_samples),
                    gated_peak = self.capture_diag.gated_peak,
                    gated_rms = CaptureDiag::rms(self.capture_diag.gated_sq_sum, self.capture_diag.gated_samples),
                    frames = self.capture_diag.total_frames,
                    muted_frames = self.capture_diag.muted_frames,
                    head_peak,
                    head_rms,
                    tail_peak,
                    tail_rms,
                    "capture diag"
                );
                if self.last_pcm.len() >= ASR_RATE as usize / 2
                    && self.capture_diag.raw_peak < 0.001
                {
                    tracing::warn!(
                        target: "ptt::speak",
                        stage = "diag_speak_capture",
                        "mic signal near silence"
                    );
                }
                let tag = self.tag(utt);
                self.start_asr_for_release(tag);
            }
            Action::StartTranslate {
                utt_id,
                text,
                correction_prefix,
            } => {
                if self.phrase_live_next {
                    self.tr_phrase_live = true;
                }
                // 票 14：后台句自己的翻译上下文（不碰当前句的单句槽）。
                if self.bg_sent.contains_key(&utt_id) {
                    let tag = self.tag(utt_id);
                    let decision = self.cfg.per_sentence.then(|| {
                        lang_dir::decide_text_labeled(
                            &text,
                            self.lang_of(utt_id),
                            &self.cfg.src_lang,
                            &self.cfg.dst_lang,
                            self.cfg.lang_uncertain,
                        )
                    });
                    if let Some(b) = self.bg_sent.get_mut(&utt_id) {
                        b.src = text.clone();
                        b.tr_attempts = 0;
                        b.corr_pending = correction_prefix;
                        if decision == Some(lang_dir::Decision::Passthrough) {
                            b.same_lang = true;
                        }
                    }
                    if decision == Some(lang_dir::Decision::Passthrough) {
                        let _ = self.tx.send(Msg::SameLangSingle { tag, src: text });
                    } else {
                        self.spawn_translate(tag, text);
                    }
                    return;
                }
                // 打断后重说：这一句出声前先读“更正前缀”（只影响朗读，字幕/面板仍是原译文）。
                // （开关 `speak.correction_prefix` 已在状态机里按 StepCfg 判定，这里只执行。）
                if self.st.inflight_ids.contains(&utt_id) {
                    // live 并行句：各句独立保存，不碰单句的 `tr_src`/`tr_attempts`/`pending`。
                    self.live_sent.insert(
                        utt_id,
                        LiveSent {
                            src: text.clone(),
                            dst: None,
                            attempts: 0,
                        },
                    );
                    let tag = self.tag(utt_id);
                    if self.live_skip_translate(utt_id, &text) {
                        // 已是目标语言：不调用翻译，原文直接作译文（经队列回到 actor，保持与翻译完成同一入口）。
                        let _ = self.tx.send(Msg::SameLang { tag, src: text });
                    } else {
                        self.spawn_translate(tag, text);
                    }
                    return;
                }
                self.corr_pending = correction_prefix;
                self.tr_src = text.clone();
                self.tr_attempts = 0;
                self.same_lang_utt = None;
                let tag = self.tag(utt_id);
                if self.cfg.per_sentence {
                    // 逐句判方向（G38）：引擎内置标签优先（09c），其次语种统计模型 + `lang.uncertain`。
                    // 已是目标语言 → 不调翻译，原文直接作译文；判不准按 `lang.uncertain`。
                    // （`drop` 对话筒句已在识别完成处处理；键入发言走到这里时照常翻译。）
                    match lang_dir::decide_text_labeled(
                        &text,
                        self.lang_of(utt_id),
                        &self.cfg.src_lang,
                        &self.cfg.dst_lang,
                        self.cfg.lang_uncertain,
                    ) {
                        lang_dir::Decision::Passthrough => {
                            self.same_lang_utt = Some(utt_id);
                            let _ = self.tx.send(Msg::SameLangSingle { tag, src: text });
                            return;
                        }
                        lang_dir::Decision::TranslateAndHint => {
                            if self.hint_gate.should_show(self.now()) {
                                self.notify(Notice::LangHint {
                                    expected: self.cfg.src_lang.0.to_string(),
                                    detected: self.cfg.dst_lang.0.to_string(),
                                    swap: false,
                                });
                            }
                        }
                        lang_dir::Decision::Translate | lang_dir::Decision::Drop => {}
                    }
                }
                self.spawn_translate(tag, text);
            }
            Action::EmitConfirmRequest { utt_id, forced } => {
                // 新的一句成为 ready：上一句的失败重发上下文作废。
                self.clear_retryable();
                // 后台句晋升为唯一 ready：把它自己的原文/译文搬回单句槽（确认窗只面对当前一句）。
                let promoted = self.bg_sent.remove(&utt_id).map(|b| {
                    let dst = b.dst.clone().unwrap_or_default();
                    self.pending = Some(Pending {
                        src: b.src.clone(),
                        dst: dst.clone(),
                        engine: b.engine.clone(),
                    });
                    self.highlights = b.highlights.clone();
                    self.src_shown_utt = b.src_shown.then_some(utt_id);
                    (b.src, dst, b.highlights, b.engine)
                });
                let payload = promoted.or_else(|| {
                    self.pending.as_ref().map(|p| {
                        (
                            p.src.clone(),
                            p.dst.clone(),
                            self.highlights.clone(),
                            p.engine.clone(),
                        )
                    })
                });
                if let Some((src, dst, highlights, engine)) = payload {
                    let (est_seconds, voice, rate) = self.confirm_extras(&dst);
                    self.notify(Notice::ConfirmRequest {
                        utt_id,
                        src: SecretText(src),
                        dst: SecretText(dst),
                        engine,
                        forced,
                        highlights,
                        est_seconds,
                        voice,
                        rate,
                    });
                }
            }
            Action::RegisterConfirmKeys => self.notify(Notice::ConfirmKeys(true)),
            Action::UnregisterConfirmKeys => self.notify(Notice::ConfirmKeys(false)),
            Action::StartTts {
                utt_id,
                text,
                voice,
            } => {
                // 票 14：后台直发句与 live 一样按句保存合成上下文，不覆盖当前句。
                let bg = self.bg_sent.contains_key(&utt_id) && self.st.utt != Some(utt_id);
                // 热降级关克隆也要折算进来：`live_tts` 记的必须是实际生效的音色（R-A3），否则 Fixed 失败会被当成克隆失败重复合成。
                let over = if bg { None } else { self.utt_override.take() };
                let (voice, speed) = self.effective_tts(voice, over);
                // 合成前：预告语（仅克隆声）+ 数字读法归一化；只改朗读文本，字幕/面板仍是原译文（T-0032）。
                let live = self.is_live_utt(utt_id) || bg;
                let correction = if bg {
                    self.bg_sent
                        .get_mut(&utt_id)
                        .is_some_and(|b| std::mem::take(&mut b.corr_pending))
                } else {
                    std::mem::take(&mut self.corr_pending) && !live
                };
                let prep = self.ux.prepare_tts(&self.cfg.ux, &text, voice, correction);
                if prep.ask_disclosure {
                    self.notify(Notice::DisclosureAsk);
                }
                if live {
                    self.live_tts.insert(utt_id, (prep.text.clone(), voice));
                    self.live_gen.insert(utt_id, self.st.gen);
                    if let Some(b) = self.bg_sent.get_mut(&utt_id) {
                        b.tts_text = prep.text.clone();
                        b.tts_speed = speed;
                    }
                } else {
                    self.tts_text = prep.text.clone();
                }
                if !live {
                    self.tts_speed = speed;
                }
                let tag = self.tag(utt_id);
                self.spawn_tts(tag, prep.text, voice, speed);
            }
            Action::RetryTtsFixed { utt_id } => {
                let tag = self.tag(utt_id);
                // 后台句/ live 句的朗读文本在 `live_tts`；单句链路用 `tts_text`。
                let (text, speed) = match self.live_tts.get(&utt_id) {
                    Some((text, _)) => (text.clone(), None),
                    None => (self.tts_text.clone(), self.tts_speed),
                };
                self.spawn_tts(tag, text, VoiceKind::Fixed, speed);
            }
            Action::DegradeTts => {
                self.voice_degraded = true;
                self.notify(Notice::TtsDegraded);
            }
            Action::StopPlayback => self.stop_playback(),
            Action::ClearTtsQueue => {
                self.staged = None;
                self.staged_tail = None;
                self.ux.discard_spoken();
            }
            Action::CancelInflight => {
                // R-A6：live 在途（识别后尚未翻译完）的句子随取消丢掉译文，但原文仍要落库（同预算停止路径的口径）；
                // 已翻译完的句子在 `TrOk` 就落库并移出 `live_sent`，这里只处理剩下的。
                let mut orphans: Vec<_> = self.live_sent.drain().collect();
                orphans.sort_by_key(|(u, _)| u.0);
                for (u, e) in orphans {
                    self.notify(Notice::PersistText {
                        utt_id: u,
                        src: SecretText(e.src),
                        dst: e.dst.map(SecretText),
                        source: None,
                        drain: self.draining,
                    });
                    self.notify(Notice::Persist(u));
                }
                if !self.live_hold.is_empty() {
                    self.live_hold.clear();
                    self.notify(Notice::ConfirmKeys(false));
                }
                self.bg_sent.clear();
                self.tr_draft_logged.clear();
                self.ux.discard_spoken();
                self.job.cancel();
                self.job = CancellationToken::new();
            }
            Action::OpenGate => {
                if let (Some(samples), Some(utt)) = (self.staged.take(), self.st.utt) {
                    self.ux.commit_spoken();
                    let tail = self.staged_tail.take();
                    if !std::mem::take(&mut self.replaying) {
                        self.record_played(utt.0, &samples);
                    }
                    self.last_played = Some(samples.clone());
                    self.start_playback(self.tag(utt), samples, tail);
                }
            }
            // 输出闸门关闭 = 已合成的音频留在 staged 等待撤回窗口，不需要额外 IO。
            Action::CloseGate => {}
            Action::StartUndoTimer { ms } => {
                self.notify(Notice::UndoWindow { ms });
                if let Some(utt) = self.st.utt {
                    let (tag, tok, tx) = (self.tag(utt), self.job.clone(), self.tx.clone());
                    tokio::spawn(async move {
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_millis(u64::from(ms))) => {
                                let _ = tx.send(Msg::Undo(tag));
                            }
                            () = tok.cancelled() => {}
                        }
                    });
                }
            }
            Action::FadeOutAtChunk => self.fade.store(true, Ordering::SeqCst),
            Action::ReplayLast => {
                self.replaying = true;
                self.ux.discard_spoken();
                self.staged = self.last_played.clone();
                self.staged_tail = None;
            }
            Action::ScheduleRetry { utt_id, after_ms } => {
                let (tag, tok, tx) = (self.tag(utt_id), self.job.clone(), self.tx.clone());
                tokio::spawn(async move {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(after_ms)) => {
                            let _ = tx.send(Msg::Retry(tag));
                        }
                        () = tok.cancelled() => {}
                    }
                });
            }
            Action::Emit(ui) => {
                // 终局失败：先把可重发快照交给 IPC 侧（必须在 `finish` 清空 `pending` 之前）。
                self.record_retryable(&ui);
                // N-1128：一直说路写麦失败时带上这一句的原文/译文；`MicFailedSentence` 由组合根
                // 映射成同一条 `speak_mic_state{state:"failed",utt_id,raw,translated}`（不重复发通知）。
                if matches!(ui, UiEvent::MicFailed) {
                    if let Some(ctx) = self.mic_fail_ctx.take() {
                        self.notify(Notice::MicFailedSentence {
                            utt_id: UtteranceId(ctx.utt_id),
                            src: ctx.src,
                            dst: ctx.dst,
                        });
                    } else {
                        self.notify(Notice::Ui(ui));
                    }
                } else {
                    self.notify(Notice::Ui(ui));
                }
            }
            Action::ShowBanner(code) => self.notify(Notice::Banner(code)),
            Action::PersistUtterance(u) => {
                self.tr_draft_logged.remove(&u);
                // 票 14：后台句按自己的原文/译文落库。
                if let Some(b) = self.bg_sent.remove(&u) {
                    if b.src_shown {
                        self.notify(Notice::SpeakFinal {
                            utt_id: u,
                            src: SecretText(b.src.clone()),
                            dst: b.dst.clone().map(SecretText),
                            engine: b.engine.clone(),
                        });
                    }
                    self.notify(Notice::PersistText {
                        utt_id: u,
                        src: SecretText(b.src),
                        dst: b.dst.map(SecretText),
                        source: None,
                        drain: self.draining,
                    });
                } else if let Some(e) = self.live_sent.remove(&u) {
                    // live：每句自带原文/译文（失败/取消时译文缺失为 None），按句落库。
                    // 票 01（2026-11-25）：落库必须同时发 `SpeakFinal`，否则 live 句不进字幕
                    // （此前只有 `PersistText`，字幕里没有「我说的」）。译文缺失按 `translated=null` 定稿。
                    self.notify(Notice::SpeakFinal {
                        utt_id: u,
                        src: SecretText(e.src.clone()),
                        dst: e.dst.clone().map(SecretText),
                        engine: None,
                    });
                    self.notify(Notice::PersistText {
                        utt_id: u,
                        src: SecretText(e.src),
                        dst: e.dst.map(SecretText),
                        source: None,
                        drain: self.draining,
                    });
                } else if self.cfg.step.trigger != Trigger::Live {
                    let text = match &self.pending {
                        Some(p) => Some((p.src.clone(), Some(p.dst.clone()), p.engine.clone())),
                        None if !self.tr_src.is_empty() => Some((self.tr_src.clone(), None, None)),
                        None => None,
                    };
                    if let Some((src, dst, engine)) = text {
                        if self.src_shown_utt.take() == Some(u) {
                            self.notify(Notice::SpeakFinal {
                                utt_id: u,
                                src: SecretText(src.clone()),
                                dst: dst.clone().map(SecretText),
                                engine,
                            });
                        }
                        self.notify(Notice::PersistText {
                            utt_id: u,
                            src: SecretText(src),
                            dst: dst.map(SecretText),
                            source: None,
                            drain: self.draining,
                        });
                    }
                }
                self.notify(Notice::Persist(u));
            }
            Action::PauseListenTts => self.notify(Notice::ListenTtsPaused(true)),
            Action::ResumeListenTts => self.notify(Notice::ListenTtsPaused(false)),
            // 代际已在 step 返回的状态里；这里把“发言链路 +1”告知组合根，推进 IPC 事件的 speak gen。
            Action::BumpGen(Chain::Speak) => self.notify(Notice::GenBumped),
            // 其余为旁听/会话动作，不属于发言链路。
            _ => {}
        }
    }

    /// 延迟分段日志（仅时间戳/时长）：`ms` 距 `lat_t0`（松键/句尾）。
    fn lat(&self, stage: &'static str, utt: UtteranceId) {
        if let Some(t0) = self.lat_t0 {
            let ms = u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX);
            tracing::info!(target: "ptt::speak", stage, utt = utt.0, ms, "latency");
        }
    }

    fn spawn_asr(&self, tag: Tag, pcm: Vec<f32>) {
        self.lat("latency_speak_asr_start", tag.utt);
        self.spawn_asr_job(tag, pcm, None);
    }

    /// 识别一段 PCM。`part=None`：整句，结果走 `Msg::AsrDone`；`Some((epoch, seq))`：增量段，结果走 `Msg::IncDone`。
    fn spawn_asr_job(&self, tag: Tag, pcm: Vec<f32>, part: Option<(u64, usize)>) {
        let (engine, tx, tok) = (
            Arc::clone(&self.deps.asr),
            self.tx.clone(),
            self.job.clone(),
        );
        let utt = tag.utt.0;
        tokio::spawn(async move {
            let peak = pcm.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
            let res = if pcm.is_empty() || peak < SILENCE_PEAK {
                Ok(Transcription::default())
            } else {
                // 同步引擎放进阻塞线程池，事件循环不被占用；取消时直接放弃等待
                // （阻塞线程会跑完本次识别，结果丢弃；见 docs/pitfalls.md）。
                let job = tokio::task::spawn_blocking(move || {
                    match engine.lock() {
                    Ok(mut e) => {
                        let t0 = tokio::time::Instant::now();
                        // 09c：文本与内置语种标签来自同一次解码（固定语种/模型 LID 不可用时标签为 None）。
                        let r = e.transcribe_labeled(&pcm, ASR_RATE);
                        let ms = u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX);
                        tracing::info!(target: "ptt::speak", stage = "latency_speak_asr_infer", utt, ms, "latency");
                        r
                    }
                    .map_err(|er| match er {
                        AsrError::ModelUnavailable(_) => {
                            AppError::with_detail(ErrorCode::ModelMissing, "asr model")
                        }
                        AsrError::Engine(_) => {
                            AppError::with_detail(ErrorCode::AsrFail, "asr engine")
                        }
                    }),
                    Err(_) => Err(AppError::internal("asr lock poisoned")),
                }
                });
                tokio::select! {
                    () = tok.cancelled() => return,
                    r = job => r.unwrap_or_else(|_| Err(AppError::internal("asr task failed"))),
                }
            };
            if !tok.is_cancelled() {
                let _ = tx.send(match part {
                    None => Msg::AsrDone { tag, res },
                    Some((epoch, seq)) => Msg::IncDone {
                        tag,
                        epoch,
                        seq,
                        res,
                    },
                });
            }
        });
    }

    /// 记下这一句的引擎语种标签（09c）。只留最近 64 句：一句话从识别到判定远短于此。
    fn remember_lang(&mut self, utt: UtteranceId, lang: Option<String>) {
        let Some(lang) = lang else { return };
        self.utt_lang.insert(utt, lang);
        while self.utt_lang.len() > 64 {
            self.utt_lang.pop_first();
        }
    }

    /// 这一句的引擎语种标签（没有 = 回退文字系/`ptt-langid` 判定）。
    fn lang_of(&self, utt: UtteranceId) -> Option<&str> {
        self.utt_lang.get(&utt).map(String::as_str)
    }

    fn correct_hotwords(&self, text: String) -> String {
        match &self.corrector {
            Some(c) => {
                let fixed = c.correct(&text);
                if !fixed.replacements.is_empty() {
                    tracing::debug!(target: "ptt::speak", count = fixed.replacements.len(), "hotword corrections applied");
                }
                fixed.text
            }
            None => text,
        }
    }

    /// 按下发言键即并行预热 LLM 连接（DNS/TLS/连接池）：用户还要说几秒，握手耗时藏在录音里。
    /// 不含任何用户文本；失败静默；10 s 内不重复。只记毫秒（`latency_speak_warm`）。
    fn warm_llm(&mut self) {
        let now = tokio::time::Instant::now();
        if self
            .last_warm
            .is_some_and(|t| now.duration_since(t) < Duration::from_secs(10))
        {
            return;
        }
        self.last_warm = Some(now);
        let tr = Arc::clone(&self.deps.translator);
        tokio::spawn(async move {
            tr.warm().await;
            let ms = u32::try_from(now.elapsed().as_millis()).unwrap_or(u32::MAX);
            tracing::info!(target: "ptt::speak", stage = "latency_speak_warm", ms, "latency");
        });
    }

    fn spawn_translate(&self, tag: Tag, src: String) {
        let (tr, tx, tok) = (
            Arc::clone(&self.deps.translator),
            self.tx.clone(),
            self.job.clone(),
        );
        let req = build_request(
            tag.utt,
            Chain::Speak,
            self.cfg.src_lang.clone(),
            self.cfg.dst_lang.clone(),
            &src,
            None,
            &[],
            &PromptOptions {
                today: self.cfg.ux.today.as_deref(),
                // 我方热词（N-026）：命中的词按“词 → 期望译法”注入提示词。
                hotwords: &self.prompt_hotwords,
                // 会议背景固定段（`llm.tasks.translate.use_background`，N-381）。
                background: self.cfg.background.as_deref(),
                ..PromptOptions::default()
            },
        );
        let utt = tag.utt.0;
        let show_stream = self.cfg.trans_stream;
        // 重试/重译同一句：第一个增量到达前先清空译文行（否则会接在上一轮译文后面）。
        let reset_first = self.tr_attempts > 0 || self.pending.is_some();
        tokio::spawn(async move {
            let t0 = tokio::time::Instant::now();
            let sink = ActorSink {
                tx: tx.clone(),
                tag,
                t0,
                utt,
                show: show_stream,
                first: std::sync::atomic::AtomicBool::new(false),
                reset_first,
                reset_sent: std::sync::atomic::AtomicBool::new(false),
            };
            // 流式 → 失败/超时则非流式重试一次，总预算 12 s（`translate_speak`）；取消 = drop future，立即中止 HTTP。
            let res = tokio::select! {
                r = ptt_translate::stream::translate_speak(
                    &*tr, &req, &sink, ptt_translate::SpeakStreamPolicy::SPEAK,
                ) => r,
                () = tok.cancelled() => return,
            };
            let ms = u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX);
            tracing::info!(target: "ptt::speak", stage = "latency_speak_translate", utt, ms, "latency");
            let _ = tx.send(Msg::TrDone { tag, src, res });
        });
    }

    fn spawn_tts(&self, tag: Tag, text: String, voice: VoiceKind, speed: Option<f32>) {
        let (tts, tx, tok) = (
            Arc::clone(&self.deps.tts),
            self.tx.clone(),
            self.job.clone(),
        );
        let req = SynthReq {
            text,
            voice,
            lang: self.cfg.dst_lang.clone(),
            speed,
        };
        let utt = tag.utt.0;
        // 票 14：后台句与 live 并行句一样按整句合成、按句序排队播放（不走单句的流水线首块播放）。
        let live = self.is_live_utt(tag.utt) || self.is_bg_utt(tag.utt);
        // 句级流水线（`speak.chunked_send`）：单句链路首块就绪即开播；live 并行句仍整句合成后排队。
        if self.cfg.chunked_send && !live {
            tokio::spawn(run_tts_pipeline(tts, req, tok, tx, tag));
            return;
        }
        tokio::spawn(async move {
            let t0 = tokio::time::Instant::now();
            let res = if live {
                // A-05：live 合成加兜底 deadline。引擎（阻塞式 sherpa/系统朗读）没有内建超时，
                // 永久挂起会让 T-01 的句序屏障把所有更大的句一起堵死；到点按合成失败终局
                // （`on_live_tts_done` 的失败分支 → `PlaybackEnd`），后续句照常按序播出。
                tokio::select! {
                    r = tts.synth(req, tok.clone()) => r,
                    () = tok.cancelled() => return,
                    () = tokio::time::sleep(LIVE_TTS_DEADLINE) => {
                        tracing::warn!(
                            target: "ptt::speak",
                            stage = "live_synth_deadline",
                            utt,
                            "synth deadline"
                        );
                        // 兜底 deadline 不是引擎失败：按“未朗读”终局，不触发 `mic-failed`（N-1135）。
                        let _ = tx.send(Msg::LiveTtsTimeout { tag });
                        return;
                    }
                }
            } else {
                tokio::select! {
                    r = tts.synth(req, tok.clone()) => r,
                    () = tok.cancelled() => return,
                }
            };
            let ms = u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX);
            tracing::info!(target: "ptt::speak", stage = "latency_speak_synth", utt, ms, "latency");
            let _ = tx.send(Msg::TtsDone { tag, res });
        });
    }

    /// 取消在途试听（新试听、开始录音、正式播放、停止播放、会话结束）。取消不是错误，不报横幅。
    fn cancel_preview(&mut self) {
        if let Some(t) = self.preview.take() {
            t.cancel();
            self.preview_local_listen = false;
            self.preview_seq = self.preview_seq.wrapping_add(1);
            self.notify(Notice::PreviewTtsPaused(false));
        }
    }

    /// 试听（`speak_preview{utt_id}`）：独立合成 + 只写 `deps.preview`（本机耳机），
    /// 不占正式发送队列、不改状态机相位，也绝不写虚拟麦。
    fn start_preview(&mut self, ctx: PreviewCtx) {
        self.cancel_preview();
        self.preview_seq = self.preview_seq.wrapping_add(1);
        let seq = self.preview_seq;
        self.preview_local_listen = ctx.chain.is_some();
        let token = self.job.child_token();
        self.preview = Some(token.clone());
        // 旁听朗读让路（Q98）：试听优先，结束后 `PreviewDone` 恢复（含续播被打断/暂存的句子）。
        self.notify(Notice::PreviewTtsPaused(true));
        let (tts, sink, gate, clock, tx) = (
            Arc::clone(&self.deps.tts),
            Arc::clone(&self.deps.preview),
            Arc::clone(&self.deps.gate),
            Arc::clone(&self.deps.clock),
            self.tx.clone(),
        );
        // 行内「听」不带显式语言：按链路取译文语言（listen = 我说的语言 / speak = 对方语言）。
        let lang = match (ctx.lang.clone(), ctx.chain) {
            (Some(l), _) => l,
            (None, Some(Chain::Listen)) => self.cfg.src_lang.clone(),
            _ => self.cfg.dst_lang.clone(),
        };
        // 试听与正式合成同一份数字读法归一化（票 43 / 票 46）：样本里的数字要按语种读出来，
        // 不能把 “3” 按字面交给引擎；归一化只改送合成的文本，不改字幕/配置。
        let text = self.ux.normalize_for_lang(&self.cfg.ux, &lang, &ctx.text.0);
        let source = ctx.source.clone();
        let utt_id = ctx.utt_id;
        tokio::spawn(async move {
            let out = preview::play(
                tts,
                sink,
                gate,
                clock,
                text,
                lang,
                ctx.voice,
                ctx.speed,
                source,
                token.clone(),
                tx.clone(),
                seq,
                utt_id,
            )
            .await;
            let _ = tx.send(Msg::PreviewDone {
                utt_id,
                seq,
                started: out.started,
                code: out.code,
            });
        });
    }

    /// 把“当前可试听的一句”同步给 IPC 校验（`speak_preview` 必须同步返回 `utt_gone`）。
    fn publish_previewable(&self) {
        let entry = if self.st.phase == Phase::AwaitConfirm {
            if let (Some(u), Some(p)) = (self.st.utt, self.pending.as_ref()) {
                let (voice, speed) =
                    self.effective_tts(VoiceKind::Cloned, self.utt_override.clone());
                (!p.dst.trim().is_empty()).then(|| PreviewCtx {
                    utt_id: u.0,
                    text: SecretText(p.dst.clone()),
                    voice,
                    speed,
                    lang: None,
                    source: None,
                    chain: None,
                })
            } else {
                // 模式 B 确认窗口：队首是用户面前的 ready。
                self.live_hold.front().map(|h| {
                    let (voice, speed) =
                        self.effective_tts(VoiceKind::Cloned, self.utt_override.clone());
                    PreviewCtx {
                        utt_id: h.tag.utt.0,
                        text: SecretText(h.text.clone()),
                        voice,
                        speed,
                        lang: None,
                        source: None,
                        chain: None,
                    }
                })
            }
        } else {
            None
        };
        *self
            .previewable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = entry;
    }

    /// 记下可整句重发的一句（`speak_failed` 的同步校验快照）。
    fn record_retryable(&self, ev: &UiEvent) {
        let UiEvent::SpeakFailed { utt_id, .. } = ev else {
            return;
        };
        // 票 07：一直说句的失败上下文在自己的 `live_sent` 里（单句槽 `pending/tr_src` 不指向它）。
        let live = self.live_sent.get(utt_id);
        let src = live.map(|e| e.src.clone()).unwrap_or_else(|| {
            self.pending
                .as_ref()
                .map(|p| p.src.clone())
                .unwrap_or_else(|| self.tr_src.clone())
        });
        if src.trim().is_empty() {
            return;
        }
        let dst = live.and_then(|e| e.dst.clone()).or_else(|| {
            self.pending
                .as_ref()
                .map(|p| p.dst.clone())
                .filter(|d| !d.trim().is_empty())
        });
        *self
            .retryable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(RetryCtx {
            utt_id: utt_id.0,
            src: SecretText(src),
            dst: dst.map(SecretText),
        });
    }

    fn clear_retryable(&self) {
        *self
            .retryable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// N-1128：live 句译完就记下重发上下文（播放阶段写麦失败时 `live_sent` 已被 `PersistUtterance` 摘掉）。
    fn remember_live_retry(&mut self, utt: UtteranceId, src: &str, dst: &str) {
        self.live_retry.insert(
            utt.0,
            RetryCtx {
                utt_id: utt.0,
                src: SecretText(src.to_string()),
                dst: Some(SecretText(dst.to_string())),
            },
        );
        while self.live_retry.len() > 32 {
            self.live_retry.pop_last();
        }
    }

    /// N-1128：一直说路写虚拟麦失败时，把这一句的原文/译文留成可重发上下文。
    /// 必须在 `PlaybackEnd` 落库前调用（`live_sent` 随之被摘掉）。
    fn capture_mic_fail_ctx(&mut self, utt: UtteranceId) {
        let ctx = self.live_retry.get(&utt.0).cloned().or_else(|| {
            self.live_sent.get(&utt).map(|e| RetryCtx {
                utt_id: utt.0,
                src: SecretText(e.src.clone()),
                dst: e.dst.clone().map(SecretText),
            })
        });
        let Some(ctx) = ctx else {
            return;
        };
        *self
            .retryable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ctx.clone());
        self.mic_fail_ctx = Some(ctx);
    }

    fn start_playback(&mut self, tag: Tag, samples: Vec<f32>, tail: Option<TailFeed>) {
        // 正式发送出声时绝不让试听叠在上面。
        self.cancel_preview();
        self.play_seq += 1;
        let seq = self.play_seq;
        self.deps.gate.begin_playback();
        self.fade.store(false, Ordering::SeqCst);
        let tok = CancellationToken::new();
        self.play = Some(tok.clone());
        let buf: PlayBuf = Arc::new(std::sync::Mutex::new(samples));
        let played = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let played_at = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let written = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let wrote = Arc::new(AtomicBool::new(false));
        let t_ctx = tokio::time::Instant::now();
        self.play_ctx = Some(PlayCtx {
            buf: Arc::clone(&buf),
            started: t_ctx,
            played_ms: Arc::clone(&played),
            played_at_ms: Arc::clone(&played_at),
            written_ms: Arc::clone(&written),
            pipeline_utt: tail.is_some().then_some(tag.utt),
            wrote: Arc::clone(&wrote),
        });
        let (sink, tx, fade) = (
            Arc::clone(&self.deps.sink),
            self.tx.clone(),
            Arc::clone(&self.fade),
        );
        let fmt = sink.format();
        let ch = usize::from(fmt.channels.max(1));
        let block_frames = (u64::from(fmt.sample_rate) * PLAY_BLOCK_MS / 1000).max(1) as usize;
        let block_len = block_frames * ch;
        let (lat_t0, utt) = (self.lat_t0, tag.utt.0);
        let jitter = Arc::clone(&self.jitter);
        let wrote_flag = Arc::clone(&wrote);
        let played_head = Arc::clone(&played);
        let played_at_head = Arc::clone(&played_at);
        let written_head = Arc::clone(&written);
        tokio::spawn(async move {
            let mut res = Ok(());
            let mut first = true;
            let mut pos = 0usize;
            let (mut tail, mut tail_done) = match tail {
                Some(t) => (Some(t), false),
                None => (None, true),
            };
            // 句首预缓冲（流水线句）：目标音频 + （仅当引擎 RTF 判断第二块赶不上时才等的）第二块；
            // 整句到齐/等够 500ms 放行（audio-pipeline §7.5，N-1148 + 票 75）。Kokoro/系统朗读仍等第二块；
            // melo/vctk 的 RTF 0.09–0.16 使第二块必能在首块播完前合成好，再硬等纯属空转。
            let second_required = tail.as_ref().is_none_or(|t| t.second_chunk);
            let engine = tail.as_ref().and_then(|t| t.engine);
            let mut chunks: u32 = 1;
            let mut last_arrive = tokio::time::Instant::now();
            if tail.is_some() {
                let w0 = tokio::time::Instant::now();
                let rate_ch = u64::from(fmt.sample_rate.max(1)) * ch as u64;
                loop {
                    let buffered_ms = {
                        let b = buf
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        b.len() as u64 * 1000 / rate_ch
                    };
                    let waited = u64::try_from(w0.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let ready = jitter.lock().map_or(true, |j| {
                        j.ready(buffered_ms, tail_done, chunks, waited, second_required)
                    });
                    if ready {
                        break;
                    }
                    let Some(t) = tail.as_mut() else { break };
                    let left = Duration::from_millis(jitter::MAX_WAIT_MS.saturating_sub(waited));
                    let next = tokio::select! {
                        c = t.rx.recv() => Some(c),
                        () = tokio::time::sleep(left) => None,
                        () = tok.cancelled() => return,
                    };
                    match next {
                        Some(Some(c)) => {
                            let out = t.renderer.push(&c);
                            chunks += 1;
                            last_arrive = tokio::time::Instant::now();
                            buf.lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .extend(out);
                        }
                        Some(None) => {
                            tail_done = true;
                            let out = t.renderer.finish();
                            buf.lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .extend(out);
                        }
                        None => break, // 等够了：现有的先放
                    }
                }
                let ms = u32::try_from(w0.elapsed().as_millis()).unwrap_or(u32::MAX);
                tracing::info!(
                    target: "ptt::speak",
                    stage = "latency_speak_prebuffer",
                    utt,
                    ms,
                    engine = engine.map_or("none", EngineId::token),
                    second_required,
                    count = chunks,
                    "latency"
                );
            }
            let (mut underruns, mut internal_waits, mut in_gap) = (0u32, 0u32, false);
            // 写出节拍（N-863）：稳定领先播放头 WRITE_AHEAD_MS，而不是“写一块睡一块”（后者每个块边界都可能欠载断音）。
            let t_play = tokio::time::Instant::now();
            let now_ms = move || u64::try_from(t_play.elapsed().as_millis()).unwrap_or(u64::MAX);
            let mut pacer = pacing::Pacer::new(now_ms(), pacing::WRITE_AHEAD_MS);
            loop {
                if tok.is_cancelled() {
                    return;
                }
                // 取下一块：够一整块就取；流已结束则把零头也取走；否则等后续块到达。
                let block: Option<Vec<f32>> = {
                    let b = buf
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let avail = b.len().saturating_sub(pos);
                    if avail >= block_len || (tail_done && avail > 0) {
                        let end = (pos + block_len).min(b.len());
                        Some(b[pos..end].to_vec())
                    } else {
                        None
                    }
                };
                let Some(block) = block else {
                    if tail_done {
                        break;
                    }
                    let Some(t) = tail.as_mut() else { break };
                    // 取块等待：一次停顿只数一次。拆成两类（N-1046）——`waited_ms ≥ ahead_ms` 才是真的
                    // 把设备缓冲抽干（可听断音，`tts_underrun`）；否则只是内部取块等待（`tts_internal_wait`），
                    // 不计欠载、不触发预缓冲提升。单句可听断音 >2 次 → 提高预缓冲（本会话）。
                    let ahead = pacer.ahead_ms(now_ms());
                    let w0 = tokio::time::Instant::now();
                    let next = tokio::select! {
                        c = t.rx.recv() => c,
                        () = tok.cancelled() => return,
                    };
                    let waited = u64::try_from(w0.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let arrive_ms =
                        u32::try_from(last_arrive.elapsed().as_millis()).unwrap_or(u32::MAX);
                    last_arrive = tokio::time::Instant::now();
                    if !first && !in_gap {
                        in_gap = true;
                        if pacing::starves_device(ahead, waited) {
                            underruns += 1;
                            let boosted = jitter
                                .lock()
                                .map(|mut j| j.on_underrun(underruns))
                                .unwrap_or(false);
                            tracing::info!(target: "ptt::speak", stage = "tts_underrun", utt, count = underruns, kind = if boosted { "boosted" } else { "underrun" }, ahead_ms = ahead, waited_ms = waited, "underrun");
                        } else {
                            internal_waits += 1;
                            tracing::info!(target: "ptt::speak", stage = "tts_internal_wait", utt, count = internal_waits, ahead_ms = ahead, waited_ms = waited, "internal wait");
                        }
                    }
                    let out = match next {
                        Some(c) => {
                            chunks += 1;
                            // 每块到达间隔（含合成耗时）与到达时的领先量：核对块长非增是否真的不欠载（N-1062）。
                            tracing::info!(target: "ptt::speak", stage = "tts_chunk_arrive", utt, count = chunks, ms = arrive_ms, ahead_ms = ahead, "chunk arrive");
                            t.renderer.push(&c)
                        }
                        None => {
                            tail_done = true;
                            t.renderer.finish()
                        }
                    };
                    buf.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .extend(out);
                    continue;
                };
                in_gap = false;
                pacer.before_write(now_ms());
                pos += block.len();
                let faded = fade.load(Ordering::SeqCst);
                // `write` 首次会同步 `opener.open()`（CoreAudio 打开虚拟麦可能很慢）：让出 worker，
                // 取消键/热键 tick 不被拖住（见 `crate::blocking`；`clear()` 仍可在锁外打断打开中的流）。
                let r = if faded {
                    let mut b = block.clone();
                    audio::fade_out(&mut b);
                    crate::blocking::run_blocking(|| sink.write(&b))
                } else {
                    crate::blocking::run_blocking(|| sink.write(&block))
                };
                if first {
                    first = false;
                    wrote_flag.store(true, Ordering::SeqCst);
                    if let Some(t0) = lat_t0 {
                        let ms = u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX);
                        tracing::info!(target: "ptt::speak", stage = "latency_speak_vmic_first_write", utt, ms, "latency");
                    }
                }
                if let Err(e) = r {
                    res = Err(e);
                    break;
                }
                if faded {
                    break; // 在块边界淡出后结束，剩余音频丢弃
                }
                // T-07：记真实播放头 = 已写毫秒 − 在途领先量（pacer 领先设备约 `WRITE_AHEAD_MS`）。
                // 打断/撤回的淡出尾据此取样本，不再按“已写进度/开播起墙钟”多跳约 200ms。
                // 必须先 `after_write` 再取 `ahead_ms`：`Pacer` 的写入量在 `after_write` 里累加，
                // 先取会把本块的毫秒漏算，播放头凭空落后一块。
                let rate = u64::from(fmt.sample_rate.max(1));
                let ms = (block.len() / ch) as u64 * 1000 / rate;
                let nap = pacer.after_write(now_ms(), ms);
                let written_ms = ((pos / ch) as u64) * 1000 / rate;
                let ahead = pacer.ahead_ms(now_ms());
                played_head.store(written_ms.saturating_sub(ahead), Ordering::SeqCst);
                written_head.store(written_ms, Ordering::SeqCst);
                played_at_head.store(
                    u64::try_from(t_ctx.elapsed().as_millis()).unwrap_or(u64::MAX),
                    Ordering::SeqCst,
                );
                if nap > 0 {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(nap)) => {}
                        () = tok.cancelled() => return,
                    }
                }
            }
            if res.is_ok() {
                sink.end_utterance();
                // 写入端领先播放头：最后一块写完时音频还没播完，等播完再收句（回声门控/状态机据此判断“说完了”）。
                let rest = pacer.ahead_ms(now_ms());
                if rest > 0 {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(rest)) => {}
                        () = tok.cancelled() => return,
                    }
                }
            }
            let _ = tx.send(Msg::PlayDone { tag, seq, res });
        });
    }

    /// 硬停：丢弃未写缓冲、关回声冷却（新输入优先）。
    fn stop_playback(&mut self) {
        self.cancel_preview();
        let was_playing = self.play.take().map(|p| p.cancel()).is_some();
        let ctx = self.play_ctx.take();
        self.play_seq += 1;
        match ctx {
            // 播放中被取消/撤回：清缓冲后补一段 20ms 线性淡出尾再收句，避免硬切爆音（N-029）。
            Some(ctx) if was_playing && ctx.wrote.load(Ordering::SeqCst) => {
                // T-07：真实播放头 = 上次记录的播放头 + 距上次记录的墙钟推进（不超过已写毫秒）。
                let last = ctx.played_ms.load(Ordering::SeqCst);
                let at = ctx.played_at_ms.load(Ordering::SeqCst);
                let now_ms = u64::try_from(ctx.started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let played = last
                    .saturating_add(now_ms.saturating_sub(at))
                    .min(ctx.written_ms.load(Ordering::SeqCst));
                let samples = ctx
                    .buf
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                crate::listen::voice::cut_with_fade(
                    &*self.deps.sink,
                    &samples,
                    self.deps.sink.format(),
                    played,
                );
            }
            _ => self.deps.sink.clear(),
        }
        let now = self.now();
        self.deps.gate.end_playback(now, false);
    }
}

#[cfg(test)]
mod release_tests {
    use super::take_release_due;

    #[test]
    fn stale_release_does_not_drop_a_newer_pending_release() {
        let mut pending = Some((2, 250));
        assert_eq!(take_release_due(&mut pending, 1), None);
        assert_eq!(pending, Some((2, 250)), "旧计时器不得取走新一次的待释放");
        assert_eq!(take_release_due(&mut pending, 2), Some(250));
        assert_eq!(pending, None);
    }
}
