//! 双同传方案端口（ADR-0020）：`Interpreter` trait 与统一事件。
//!
//! B0（卡 02）只定义端口与本地腿 `LocalInterpreter`：把既有 listen / speak 事件原样映射进来，
//! 不新增任何翻译/识别/播放行为。控制方法（start/stop/feed_audio）等云端腿（卡 04）成为第二个
//! 实现时再加，避免死接口。契约见 `spec/core-api.md` §9、`spec/ipc/19-link-schemes.md`、
//! `spec/state-machine/05-link-phases.md`。
//!
//! 文本一律走 [`Text`]（`Debug` 只输出字符数）：端口事件可能被日志/诊断打印，不得泄露识别/翻译内容。

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// 链路方向；与 `ptt_core::Chain` 同义，端口内用自己的名字避免把状态机的 `Chain` 带进方案层。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Listen,
    Speak,
}

impl Direction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Listen => "listen",
            Self::Speak => "speak",
        }
    }
}

/// 当前在跑的腿。只表达「本地 / 云端」，供应商另放 [`Provider`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Local,
    Cloud,
}

impl Scheme {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Cloud => "cloud",
        }
    }
}

/// 云端供应商。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Gemini,
    Doubao,
}

impl Provider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
            Self::Doubao => "doubao",
        }
    }
}

/// 供应商内模式（`translate` / `live` 为 Gemini；`s2s` / `s2t` 为豆包）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    Translate,
    Live,
    S2s,
    S2t,
}

impl LinkMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Translate => "translate",
            Self::Live => "live",
            Self::S2s => "s2s",
            Self::S2t => "s2t",
        }
    }
}

/// 方案级相位（与本地 `ptt_core::Phase` 并列、不混用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkPhase {
    Idle,
    Connecting,
    Live,
    Reconnecting,
    Degraded,
    Stopped,
}

impl LinkPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Live => "live",
            Self::Reconnecting => "reconnecting",
            Self::Degraded => "degraded",
            Self::Stopped => "stopped",
        }
    }
}

/// 云端腿的失败分类；`as_str` 即 `spec/errors.md` 的错误码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    Auth,
    Unconfigured,
    Offline,
    Rate,
    Drop,
    Audio,
}

impl LinkError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "E_LINK_AUTH",
            Self::Unconfigured => "E_LINK_UNCONFIGURED",
            Self::Offline => "E_LINK_OFFLINE",
            Self::Rate => "E_LINK_RATE",
            Self::Drop => "E_LINK_DROP",
            Self::Audio => "E_LINK_AUDIO",
        }
    }
}

/// 方案级链路状态快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkState {
    pub direction: Direction,
    pub scheme: Scheme,
    pub provider: Option<Provider>,
    pub mode: Option<LinkMode>,
    pub phase: LinkPhase,
    /// 只放 `E_LINK_*` 代号，不带文本。
    pub error: Option<LinkError>,
}

/// 发言句落库来源真值（M8）：在定稿入队时快照方案与供应商/模式，避免确认后回读错腿。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeakSource {
    pub scheme: Scheme,
    pub provider: Option<Provider>,
    pub mode: Option<LinkMode>,
}

impl SpeakSource {
    pub const fn local() -> Self {
        Self {
            scheme: Scheme::Local,
            provider: None,
            mode: None,
        }
    }
}

impl LinkState {
    pub fn local(direction: Direction) -> Self {
        Self {
            direction,
            scheme: Scheme::Local,
            provider: None,
            mode: None,
            phase: LinkPhase::Idle,
            error: None,
        }
    }
}

/// 识别/翻译文本。`Debug` 只输出字符数（日志不写文本，见 docs/pitfalls.md 第 11 条）。
#[derive(Clone, PartialEq, Eq)]
pub struct Text(String);

impl Text {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<{} chars>", self.0.chars().count())
    }
}

impl From<String> for Text {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

/// 词级时间（相对该句起点）；供应商不提供则整段缺省。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeardWord {
    pub text: Text,
    pub start_ms: u32,
    pub end_ms: u32,
}

