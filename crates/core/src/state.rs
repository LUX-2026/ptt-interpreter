//! 两条链路（speak / listen）的状态机：`step` 为无 IO 纯函数，表驱动，见 spec/state-machine.md。
//!
//! 约定：
//! - `Error` 状态在 spec 中为"可恢复，回 Idle"的瞬态：这里直接发 `ShowBanner` 并落到 `Idle`，不单设 `Phase::Error`。
//! - 与本链路无关/当前状态下非法的事件：`Transition.handled=false`，状态与动作原样不变（stale 事件即按此丢弃）。
//! - 事件携带的 `utt_id` 与当前句不符（旧代际）→ 视为过期，丢弃。
//! - listen 链路 `phase` 只在 `Idle/Capturing` 间切换；每句的识别/翻译/朗读并行进行，用 `inflight` 计数。
//! - 日志与事件不携带文本以外的敏感信息；`Action/Event` 里的文本只在内存中流转。

use crate::backlog::BacklogLevel;
use crate::error::{AppError, ErrorCode};
use crate::send_gate::{self, GateBlock, GateRoute};
use crate::types::{Chain, Lang, PcmRef, PermKind, UtteranceId, VoiceKind};

pub const MIN_RECORD_MS: u32 = 200;
pub const TAP_LOCK_MS: u32 = 250;
/// live 模式朗读队列上限的**默认值**（= schema `pipeline.tts_queue_max` 默认 3）：超出的句子只保留字幕（积压阶梯 L2“跳最新”）。
/// 实际取值读配置，见 [`StepCfg::tts_queue_max`]。
pub const TTS_QUEUE_MAX: usize = 3;

/// 发言侧（live / 一直说）连续“最终失败”的翻译句数阈值（S5）：达到即 `MicFallback`。
/// 旁听侧 `ListenFallback` 有自己的一份计数（T-0076），两侧互不影响。
pub const SPEAK_FALLBACK_STREAK: u8 = 2;
/// 翻译重试退避（core-api §4）：第 1、2 次重试前等待；之后沿用最后一档。translate crate 与状态机共用本常量。
pub const RETRY_BACKOFF_MS: [u64; 2] = [400, 1200];
/// 退避抖动上限（比例，≤20%）。
pub const RETRY_JITTER_MAX: f64 = 0.20;
/// `Retry-After` 上限（ms）；服务端要求更久则不重试（core-api §4）。
pub const RETRY_AFTER_CAP_MS: u64 = 5_000;

// ───────────── 配置子集 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Off,
    Hold,
    Toggle,
    Live,
}

/// 听源（ADR-0023，`link.listen.source`）：默认只听系统声音。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListenSource {
    /// 系统声音 tap（现有链路）。
    #[default]
    System,
    /// 只听 `link.listen.room_mic` 指定的房间麦克风。
    Room,
    /// 系统声音 + 房间麦克风（合流去重）。
    Both,
}

impl ListenSource {
    /// 解析配置值；未知/缺省一律按 `system`（schema 默认值保证正常路径不会出现未知值）。
    pub fn parse(s: Option<&str>) -> Self {
        match s {
            Some("room") => Self::Room,
            Some("both") => Self::Both,
            _ => Self::System,
        }
    }