/// `subtitle_draft.stage` 的端口侧取值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleStage {
    Draft,
    Stable,
    Cancel,
}

impl SubtitleStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Stable => "stable",
            Self::Cancel => "cancel",
        }
    }
}

/// 草稿事件（本地腿 = 既有 `subtitle_draft`）。
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleDraftEvent {
    pub direction: Direction,
    pub utt_id: u64,
    pub scheme: Scheme,
    pub speaker: String,
    pub speaker_uncertain: bool,
    pub raw: Option<Text>,
    pub translated: Option<Text>,
    pub stage: SubtitleStage,
    /// `stable` 阶段 `translated` 为追加块（与 IPC 的 `append` 同义）。
    pub append: bool,
    pub origin: Option<u32>,
    pub stable_len: Option<u32>,
    pub heard: Option<Vec<HeardWord>>,
    pub person: Option<String>,
}

/// 定稿事件（本地腿 = 既有 `subtitle_final`）。
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleFinalEvent {
    pub direction: Direction,
    pub utt_id: u64,
    pub scheme: Scheme,
    pub speaker: String,
    pub speaker_uncertain: bool,
    pub raw: Text,
    /// `None` = 管道明确判定这句翻译失败（译文待补）。
    pub translated: Option<Text>,
    pub same_lang: bool,
    pub engine: Option<String>,
    pub ended_ago_ms: u32,
    /// 这一句在被打断时收尾（已识别部分照常定稿，不是整句丢弃；卡 20）。
    pub interrupted: bool,
    pub origin: Option<u32>,
    pub stable_len: Option<u32>,
    pub heard: Option<Vec<HeardWord>>,
    pub person: Option<String>,
}

/// 补译回填字段（与 IPC 的 `subtitle_patch.field` 同义）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchField {
    Raw,
    Translated,
}

impl PatchField {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Translated => "translated",
        }
    }
}

/// 补译回填状态（与 IPC 的 `subtitle_patch.status` 同义）。
///
/// 端口事件上用 `Option`：`None` = `Done`（缺省语义，旧生产者/黄金样例保持有效），
/// `Some(Failed)` = 逃生口先行定稿的句子最终没有译文，`text` 为空。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchStatus {
    Done,
    Failed,
}

impl PatchStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

/// 补译回填事件（本地腿 = 既有 `subtitle_patch`）。
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitlePatchEvent {
    pub direction: Direction,
    pub utt_id: u64,
    pub scheme: Scheme,
    pub field: PatchField,
    pub text: Text,
    /// 缺省（`None`）= 回填成功；`Some(Failed)` = 失败终态（`text` 为空）。
    pub status: Option<PatchStatus>,
    pub origin: Option<u32>,
}

/// 降级细节（只放代号，不写文本；词表与 `spec/errors.md` 的 `detail.reason` 一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DegradedReason {
    Offline,
    Dns,
    Tls,
    Proxy,
    Timeout,
    Closed,
    Exhausted,
    Device,
    Vmic,
}

impl DegradedReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Dns => "dns",
            Self::Tls => "tls",
            Self::Proxy => "proxy",
            Self::Timeout => "timeout",
            Self::Closed => "closed",
            Self::Exhausted => "exhausted",
            Self::Device => "device",
            Self::Vmic => "vmic",
        }
    }
}

/// 句边界降级事实（只在句边界发生）。`reason` / `attempt` 只用于 `detail` 诊断，不带文本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DegradedEvent {
    pub direction: Direction,
    pub code: LinkError,
    pub from: Scheme,
    pub to: Scheme,
    /// `E_LINK_OFFLINE` / `E_LINK_DROP` / `E_LINK_AUDIO` 的原因代号。
    pub reason: Option<DegradedReason>,
    /// `E_LINK_RATE`：本场第几次限流。
    pub attempt: Option<u32>,
}

/// 云端译音帧（不跨 IPC、不落盘；播放/虚拟麦在 Rust 侧消费）。
#[derive(Clone, PartialEq, Eq)]
pub struct VoiceFrame {
    pub direction: Direction,
    /// 该方向链路内单调递增；重连后从 0 重新计数。
    pub seq: u64,
    pub sample_rate: u32,
    /// mono `pcm_s16le`。
    pub samples: Arc<[i16]>,
    /// 当前句最后一帧（用于收尾淡出）。
    pub is_last: bool,
    /// 所属句标识（来自方案内 `origin`；缺省表示未按句标记）。
    pub utt_id: Option<u64>,
}

impl VoiceFrame {
    /// 采样格式恒为 `pcm_s16le`（mono、小端有符号 16 位）。
    pub const fn format(&self) -> &'static str {
        "pcm_s16le"
    }
}

impl std::fmt::Debug for VoiceFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceFrame")
            .field("direction", &self.direction)
            .field("seq", &self.seq)
            .field("sample_rate", &self.sample_rate)
            .field("samples", &format!("<{} samples>", self.samples.len()))
            .field("is_last", &self.is_last)
            .field("utt_id", &self.utt_id)
            .finish()
    }
}

/// 云端腿断线后自动重建成功的事实（fix-04 看门狗恢复）。只表达事实，不带文本。
///
/// 只在 `reconnecting` → `live` 的真实断线恢复时发出；会话轮换（预建接管）不发。
/// 与降级互斥：恢复成功只发本事件，重建失败只走 [`DegradedEvent`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkRecoveredEvent {
    pub direction: Direction,
    /// 本次恢复前重连阶梯失败的次数（0 = 断线后第一拍即恢复）。
    pub attempts: u32,
}

/// 端口统一事件。
#[derive(Debug, Clone, PartialEq)]
pub enum InterpreterEvent {
    LinkState(LinkState),
    SubtitleDraft(SubtitleDraftEvent),
    SubtitleFinal(SubtitleFinalEvent),
    SubtitlePatch(SubtitlePatchEvent),
    Degraded(DegradedEvent),
    LinkRecovered(LinkRecoveredEvent),
    VoiceFrame(VoiceFrame),
}

impl InterpreterEvent {
    pub const fn direction(&self) -> Direction {
        match self {
            Self::LinkState(s) => s.direction,
            Self::SubtitleDraft(e) => e.direction,
            Self::SubtitleFinal(e) => e.direction,
            Self::SubtitlePatch(e) => e.direction,
            Self::Degraded(e) => e.direction,
            Self::LinkRecovered(e) => e.direction,
            Self::VoiceFrame(e) => e.direction,
        }
    }
}

/// 方案级端口。只读方法 + 控制方法（控制方法的默认实现为空，本地腿无连接）。
pub trait Interpreter: Send + Sync {
    fn direction(&self) -> Direction;
    fn scheme(&self) -> Scheme;
    fn link_state(&self) -> LinkState;
    /// 每个订阅者一条独立通道（进程内扇出）；发布方不因某个订阅者退出而失败。
    fn subscribe(&self) -> Receiver<InterpreterEvent>;

    /// 开始该方向的云端腿。本地腿没有连接，默认不做任何事（卡 04a）。
    fn start(&self) {}
    /// 停止该方向的云端腿。默认不做任何事。
    fn stop(&self) {}
    /// 喂 16kHz mono `pcm_s16le` 上行音频。默认丢弃（本地腿不消费）。
    fn feed_audio(&self, _pcm_16k: &[i16]) {}
    /// 驱动节拍（毫秒，由调用方给出，便于假时钟测试）。默认不做任何事。
    fn tick(&self, _now_ms: u64) {}
    /// 采音是否被挂起（未同意告知或 `fallback_local=false` 降级）。默认 false。
    fn suspended(&self) -> bool {
        false
    }
}

/// 本地腿：只转发既有事件，不改变任何行为。
pub struct LocalInterpreter {
    direction: Direction,
    state: Mutex<LinkState>,
    subscribers: Mutex<Vec<Sender<InterpreterEvent>>>,
}

impl LocalInterpreter {
    pub fn new(direction: Direction) -> Arc<Self> {
        Arc::new(Self {
            direction,
            state: Mutex::new(LinkState::local(direction)),
            subscribers: Mutex::new(Vec::new()),
        })
    }