    /// room/both 下麦克风被旁听占用，发言方向不可用（ADR-0023：不做并发）。
    pub const fn blocks_speak(self) -> bool {
        !matches!(self, Self::System)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Subtitle,
    Voice,
    Both,
}

impl OutputMode {
    pub fn has_voice(self) -> bool {
        !matches!(self, OutputMode::Subtitle)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnInterrupt {
    FinishSentence,
    StopAtChunk,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetOnCap {
    Continue,
    SourceOnly,
    Stop,
}

/// 状态机用到的配置子集（由 `Config::step_cfg()` 生成；默认值与 schema 默认一致，有测试保证）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCfg {
    pub trigger: Trigger,
    /// 听源（`link.listen.source`，ADR-0023）：room/both 下发言不可用。
    pub listen_source: ListenSource,
    /// 房间麦克风的输入设备 UID（`link.listen.room_mic`；`None`=未选，不回落默认输入）。
    pub listen_room_mic: Option<String>,
    pub confirm: bool,
    pub speak_output: OutputMode,
    pub listen_output: OutputMode,
    pub tap_to_lock: bool,
    pub undo_window_ms: u32,
    /// 强制确认总开关（`speak.auto_send_guard`）：false → 五条规则全部不强制。
    pub auto_send_guard: bool,
    /// 五条强制确认规则的逐条开关（`speak.guard.*`，N-1109）：只在该条命中且总开关开时强制确认。
    pub guard_number: bool,
    pub guard_length_ratio: bool,
    pub guard_low_confidence: bool,
    pub guard_cross_talk: bool,
    pub guard_lang_mismatch: bool,
    pub correction_prefix: bool,
    pub yield_after_ms: u32,
    pub on_interrupt: OnInterrupt,
    pub adaptive: bool,
    pub budget_on_cap: BudgetOnCap,
    /// live 朗读队列上限（`pipeline.tts_queue_max`，默认 3）。
    pub tts_queue_max: usize,
}

impl Default for StepCfg {
    fn default() -> Self {
        Self {
            trigger: Trigger::Hold,
            listen_source: ListenSource::System,
            listen_room_mic: None,
            confirm: true,
            speak_output: OutputMode::Voice,
            listen_output: OutputMode::Subtitle,
            tap_to_lock: false,
            undo_window_ms: 1200,
            auto_send_guard: true,
            guard_number: true,
            guard_length_ratio: true,
            guard_low_confidence: true,
            guard_cross_talk: true,
            guard_lang_mismatch: true,
            correction_prefix: true,
            yield_after_ms: 1200,
            on_interrupt: OnInterrupt::StopAtChunk,
            adaptive: true,
            budget_on_cap: BudgetOnCap::Continue,
            tts_queue_max: TTS_QUEUE_MAX,
        }
    }
}

impl StepCfg {
    /// 同室收音互斥（ADR-0023）：room/both 下麦克风被旁听占用，发言“开始采集”一律不可用。
    /// 返回拒绝原因（`None` = 可以发言）；`room_mic` 未选与已选给不同原因，界面据此给不同下一步。
    pub fn room_mic_block(&self) -> Option<BusyReason> {
        if !self.listen_source.blocks_speak() {
            return None;
        }
        Some(if self.listen_room_mic.is_none() {
            BusyReason::RoomMicUnset
        } else {
            BusyReason::RoomMic
        })
    }

    /// 强制确认出口：总开关 `speak.auto_send_guard` 关 → 一律不强制；否则逐条规则判定
    /// （`speak.guard.*`，N-1109）。`Discarded` 不是守卫规则（live 确认窗取消标记），在总开关开时照旧透传。
    pub fn guard_forced(&self, risk: Option<RiskReason>) -> Option<RiskReason> {
        let r = risk?;
        if !self.auto_send_guard {
            return None;
        }
        let rule_on = match r {
            RiskReason::Number => self.guard_number,
            RiskReason::LengthRatio => self.guard_length_ratio,
            RiskReason::LowConfidence => self.guard_low_confidence,
            RiskReason::CrossTalk => self.guard_cross_talk,
            RiskReason::LangMismatch => self.guard_lang_mismatch,
            RiskReason::Discarded => true,
        };
        rule_on.then_some(r)
    }
}

// ───────────── 事件 / 动作 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskReason {
    Number,
    LengthRatio,
    LowConfidence,
    CrossTalk,
    /// 模式 A/键入发言：这句按文字系判定为“对方语言”（`lang.mine` 多半设反了，N-200）；强制确认并提示互换。
    LangMismatch,
    /// 仅 live（模式 B 确认窗口）：用户在确认窗口里取消了这一句，只留字幕不朗读（U7b）。
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRole {
    Asr,
    Tts,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetKind {
    Wifi,
    Ethernet,
    Cellular,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetScope {
    Daily,
    Monthly,
}

/// `perf.adaptive` 降级阶梯：关草稿 → 降 ASR 档。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DegradeStep {
    None,
    DraftOff,
    AsrTierDown,
}

impl DegradeStep {
    fn from_level(level: u8) -> Self {
        match level {
            0 => DegradeStep::None,
            1 => DegradeStep::DraftOff,
            _ => DegradeStep::AsrTierDown,
        }
    }
    const LADDER: [DegradeStep; 2] = [DegradeStep::DraftOff, DegradeStep::AsrTierDown];
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    // speak
    PressStart,
    PressRelease {
        held_ms: u32,
    },
    Toggle {
        held_ms: u32,
    },
    LiveStart,
    LiveStop,
    /// 模式切换清理（2026-12-03 用户裁定「几个模式切换状态也要清理切换」）：只清一直说路的
    /// 降级/失败运行态（`mic_fallback`/`mic_failed`/连续失败计数），不开始采集、不改 `live_active`。
    /// 与 `LiveStart` 的区别：被静音/全停/前置门拦住时也要先清掉上一模式的残留事实，避免 UI 继续
    /// 显示「翻译断了/对方听不到」而模式早已切走。
    LiveReset,
    HotkeyLost,
    Cancel,
    ConfirmSend {
        utt_id: UtteranceId,
        text_src: String,
        text_dst: String,
    },
    ConfirmDiscard {
        utt_id: UtteranceId,
    },
    /// 确认窗“重录”（V2-5 补）：丢弃本句并回到“待说话/再次取音”。AwaitConfirm 与 Idle（空识别后的窗）受理，见 spec/state-machine。
    ConfirmRerecord {
        utt_id: UtteranceId,
    },
    Retranslate {
        utt_id: UtteranceId,
        text_src: String,
    },
    /// `speak_retry{utt_id}`（S4 / N-1121）：整句重发。当前实现没有独立 `Failed` 相位，
    /// 由 `Idle`（终局失败后）或同句 `AwaitConfirm` 受理；`text_dst=Some` 直接用该译文合成，
    /// `None` 表示原文已改/译文缺失，先按 `text_src` 重新翻译。不重新识别。
    RetryFailed {
        utt_id: UtteranceId,
        text_src: String,
        text_dst: Option<String>,
    },
    /// 云端发言腿已定稿、需要用户确认（票 79）：`Idle → AwaitConfirm`。
    /// 译音由方案层暂存，`CloudSend` 才放行；`CloudDiscard` 丢弃（不出声、不落库）。
    /// 云端没有本地风险源，`forced` 恒为空；前置门仍在 `CloudSend` 那一刻判定。
    CloudConfirmReady {
        utt_id: UtteranceId,
    },
    /// 云端确认句放行（用户点发送）：撤确认键、回 Idle；译音由方案层放出，**不走本地 TTS**。
    CloudSend {
        utt_id: UtteranceId,
    },
    /// 云端确认句放弃（用户点放弃/Esc/取消/被新句顶替）：撤确认键、发 `Discarded`、回 Idle。
    CloudDiscard {
        utt_id: UtteranceId,
    },
    /// 关闭态按发言热键、用户选「翻译这一句（仅此一次）」（票 11）：
    /// Idle → 直接进入锁定录音（等价轻点锁定，再按一次发言键结束）；不改 `speak.mode`。
    OnceStart,
    StopPlayback,
    UndoExpired,
    ReplayLast,
    /// 常用语未命中预翻译缓存（T-0043）：Idle 时从翻译阶段起走同一条 speak 链路。
    PhraseLive {
        text_src: String,
    },
    /// 常用语命中预翻译缓存（T-0043）：跳过翻译与确认，直接合成；`risk` 来自预翻译时的数字校验。
    QuickPhraseSend {
        text_src: String,
        text_dst: String,
        risk: Option<RiskReason>,
    },
    PanicStop,
    PeerSpeech {
        dur_ms: u32,
    },
    CorrectionExpired,
    VirtualMicUnavailable(ErrorCode),
    /// 同传箱麦克风探测结果（票 16）：`false` = 未安装 / 写不进去，发送前先出安装卡。
    VirtualMicReady {
        ready: bool,
    },
    // pipeline
    VadSentenceEnd {
        utt_id: UtteranceId,
        pcm_ref: PcmRef,
    },
    AsrOk {
        utt_id: UtteranceId,
        text: String,
        lang: Lang,
    },
    AsrEmpty {
        utt_id: UtteranceId,
    },
    /// 旁听专用：`both` 双路去重把这一句判为另一路回声，静默摘除在途。
    /// 无横幅、无字幕、不落库、不翻译（票 A3；spec/state-machine/02-matrix-events.md 核心事件）。
    AsrSuppressed {
        utt_id: UtteranceId,
    },
    AsrErr(AppError),
    /// 旁听专用：带 utt_id 的识别失败（V2-02）。`AsrErr` 无 id、按最老在途句归属，
    /// 会误摘正在翻译的句子（其定稿与落库丢失）；旁听 actor 一律发本事件，精确摘除失败的那一句。
    AsrErrFor {
        utt_id: UtteranceId,
        err: AppError,
    },
    TrOk {
        utt_id: UtteranceId,
        text: String,
        risk: Option<RiskReason>,
    },
    TrErr {
        utt_id: UtteranceId,
        err: AppError,
        will_retry: bool,
    },
    TtsChunkReady {
        utt_id: UtteranceId,
    },
    TtsErr(AppError),
    /// speak 后台槽的合成失败（带句 id，避免误伤当前句）。
    TtsErrFor {
        utt_id: UtteranceId,
        err: AppError,
    },
    PlaybackEnd {
        utt_id: UtteranceId,
    },
    // listen / 会话
    ListenResume,
    ListenPause,
    SessionStart,
    SessionEnd,
    PreflightFailed(AppError),
    SelfCheckDone {
        excluded: bool,
    },
    HeadphonesConfirmed,
    // 外部
    PermChanged {
        kind: PermKind,
        granted: bool,
    },
    DeviceChanged,
    CaptureFailed(AppError),
    /// 旁听专用（票 A3）：`both` 的房间腿失效（未选/丢失/无权限/模型失败），系统声音腿继续。
    /// 只弹一次横幅，**不** `StopCapture`；听源状态「只听电脑声音」由票 A4 的界面读取。
    ListenRoomLegFailed(AppError),
    ConfigChanged {
        keys: Vec<String>,
    },
    PresetChanged,
    ModelLoadFailed {
        model_id: String,
        role: ModelRole,
    },
    BreakerChanged {
        open: bool,
    },
    SystemSleep,
    SystemWake,
    NetworkPath {
        online: bool,
        kind: NetKind,
    },
    ThermalChanged {
        level: u8,
    },
    BackendSwitched {
        task: String,
        from: String,
        to: String,
    },
    BudgetExceeded {
        scope: BudgetScope,
    },
    BacklogChanged {
        level: BacklogLevel,
    },
    /// 解除一键全停造成的输出锁定（T-0032）：speak 链路由 PTT 再按自行解除，
    /// 本事件供上层把解除同步给另一条链路（旁听朗读）。
    OutputUnlock,
    /// 发言静音开关（T-0048，运行态，不是配置；仅发言链路受理，旁听链路忽略）。
    SpeakMute {
        muted: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyReason {
    Processing,
    AwaitConfirm,
    /// 发言静音中（T-0048）：新的按键/打字/短语/重播被忽略。
    Muted,
    /// 录音被取消（取消键 `hotkeys.cancel`/面板取消；T-0051）：丢弃本次录音，一行反馈“已取消本次录音”。
    Cancelled,
    /// 听源为房间麦克风/两者且已选房间麦（ADR-0023）：麦克风被旁听占用，发言不可用。
    RoomMic,
    /// 听源为房间麦克风/两者但 `link.listen.room_mic` 未选：先选设备，不回落默认输入。
    RoomMicUnset,
    /// 已选云端发言但首次告知未同意，采音挂起。
    CloudConsent,
    /// 云端发言降级且 `fallback_local=false`，采音挂起（不自动回本地）。
    CloudDegraded,
}

/// 发往前端的 UI 事件（经 ipc.md 事件承载；此处为核心子集）。
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    HotkeyBusy {
        reason: BusyReason,
    },
    SubtitleFinal {
        utt_id: UtteranceId,
    },
    TranslationPending {
        utt_id: UtteranceId,
    },
    PerfWarning,
    Interrupted {
        utt_id: UtteranceId,
    },
    Discarded {
        utt_id: UtteranceId,
    },
    /// 确认期间被“重录”顶替的旧稿：与 `Discarded` 同样结束确认阶段，但随后已开始新录音（N-865），
    /// 前端据此让确认窗保持、内容切“正在录音…”，而不是关窗再重开。
    DiscardedForRerecord {
        utt_id: UtteranceId,
    },
    Replayed {
        utt_id: UtteranceId,
    },
    /// 试听开始/结束（`speak_preview{utt_id}`，N-1121）：只进本机耳机，不写虚拟麦；
    /// IPC 映射为既有 `playback{state:"start"/"end",utt_id}`，与正常朗读共用 ON AIR 指示。
    PreviewStarted {
        utt_id: UtteranceId,
    },
    PreviewEnded {
        utt_id: UtteranceId,
    },
    /// 发言单次路终局失败（S4 / N-1121）：可变 `failed` 相位的唯一事实来源。
    /// `stage` ∈ `translate` / `synth` / `write`；`code` 取 errors.md 既有码。
    /// 句子不丢（已落库），前端据此显示红色感叹号并调 `speak_retry{utt_id}`。
    SpeakFailed {
        utt_id: UtteranceId,
        code: ErrorCode,
        retryable: bool,
        stage: &'static str,
    },
    BacklogLevel(BacklogLevel),
    NetworkStatus {
        online: bool,
    },
    BackendSwitched {
        task: String,
        from: String,
        to: String,
    },
    BreakerChanged {
        open: bool,
    },
    ConfigApplied,
    /// 一键全停后输出已锁定（横幅“已全停，按说话键恢复”，非模态）。
    OutputLocked,
    /// 输出锁定已解除。
    OutputUnlocked,
    /// 发言静音状态变化（镜像给 `tray_state` 的 `speak.muted`；不单独外发事件）。
    SpeakMuteChanged {
        muted: bool,
    },
    /// 发言链路（live）这一句朗读被略过，字幕仍在（外发 `tts_skipped{utt_id, reason}`）。
    /// reason：`skip_latest`（朗读队列满）| `crosstalk`（疑似对方声音串进麦）| `synth_failed`（合成失败）。
    TtsSkipped {
        utt_id: UtteranceId,
        reason: &'static str,
    },
    /// 确认队列深度 / 当前 `ready` 句变化（票 14，R9 / U-01 / U-06）：`depth` 是当前句之外
    /// 还在等待确认的句数，`utt_id` 是当前 ready。票 08 后说话条退役，前端不再显示队列计数；
    /// 字幕窗底部固定区只承载当前句确认，事件保留给状态机与后续需要队列深度的地方。
    ConfirmQueue {
        depth: u32,
        utt_id: Option<UtteranceId>,
    },
    /// 一直说路的运行事实（票 15，S5 / S7 / WC-5 / WD-2）：外发 `speak_mic_state{state}`。
    /// - `MicLive`：一直说已开（含用户重新开，离开 `mic_fallback` / `mic_failed`）；
    /// - `MicFallback`：连续 2 句翻译最终失败 → 切原声直通、不自动恢复（需用户重新开一直说）；
    /// - `MicFailed`：虚拟麦写不进去 / 合成彻底失败（引擎链耗尽，N-1135）→ 一直说已停；原声也出不去，界面**不得**显示「原声 →」；
    /// - `MicStopped`：关闭一直说时未进识别的半句已丢弃（S7，`HalfDiscarded`）。
    MicLive,
    MicFallback,
    MicFailed,
    MicStopped,
    /// 首次真要送译音、但同传箱麦克风没装（WC-17，票 16）：说话条出安装卡三步。
    VirtualMicSetup,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    StartCapture,
    StopCapture,
    StartAsr(UtteranceId),
    StartTranslate {
        utt_id: UtteranceId,
        text: String,
        correction_prefix: bool,
    },
    /// 待确认（票 11）：没有倒计时。句子保留到用户点发送/放弃，或说下一句顶替。
    EmitConfirmRequest {
        utt_id: UtteranceId,
        forced: Option<RiskReason>,
    },
    RegisterConfirmKeys,
    UnregisterConfirmKeys,
    StartTts {
        utt_id: UtteranceId,
        text: String,
        voice: VoiceKind,
    },
    /// 降级固定音色后对同一句重试合成。
    RetryTtsFixed {
        utt_id: UtteranceId,
    },
    StopPlayback,
    ClearTtsQueue,
    CancelInflight,
    OpenGate,
    CloseGate,
    StartUndoTimer {
        ms: u32,
    },
    FadeOutAtChunk,
    ReplayLast,
    Emit(UiEvent),
    /// 只加本链路代际号。
    BumpGen(Chain),
    PersistUtterance(UtteranceId),
    ScheduleRetry {
        utt_id: UtteranceId,
        after_ms: u64,
    },
    QueueBackfill {
        utt_id: UtteranceId,
    },
    BackfillTranslations,
    DegradeTts,
    DowngradeTier,
    Degrade(DegradeStep),
    ApplyBacklog(BacklogLevel),
    ApplyBudgetCap {
        scope: BudgetScope,
        on_cap: BudgetOnCap,
    },
    PauseListenTts,
    ResumeListenTts,
    EnterSelfLoopGuard,
    RebuildDevices,
    SaveCursor,
    ProbeEnvironment,
    ResumeSession,
    ShowBanner(ErrorCode),
}

// ───────────── 状态 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    Idle,
    Capturing,
    /// tap_to_lock：短按松开后的锁定录音。
    Locked,
    Recognizing,
    Translating,
    AwaitConfirm,
    Synthesizing,
    /// 撤回窗口：已合成、输出闸门关闭。
    Holding,
    Outputting,
}

impl Phase {
    pub const ALL: [Phase; 9] = [
        Phase::Idle,
        Phase::Capturing,
        Phase::Locked,
        Phase::Recognizing,
        Phase::Translating,
        Phase::AwaitConfirm,
        Phase::Synthesizing,
        Phase::Holding,
        Phase::Outputting,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotStage {
    Recognizing,
    Translating,
    /// 关闭「发送前确认」时的后台直发：合成/播放中。
    Synthesizing,
}

/// 一句被新句顶到后台后的按句状态（`ChainState.slots`）。
#[derive(Debug, Clone, PartialEq)]
pub struct SpeakSlot {
    pub utt: UtteranceId,
    pub stage: SlotStage,
    /// 翻译结果带来的强制确认原因（晋升为 `ready` 时随 `EmitConfirmRequest` 发出）。
    pub forced: Option<RiskReason>,
    pub retry_n: u8,
    pub tts_degraded_tried: bool,
}

/// 后台完成、等待确认的一句（`ChainState.confirm_queue`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ReadySlot {
    pub utt: UtteranceId,
    pub forced: Option<RiskReason>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChainState {
    pub chain: Chain,
    pub phase: Phase,
    /// 代际号：取消/结束时 +1（与 `Action::BumpGen` 同步）。
    pub gen: u64,
    /// speak：当前句；listen 不用。全局 `phase` 只代表这一句。
    pub utt: Option<UtteranceId>,
    pub next_utt: u64,
    /// speak：被新句顶到后台、仍在识别/翻译/合成的句子（按 `utt_id` 推进，互不覆盖）。
    /// 全局 `phase` 不代表它们；它们完成后按完成顺序进 `confirm_queue` 或直接送出。
    pub slots: Vec<SpeakSlot>,
    /// speak：后台完成、等待用户确认的句子（完成顺序，队首是唯一 `ready`）。
    pub confirm_queue: Vec<ReadySlot>,
    /// listen：在途（已送识别、尚未出字幕）句数。
    pub inflight: u32,
    /// 在途句 id 集合（与 `inflight` 同步）；不在集合内的 pipeline 事件按过期丢弃。
    /// speak 仅用于 live 模式下已切走、仍在识别/翻译的句子。
    pub inflight_ids: Vec<UtteranceId>,
    /// speak live：已排队朗读、尚未播完的句子（受 `StepCfg::tts_queue_max` 约束）。
    pub live_tts_ids: Vec<UtteranceId>,
    pub live_active: bool,
    /// 发言侧（live）连续“最终失败”的翻译句数（S5）：只数重试耗尽/不可重试；成功一句清零，其他事件不改变。
    /// 旁听侧计数不在本字段，两侧互不影响。
    pub speak_fail_streak: u8,
    /// `MicFallback` 运行态相位（S5 / IA-1）：连续 2 句翻译最终失败后 `live_active=false`、原声直通；
    /// **不自动恢复**，用户重新开一直说（`LiveStart`）才清除。
    pub mic_fallback: bool,
    /// `MicFailed` 运行态相位（WC-5 / N-1135）：虚拟麦写不进去或合成彻底失败（原声也出不去），一直说已停；
    /// 用户重新开一直说才清除。
    pub mic_failed: bool,
    pub forced_confirm: Option<RiskReason>,
    pub via_confirm: bool,
    pub tts_degraded_tried: bool,
    pub retry_n: u8,
    pub perm_ok: bool,
    /// 同传箱麦克风（虚拟麦）已安装且可写（WC-17 / WC-18，票 16）。由 app 层把平台探测结果经
    /// `Event::VirtualMicReady` 灌入；`true` = 默认乐观，未探测到缺失前不拦。发送前经 `send_gate` 判定。
    pub virtual_mic_ready: bool,
    /// listen：采集是被“系统声音权限丢失”停掉的（不是用户暂停/从未开始）。授权恢复或用户点“重新检测”时据此自动重建采集，
    /// 不必退出重开应用；用户暂停/会话结束时清除。
    pub perm_stopped: bool,
    pub self_loop_guard: bool,
    pub headphones_ack: bool,
    pub backlog: BacklogLevel,
    pub sleeping: bool,
    pub resume_after_wake: bool,
    pub online: bool,
    pub breaker_open: bool,
    pub correction_pending: bool,
    pub degrade_step: DegradeStep,
    /// 预算到上限后的翻译封顶模式（None=不封顶）。source_only：识别不停、新句只出原文字幕；
    /// stop：停翻，新句只落库原文、不出字幕。
    pub cap_mode: Option<BudgetOnCap>,
    /// speak：自动发送撤回窗口仍在计时（与合成并行，T-0032）；窗口内闸门关、Esc 可撤回。
    pub undo_pending: bool,
    /// 本句已起过撤回窗口（并行或兼容路径），不再重复起窗。
    pub undo_started: bool,
    /// 一键全停后的输出锁定：锁定期间不朗读/不合成，PTT 再按（或 `OutputUnlock`）解除。
    pub output_locked: bool,
    /// speak：发言静音（运行态，T-0048）。Idle 时新的按键/打字/短语/重播被忽略并提示 `hotkey_busy{muted}`；
    /// 在途的一句走完；会话结束复位。
    pub speak_muted: bool,
}

impl ChainState {
    pub fn new(chain: Chain) -> Self {
        Self {
            chain,
            phase: Phase::Idle,
            gen: 0,
            utt: None,
            next_utt: 1,
            slots: Vec::new(),
            confirm_queue: Vec::new(),
            inflight: 0,
            inflight_ids: Vec::new(),
            live_tts_ids: Vec::new(),
            live_active: false,
            speak_fail_streak: 0,
            mic_fallback: false,
            mic_failed: false,
            forced_confirm: None,
            via_confirm: false,
            tts_degraded_tried: false,
            retry_n: 0,
            perm_ok: true,
            virtual_mic_ready: true,
            perm_stopped: false,
            self_loop_guard: false,
            headphones_ack: false,
            backlog: BacklogLevel::L0,
            sleeping: false,
            resume_after_wake: false,
            online: true,
            breaker_open: false,
            correction_pending: false,
            degrade_step: DegradeStep::None,
            cap_mode: None,
            undo_pending: false,
            undo_started: false,
            output_locked: false,
            speak_muted: false,
        }
    }

    fn reset_utt(&mut self) {
        self.phase = Phase::Idle;
        self.utt = None;
        self.undo_pending = false;
        self.undo_started = false;
        self.forced_confirm = None;
        self.via_confirm = false;
        self.tts_degraded_tried = false;
        self.retry_n = 0;
    }

    fn is_current(&self, id: UtteranceId) -> bool {
        self.utt == Some(id)
    }

    fn has_inflight(&self, id: UtteranceId) -> bool {
        self.inflight_ids.contains(&id)
    }

    fn add_inflight(&mut self, id: UtteranceId) {
        if !self.has_inflight(id) {
            self.inflight_ids.push(id);
        }
        self.inflight = self.inflight_ids.len() as u32;
    }

    fn take_inflight(&mut self, id: UtteranceId) -> bool {
        let Some(p) = self.inflight_ids.iter().position(|x| *x == id) else {
            return false;
        };
        self.inflight_ids.remove(p);
        self.inflight = self.inflight_ids.len() as u32;
        true
    }

    /// 无 utt_id 的错误事件：按先进先出归属最早的在途句。
    fn take_oldest_inflight(&mut self) -> Option<UtteranceId> {
        if self.inflight_ids.is_empty() {
            return None;
        }
        let id = self.inflight_ids.remove(0);
        self.inflight = self.inflight_ids.len() as u32;
        Some(id)
    }

    fn clear_inflight(&mut self) {
        self.inflight_ids.clear();
        self.live_tts_ids.clear();
        self.inflight = 0;
    }

    // ── 确认队列（speak 按句化，票 14） ──

    fn slot(&self, id: UtteranceId) -> Option<&SpeakSlot> {
        self.slots.iter().find(|x| x.utt == id)
    }

    fn slot_mut(&mut self, id: UtteranceId) -> Option<&mut SpeakSlot> {
        self.slots.iter_mut().find(|x| x.utt == id)
    }

    fn take_slot(&mut self, id: UtteranceId) -> Option<SpeakSlot> {
        self.slots
            .iter()
            .position(|x| x.utt == id)
            .map(|p| self.slots.remove(p))
    }

    /// 把当前句交给后台（不丢），随后的新句接管 `phase`。
    fn park_current(&mut self, stage: SlotStage) {
        if let Some(u) = self.utt {
            self.slots.push(SpeakSlot {
                utt: u,
                stage,
                forced: self.forced_confirm,
                retry_n: self.retry_n,
                tts_degraded_tried: self.tts_degraded_tried,
            });
        }
        self.reset_utt();
    }

    /// 后台句翻译完成：进确认队列（完成顺序），等待晋升。
    fn enqueue_ready(&mut self, utt: UtteranceId, forced: Option<RiskReason>) {
        self.confirm_queue.push(ReadySlot { utt, forced });
    }

    fn clear_background(&mut self) {
        self.slots.clear();
        self.confirm_queue.clear();
    }

    /// 当前相位是否可被新句顶到后台（识别/翻译/合成中）。
    fn park_stage(&self) -> Option<SlotStage> {
        match self.phase {
            Phase::Recognizing => Some(SlotStage::Recognizing),
            Phase::Translating => Some(SlotStage::Translating),
            Phase::Synthesizing => Some(SlotStage::Synthesizing),
            _ => None,
        }
    }
}

/// 当前句离开后，若确认队列非空则把队首晋升为唯一 `ready`。
/// 返回被晋升的句 id（已写好 `s.utt`/`phase`/`forced_confirm`），由调用方补发确认请求动作。
fn promote_next_ready(s: &mut ChainState) -> Option<UtteranceId> {
    if s.chain != Chain::Speak || s.phase != Phase::Idle {
        return None;
    }
    let next = s.confirm_queue.first().cloned()?;
    s.confirm_queue.remove(0);
    s.utt = Some(next.utt);
    s.phase = Phase::AwaitConfirm;
    s.forced_confirm = next.forced;
    s.via_confirm = false;
    s.tts_degraded_tried = false;
    s.retry_n = 0;
    s.undo_pending = false;
    s.undo_started = false;
    Some(next.utt)
}

/// 补发晋升句的确认请求与确认键注册。
fn announce_ready(a: &mut Vec<Action>, utt: UtteranceId, forced: Option<RiskReason>) {
    a.extend([
        Action::EmitConfirmRequest {
            utt_id: utt,
            forced,
        },
        Action::RegisterConfirmKeys,
    ]);
    if forced == Some(RiskReason::CrossTalk) {
        a.push(Action::ShowBanner(ErrorCode::DeviceSame));
    }
}

/// `step` 的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    pub state: ChainState,
    pub actions: Vec<Action>,
    /// false：该事件在当前状态下无意义/已过期，状态与动作均未变化。
    pub handled: bool,
}

/// 状态迁移（无 IO）。`state.chain` 决定走 speak 还是 listen 表。
pub fn step(state: &ChainState, ev: Event, cfg: &StepCfg) -> Transition {
    let mut s = state.clone();
    let mut a: Vec<Action> = Vec::new();
    let handled = if let Some(h) = common(&mut s, &mut a, &ev, cfg) {
        h
    } else {
        match s.chain {
            Chain::Speak => speak(&mut s, &mut a, &ev, cfg),
            Chain::Listen => listen(&mut s, &mut a, &ev, cfg),
        }
    };
    if !handled {
        return Transition {
            state: state.clone(),
            actions: Vec::new(),
            handled: false,
        };
    }
    if s.chain == Chain::Speak {
        let (was, now) = (pauses_listen_tts(state.phase), pauses_listen_tts(s.phase));
        if !was && now {
            a.push(Action::PauseListenTts);
        } else if was && !now {
            a.push(Action::ResumeListenTts);
        }
        // 确认队列深度 / 当前 ready 句变化（票 14）：只在变化时发一次。
        let cur = |st: &ChainState| {
            (st.phase == Phase::AwaitConfirm)
                .then_some(st.utt)
                .flatten()
        };
        if state.confirm_queue.len() != s.confirm_queue.len() || cur(state) != cur(&s) {
            a.push(Action::Emit(UiEvent::ConfirmQueue {
                depth: s.confirm_queue.len() as u32,
                utt_id: cur(&s),
            }));
        }
    }
    Transition {
        state: s,
        actions: a,
        handled: true,
    }
}

/// speak 处于 Capturing/Locked/AwaitConfirm 时 listen 朗读暂停（字幕继续）。
fn pauses_listen_tts(p: Phase) -> bool {
    matches!(p, Phase::Capturing | Phase::Locked | Phase::AwaitConfirm)
}

// ───────────── 共享事件 ─────────────

fn common(s: &mut ChainState, a: &mut Vec<Action>, ev: &Event, cfg: &StepCfg) -> Option<bool> {
    match ev {
        Event::PanicStop => {
            // 任何状态有效：停朗读、清 TTS 与合成队列、取消在途、关闸门。
            // 2026-11-29 裁定：旁听同时停采集与识别（在途句作废、不再出字幕）；字幕窗由上层保持打开。
            a.extend([
                Action::StopPlayback,
                Action::ClearTtsQueue,
                Action::CancelInflight,
                Action::CloseGate,
            ]);
            if s.chain == Chain::Listen {
                if s.phase == Phase::Capturing {
                    a.push(Action::StopCapture);
                }
                s.phase = Phase::Idle;
                s.clear_inflight();
                s.gen += 1;
                a.push(Action::BumpGen(Chain::Listen));
            }
            if s.chain == Chain::Speak {
                if matches!(s.phase, Phase::Capturing | Phase::Locked) {
                    a.push(Action::StopCapture);
                }
                if s.phase == Phase::AwaitConfirm {
                    a.push(Action::UnregisterConfirmKeys);
                }
                if s.phase == Phase::Holding || (s.phase == Phase::Synthesizing && s.undo_pending) {
                    if let Some(u) = s.utt {
                        a.push(Action::PersistUtterance(u));
                    }
                }
                s.live_active = false;
                s.clear_inflight();
                for id in s
                    .slots
                    .iter()
                    .map(|x| x.utt)
                    .chain(s.confirm_queue.iter().map(|x| x.utt))
                    .collect::<Vec<_>>()
                {
                    a.push(Action::PersistUtterance(id));
                }
                s.clear_background();
                s.reset_utt();
                s.gen += 1;
                a.push(Action::BumpGen(Chain::Speak));
                // 输出锁定只由 speak 链路对外宣告一次（两条链路各自持有锁标记）。
                a.push(Action::Emit(UiEvent::OutputLocked));
            }
            s.output_locked = true;
            Some(true)
        }
        Event::SpeakMute { muted } => {
            // 只有发言链路受理；值没变化不重复发镜像事件。
            if s.chain != Chain::Speak || s.speak_muted == *muted {
                return Some(false);
            }
            s.speak_muted = *muted;
            a.push(Action::Emit(UiEvent::SpeakMuteChanged { muted: *muted }));
            // Live 持续采集中静音 = 等同 LiveStop（S7：丢半句、不送识别；已进在途的句子照常走完），并提示一次。
            if *muted && s.live_active {
                stop_live_discard_half(s, a, true);
                a.push(Action::Emit(UiEvent::HotkeyBusy {
                    reason: BusyReason::Muted,
                }));
            }
            Some(true)
        }
        Event::OutputUnlock => {
            if !s.output_locked {
                return Some(false);
            }
            s.output_locked = false;
            // 两条链路各自宣告自己的解锁：旁听 actor 的 `gate_closed` 与云腿 `voice_muted` 都只认
            // `OutputUnlocked`；没有发言运行时（没有 PTT 可解锁）时由上层单独下发旁听解锁。
            a.push(Action::Emit(UiEvent::OutputUnlocked));
            Some(true)
        }
        Event::BackendSwitched { task, from, to } => {
            a.push(Action::Emit(UiEvent::BackendSwitched {
                task: task.clone(),
                from: from.clone(),
                to: to.clone(),
            }));
            Some(true)
        }
        Event::BreakerChanged { open } => {
            s.breaker_open = *open;
            a.push(Action::Emit(UiEvent::BreakerChanged { open: *open }));
            Some(true)
        }
        Event::ThermalChanged { level } => {
            if cfg.adaptive {
                let target = DegradeStep::from_level(*level);
                for step in DegradeStep::LADDER {
                    if step > s.degrade_step && step <= target {
                        a.push(Action::Degrade(step));
                    }
                }
                // 单调：只升不降，恢复由上层显式处理。
                if target > s.degrade_step {
                    s.degrade_step = target;
                }
            }
            Some(true)
        }
        Event::BudgetExceeded { scope } => {
            a.push(Action::ApplyBudgetCap {
                scope: *scope,
                on_cap: cfg.budget_on_cap,
            });
            s.cap_mode = match cfg.budget_on_cap {
                BudgetOnCap::Continue => None,
                m => Some(m),
            };
            if cfg.budget_on_cap != BudgetOnCap::Continue {
                a.push(Action::ShowBanner(ErrorCode::TrQuota));
            }
            if cfg.budget_on_cap == BudgetOnCap::Stop {
                let stop_current = s.chain == Chain::Speak && s.phase == Phase::Translating;
                if stop_current || !s.inflight_ids.is_empty() {
                    // 保存原文再取消，译文待补。
                    if stop_current {
                        if let Some(u) = s.utt {
                            a.push(Action::PersistUtterance(u));
                        }
                    }
                    a.extend(s.inflight_ids.iter().map(|u| Action::PersistUtterance(*u)));
                    a.push(Action::CancelInflight);
                    s.clear_inflight();
                    if stop_current {
                        s.reset_utt();
                    }
                }
            }
            Some(true)
        }
        Event::BacklogChanged { level } => {
            let prev = s.backlog;
            s.backlog = *level;
            a.push(Action::Emit(UiEvent::BacklogLevel(*level)));
            a.push(Action::ApplyBacklog(*level));
            // LB-1 / LD-1（2026-11-11 裁定）：自动暂停朗读只有唯一一套句数口径
            // （未念 >20 句暂停 / ≤1 句恢复），L5 积压档不再触发暂停/恢复。
            let _ = prev;
            Some(true)
        }
        Event::ConfigChanged { keys } => {
            let device_key = keys.iter().any(|k| k.starts_with("devices."));
            if device_key
                && matches!(
                    s.phase,
                    Phase::Capturing | Phase::Locked | Phase::Outputting
                )
            {
                a.push(Action::RebuildDevices);
            }
            a.push(Action::Emit(UiEvent::ConfigApplied));
            Some(true)
        }
        Event::PresetChanged => {
            a.push(Action::Emit(UiEvent::ConfigApplied));
            Some(true)
        }
        Event::NetworkPath { online, .. } => {
            let was = s.online;
            s.online = *online;
            a.push(Action::Emit(UiEvent::NetworkStatus { online: *online }));
            if *online && !was && s.chain == Chain::Listen {
                a.push(Action::BackfillTranslations);
            }
            Some(true)
        }
        // 同传箱麦克风探测结果（票 16）：只更新事实，不自动补发被拦下的句子。
        Event::VirtualMicReady { ready } => {
            s.virtual_mic_ready = *ready;
            Some(true)
        }
        Event::PreflightFailed(e) => {
            if s.phase == Phase::Idle {
                a.push(Action::ShowBanner(e.code));
                Some(true)
            } else {
                Some(false)
            }
        }
        Event::ModelLoadFailed {
            role: ModelRole::Other,
            ..
        } => {
            a.push(Action::ShowBanner(ErrorCode::ModelMissing));
            Some(true)
        }
        _ => None,
    }
}

// ───────────── speak ─────────────

fn begin_capture(s: &mut ChainState, a: &mut Vec<Action>, _cfg: &StepCfg) {
    s.utt = Some(UtteranceId(s.next_utt));
    s.next_utt += 1;
    s.phase = Phase::Capturing;
    a.push(Action::StartCapture);
    // LA-2（2026-11-11 裁定）：录音无时长上限，不因时长自动结束；结束只由用户松键/再轻点/Esc 触发。
}

/// 前置门判定（票 16，WC-18 / 说话条 §8.4）：按通路分、顺序固定。
/// 只有「输出含语音」时才需要同传箱麦克风；纯字幕路径不受虚拟麦门影响。
fn gate_blocked(s: &ChainState, route: GateRoute, cfg: &StepCfg) -> Option<GateBlock> {
    if !cfg.speak_output.has_voice() {
        return None;
    }
    let facts = send_gate::GateFacts {
        mic_granted: s.perm_ok,
        service_ready: s.online && !s.breaker_open,
        virtual_mic_ready: s.virtual_mic_ready,
    };
    send_gate::evaluate(route, &facts).blocked()
}

/// 把第一道没通过的门映射成界面事实（同一底部锚点，不叠加）。
fn emit_gate_block(a: &mut Vec<Action>, block: GateBlock) {
    match block {
        GateBlock::Mic => a.push(Action::ShowBanner(ErrorCode::PermMic)),
        GateBlock::Service => a.push(Action::ShowBanner(ErrorCode::ModelMissing)),
        GateBlock::VirtualMic => a.push(Action::Emit(UiEvent::VirtualMicSetup)),
    }
}

fn try_begin(s: &mut ChainState, a: &mut Vec<Action>, cfg: &StepCfg) {
    if s.sleeping {
        // 睡眠期间拒绝开始录音。
    } else if s.perm_ok {
        begin_capture(s, a, cfg);
    } else {
        a.push(Action::ShowBanner(ErrorCode::PermMic));
    }
}

fn finish_capture(s: &mut ChainState, a: &mut Vec<Action>) {
    a.push(Action::StopCapture);
    if let Some(u) = s.utt {
        a.push(Action::StartAsr(u));
    }
    s.phase = Phase::Recognizing;
}

/// 停一直说并丢弃尚未到 VAD 句尾的半句（S7）：不送识别、不翻译、不落库（消息 `HalfDiscarded`）；
/// 已进在途的句子照常完成。`announce` 为真时外发 `MicStopped`（关闭一直说的「一直说已停」事实提示）。
fn stop_live_discard_half(s: &mut ChainState, a: &mut Vec<Action>, announce: bool) {
    s.live_active = false;
    if s.phase != Phase::Capturing {
        return;
    }
    s.reset_utt();
    a.push(Action::StopCapture);
    if announce {
        a.push(Action::Emit(UiEvent::MicStopped));
    }
}

/// 句结束回 Idle；live 模式自动重新开始录音。
/// 预算封顶后的新句处理：不再发起翻译。source_only 出原文字幕并落库；stop 只落库。返回 true 表示已处理。
fn capped_untranslated(s: &ChainState, utt: UtteranceId, a: &mut Vec<Action>) -> bool {
    match s.cap_mode {
        Some(BudgetOnCap::SourceOnly) => {
            a.extend([
                Action::Emit(UiEvent::SubtitleFinal { utt_id: utt }),
                Action::PersistUtterance(utt),
            ]);
            true
        }
        Some(BudgetOnCap::Stop) => {
            a.push(Action::PersistUtterance(utt));
            true
        }
        _ => false,
    }
}

fn finish(s: &mut ChainState, a: &mut Vec<Action>, cfg: &StepCfg) {
    s.reset_utt();
    if s.live_active && s.perm_ok && !s.sleeping {
        begin_capture(s, a, cfg);
        return;
    }
    if let Some(u) = promote_next_ready(s) {
        let forced = s.forced_confirm;
        announce_ready(a, u, forced);
    }
}

/// 丢弃待确认的旧稿并回到“可以说话”（确认窗 [重录] 与“确认期间再按发言键”共用，N-862）。
/// `locked`：hold 模式下进入免按住的锁定录音（点 [重录] 时手并不在键上）；
/// 再按发言键触发时手正按着键，应是普通按住录音（`locked=false`，松开即结束）。
/// live 由 `finish` 已自动续录；toggle = 直接开始；off 只丢弃；静音/睡眠/无权限不开录，权限与静音给一行提示。
fn rerecord(s: &mut ChainState, a: &mut Vec<Action>, cfg: &StepCfg, locked: bool) {
    // 旧稿的 Discarded 在 a 中的位置：若随后真的开始录音（相位进入 Capturing/Locked），改记为“被重录顶替”（N-865）。
    let mut discarded_at = None;
    let mut discarded_utt = None;
    if s.phase == Phase::AwaitConfirm {
        a.push(Action::UnregisterConfirmKeys);
        if let Some(u) = s.utt {
            // 票 06：旧句按「放弃」处理——不发送、不进会议记录，只发丢弃事实。
            discarded_at = Some(a.len());
            discarded_utt = Some(u);
            a.push(Action::Emit(UiEvent::Discarded { utt_id: u }));
        }
        // 重录是“现在就重说”：不晋升后台 ready（队列保留，等这一句走完再晋升）。
        s.reset_utt();
        if s.live_active && s.perm_ok && !s.sleeping {
            begin_capture(s, a, cfg);
        }
    }
    if s.phase == Phase::Idle && !s.live_active {
        if s.speak_muted {
            a.push(Action::Emit(UiEvent::HotkeyBusy {
                reason: BusyReason::Muted,
            }));
        } else {
            match cfg.trigger {
                Trigger::Hold => {
                    try_begin(s, a, cfg);
                    if locked && s.phase == Phase::Capturing {
                        s.phase = Phase::Locked;
                    }
                }
                Trigger::Toggle => try_begin(s, a, cfg),
                Trigger::Live | Trigger::Off => {}
            }
        }
    }
    if let (Some(i), Some(u)) = (discarded_at, discarded_utt) {
        if matches!(s.phase, Phase::Capturing | Phase::Locked) {
            a[i] = Action::Emit(UiEvent::DiscardedForRerecord { utt_id: u });
        }
    }
}

/// 确认期间按发言键触发的重录（N-940）：只有真的能开始新录音（未静音、未睡眠、有麦克风权限）才顶替旧稿；
/// 否则旧稿原样保留并给一行提示——按键不该白白丢掉一份还没发出去的稿（点确认窗 [重录] 是明确意图，仍照常丢弃）。
fn press_rerecord(s: &mut ChainState, a: &mut Vec<Action>, cfg: &StepCfg) -> bool {
    if s.speak_muted {
        a.push(Action::Emit(UiEvent::HotkeyBusy {
            reason: BusyReason::Muted,
        }));
    } else if s.sleeping {
        a.push(Action::Emit(UiEvent::HotkeyBusy {
            reason: BusyReason::AwaitConfirm,
        }));
    } else if !s.perm_ok {
        a.push(Action::ShowBanner(ErrorCode::PermMic));
    } else {
        rerecord(s, a, cfg, false);
    }
    true
}

fn cancel_all(s: &mut ChainState, a: &mut Vec<Action>) {
    for id in s
        .slots
        .iter()
        .map(|x| x.utt)
        .chain(s.confirm_queue.iter().map(|x| x.utt))
        .collect::<Vec<_>>()
    {
        a.push(Action::PersistUtterance(id));
    }
    match s.phase {
        Phase::Capturing | Phase::Locked => a.push(Action::StopCapture),
        Phase::AwaitConfirm => a.push(Action::UnregisterConfirmKeys),
        Phase::Holding => {
            a.extend([Action::CloseGate, Action::ClearTtsQueue]);
            if let Some(u) = s.utt {
                a.push(Action::PersistUtterance(u));
            }
        }
        Phase::Outputting => a.push(Action::StopPlayback),
        // 撤回窗口与合成并行：窗口内（尚未出声）撤回 = 关闸、丢弃已/将合成的音频，记 cancelled。
        Phase::Synthesizing if s.undo_pending => {
            a.extend([Action::CloseGate, Action::ClearTtsQueue]);
            if let Some(u) = s.utt {
                a.push(Action::PersistUtterance(u));
            }
        }
        _ => {}
    }
    a.push(Action::CancelInflight);
    s.gen += 1;
    a.push(Action::BumpGen(s.chain));
    s.live_active = false;
    // 取消/全停/会话结束/休眠：降级与失败相位一并复位（问题解除，图标留痕随之消失）。
    s.mic_fallback = false;
    s.mic_failed = false;
    s.speak_fail_streak = 0;
    s.clear_inflight();
    if s.chain == Chain::Speak {
        s.clear_background();
    }
    s.reset_utt();
}

fn busy(a: &mut Vec<Action>, r: BusyReason) -> bool {
    a.push(Action::Emit(UiEvent::HotkeyBusy { reason: r }));
    true
}

fn start_tts(s: &mut ChainState, a: &mut Vec<Action>, utt: UtteranceId, text: String) {
    a.push(Action::StartTts {
        utt_id: utt,
        text,
        voice: VoiceKind::Cloned,
    });
    s.phase = Phase::Synthesizing;
}

/// 撤回窗口与合成并行（T-0032）：自动发送（无确认）的句子在开始合成的同一刻起计时、关闸；
/// 合成完成且窗口到期才出声（`TtsChunkReady`/`UndoExpired` 两个先后顺序都处理）。`undo_window_ms=0` 时不起窗。
fn begin_undo_window(s: &mut ChainState, a: &mut Vec<Action>, cfg: &StepCfg) {
    if cfg.undo_window_ms == 0 {
        return;
    }
    s.undo_started = true;
    s.undo_pending = true;
    a.extend([
        Action::CloseGate,
        Action::StartUndoTimer {
            ms: cfg.undo_window_ms,
        },
    ]);
}

/// 合成失败：先降级固定音色重试一次，再失败回 Idle（字幕-only）。
fn tts_failed(s: &mut ChainState, a: &mut Vec<Action>, cfg: &StepCfg) {
    let Some(u) = s.utt else { return };
    if !s.tts_degraded_tried {
        s.tts_degraded_tried = true;
        a.extend([Action::DegradeTts, Action::RetryTtsFixed { utt_id: u }]);
    } else {
        a.extend([
            Action::ShowBanner(ErrorCode::TtsFail),
            Action::Emit(UiEvent::SpeakFailed {
                utt_id: u,
                code: ErrorCode::TtsFail,
                retryable: true,
                stage: "synth",
            }),
            Action::Emit(UiEvent::SubtitleFinal { utt_id: u }),
            Action::PersistUtterance(u),
        ]);
        finish(s, a, cfg);
    }
}

fn discard_holding(s: &mut ChainState, a: &mut Vec<Action>) {
    cancel_all(s, a);
}

/// 后台槽事件（票 14）。返回 `Some` 表示该事件属于某条后台句（或与后台无关但已处理），
/// `None` 交回当前句的转移表。
fn background(s: &mut ChainState, a: &mut Vec<Action>, ev: &Event, cfg: &StepCfg) -> Option<bool> {
    match ev {
        Event::AsrOk { utt_id, text, .. } if s.slot(*utt_id).is_some() => {
            let Some(mut slot) = s.take_slot(*utt_id) else {
                return Some(false);
            };
            if text.trim().is_empty() {
                a.push(Action::ShowBanner(ErrorCode::AsrEmpty));
            } else if capped_untranslated(s, slot.utt, a) {
                // 预算封顶：不翻译，按封顶口径落库/出字幕。
            } else {
                slot.stage = SlotStage::Translating;
                slot.retry_n = 0;
                let utt = slot.utt;
                s.slots.push(slot);
                a.push(Action::StartTranslate {
                    utt_id: utt,
                    text: text.clone(),
                    correction_prefix: false,
                });
            }
            Some(true)
        }
        Event::AsrEmpty { utt_id } if s.slot(*utt_id).is_some() => {
            s.take_slot(*utt_id);
            a.push(Action::ShowBanner(ErrorCode::AsrEmpty));
            Some(true)
        }
        Event::AsrErrFor { utt_id, err } if s.slot(*utt_id).is_some() => {
            let Some(mut slot) = s.take_slot(*utt_id) else {
                return Some(false);
            };
            if err.code.retryable() && slot.retry_n == 0 {
                slot.retry_n = 1;
                s.slots.push(slot);
                a.push(Action::ScheduleRetry {
                    utt_id: *utt_id,
                    after_ms: RETRY_BACKOFF_MS[0],
                });
            } else {
                a.extend([
                    Action::PersistUtterance(*utt_id),
                    Action::ShowBanner(err.code),
                ]);
            }
            Some(true)
        }
        Event::TrOk {
            utt_id, text, risk, ..
        } if s.slot(*utt_id).is_some() => {
            let Some(slot) = s.take_slot(*utt_id) else {
                return Some(false);
            };
            a.push(Action::Emit(UiEvent::SubtitleFinal { utt_id: *utt_id }));
            let forced = cfg.guard_forced(*risk);
            if cfg.confirm || forced.is_some() {
                // 后台句完成：按完成顺序入确认队列，等当前句送出/放弃后晋升。
                s.enqueue_ready(*utt_id, forced);
                // 当前没有在途句（用户先放弃了新句）时队首立即成为唯一 ready，避免整队滞留。
                if s.phase == Phase::Idle {
                    if let Some(u) = promote_next_ready(s) {
                        let forced = s.forced_confirm;
                        announce_ready(a, u, forced);
                    }
                }
            } else if cfg.speak_output.has_voice() {
                if matches!(risk, Some(RiskReason::CrossTalk | RiskReason::Discarded)) {
                    a.push(Action::Emit(UiEvent::TtsSkipped {
                        utt_id: *utt_id,
                        reason: if matches!(risk, Some(RiskReason::Discarded)) {
                            "discarded"
                        } else {
                            "crosstalk"
                        },
                    }));
                    a.push(Action::PersistUtterance(*utt_id));
                } else {
                    // 关闭确认的后台直发：不占当前句的 phase，合成/播放由 app 按 utt_id 串行排队。
                    a.push(Action::StartTts {
                        utt_id: *utt_id,
                        text: text.clone(),
                        voice: VoiceKind::Cloned,
                    });
                    s.slots.push(SpeakSlot {
                        utt: *utt_id,
                        stage: SlotStage::Synthesizing,
                        forced: None,
                        retry_n: 0,
                        tts_degraded_tried: slot.tts_degraded_tried,
                    });
                }
            } else {
                a.push(Action::PersistUtterance(*utt_id));
            }
            Some(true)
        }
        Event::TrErr {
            utt_id,
            err,
            will_retry,
        } if s.slot(*utt_id).is_some() => {
            if *will_retry {
                let idx = s
                    .slot(*utt_id)
                    .map_or(0, |x| usize::from(x.retry_n))
                    .min(RETRY_BACKOFF_MS.len() - 1);
                if let Some(slot) = s.slot_mut(*utt_id) {
                    slot.retry_n = slot.retry_n.saturating_add(1);
                }
                a.push(Action::ScheduleRetry {
                    utt_id: *utt_id,
                    after_ms: RETRY_BACKOFF_MS[idx],
                });
            } else {
                s.take_slot(*utt_id);
                a.extend([
                    Action::PersistUtterance(*utt_id),
                    Action::ShowBanner(err.code),
                ]);
            }
            Some(true)
        }
        // 后台句合成完成：音频由 app 的按句播放泵接手，核心不改当前句 phase。
        Event::TtsChunkReady { utt_id } if s.slot(*utt_id).is_some() => Some(true),
        Event::TtsErrFor { utt_id, err } if s.slot(*utt_id).is_some() => {
            let Some(mut slot) = s.take_slot(*utt_id) else {
                return Some(false);
            };
            if !slot.tts_degraded_tried {
                slot.tts_degraded_tried = true;
                s.slots.push(slot);
                a.extend([
                    Action::DegradeTts,
                    Action::RetryTtsFixed { utt_id: *utt_id },
                ]);
            } else {
                a.extend([
                    Action::ShowBanner(err.code),
                    Action::Emit(UiEvent::TtsSkipped {
                        utt_id: *utt_id,
                        reason: "synth_failed",
                    }),
                    Action::PersistUtterance(*utt_id),
                ]);
            }
            Some(true)
        }
        Event::PlaybackEnd { utt_id } if s.slot(*utt_id).is_some() => {
            s.take_slot(*utt_id);
            a.push(Action::PersistUtterance(*utt_id));
            Some(true)
        }
        _ => None,
    }
}

fn room_speak_block(ph: Phase, ev: &Event, cfg: &StepCfg) -> Option<BusyReason> {
    if !cfg.listen_source.blocks_speak() {
        return None;
    }
    let starts = match ev {
        Event::PressStart => {
            matches!(ph, Phase::Idle | Phase::AwaitConfirm) && cfg.trigger == Trigger::Hold
        }
        Event::Toggle { .. } => {
            matches!(ph, Phase::Idle | Phase::AwaitConfirm) && cfg.trigger == Trigger::Toggle
        }
        Event::LiveStart => ph == Phase::Idle && cfg.trigger == Trigger::Live,
        Event::OnceStart => matches!(ph, Phase::Idle | Phase::AwaitConfirm),
        _ => false,
    };
    if !starts {
        return None;
    }
    cfg.room_mic_block()
}

fn speak(s: &mut ChainState, a: &mut Vec<Action>, ev: &Event, cfg: &StepCfg) -> bool {
    use Phase::*;
    let ph = s.phase;
    if s.output_locked {
        match ev {
            // 一键全停后：任何“开始发言”的按键先解除锁定，再按常规流程处理（全停后 PTT 再按解除）。
            Event::PressStart | Event::Toggle { .. } | Event::LiveStart => {
                s.output_locked = false;
                a.push(Action::Emit(UiEvent::OutputUnlocked));
            }
            // 锁定期间不重播（重播也是输出）。
            Event::ReplayLast => return false,
            _ => {}
        }
    }
    // 同室收音互斥（ADR-0023）：听源 room/both 时麦克风由旁听占用，所有“开始采集”的发言请求在此拒绝；
    // 只拦新开始，不拦结束（Locked/Capturing 的松手/再按/取消照常）。云端腿与关闭态面板不经本函数，
    // 由 `SpeakRuntime` 用同一判据 `StepCfg::room_mic_block()` 拦。
    if let Some(reason) = room_speak_block(ph, ev, cfg) {
        return busy(a, reason);
    }
    // 发言静音（T-0048）：Idle 时新的“开始发言”类事件一律忽略并提示；在途的一句照既有规则走完。
    // 只在该事件本来会被受理时才提示（例如 hold 模式下的 Toggle 本来就无意义，不应冒出“已静音”）。
    if s.speak_muted && ph == Idle {
        let would_act = match ev {
            Event::PressStart => cfg.trigger == Trigger::Hold,
            Event::Toggle { .. } => cfg.trigger == Trigger::Toggle,
            Event::LiveStart => cfg.trigger == Trigger::Live,
            Event::PhraseLive { .. } | Event::QuickPhraseSend { .. } | Event::ReplayLast => true,
            _ => false,
        };
        if would_act {
            return busy(a, BusyReason::Muted);
        }
    }
    // ── 后台槽（票 14）：被新句顶掉的句按 `utt_id` 继续推进，不碰当前句的 phase ──
    if let Some(handled) = background(s, a, ev, cfg) {
        return handled;
    }
    match ev {
        // 撤回窗口内（合成尚未完成）再按 PTT = 撤回（与 Holding 同义，state-machine 附录）。
        Event::PressStart | Event::Toggle { .. } if ph == Synthesizing && s.undo_pending => {
            cancel_all(s, a);
            true
        }
        // 关闭态按发言热键 → 用户选「翻译这一句（仅此一次）」（票 11）：不写配置，立刻进入锁定录音，
        // 再按一次发言热键结束（与轻点锁定同形）。待确认时选它 = 新句顶替旧句（旧稿按放弃处理）。
        Event::OnceStart => {
            if !matches!(ph, Idle | AwaitConfirm) {
                return false;
            }
            if s.speak_muted {
                return busy(a, BusyReason::Muted);
            }
            if ph == AwaitConfirm {
                // 不能开始新录音就保留旧稿（同 N-940：按键不白白丢一份还没发出去的稿）。
                if s.sleeping {
                    return busy(a, BusyReason::AwaitConfirm);
                }
                if !s.perm_ok {
                    a.push(Action::ShowBanner(ErrorCode::PermMic));
                    return true;
                }
                a.push(Action::UnregisterConfirmKeys);
                if let Some(u) = s.utt {
                    a.push(Action::Emit(UiEvent::DiscardedForRerecord { utt_id: u }));
                }
                s.reset_utt();
            }
            if s.phase == Idle && !s.live_active {
                try_begin(s, a, cfg);
                if s.phase == Capturing {
                    s.phase = Locked;
                }
            }
            true
        }
        Event::PressStart => match ph {
            Idle if cfg.trigger == Trigger::Hold => {
                try_begin(s, a, cfg);
                true
            }
            Capturing if cfg.trigger == Trigger::Hold => true, // hold 重复按键事件忽略
            Locked => {
                finish_capture(s, a);
                true
            }
            Holding => {
                discard_holding(s, a);
                true
            }
            Outputting | Recognizing | Translating | Synthesizing
                if cfg.trigger == Trigger::Hold =>
            {
                // 票 06（说话并入字幕）：上一句仍在识别/翻译/发送时再按说话一律忽略，
                // 固定区就地提示「上一句还在处理」；不覆盖、不排队。
                busy(a, BusyReason::Processing)
            }
            Recognizing | Translating | Synthesizing | Outputting => {
                busy(a, BusyReason::Processing)
            }
            // 确认期间再按住说话 = 丢弃旧稿并开始新录音（N-862；松开后识别→翻译→确认窗用新稿更新）。
            AwaitConfirm if cfg.trigger == Trigger::Hold => press_rerecord(s, a, cfg),
            AwaitConfirm => busy(a, BusyReason::AwaitConfirm),
            _ => false,
        },
        Event::PressRelease { held_ms } => match ph {
            Capturing if cfg.trigger == Trigger::Hold => {
                if cfg.tap_to_lock && *held_ms < TAP_LOCK_MS {
                    s.phase = Locked;
                } else if *held_ms <= MIN_RECORD_MS {
                    a.push(Action::StopCapture);
                    s.reset_utt();
                } else {
                    finish_capture(s, a);
                }
                true
            }
            _ => true, // 其余状态下的松开事件无副作用
        },
        Event::Toggle { held_ms } => match ph {
            Idle if cfg.trigger == Trigger::Toggle => {
                try_begin(s, a, cfg);
                true
            }
            Capturing | Locked if cfg.trigger == Trigger::Toggle || ph == Locked => {
                if *held_ms <= MIN_RECORD_MS {
                    a.push(Action::StopCapture);
                    s.reset_utt();
                } else {
                    finish_capture(s, a);
                }
                true
            }
            Outputting | Recognizing | Translating | Synthesizing
                if cfg.trigger == Trigger::Toggle =>
            {
                // 票 06：处理中再按说话忽略，固定区提示「上一句还在处理」。
                busy(a, BusyReason::Processing)
            }
            Outputting | Recognizing | Translating | Synthesizing => {
                busy(a, BusyReason::Processing)
            }
            Holding if cfg.trigger == Trigger::Toggle => {
                discard_holding(s, a);
                true
            }
            AwaitConfirm if cfg.trigger == Trigger::Toggle => press_rerecord(s, a, cfg),
            _ => false,
        },
        // 模式切换清理（2026-12-03 用户裁定）：上一模式留下的降级/失败事实不属于新模式，
        // 一律清零；不开始采集（真正开启仍由 `LiveStart` 负责，前置门与可见提示都在那里）。
        Event::LiveReset => {
            s.mic_fallback = false;
            s.mic_failed = false;
            s.speak_fail_streak = 0;
            true
        }
        Event::LiveStart => match ph {
            Idle if cfg.trigger == Trigger::Live => {
                // 一直说路：在开始采集前判定完整前置门（§8.3）；被拦时不开始采集、不出 `MicLive`。
                if let Some(block) = gate_blocked(s, GateRoute::LiveStart, cfg) {
                    emit_gate_block(a, block);
                    return true;
                }
                s.live_active = true;
                // WD-1 / U-02：用户重新开一直说 = 离开降级/失败相位，重新计数（不自动恢复，恢复只能经这里）。
                s.mic_fallback = false;
                s.mic_failed = false;
                s.speak_fail_streak = 0;
                a.push(Action::Emit(UiEvent::MicLive));
                try_begin(s, a, cfg);
                true
            }
            _ => false,
        },
        // S7：只丢“尚未到 VAD 句尾、未进识别”的半句（不 flush 进识别、不翻译不落库）；
        // 已在 Recognizing/Translating/Synthesizing/Outputting 的在途句照常完成（`inflight_ids` 不动）。
        Event::LiveStop => {
            if !s.live_active {
                return false;
            }
            stop_live_discard_half(s, a, true);
            true
        }
        Event::VadSentenceEnd { .. } => match ph {
            Capturing if s.live_active => {
                // 采集不中断：本句入在途队列并行识别/翻译，立即开始下一句。
                if let Some(u) = s.utt {
                    s.add_inflight(u);
                    a.push(Action::StartAsr(u));
                }
                s.utt = Some(UtteranceId(s.next_utt));
                s.next_utt += 1;
                true
            }
            _ => false,
        },
        Event::HotkeyLost => match ph {
            Capturing => {
                a.push(Action::ShowBanner(ErrorCode::HotkeyLost));
                finish_capture(s, a);
                true
            }
            _ => false,
        },
        Event::Cancel => match ph {
            Idle => false,
            _ => {
                let recording = matches!(ph, Phase::Capturing | Phase::Locked);
                cancel_all(s, a);
                if recording {
                    a.push(Action::Emit(UiEvent::HotkeyBusy {
                        reason: BusyReason::Cancelled,
                    }));
                }
                true
            }
        },
        Event::SessionEnd => {
            if ph != Idle {
                cancel_all(s, a);
            } else {
                for id in s
                    .slots
                    .iter()
                    .map(|x| x.utt)
                    .chain(s.confirm_queue.iter().map(|x| x.utt))
                    .collect::<Vec<_>>()
                {
                    a.push(Action::PersistUtterance(id));
                }
                s.clear_background();
            }
            s.live_active = false;
            // 降级/失败相位是运行态：新的一场不再沿用（下一场由用户明确开一直说）。
            s.mic_fallback = false;
            s.mic_failed = false;
            s.speak_fail_streak = 0;
            // 静音是运行态：会话结束复位（并告诉镜像）。
            if s.speak_muted {
                s.speak_muted = false;
                a.push(Action::Emit(UiEvent::SpeakMuteChanged { muted: false }));
            }
            true
        }
        Event::AsrOk { utt_id, text, .. } if s.has_inflight(*utt_id) => {
            if text.trim().is_empty() {
                s.take_inflight(*utt_id);
                a.push(Action::ShowBanner(ErrorCode::AsrEmpty));
            } else if capped_untranslated(s, *utt_id, a) {
                s.take_inflight(*utt_id);
            } else {
                a.push(Action::StartTranslate {
                    utt_id: *utt_id,
                    text: text.clone(),
                    correction_prefix: false,
                });
            }
            true
        }
        Event::AsrEmpty { utt_id } if s.has_inflight(*utt_id) => {
            s.take_inflight(*utt_id);
            a.push(Action::ShowBanner(ErrorCode::AsrEmpty));
            true
        }
        Event::TrOk {
            utt_id, text, risk, ..
        } if s.has_inflight(*utt_id) => {
            s.take_inflight(*utt_id);
            // S5 计数口径：成功一句清零（只数最终失败；其他事件不改变）。
            if s.live_active {
                s.speak_fail_streak = 0;
            }
            a.extend([
                Action::Emit(UiEvent::SubtitleFinal { utt_id: *utt_id }),
                Action::PersistUtterance(*utt_id),
            ]);
            if cfg.speak_output.has_voice() {
                if matches!(risk, Some(RiskReason::CrossTalk | RiskReason::Discarded)) {
                    // 麦里是对方的声音（外放串音）再合成给对方听等于回声；或用户在确认窗口取消了这一句：只留字幕。
                    a.push(Action::Emit(UiEvent::TtsSkipped {
                        utt_id: *utt_id,
                        reason: if matches!(risk, Some(RiskReason::Discarded)) {
                            "discarded"
                        } else {
                            "crosstalk"
                        },
                    }));
                } else if s.live_tts_ids.len() < cfg.tts_queue_max {
                    s.live_tts_ids.push(*utt_id);
                    a.push(Action::StartTts {
                        utt_id: *utt_id,
                        text: text.clone(),
                        voice: VoiceKind::Cloned,
                    });
                } else {
                    a.push(Action::Emit(UiEvent::TtsSkipped {
                        utt_id: *utt_id,
                        reason: "skip_latest",
                    }));
                }
            }
            true
        }
        Event::TrErr {
            utt_id,
            err,
            will_retry,
        } if s.has_inflight(*utt_id) => {
            if *will_retry {
                a.push(Action::ScheduleRetry {
                    utt_id: *utt_id,
                    after_ms: RETRY_BACKOFF_MS[0],
                });
            } else {
                s.take_inflight(*utt_id);
                a.extend([
                    // 票 07：一直说句翻译最终失败也要在字幕里留红点（可点重发）；
                    // 必须排在落库之前，前端据 `speak_failed` 建失败行、不被定稿标成已送出。
                    Action::Emit(UiEvent::SpeakFailed {
                        utt_id: *utt_id,
                        code: err.code,
                        retryable: true,
                        stage: "translate",
                    }),
                    Action::PersistUtterance(*utt_id),
                    Action::ShowBanner(err.code),
                ]);
                // S5：live 连续 2 句翻译**最终失败** → `MicFallback`（`live_active=false`、只停识别采集、
                // 切原声直通、发 `MicFallback`）。不自动恢复；成功一句已在上面的 `TrOk` 清零。
                if s.live_active {
                    s.speak_fail_streak = s.speak_fail_streak.saturating_add(1);
                    if s.speak_fail_streak >= SPEAK_FALLBACK_STREAK {
                        s.speak_fail_streak = 0;
                        s.mic_fallback = true;
                        // 半句（尚未到 VAD 句尾）随降级一起丢弃，不另发 `MicStopped`（本态自述已说清）。
                        stop_live_discard_half(s, a, false);
                        a.push(Action::Emit(UiEvent::MicFallback));
                    }
                }
            }
            true
        }
        Event::PlaybackEnd { utt_id } if s.live_tts_ids.contains(utt_id) => {
            s.live_tts_ids.retain(|x| x != utt_id);
            true
        }
        Event::AsrErr(e) if ph != Recognizing && !s.inflight_ids.is_empty() => {
            s.take_oldest_inflight();
            a.push(Action::ShowBanner(e.code));
            true
        }
        Event::AsrOk { utt_id, text, .. } => {
            if ph != Recognizing || !s.is_current(*utt_id) {
                return false;
            }
            if text.trim().is_empty() {
                a.push(Action::ShowBanner(ErrorCode::AsrEmpty));
                finish(s, a, cfg);
            } else if capped_untranslated(s, *utt_id, a) {
                finish(s, a, cfg);
            } else {
                let prefix = cfg.correction_prefix && s.correction_pending;
                s.correction_pending = false;
                s.retry_n = 0;
                a.push(Action::StartTranslate {
                    utt_id: *utt_id,
                    text: text.clone(),
                    correction_prefix: prefix,
                });
                s.phase = Translating;
            }
            true
        }
        Event::AsrEmpty { utt_id } => {
            if ph != Recognizing || !s.is_current(*utt_id) {
                return false;
            }
            a.push(Action::ShowBanner(ErrorCode::AsrEmpty));
            finish(s, a, cfg);
            true
        }
        Event::AsrErr(e) => {
            if ph != Recognizing {
                return false;
            }
            match (s.utt, e.code.retryable() && s.retry_n == 0) {
                (Some(u), true) => {
                    s.retry_n = 1;
                    a.push(Action::ScheduleRetry {
                        utt_id: u,
                        after_ms: RETRY_BACKOFF_MS[0],
                    });
                }
                _ => {
                    a.push(Action::ShowBanner(e.code));
                    finish(s, a, cfg);
                }
            }
            true
        }
        Event::TrOk { utt_id, text, risk } => {
            if ph != Translating || !s.is_current(*utt_id) {
                return false;
            }
            let forced = cfg.guard_forced(*risk);
            // `via_confirm`：用户显式重发（失败行红点/整句重发）不再二次确认。
            if (cfg.confirm && !s.via_confirm) || forced.is_some() {
                s.forced_confirm = forced;
                a.extend([
                    Action::EmitConfirmRequest {
                        utt_id: *utt_id,
                        forced,
                    },
                    Action::RegisterConfirmKeys,
                ]);
                if forced == Some(RiskReason::CrossTalk) {
                    // 外放串音：对方声音进了麦。强制确认之外提示戴耳机（非模态横幅）。
                    a.push(Action::ShowBanner(ErrorCode::DeviceSame));
                }
                s.phase = AwaitConfirm;
            } else if cfg.speak_output.has_voice() {
                // 自动发送前的前置门（§8.3）：被拦时句子保留在核对态（`AwaitConfirm`），出安装卡，
                // 不静默丢掉、也不假装送出；用户处理后再点发送。
                if let Some(block) = gate_blocked(s, GateRoute::Send, cfg) {
                    a.extend([
                        Action::EmitConfirmRequest {
                            utt_id: *utt_id,
                            forced: None,
                        },
                        Action::RegisterConfirmKeys,
                    ]);
                    s.phase = AwaitConfirm;
                    emit_gate_block(a, block);
                } else {
                    // 票 06：自动发送勾选时跳过确认直接送出，不提供撤回窗口。
                    s.via_confirm = true;
                    start_tts(s, a, *utt_id, text.clone());
                }
            } else {
                a.extend([
                    Action::Emit(UiEvent::SubtitleFinal { utt_id: *utt_id }),
                    Action::PersistUtterance(*utt_id),
                ]);
                finish(s, a, cfg);
            }
            true
        }
        Event::TrErr {
            utt_id,
            err,
            will_retry,
        } => {
            if ph != Translating || !s.is_current(*utt_id) {
                return false;
            }
            if *will_retry {
                let idx = usize::from(s.retry_n).min(RETRY_BACKOFF_MS.len() - 1);
                s.retry_n = s.retry_n.saturating_add(1);
                a.push(Action::ScheduleRetry {
                    utt_id: *utt_id,
                    after_ms: RETRY_BACKOFF_MS[idx],
                });
            } else {
                // 重试耗尽：保留原文，提示"重试/换备用"；同时进入 failed（可整句重发）。
                a.extend([
                    Action::Emit(UiEvent::SpeakFailed {
                        utt_id: *utt_id,
                        code: err.code,
                        retryable: true,
                        stage: "translate",
                    }),
                    Action::PersistUtterance(*utt_id),
                    Action::ShowBanner(err.code),
                ]);
                finish(s, a, cfg);
            }
            true
        }
        // S4 / N-1121：整句重发。失败后当前实现回 `Idle`（没有独立 `Failed` 相位），
        // 因此 Idle 也受理；同句仍在 `AwaitConfirm` 时一并受理。不重新识别。
        Event::RetryFailed {
            utt_id,
            text_src,
            text_dst,
        } => {
            if s.output_locked {
                return false;
            }
            let accept = match ph {
                Phase::Idle => s.utt.is_none(),
                Phase::AwaitConfirm => s.is_current(*utt_id),
                // 票 07：一直说仍开着时，失败行（如翻译失败）也要能点红点重发；
                // 重发走单句链路，结束后 `finish` 自动续回一直说采集。
                Phase::Capturing if s.live_active => true,
                _ => false,
            };
            if !accept {
                return false;
            }
            if ph == Phase::AwaitConfirm {
                a.push(Action::UnregisterConfirmKeys);
            }
            s.utt = Some(*utt_id);
            s.forced_confirm = None;
            s.retry_n = 0;
            s.tts_degraded_tried = false;
            s.undo_pending = false;
            s.undo_started = false;
            let dst = text_dst.as_deref().map(str::trim).filter(|t| !t.is_empty());
            // 用户显式重发：已有译文的重发直接进入发送、不再二次确认，也不走撤回窗口。
            // 原文改了（dst 被清空）则不设 `via_confirm`：单次路重翻完成后仍回确认窗，让用户核对新译文。
            // 一直说仍开着时按该模式的自动送出语义走，不看 `cfg.confirm`（重发完续回采集）。
            s.via_confirm = dst.is_some() || s.live_active;
            if !cfg.speak_output.has_voice() {
                let u = *utt_id;
                a.extend([
                    Action::Emit(UiEvent::SubtitleFinal { utt_id: u }),
                    Action::PersistUtterance(u),
                ]);
                finish(s, a, cfg);
            } else if let Some(dst) = dst {
                start_tts(s, a, *utt_id, dst.to_string());
            } else {
                a.push(Action::StartTranslate {
                    utt_id: *utt_id,
                    text: text_src.clone(),
                    correction_prefix: false,
                });
                s.phase = Phase::Translating;
            }
            true
        }
        Event::ConfirmSend {
            utt_id, text_dst, ..
        } => {
            if ph != AwaitConfirm || !s.is_current(*utt_id) {
                return false;
            }
            // 单次路的送出：句子已成形，第一次真要发送时判定前置门（§8.3）。
            // 被拦时保留 `AwaitConfirm`（句子不丢），出安装卡；确认键保留，用户处理后再点发送。
            if let Some(block) = gate_blocked(s, GateRoute::Send, cfg) {
                emit_gate_block(a, block);
                return true;
            }
            let Some(u) = s.utt else { return false };
            a.push(Action::UnregisterConfirmKeys);
            if cfg.speak_output.has_voice() {
                s.via_confirm = true;
                start_tts(s, a, u, text_dst.clone());
            } else {
                a.extend([
                    Action::Emit(UiEvent::SubtitleFinal { utt_id: u }),
                    Action::PersistUtterance(u),
                ]);
                finish(s, a, cfg);
            }
            true
        }
        Event::ConfirmDiscard { utt_id } => {
            if ph != AwaitConfirm || !s.is_current(*utt_id) {
                return false;
            }
            a.push(Action::UnregisterConfirmKeys);
            if let Some(u) = s.utt {
                // 票 06：放弃 = 消失、不发送、不进会议记录。
                a.push(Action::Emit(UiEvent::Discarded { utt_id: u }));
            }
            finish(s, a, cfg);
            true
        }
        // 票 79：云端发言的确认闸（方案层暂存译音，这里只管状态与面板）。
        Event::CloudConfirmReady { utt_id } => {
            if ph != Idle || s.live_active || s.speak_muted || s.output_locked {
                return false;
            }
            s.utt = Some(*utt_id);
            s.phase = AwaitConfirm;
            let block = gate_blocked(s, GateRoute::Send, cfg);
            a.extend([
                Action::EmitConfirmRequest {
                    utt_id: *utt_id,
                    forced: None,
                },
                Action::RegisterConfirmKeys,
            ]);
            if let Some(block) = block {
                // 虚拟麦未装等前置门与本地发送同口径：句子留在确认态，出安装卡，用户处理后仍需再点发送。
                emit_gate_block(a, block);
            }
            true
        }
        Event::CloudSend { utt_id } => {
            if ph != AwaitConfirm || !s.is_current(*utt_id) {
                return false;
            }
            if let Some(block) = gate_blocked(s, GateRoute::Send, cfg) {
                emit_gate_block(a, block);
                return true;
            }
            a.push(Action::UnregisterConfirmKeys);
            // 译音由 actor 在门通过后放行；这里只收状态，绝不启动本地 TTS / 重复落库。
            finish(s, a, cfg);
            true
        }
        Event::CloudDiscard { utt_id } => {
            if ph != AwaitConfirm || !s.is_current(*utt_id) {
                return false;
            }
            a.push(Action::UnregisterConfirmKeys);
            if let Some(u) = s.utt {
                a.push(Action::Emit(UiEvent::Discarded { utt_id: u }));
            }
            finish(s, a, cfg);
            true
        }
        Event::ConfirmRerecord { utt_id } => {
            if !matches!(ph, AwaitConfirm | Idle) {
                return false;
            }
            if ph == AwaitConfirm && !s.is_current(*utt_id) {
                return false;
            }
            rerecord(s, a, cfg, true);
            true
        }
        Event::Retranslate { utt_id, text_src } => {
            if ph != AwaitConfirm || !s.is_current(*utt_id) {
                return false;
            }
            let Some(u) = s.utt else { return false };
            if s.breaker_open {
                // 熔断 Open：面板保留，提示 E_TR_BREAKER。
                a.push(Action::ShowBanner(ErrorCode::TrBreaker));
                return true;
            }
            a.extend([
                Action::UnregisterConfirmKeys,
                Action::StartTranslate {
                    utt_id: u,
                    text: text_src.clone(),
                    correction_prefix: false,
                },
            ]);
            s.forced_confirm = None;
            s.retry_n = 0;
            s.phase = Translating;
            true
        }
        Event::TtsChunkReady { utt_id } => {
            if ph != Synthesizing || !s.is_current(*utt_id) {
                return false;
            }
            a.push(Action::Emit(UiEvent::SubtitleFinal { utt_id: *utt_id }));
            if s.undo_pending {
                // 窗口（与合成并行）尚未到期：音频已就绪但闸门保持关闭，等 UndoExpired。
                a.push(Action::CloseGate);
                s.phase = Holding;
            } else if !s.undo_started
                && !s.via_confirm
                && s.forced_confirm.is_none()
                && cfg.undo_window_ms > 0
            {
                // 兼容路径：没有在合成前并行起窗的入口（打字/常用语等），合成完成后才起窗。
                // 新入口应在 `start_tts` 后调用 `begin_undo_window`，让窗口与合成并行。
                s.undo_started = true;
                s.undo_pending = true;
                a.extend([
                    Action::CloseGate,
                    Action::StartUndoTimer {
                        ms: cfg.undo_window_ms,
                    },
                ]);
                s.phase = Holding;
            } else {
                a.push(Action::OpenGate);
                s.phase = Outputting;
            }
            true
        }
        Event::UndoExpired => match ph {
            Holding => {
                s.undo_pending = false;
                a.push(Action::OpenGate);
                s.phase = Outputting;
                true
            }
            // 窗口先于合成到期：只记下窗口已过，合成完成时直接开闸。
            Synthesizing if s.undo_pending => {
                s.undo_pending = false;
                true
            }
            _ => false,
        },
        Event::TtsErr(_) => {
            // N-1135：live 的合成彻底失败（引擎链耗尽）与虚拟麦写不进去同义——这一句没送出去，
            // 且一直说不能继续假装在收音：停一直说、发 `MicFailed`（带原文/译文的失败句由 actor 侧下发）。
            // 单块失败在引擎链内部回退，不会到达这里；app 层 deadline 兜底不走本事件。
            if s.live_active {
                s.mic_failed = true;
                s.speak_fail_streak = 0;
                stop_live_discard_half(s, a, false);
                a.push(Action::Emit(UiEvent::MicFailed));
                return true;
            }
            if ph != Synthesizing {
                return false;
            }
            tts_failed(s, a, cfg);
            true
        }
        Event::ModelLoadFailed { role, .. } => match (role, ph) {
            (ModelRole::Asr, Recognizing) => {
                a.push(Action::ShowBanner(ErrorCode::ModelMissing));
                finish(s, a, cfg);
                true
            }
            (ModelRole::Tts, Synthesizing) => {
                tts_failed(s, a, cfg);
                true
            }
            _ => {
                a.push(Action::ShowBanner(ErrorCode::ModelMissing));
                true
            }
        },
        Event::VirtualMicUnavailable(code) => match ph {
            Synthesizing | Holding | Outputting if cfg.speak_output.has_voice() => {
                if let Some(u) = s.utt {
                    a.extend([
                        Action::Emit(UiEvent::SpeakFailed {
                            utt_id: u,
                            code: *code,
                            retryable: true,
                            stage: "write",
                        }),
                        Action::Emit(UiEvent::SubtitleFinal { utt_id: u }),
                        Action::PersistUtterance(u),
                    ]);
                }
                a.extend([
                    Action::CancelInflight,
                    Action::StopPlayback,
                    Action::CloseGate,
                    Action::ShowBanner(*code),
                ]);
                finish(s, a, cfg);
                true
            }
            // live + 虚拟麦写不进去（WC-5）：原声同样出不去 → **不得**继续采集/假装在送，
            // 进 `MicFailed`：停一直说（停识别采集）、发 `MicFailed`（界面「这一句没送出去 · 一直说已停」）。
            // 不是“标一下就继续”；不自动恢复，用户重新开一直说才离开（重开后设备仍失败会再次进本态）。
            _ if s.live_active => {
                s.mic_failed = true;
                s.speak_fail_streak = 0;
                stop_live_discard_half(s, a, false);
                a.push(Action::Emit(UiEvent::MicFailed));
                true
            }
            _ => false,
        },
        Event::StopPlayback => {
            if ph != Outputting {
                return false;
            }
            a.push(Action::StopPlayback);
            if let Some(u) = s.utt {
                a.push(Action::PersistUtterance(u));
            }
            finish(s, a, cfg);
            true
        }
        Event::PlaybackEnd { utt_id } => {
            if ph != Outputting || !s.is_current(*utt_id) {
                return false;
            }
            a.push(Action::PersistUtterance(*utt_id));
            finish(s, a, cfg);
            true
        }
        Event::PeerSpeech { dur_ms } => {
            if ph != Outputting {
                return false;
            }
            if *dur_ms >= cfg.yield_after_ms && cfg.on_interrupt == OnInterrupt::StopAtChunk {
                a.push(Action::FadeOutAtChunk);
                if let Some(u) = s.utt {
                    a.push(Action::Emit(UiEvent::Interrupted { utt_id: u }));
                }
                s.correction_pending = true;
            }
            true
        }
        Event::CorrectionExpired => {
            s.correction_pending = false;
            true
        }
        Event::PhraseLive { .. } | Event::QuickPhraseSend { .. } => {
            phrase::on_phrase(s, a, ev, cfg)
        }
        Event::ReplayLast => {
            if ph != Idle || !cfg.speak_output.has_voice() {
                return false;
            }
            let u = UtteranceId(s.next_utt);
            s.next_utt += 1;
            s.utt = Some(u);
            a.extend([
                Action::ReplayLast,
                Action::Emit(UiEvent::Replayed { utt_id: u }),
                Action::OpenGate,
            ]);
            s.phase = Outputting;
            true
        }
        Event::PermChanged {
            kind: PermKind::Mic,
            granted,
        } => {
            s.perm_ok = *granted;
            if !granted && matches!(ph, Capturing | Locked) {
                a.extend([
                    Action::StopCapture,
                    Action::ShowBanner(ErrorCode::PermRevoked),
                ]);
                s.live_active = false;
                s.reset_utt();
            }
            true
        }
        Event::DeviceChanged => {
            if matches!(ph, Capturing | Locked | Holding | Outputting) {
                a.extend([
                    Action::RebuildDevices,
                    Action::ShowBanner(ErrorCode::DeviceLost),
                ]);
            }
            true
        }
        Event::CaptureFailed(e) => {
            if matches!(ph, Capturing | Locked) {
                a.extend([Action::StopCapture, Action::ShowBanner(e.code)]);
                s.live_active = false;
                s.reset_utt();
                true
            } else {
                false
            }
        }
        Event::SystemSleep => {
            if ph != Idle {
                cancel_all(s, a);
            } else {
                for id in s
                    .slots
                    .iter()
                    .map(|x| x.utt)
                    .chain(s.confirm_queue.iter().map(|x| x.utt))
                    .collect::<Vec<_>>()
                {
                    a.push(Action::PersistUtterance(id));
                }
                s.clear_background();
            }
            s.sleeping = true;
            a.push(Action::SaveCursor);
            true
        }
        Event::SystemWake => {
            s.sleeping = false;
            a.push(Action::ProbeEnvironment);
            true
        }
        _ => false,
    }
}

// ───────────── listen ─────────────

fn listen_drain(s: &mut ChainState, a: &mut Vec<Action>) {
    if matches!(s.phase, Phase::Capturing) {
        a.push(Action::StopCapture);
    }
    a.extend([Action::ClearTtsQueue, Action::CancelInflight]);
    s.gen += 1;
    a.push(Action::BumpGen(Chain::Listen));
    s.clear_inflight();
    s.phase = Phase::Idle;
}

fn listen_tts_allowed(s: &ChainState, cfg: &StepCfg) -> bool {
    // L5 不再参与：自动暂停由 listen actor 的未念句数口径（唯一一套）决定。
    cfg.listen_output.has_voice() && !s.output_locked && (!s.self_loop_guard || s.headphones_ack)
}

fn listen(s: &mut ChainState, a: &mut Vec<Action>, ev: &Event, cfg: &StepCfg) -> bool {
    use Phase::{Capturing, Idle};
    let ph = s.phase;
    // 全停期间不拉起采集（停采集到全停恢复为止；恢复后由 `stop_restore` 再发 ListenResume）。
    if s.output_locked && matches!(ev, Event::ListenResume | Event::SessionStart) {
        return false;
    }
    match ev {
        Event::ListenResume | Event::SessionStart => match ph {
            Idle => {
                // 用户点“重新检测”（暂停再继续 = ListenResume）：`perm_ok=false` 可能是陈旧的（系统轮询只报跳变，
                // 采集层的“5 秒全零”也只是怀疑），乐观重试一次；真没权限 5 秒后会再次判丢失并给横幅。
                if matches!(ev, Event::ListenResume) {
                    s.perm_ok = true;
                }
                if s.perm_ok {
                    s.perm_stopped = false;
                    a.push(Action::StartCapture);
                    s.phase = Capturing;
                } else {
                    a.push(Action::ShowBanner(ErrorCode::PermSysaudio));
                }
                true
            }
            _ if matches!(ev, Event::SessionStart) => {
                // 已有会话：第二个 session_start 返回 E_INTERNAL("session_already_active")。
                a.push(Action::ShowBanner(ErrorCode::Internal));
                true
            }
            _ => false,
        },
        Event::ListenPause => {
            let was_perm_stopped = std::mem::take(&mut s.perm_stopped);
            if ph == Idle && s.inflight == 0 {
                return was_perm_stopped;
            }
            listen_drain(s, a);
            true
        }
        Event::SessionEnd => {
            s.perm_stopped = false;
            if ph != Idle || s.inflight > 0 {
                listen_drain(s, a);
            }
            true
        }
        Event::VadSentenceEnd { utt_id, .. } => {
            if ph != Capturing {
                return false;
            }
            s.add_inflight(*utt_id);
            a.push(Action::StartAsr(*utt_id));
            true
        }
        Event::AsrOk { utt_id, text, .. } => {
            if !s.has_inflight(*utt_id) {
                return false;
            }
            if text.trim().is_empty() || capped_untranslated(s, *utt_id, a) {
                s.take_inflight(*utt_id);
            } else {
                a.push(Action::StartTranslate {
                    utt_id: *utt_id,
                    text: text.clone(),
                    correction_prefix: false,
                });
            }
            true
        }
        Event::AsrEmpty { utt_id } => s.take_inflight(*utt_id),
        // 同室双路去重抑制：只摘在途，不产生任何动作（无横幅、无字幕、不落库、不翻译）。
        Event::AsrSuppressed { utt_id } => s.take_inflight(*utt_id),
        // both 的房间腿失效：系统声音腿继续，只报一次横幅（不 StopCapture）。
        Event::ListenRoomLegFailed(e) => {
            if ph != Capturing {
                return false;
            }
            a.push(Action::ShowBanner(e.code));
            true
        }
        Event::AsrErr(e) => {
            if s.take_oldest_inflight().is_none() {
                return false;
            }
            a.push(Action::ShowBanner(e.code));
            true
        }
        Event::AsrErrFor { utt_id, err } => {
            if !s.take_inflight(*utt_id) {
                return false;
            }
            a.push(Action::ShowBanner(err.code));
            true
        }
        Event::TrOk { utt_id, text, .. } => {
            // 睡眠期间在途句已作废（票 16）：晚到的译文不再定稿、落库或朗读。
            if s.sleeping {
                return false;
            }
            if !s.take_inflight(*utt_id) {
                return false;
            }
            a.extend([
                Action::Emit(UiEvent::SubtitleFinal { utt_id: *utt_id }),
                Action::PersistUtterance(*utt_id),
            ]);
            if listen_tts_allowed(s, cfg) {
                a.push(Action::StartTts {
                    utt_id: *utt_id,
                    text: text.clone(),
                    voice: VoiceKind::Fixed,
                });
            }
            true
        }
        Event::TrErr {
            utt_id,
            err,
            will_retry,
        } => {
            // 睡眠期间不排重试、不补译：睡眠前在途句一律作废（票 16）。
            if s.sleeping {
                return false;
            }
            if !s.has_inflight(*utt_id) {
                return false;
            }
            if *will_retry {
                a.push(Action::ScheduleRetry {
                    utt_id: *utt_id,
                    after_ms: RETRY_BACKOFF_MS[0],
                });
            } else {
                s.take_inflight(*utt_id);
                // 该句标「这句没翻成」（只读失败标记），字幕保留原文，继续旁听，后台依序补译；等待译文不设超时。
                a.extend([
                    Action::Emit(UiEvent::TranslationPending { utt_id: *utt_id }),
                    Action::PersistUtterance(*utt_id),
                ]);
                // 句级终局错误（语言包缺失/语言对不支持/乱码重试已耗尽）补译也不会变好，
                // 不进补译队列（否则队头每轮重试永远堵住后面的句子）；失败标记已在上一步保留，
                // 用户装好语言包或换翻译方式后仍可按行手动重试（评审 P2-8）。
                if !matches!(
                    err.code,
                    ErrorCode::TrSysmtPack | ErrorCode::TrSysmtUnsupported | ErrorCode::TrBad
                ) {
                    a.push(Action::QueueBackfill { utt_id: *utt_id });
                }
                if matches!(
                    err.code,
                    ErrorCode::TrAuth
                        | ErrorCode::TrQuota
                        | ErrorCode::TrUnconfigured
                        | ErrorCode::TrLocalDown
                        | ErrorCode::TrSysmtPack
                        | ErrorCode::TrSysmtUnsupported
                        | ErrorCode::TrSysmtUnavailable
                ) {
                    a.push(Action::ShowBanner(err.code));
                }
            }
            true
        }
        Event::TtsChunkReady { .. } | Event::PlaybackEnd { .. } => true, // 朗读队列由播放层管理
        Event::TtsErr(_) => {
            if s.tts_degraded_tried {
                a.push(Action::ShowBanner(ErrorCode::TtsFail));
            } else {
                s.tts_degraded_tried = true;
                a.push(Action::DegradeTts);
            }
            true
        }
        Event::ModelLoadFailed { role, .. } => {
            match role {
                ModelRole::Tts => a.push(Action::DegradeTts),
                _ => a.push(Action::ShowBanner(ErrorCode::ModelMissing)),
            }
            true
        }
        Event::PermChanged {
            kind: PermKind::SysAudio,
            granted,
        } => {
            s.perm_ok = *granted;
            // `both` 下系统腿失权不等于整场失聪：房间影子腿可能仍在收（麦克风兜底），
            // 停采集会把兜底一起切掉；权限缺失改由听状态快照与受限行表达。
            let keep_fallback = cfg.listen_source == ListenSource::Both;
            if !granted && ph == Capturing && !keep_fallback {
                // 立刻停止采集；在途句继续完成。
                a.extend([
                    Action::StopCapture,
                    Action::ShowBanner(ErrorCode::PermRevoked),
                ]);
                s.phase = Idle;
                s.perm_stopped = true;
            } else if *granted && s.perm_stopped && ph == Idle && !s.sleeping {
                // 授权恢复：重建采集（授权前建的 tap 数据全零，必须重建），无需退出重开应用。
                s.perm_stopped = false;
                a.push(Action::StartCapture);
                s.phase = Capturing;
            }
            true
        }
        Event::DeviceChanged => {
            if ph == Capturing {
                a.extend([
                    Action::RebuildDevices,
                    Action::ShowBanner(ErrorCode::DeviceLost),
                ]);
            }
            true
        }
        Event::CaptureFailed(e) => {
            if ph == Capturing {
                a.extend([Action::StopCapture, Action::ShowBanner(e.code)]);
                s.phase = Idle;
                true
            } else {
                false
            }
        }
        Event::SelfCheckDone { .. } => {
            // GA-3（spec/audio-pipeline §5.1）：进程级排除可用 → 正常采集；不可用时采集侧在朗读
            // 播报期间暂停送帧（actor 的 `CaptureEchoGuard`），不再强制耳机/暂停朗读。
            // `SelfLoopGuard` 只保留给“也无法可靠识别播放边界”的兜底（本链路掌握朗读起止，不走）。
            s.self_loop_guard = false;
            s.headphones_ack = false;
            true
        }
        Event::HeadphonesConfirmed => {
            if !s.self_loop_guard {
                return false;
            }
            s.headphones_ack = true;
            a.push(Action::ResumeListenTts);
            true
        }
        Event::SystemSleep => {
            // 与发言链同语义（票 16）：停采集、取消在途识别/翻译、清空朗读队列，在途句作废；
            // 睡眠期间晚到的结果由上面的 TrOk/TrErr 守卫丢弃。
            // 休眠时在途音频是否安全丢弃/续上未经真机验证（P3-v1-08-5，登记见 README.md「已知限制」）：
            // 这里的约定是唤醒后只在“休眠前正在采集”时恢复，在途句不补。
            s.resume_after_wake = ph == Capturing;
            if ph != Idle || s.inflight > 0 {
                a.push(Action::StopCapture);
            }
            a.extend([Action::ClearTtsQueue, Action::CancelInflight]);
            s.gen += 1;
            a.push(Action::BumpGen(Chain::Listen));
            s.clear_inflight();
            s.phase = Idle;
            s.sleeping = true;
            a.push(Action::SaveCursor);
            true
        }
        Event::SystemWake => {
            s.sleeping = false;
            a.push(Action::ProbeEnvironment);
            // 恢复与否按**听源**判，不能只看 `perm_ok`：`both` 的房间麦克风兜底腿不依赖
            // “系统音频录制”权限（矩阵 02:21 的 both 例外），睡眠前在收就必须唤醒后恢复。
            // `resume_after_wake` 只在睡眠前处于 `Capturing` 时置位，用户显式暂停（`Idle`）不会被拉起。
            let needs_sys_audio = cfg.listen_source == ListenSource::System;
            if s.resume_after_wake && (s.perm_ok || !needs_sys_audio) {
                s.resume_after_wake = false;
                a.extend([Action::ResumeSession, Action::StartCapture]);
                s.phase = Capturing;
            }
            true
        }
        _ => false,
    }
}

/// 常用语直发与未命中现翻（T-0043）的转移实现，单独成文件以免与主表交织。
mod phrase;

#[cfg(test)]
mod tests;