    /// 发布一个统一事件；只由装配层（`composition/`）调用。
    pub fn publish(&self, event: InterpreterEvent) {
        let mut subs = self
            .subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        subs.retain(|s| s.send(event.clone()).is_ok());
    }

    /// 更新并发布方案级相位（本地腿 B0 只做粗粒度：首个字幕事件 → `live`，显式停止 → `stopped`）。
    pub fn set_phase(&self, phase: LinkPhase, error: Option<LinkError>) {
        let snapshot = {
            let mut st = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            st.phase = phase;
            st.error = error;
            st.clone()
        };
        self.publish(InterpreterEvent::LinkState(snapshot));
    }

    /// 句边界停止（本地腿没有独立连接；供上层统一调用）。
    pub fn stop(&self) {
        self.set_phase(LinkPhase::Stopped, None);
    }
}

impl Interpreter for LocalInterpreter {
    fn direction(&self) -> Direction {
        self.direction
    }

    fn scheme(&self) -> Scheme {
        Scheme::Local
    }

    fn link_state(&self) -> LinkState {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn subscribe(&self) -> Receiver<InterpreterEvent> {
        let (tx, rx) = mpsc::channel();
        self.subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(tx);
        rx
    }

    /// 覆写 trait 默认 no-op：本地腿的停止就是既有相位迁移。
    /// 否则经 `dyn Interpreter` 调用会静默不停、`link_state` 停在 live。
    fn stop(&self) {
        LocalInterpreter::stop(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(interp: &LocalInterpreter, utt_id: u64) -> SubtitleDraftEvent {
        SubtitleDraftEvent {
            direction: interp.direction(),
            utt_id,
            scheme: interp.scheme(),
            speaker: String::new(),
            speaker_uncertain: false,
            raw: Some(Text::new("hello")),
            translated: None,
            stage: SubtitleStage::Draft,
            append: false,
            origin: None,
            stable_len: None,
            heard: None,
            person: None,
        }
    }

    #[test]
    fn local_reports_scheme_and_initial_state() {
        let li = LocalInterpreter::new(Direction::Listen);
        assert_eq!(li.direction(), Direction::Listen);
        assert_eq!(li.scheme(), Scheme::Local);
        let st = li.link_state();
        assert_eq!(st.phase, LinkPhase::Idle);
        assert_eq!(st.provider, None);
    }

    #[test]
    fn publish_fans_out_in_order_to_every_subscriber() {
        let li = LocalInterpreter::new(Direction::Listen);
        let a = li.subscribe();
        let b = li.subscribe();
        li.publish(InterpreterEvent::SubtitleDraft(draft(&li, 1)));
        li.publish(InterpreterEvent::SubtitleDraft(draft(&li, 2)));
        for rx in [a, b] {
            let got: Vec<u64> = rx
                .try_iter()
                .map(|e| match e {
                    InterpreterEvent::SubtitleDraft(d) => d.utt_id,
                    _ => 0,
                })
                .collect();
            assert_eq!(got, vec![1, 2]);
        }
    }

    #[test]
    fn closed_subscriber_does_not_break_publisher() {
        let li = LocalInterpreter::new(Direction::Speak);
        let rx = li.subscribe();
        drop(rx);
        let alive = li.subscribe();
        li.publish(InterpreterEvent::SubtitleDraft(draft(&li, 7)));
        assert_eq!(
            alive.try_recv().map(|e| e.direction()),
            Ok(Direction::Speak)
        );
    }

    #[test]
    fn set_phase_updates_snapshot_and_publishes_link_state() {
        let li = LocalInterpreter::new(Direction::Listen);
        let rx = li.subscribe();
        li.set_phase(LinkPhase::Live, None);
        assert_eq!(li.link_state().phase, LinkPhase::Live);
        match rx.try_recv() {
            Ok(InterpreterEvent::LinkState(s)) => assert_eq!(s.phase, LinkPhase::Live),
            other => panic!("应收到 LinkState，实际 {other:?}"),
        }
    }

    #[test]
    fn default_control_methods_are_noops_for_the_local_leg() {
        // 卡 04a：控制方法用默认实现加到 trait 上，LocalInterpreter 行为零变化。
        // 只实现四个只读方法的“裸”端口也能编译并调用控制方法。
        struct Bare(Direction);
        impl Interpreter for Bare {
            fn direction(&self) -> Direction {
                self.0
            }
            fn scheme(&self) -> Scheme {
                Scheme::Local
            }
            fn link_state(&self) -> LinkState {
                LinkState::local(self.0)
            }
            fn subscribe(&self) -> Receiver<InterpreterEvent> {
                let (_tx, rx) = mpsc::channel();
                rx
            }
        }

        let bare = Bare(Direction::Listen);
        bare.start();
        bare.feed_audio(&[1, 2, 3]);
        bare.tick(123);
        bare.stop();
        assert_eq!(bare.link_state().phase, LinkPhase::Idle);

        // 本地腿：start/feed_audio/tick 仍是默认 no-op（不发布事件、不改相位）。
        let li = LocalInterpreter::new(Direction::Listen);
        let rx = li.subscribe();
        Interpreter::start(li.as_ref());
        Interpreter::feed_audio(li.as_ref(), &[1, 2, 3]);
        Interpreter::tick(li.as_ref(), 123);
        assert_eq!(li.link_state().phase, LinkPhase::Idle);
        assert!(rx.try_recv().is_err(), "默认控制方法不得发布事件");
    }

    #[test]
    fn dyn_stop_reaches_the_local_leg_and_reports_stopped() {
        // P1 回归：trait `stop()` 默认 no-op，而 LocalInterpreter 有同名固有 `stop`。
        // 经 `dyn Interpreter` 调用必须落到固有实现，否则本地腿静默不停。
        let li = LocalInterpreter::new(Direction::Listen);
        li.set_phase(LinkPhase::Live, None);
        let port: &dyn Interpreter = li.as_ref();
        let rx = port.subscribe();
        port.stop();
        assert_eq!(port.link_state().phase, LinkPhase::Stopped);
        match rx.try_recv() {
            Ok(InterpreterEvent::LinkState(s)) => assert_eq!(s.phase, LinkPhase::Stopped),
            other => panic!("dyn stop 必须发布 stopped，实际 {other:?}"),
        }
    }

    #[test]
    fn text_and_voice_frame_debug_do_not_leak_content() {
        let t = Text::new("这句不能被日志打出来");
        assert_eq!(format!("{t:?}"), "<10 chars>");
        let frame = VoiceFrame {
            direction: Direction::Speak,
            seq: 1,
            sample_rate: 24_000,
            samples: Arc::from(vec![7_i16; 480]),
            is_last: true,
            utt_id: Some(3),
        };
        let dbg = format!("{frame:?}");
        assert!(dbg.contains("<480 samples>"));
        assert!(!dbg.contains('7'));
        assert_eq!(frame.format(), "pcm_s16le");
    }

    #[test]
    fn link_error_codes_match_spec() {
        assert_eq!(LinkError::Auth.as_str(), "E_LINK_AUTH");
        assert_eq!(LinkError::Offline.as_str(), "E_LINK_OFFLINE");
        assert_eq!(LinkError::Rate.as_str(), "E_LINK_RATE");
        assert_eq!(LinkError::Drop.as_str(), "E_LINK_DROP");
        assert_eq!(LinkError::Audio.as_str(), "E_LINK_AUDIO");
    }

    #[test]
    fn degraded_reason_tokens_match_spec_detail() {
        assert_eq!(DegradedReason::Offline.as_str(), "offline");
        assert_eq!(DegradedReason::Dns.as_str(), "dns");
        assert_eq!(DegradedReason::Tls.as_str(), "tls");
        assert_eq!(DegradedReason::Proxy.as_str(), "proxy");
        assert_eq!(DegradedReason::Timeout.as_str(), "timeout");
        assert_eq!(DegradedReason::Closed.as_str(), "closed");
        assert_eq!(DegradedReason::Exhausted.as_str(), "exhausted");
        assert_eq!(DegradedReason::Device.as_str(), "device");
        assert_eq!(DegradedReason::Vmic.as_str(), "vmic");
    }
}
