//! 云腿运行时内核（卡 04a）：控制面 + 会话任务 + 重连阶梯 + 会话轮换 + 译音裁剪。
//!
//! 设计目标：**可用假传输 + 假时钟跑完所有分支**。所有时间由 `start/stop/tick(now_ms)`
//! 显式传入，不读系统时钟；传输由 [`Connector`] 注入，测试用脚本化假传输，生产由 04b
//! 注入 WebSocket 连接器。
//!
//! 分工：
//! - [`CloudRuntime`]：相位、setup 门、100ms 分片上行、重连、8 分钟预建轮换、译音发布；
//! - [`Session`](crate::session::Session)：协议握手与事件泵（卡 03，本模块只编排）；
//! - [`Assembler`](crate::assembler::Assembler)：双路转写 → 草稿/定稿/取消（卡 03）；
//! - [`Reconnector`](crate::reconnect::Reconnector)：阶梯/预算/抖动/双上限（卡 03）。
//!
//! 日志红线：本模块不打印任何样本、转写文本或可续接句柄；`Debug` 只给帧数/事件数（如有）。

use std::collections::VecDeque;
use std::sync::Arc;

use futures_util::FutureExt;
use ptt_core::interpreter::{
    DegradedEvent, DegradedReason, Direction, InterpreterEvent, LinkError, LinkMode, LinkPhase,
    LinkRecoveredEvent, LinkState, Provider, Scheme, SubtitleDraftEvent, SubtitleFinalEvent,
    SubtitleStage, Text, VoiceFrame,
};

use crate::assembler::{Assembler, Final, Lane, SentenceDialect, TextNormalizer, Update};
use crate::doubao::{self, DoubaoConfig, DoubaoConfigError, DoubaoMode, DoubaoWire};
use crate::error::{DropReason, LinkErrorKind, LinkFailure, OfflineReason};
use crate::gate::{Priority, RateGate, RateOutcome, Ticket};
use crate::protocol::{
    self, ConfigError, GeminiMode, GeminiWire, LiveConfig, ServerEvent, AUDIO_IN_RATE,
    SEGMENT_PREBUILD_MS, TAIL_RECEIVE_MS,
};
use crate::reconnect::{DropOutcome, GiveUpReason, ReconnectCycle, Reconnector};
use crate::session::{BoxFuture, Session, Transport, Wire};

/// 译音尾部判静音：样本绝对值不超过它即视为零能量（16bit 满幅 32767）。
pub const SILENCE_PEAK: i16 = 2;
/// 句中停顿最多保留 5s，避免长静音堆积（只影响停顿长度，不丢语音）。
pub const MAX_HELD_SILENCE_MS: u32 = 5_000;
/// 连接建立前最多缓存 2s 音频（超过即丢，避免把陈旧音频在 setup 后整段倒灌）。
pub const PRE_LIVE_BUFFER_MS: u32 = 2_000;
/// 预建会话失败后的首次重试间隔（之后按 2 的幂递增，封顶 [`PREBUILD_BACKOFF_MAX_MS`]）。
pub const PREBUILD_RETRY_MS: u64 = 1_000;
/// 预建有界退避的单次等待上限。
pub const PREBUILD_BACKOFF_MAX_MS: u64 = 8_000;
/// 预建连最多连续重试次数（1/2/4/8s 四档）；耗尽后本场不再预建，等下一次 `start`
/// 或成功重连后重置。当前 `live` 会话不受影响，终态仍由既有断线/重连阶梯决定。
pub const PREBUILD_MAX_FAILURES: u32 = 4;
/// 本场连续 429 的放弃阈值：超过该次数即回本地。
/// `spec/errors.md` `E_LINK_RATE` 与 `spec/state-machine/05-link-phases.md` 均写
/// 「超 3 次回本地」——第 4 次 429 降级，前 3 次按 `RateGate` 的 1/2/4s 档退避。
pub const RATE_LIMIT_GIVE_UP_AFTER: u32 = 3;
/// 主动心跳周期：无任何入站帧时向对端发一个 WebSocket Ping。
/// 出处：RFC 6455 §5.5.2 Ping/Pong；Gemini Live 未承诺应用层保活，按协议心跳自建。
pub const HEARTBEAT_MS: u64 = 15_000;
/// 连续多少个心跳周期没有任何入站帧（含 Pong）判定为 dead。
/// 15s × 2 = 30s，与重连预算同一量级；判据是「无入站帧」，不是「无音频」。
pub const HEARTBEAT_MISS_LIMIT: u32 = 2;
/// 可配置心跳周期的合法范围（与 `spec/config.schema.json` 的 `link.cloud.keepalive_ms` 一致）。
/// 手改配置文件绕过 schema 校验时仍按此夹取，避免 50ms 级 Ping 风暴。
pub const HEARTBEAT_MIN_MS: u64 = 1_000;
pub const HEARTBEAT_MAX_MS: u64 = 120_000;
/// `goAway.timeLeft` 到期前提前切换的收尾余量（工程取值，**无外部出处**）。
/// 留 2s 给旧会话发 `audioStreamEnd` 并收几帧尾音；再晚就会撞上服务端关段。
pub const GOAWAY_SWITCH_MARGIN_MS: u64 = 2_000;
/// 单次 `tick` 最多处理的服务端消息数，防止饿死控制面。
const MAX_EVENTS_PER_TICK: usize = 64;

/// 提供一条新的文本传输（生产 = WebSocket；测试 = 脚本回放）。
/// `now_ms` 只用于测试记录尝试时刻与日志，不参与连接本身。
pub trait Connector: Send {
    fn connect(&mut self, now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>>;
}

/// 统一事件出口（04b 会把它接到 `Interpreter::subscribe` 的扇出上）。
pub trait EventSink: Send {
    fn publish(&mut self, event: InterpreterEvent);

    /// 真实用量快照（票 07）：句末与断连（`reconnecting` / `degraded` / `stopped`）时回调。
    /// 默认忽略：本地腿与只关心字幕的测试 sink 不需要。
    fn usage(&mut self, _usage: UsageSnapshot) {}
}

/// 云腿真实用量（票 07）：音频按**实际送出的上行采样数**换算，token 取供应商回报的会话高水位。
///
/// token 口径说明：Gemini 官方文档当前无法抓取核对 `usageMetadata` 是「会话累计」还是「按回合增量」，
/// 为保证不重复累加导致虚高，这里取每个字段的**会话高水位**（累计口径下即精确值；增量口径下是保守下界），
/// 真机对拍确认后再决定是否改为增量求和。拿不到回报时保持 0，不估算。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageSnapshot {
    pub audio_ms: u64,
    pub in_tokens: u64,
    pub out_tokens: u64,
}

/// 供应商档案：把两家差异收敛到一处，运行时代码不再写 `if provider == ...`。
///
/// 差异来源（票 15 + 协议事实）：
/// - 豆包**没有重连阶梯**、没有 8 分钟会话轮换、没有服务端保活承诺 → 三者全关；
/// - 豆包分片 80ms（官方建议），Gemini 100ms；
/// - 引擎名与 `mode` 枚举不同（豆包 s2s/s2t）。
pub struct ProviderProfile {
    provider: Provider,
    mode: LinkMode,
    engine: &'static str,
    /// 断线是否走重连阶梯（豆包 = false：断开即 `E_LINK_DROP`）。
    reconnect: bool,
    /// 是否做预建会话轮换（豆包 = false）。
    rotate: bool,
    /// 是否用 WebSocket Ping 做半开连接判活（豆包 = false：静音期无入站帧会误判）。
    heartbeat: bool,
    chunk_samples: usize,
    make_wire: Box<dyn Fn() -> Box<dyn Wire> + Send + Sync>,
}

impl std::fmt::Debug for ProviderProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderProfile")
            .field("provider", &self.provider)
            .field("mode", &self.mode)
            .field("engine", &self.engine)
            .field("reconnect", &self.reconnect)
            .field("rotate", &self.rotate)
            .field("heartbeat", &self.heartbeat)
            .field("chunk_samples", &self.chunk_samples)
            .finish()
    }
}

impl ProviderProfile {
    /// Gemini 主线档案。返回（档案, 词表投影忽略条数）。
    fn gemini(config: &LiveConfig) -> Result<(Self, usize), ConfigError> {
        let (config, ignored) = config.projected();
        let setup = protocol::setup_message(&config)?;
        let mode = match config.mode {
            GeminiMode::Translate => LinkMode::Translate,
            GeminiMode::Live => LinkMode::Live,
        };
        Ok((
            Self {
                provider: Provider::Gemini,
                mode,
                engine: "gemini",
                reconnect: true,
                rotate: true,
                heartbeat: true,
                chunk_samples: protocol::CHUNK_SAMPLES,
                make_wire: Box::new(move || {
                    Box::new(GeminiWire::from_setup(setup.clone())) as Box<dyn Wire>
                }),
            },
            ignored,
        ))
    }

    /// 豆包旁听档案。返回（档案, 词表投影忽略条数）。
    fn doubao(config: &DoubaoConfig) -> Result<(Self, usize), DoubaoConfigError> {
        config.validate()?;
        let ignored = config.project_corpus().ignored;
        let mode = match config.mode {
            DoubaoMode::S2s => LinkMode::S2s,
            DoubaoMode::S2t => LinkMode::S2t,
        };
        let template = config.clone();
        Ok((
            Self {
                provider: Provider::Doubao,
                mode,
                engine: "doubao",
                reconnect: false,
                rotate: false,
                heartbeat: false,
                chunk_samples: doubao::CHUNK_SAMPLES,
                make_wire: Box::new(move || {
                    Box::new(DoubaoWire::new(template.clone())) as Box<dyn Wire>
                }),
            },
            ignored,
        ))
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    pub fn mode(&self) -> LinkMode {
        self.mode
    }

    pub fn engine(&self) -> &'static str {
        self.engine
    }
}

/// 云腿运行时内核。
pub struct CloudRuntime {
    direction: Direction,
    profile: ProviderProfile,
    normalizer: Arc<dyn TextNormalizer>,
    /// 判句方言（票 25）：Gemini 走回合/标点/静音；豆包只认 `*End`。
    dialect: SentenceDialect,
    connector: Box<dyn Connector>,
    sink: Box<dyn EventSink>,

    assembler: Assembler,
    reconnector: Reconnector,
    trimmer: AudioTrimmer,
    snapshot: TurnSnapshot,
    /// 当前句的说话人标识（豆包 `speaker_id`；Gemini 恒 `None`）。
    current_person: Option<String>,
    /// 当前句的时间轴（豆包 `startTime/endTime`；Gemini 恒 `None`）。
    current_span: Option<(u32, u32)>,
    /// 译音归属的句（仅 Gemini）：最近一条 `OutputTranscription` 处理前的 `assembler.origin()`。
    /// 实测译文文本会按句末标点先定稿并推进 origin，译音帧晚到；按到达时刻打标签会把整句译音
    /// 标到下一句上（`spec/ipc/19-link-schemes.md`：`VoiceFrame.utt_id` 来自方案内 origin）。
    voice_utt: Option<u32>,

    phase: LinkPhase,
    session: Option<Session<Box<dyn Transport>>>,
    prebuild: Option<Session<Box<dyn Transport>>>,
    prebuild_retry_at: Option<u64>,
    tails: Vec<TailSession>,

    /// 已成型、待发送的 100ms 分片。
    outbox: VecDeque<Vec<i16>>,
    /// 连接建立前缓存的音频分片。
    prebuf: VecDeque<Vec<i16>>,
    prebuf_samples: usize,
    /// 喂入但不足 100ms 的余量。
    buf: Vec<i16>,

    last_text_at: Option<u64>,
    /// 最后一包上行音频**发出**的时刻；直到有新的转写回来才清空。
    /// 轮换空闲判据靠它：刚发完音频、对应转写还没回来时不得切句。
    last_audio_sent_at: Option<u64>,
    live_since: Option<u64>,
    /// 本场最后一次云端失败（只用于「从未 live 时放弃」的终端错误归因，不参与重试决策）。
    last_failure: Option<LinkFailure>,
    cycle: Option<ReconnectCycle>,
    attempts: u32,
    next_attempt_at: u64,
    /// 本场（一次 `start` 内）已发生的 429 次数：`E_LINK_RATE.detail.attempt` 的真值。
    rate_hits: u32,
    /// 豆包「一次快速重试」是否已用掉（每次 `start` / 重连成功后复位）。
    quick_retry_used: bool,
    goaway: bool,
    /// `goAway.timeLeft` 换算出的绝对截止（假时钟毫秒）；None = 服务端没给/解析不了。
    goaway_deadline_ms: Option<u64>,

    /// 本次握手的**假时钟**起点：`Session::handshake` 每次轮询不重置它，超时由运行时判。
    connecting_since: Option<u64>,
    /// 预建会话的握手起点与就绪时刻（假时钟）。
    prebuild_since: Option<u64>,
    prebuild_ready_at: Option<u64>,
    /// 就绪后的预建会话也要读帧/发心跳：服务端可能在等待期把它关掉。
    prebuild_heartbeat_since_ms: Option<u64>,
    prebuild_last_inbound_seq: u64,
    prebuild_next_ping_at_ms: u64,

    /// 最近一次「任意入站帧」的时刻（心跳判活基准）；None = 该传输不支持心跳。
    heartbeat_since_ms: Option<u64>,
    /// 心跳周期（`link.cloud.keepalive_ms`；缺省 [`HEARTBEAT_MS`]）。仅支持心跳的供应商使用。
    heartbeat_ms: u64,
    last_inbound_seq: u64,
    next_ping_at_ms: u64,

    /// **单一出口**限流闸：主会话连接、预建/轮换连接、setup 都从这张闸出发。
    /// 429 只暂停闸并重试本请求，绝不触发重连；断连只走重连阶梯，绝不暂停闸。
    gate: RateGate,
    connect_ticket: Option<Ticket>,
    connect_attempt: usize,
    prebuild_ticket: Option<Ticket>,
    prebuild_attempt: usize,
    /// 预建连连续失败次数；用于 1/2/4/8s 有界退避与耗尽判定，成功/重连/重新开始时清零。
    prebuild_failures: u32,
    /// 词表按 provider 能力投影时被忽略的条数（UI 用「当前服务商仅支持 N 条」）。
    glossary_ignored: usize,

    /// 本段连接**实际发出**的上行采样数（16k mono，票 07）；重连/新建连时清零。
    uplink_samples: u64,
    /// 供应商回报的 token 会话高水位（缺字段保持原值，不编造）。
    usage_in_tokens: u64,
    usage_out_tokens: u64,
}

impl std::fmt::Debug for CloudRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 红线 2：只给结构计数，不打印音频、文本或句柄。
        f.debug_struct("CloudRuntime")
            .field("direction", &self.direction)
            .field("phase", &self.phase)
            .field("outbox_chunks", &self.outbox.len())
            .field("prebuf_chunks", &self.prebuf.len())
            .field("tails", &self.tails.len())
            .finish()
    }
}

impl CloudRuntime {
    pub fn new(
        direction: Direction,
        config: LiveConfig,
        normalizer: Arc<dyn TextNormalizer>,
        connector: Box<dyn Connector>,
        sink: Box<dyn EventSink>,
    ) -> Result<Self, ConfigError> {
        let (profile, glossary_ignored) = ProviderProfile::gemini(&config)?;
        Ok(Self::assemble(
            direction,
            profile,
            normalizer,
            connector,
            sink,
            glossary_ignored,
        ))
    }

    /// 豆包旁听云腿（票 15）。配置非法时返回 `DoubaoConfigError`（映射 `E_LINK_AUTH`，不建连）。
    pub fn new_doubao(
        direction: Direction,
        config: DoubaoConfig,
        normalizer: Arc<dyn TextNormalizer>,
        connector: Box<dyn Connector>,
        sink: Box<dyn EventSink>,
    ) -> Result<Self, DoubaoConfigError> {
        let (profile, glossary_ignored) = ProviderProfile::doubao(&config)?;
        Ok(Self::assemble(
            direction,
            profile,
            normalizer,
            connector,
            sink,
            glossary_ignored,
        ))
    }

    fn assemble(
        direction: Direction,
        profile: ProviderProfile,
        normalizer: Arc<dyn TextNormalizer>,
        connector: Box<dyn Connector>,
        sink: Box<dyn EventSink>,
        glossary_ignored: usize,
    ) -> Self {
        // 豆包 s2t 只有原文路会到 `*End`；Gemini 一律走 Gemini 方言（行为不变）。
        let dialect = match profile.provider() {
            Provider::Doubao => SentenceDialect::Doubao {
                translation_lane: profile.mode() != LinkMode::S2t,
            },
            Provider::Gemini => SentenceDialect::Gemini,
        };
        Self {
            direction,
            profile,
            normalizer: normalizer.clone(),
            dialect,
            connector,
            sink,
            assembler: Assembler::with_dialect(normalizer.clone(), dialect),
            reconnector: Reconnector::new(),
            trimmer: AudioTrimmer::new(),
            snapshot: TurnSnapshot::default(),
            current_person: None,
            current_span: None,
            voice_utt: None,
            phase: LinkPhase::Idle,
            session: None,
            prebuild: None,
            prebuild_retry_at: None,
            tails: Vec::new(),
            outbox: VecDeque::new(),
            prebuf: VecDeque::new(),
            prebuf_samples: 0,
            buf: Vec::new(),
            last_text_at: None,
            last_audio_sent_at: None,
            live_since: None,
            last_failure: None,
            cycle: None,
            attempts: 0,
            next_attempt_at: 0,
            rate_hits: 0,
            quick_retry_used: false,
            goaway: false,
            goaway_deadline_ms: None,
            connecting_since: None,
            prebuild_since: None,
            prebuild_ready_at: None,
            prebuild_heartbeat_since_ms: None,
            prebuild_last_inbound_seq: 0,
            prebuild_next_ping_at_ms: 0,
            heartbeat_since_ms: None,
            heartbeat_ms: HEARTBEAT_MS,
            last_inbound_seq: 0,
            next_ping_at_ms: 0,
            gate: RateGate::new(),
            connect_ticket: None,
            connect_attempt: 0,
            prebuild_ticket: None,
            prebuild_attempt: 0,
            prebuild_failures: 0,
            glossary_ignored,
            uplink_samples: 0,
            usage_in_tokens: 0,
            usage_out_tokens: 0,
        }
    }

    /// 供应商（豆包/Gemini），供装配层做 `link_state` 与诊断。
    pub fn provider(&self) -> Provider {
        self.profile.provider()
    }

    pub fn mode(&self) -> LinkMode {
        self.profile.mode()
    }

    /// 词表投影时被忽略的条数（确定性截断；0 = 全部投递）。
    pub fn glossary_ignored(&self) -> usize {
        self.glossary_ignored
    }

    /// 覆盖心跳周期（`link.cloud.keepalive_ms`，毫秒；`None` = 保持 [`HEARTBEAT_MS`]）。
    /// 只对支持心跳的供应商生效（Gemini）；豆包 `profile.heartbeat=false`，值不参与判定。
    /// 手改配置越界时夹取到契约区间 [`HEARTBEAT_MIN_MS`]–[`HEARTBEAT_MAX_MS`]。
    pub fn with_heartbeat_ms(mut self, ms: Option<u64>) -> Self {
        if let Some(ms) = ms {
            self.heartbeat_ms = ms.clamp(HEARTBEAT_MIN_MS, HEARTBEAT_MAX_MS);
        }
        self
    }

    /// 当前生效的心跳周期（毫秒），诊断与测试用。
    pub fn heartbeat_interval_ms(&self) -> u64 {
        self.heartbeat_ms
    }

    pub fn phase(&self) -> LinkPhase {
        self.phase
    }

    pub fn direction(&self) -> Direction {
        self.direction
    }

    /// 本场最后一次云端失败分类（`spec/errors.md` 的口径；不含凭据或文本）。
    ///
    /// 仅用于诊断与测试断言，不是稳定 API；运行时只按它做终端错误归因。
    #[doc(hidden)]
    pub fn last_failure(&self) -> Option<LinkFailure> {
        self.last_failure
    }

    /// 开始云端腿。已处于连接/在线/重连中时幂等忽略。
    pub async fn start(&mut self, now_ms: u64) {
        if matches!(
            self.phase,
            LinkPhase::Connecting | LinkPhase::Live | LinkPhase::Reconnecting
        ) {
            return;
        }
        self.assembler = Assembler::with_dialect(self.normalizer.clone(), self.dialect);
        self.reconnector = Reconnector::new();
        self.trimmer = AudioTrimmer::new();
        self.snapshot = TurnSnapshot::default();
        self.current_person = None;
        self.current_span = None;
        self.voice_utt = None;
        self.session = None;
        self.prebuild = None;
        self.prebuild_retry_at = None;
        self.tails.clear();
        self.outbox.clear();
        self.prebuf.clear();
        self.prebuf_samples = 0;
        self.buf.clear();
        self.last_text_at = None;
        self.last_audio_sent_at = None;
        self.live_since = None;
        self.last_failure = None;
        self.cycle = None;
        self.attempts = 0;
        self.next_attempt_at = 0;
        self.rate_hits = 0;
        self.quick_retry_used = false;
        self.goaway = false;
        self.goaway_deadline_ms = None;
        self.connecting_since = None;
        self.prebuild_since = None;
        self.prebuild_ready_at = None;
        self.prebuild_heartbeat_since_ms = None;
        self.prebuild_last_inbound_seq = 0;
        self.prebuild_next_ping_at_ms = 0;
        self.heartbeat_since_ms = None;
        self.last_inbound_seq = 0;
        self.next_ping_at_ms = 0;
        self.gate = RateGate::new();
        self.connect_ticket = None;
        self.connect_attempt = 0;
        self.prebuild_ticket = None;
        self.prebuild_attempt = 0;
        self.prebuild_failures = 0;
        // 票 07：每次 `start` 开启新的用量段（上一段已在 stop/degrade 时刷新过）。
        self.reset_usage();

        self.set_phase(LinkPhase::Connecting, None);
        self.begin_connect(now_ms).await;
    }

    /// 当前段的真实用量快照（票 07）。
    pub fn usage(&self) -> UsageSnapshot {
        UsageSnapshot {
            audio_ms: self.uplink_samples.saturating_mul(1000) / u64::from(AUDIO_IN_RATE),
            in_tokens: self.usage_in_tokens,
            out_tokens: self.usage_out_tokens,
        }
    }

    /// 新连接段开始：计数从零起（上一段的最终值已在断连路径刷给写入端）。
    fn reset_usage(&mut self) {
        self.uplink_samples = 0;
        self.usage_in_tokens = 0;
        self.usage_out_tokens = 0;
    }

    /// 把当前快照交给写入端（句末 / 断连；幂等覆盖同一条用量行）。
    fn report_usage(&mut self) {
        self.sink.usage(self.usage());
    }

    /// 供应商回报的 token 取会话高水位；缺字段不动（见 [`UsageSnapshot`] 的口径说明）。
    fn observe_usage(&mut self, event: &ServerEvent) {
        if let ServerEvent::Usage {
            in_tokens,
            out_tokens,
            ..
        } = event
        {
            if let Some(v) = in_tokens {
                self.usage_in_tokens = self.usage_in_tokens.max(*v);
            }
            if let Some(v) = out_tokens {
                self.usage_out_tokens = self.usage_out_tokens.max(*v);
            }
        }
    }

    /// 停止云端腿：结束推流、取消在途句、关掉重连与会话。
    pub async fn stop(&mut self, _now_ms: u64) {
        if self.phase == LinkPhase::Stopped {
            return;
        }
        if let Some(mut session) = self.session.take() {
            let _ = session.send_audio_end().await;
        }
        self.abort_in_flight();
        self.prebuild = None;
        self.prebuild_retry_at = None;
        self.tails.clear();
        self.outbox.clear();
        self.prebuf.clear();
        self.prebuf_samples = 0;
        self.buf.clear();
        self.heartbeat_since_ms = None;
        self.connecting_since = None;
        self.prebuild_since = None;
        self.prebuild_ready_at = None;
        self.prebuild_heartbeat_since_ms = None;
        self.prebuild_last_inbound_seq = 0;
        self.prebuild_next_ping_at_ms = 0;
        self.last_audio_sent_at = None;
        self.goaway_deadline_ms = None;
        self.gate = RateGate::new();
        self.connect_ticket = None;
        self.connect_attempt = 0;
        self.prebuild_ticket = None;
        self.prebuild_attempt = 0;
        self.prebuild_failures = 0;
        self.reconnector.finish();
        self.set_phase(LinkPhase::Stopped, None);
    }

    /// 喂 16kHz mono `pcm_s16le`。只入队，不直接写 socket；由 `tick` 统一发送。
    pub fn feed_audio(&mut self, pcm_16k: &[i16]) {
        if !matches!(self.phase, LinkPhase::Connecting | LinkPhase::Live) {
            return;
        }
        self.buf.extend_from_slice(pcm_16k);
        let chunk_samples = self.profile.chunk_samples;
        while self.buf.len() >= chunk_samples {
            let chunk: Vec<i16> = self.buf.drain(..chunk_samples).collect();
            if self.phase == LinkPhase::Live {
                self.outbox.push_back(chunk);
            } else {
                let cap = samples_for_ms(AUDIO_IN_RATE, PRE_LIVE_BUFFER_MS);
                if self.prebuf_samples + chunk.len() <= cap {
                    self.prebuf_samples += chunk.len();
                    self.prebuf.push_back(chunk);
                }
            }
        }
    }

    /// 驱动节拍。调用方按固定间隔（建议 20–100ms）以单调毫秒调用。
    pub async fn tick(&mut self, now_ms: u64) {
        match self.phase {
            LinkPhase::Connecting => self.tick_connecting(now_ms).await,
            LinkPhase::Live => self.tick_live(now_ms).await,
            LinkPhase::Reconnecting => self.tick_reconnecting(now_ms).await,
            _ => {}
        }
    }

    // ---------- 连接 / 重连 ----------

    async fn begin_connect(&mut self, now_ms: u64) {
        let ticket = match self.connect_ticket {
            Some(ticket) => ticket,
            None => {
                let ticket = self.gate.submit(Priority::Live);
                self.connect_ticket = Some(ticket);
                self.connect_attempt = 0;
                ticket
            }
        };
        if !self.gate.admit_ticket(now_ms, ticket) {
            return; // 闸暂停中：主会话也只能等，不得绕过
        }
        match self.connector.connect(now_ms).await {
            Ok(transport) => {
                self.gate.complete(ticket);
                self.connect_ticket = None;
                self.connect_attempt = 0;
                self.session = Some(Session::with_wire(transport, (self.profile.make_wire)()));
                self.connecting_since = Some(now_ms);
            }
            Err(LinkFailure::Rate) => self.on_connect_rate_limited(now_ms, ticket),
            Err(failure) => {
                // 连接级失败（断网/关闭）：走重连阶梯；**不**暂停闸。
                self.gate.complete(ticket);
                self.connect_ticket = None;
                self.connect_attempt = 0;
                self.handle_failure(now_ms, failure);
            }
        }
    }

    /// 429：整闸暂停、同一张券按 Live 等待表重试；**不**进入重连阶梯。
    fn on_connect_rate_limited(&mut self, now_ms: u64, ticket: Ticket) {
        // `E_LINK_RATE.detail.attempt` = 本场第几次限流（含仍在退避重试中的次数）。
        self.rate_hits = self.rate_hits.saturating_add(1);
        // 契约（spec/errors.md E_LINK_RATE）：本场继续，超 3 次回本地——第 4 次 429 即降级。
        // `RateGate` 的 1/2/4/8s 表保持 Cicada 逐值复刻；本阈值在运行时上层截断。
        if self.rate_hits > RATE_LIMIT_GIVE_UP_AFTER {
            self.connect_ticket = None;
            self.connect_attempt = 0;
            self.abort_in_flight();
            self.degrade(LinkError::Rate, None, Some(self.rate_hits));
            return;
        }
        self.connect_attempt = self.connect_attempt.saturating_add(1);
        match self.gate.on_429(now_ms, ticket, self.connect_attempt, None) {
            RateOutcome::RetryIn(_) => {
                // 券已放回队列；闸暂停期间 `tick_connecting` 会继续等它。
            }
            RateOutcome::GiveUp => {
                self.connect_ticket = None;
                self.connect_attempt = 0;
                self.abort_in_flight();
                self.degrade(LinkError::Rate, None, Some(self.rate_hits));
            }
        }
    }

    /// `Session::handshake` 可被每个 tick 轮询一次；握手超时必须按**首次开始**的假时钟算，
    /// 不能指望内层 `Instant` 截止（每次轮询重建会无限顺延）。
    fn handshake_expired(&self, now_ms: u64) -> bool {
        self.connecting_since
            .is_some_and(|since| now_ms.saturating_sub(since) >= protocol::HANDSHAKE_TIMEOUT_MS)
    }

    async fn tick_connecting(&mut self, now_ms: u64) {
        if self.session.is_none() {
            // 429 后券在闸里等：暂停结束由这里重试同一张券。
            self.begin_connect(now_ms).await;
            return;
        }
        let outcome = match self.session.as_mut() {
            Some(session) => session.handshake().now_or_never(),
            None => return,
        };
        match outcome {
            Some(Ok(())) => self.became_live(now_ms, false),
            Some(Err(failure)) => self.handle_failure(now_ms, failure),
            None if self.handshake_expired(now_ms) => {
                self.handle_failure(now_ms, LinkFailure::Drop(DropReason::Timeout));
            }
            None => {}
        }
    }

    async fn tick_reconnecting(&mut self, now_ms: u64) {
        if let Some(cycle) = self.cycle {
            if cycle.expired(now_ms) {
                self.give_up_degrade();
                return;
            }
        } else if self.profile.reconnect {
            // Gemini 的 `reconnecting` 必须带阶梯；无阶梯只可能是状态异常，不能空转。
            self.give_up_degrade();
            return;
        }
        // 豆包（`reconnect=false`）的 `reconnecting` = 无阶梯的一次快速重试：`cycle=None` 合法，
        // 目标时刻由 `handle_failure` 设为「立即」，重试失败在 `handle_failure` 里直接降级。
        if self.session.is_some() {
            let outcome = match self.session.as_mut() {
                Some(session) => session.handshake().now_or_never(),
                None => return,
            };
            match outcome {
                Some(Ok(())) => self.became_live(now_ms, true),
                Some(Err(failure)) => self.handle_failure(now_ms, failure),
                None if self.handshake_expired(now_ms) => {
                    self.handle_failure(now_ms, LinkFailure::Drop(DropReason::Timeout));
                }
                None => {}
            }
            return;
        }
        if now_ms >= self.next_attempt_at {
            self.begin_connect(now_ms).await;
        }
    }

    /// 一次失败：鉴权/配置直接降级；可重试的首次断线开启新一轮，轮内失败按阶梯排下一次。
    fn handle_failure(&mut self, now_ms: u64, failure: LinkFailure) {
        self.last_failure = Some(failure);
        // 豆包无重连阶梯（票 15 / 05-link-phases）：可重试失败只给**一次立即快速重试**，
        // 再失败直接降级；鉴权/配置错误不重试。
        // 破坏性自检：去掉下面快速重试分支（直接 degrade）→ `doubao_runtime` 的
        // `drop_retries_once_then_degrades` 必红。
        if !self.profile.reconnect {
            self.session = None;
            self.prebuild = None;
            self.prebuild_retry_at = None;
            self.connecting_since = None;
            self.last_audio_sent_at = None;
            self.goaway = false;
            self.goaway_deadline_ms = None;
            self.release_tickets();
            self.tails.clear();
            self.outbox.clear();
            self.heartbeat_since_ms = None;
            if !failure.retryable() || self.quick_retry_used {
                self.abort_in_flight();
                let (code, reason) = terminal_failure(self.live_since.is_none(), failure);
                self.degrade(code, reason, degraded_attempt(failure, self.rate_hits));
                return;
            }
            self.quick_retry_used = true;
            self.abort_in_flight();
            // 立即重试：不进退避阶梯；`tick_reconnecting` 在同一拍即可再次建连。
            self.next_attempt_at = now_ms;
            self.set_phase(LinkPhase::Reconnecting, None);
            return;
        }
        // goAway 之后旧会话按 timeLeft 关闭是**预期轮换**，不是断线：预建已就绪就由它接管，
        // 绝不走重连阶梯，也不取消在途草稿。
        if failure.retryable()
            && self.phase == LinkPhase::Live
            && self.goaway
            && self.prebuild.as_ref().is_some_and(|s| s.ready())
        {
            self.session = None;
            self.prebuild_retry_at = None;
            self.promote_prebuild(now_ms);
            return;
        }
        self.session = None;
        self.prebuild = None;
        self.prebuild_retry_at = None;
        self.prebuild_since = None;
        self.prebuild_ready_at = None;
        self.prebuild_heartbeat_since_ms = None;
        self.prebuild_last_inbound_seq = 0;
        self.prebuild_next_ping_at_ms = 0;
        self.connecting_since = None;
        self.last_audio_sent_at = None;
        self.goaway = false;
        self.goaway_deadline_ms = None;
        self.release_tickets();
        self.tails.clear();
        self.outbox.clear();
        self.heartbeat_since_ms = None;

        if !failure.retryable() {
            self.abort_in_flight();
            self.degrade(
                core_error(failure.kind()),
                degraded_reason(failure),
                degraded_attempt(failure, self.rate_hits),
            );
            return;
        }

        if self.phase == LinkPhase::Reconnecting && self.cycle.is_some() {
            self.attempts = self.attempts.saturating_add(1);
            if let Some(cycle) = self.cycle {
                self.next_attempt_at =
                    now_ms.saturating_add(cycle.delay_before(self.attempts.saturating_add(1)));
            }
            return;
        }

        self.abort_in_flight();
        match self.reconnector.dropped(now_ms) {
            DropOutcome::Cycle(cycle) => {
                self.cycle = Some(cycle);
                self.attempts = 0;
                self.next_attempt_at = now_ms.saturating_add(cycle.delay_before(1));
                self.set_phase(LinkPhase::Reconnecting, None);
            }
            DropOutcome::GiveUp(reason) => match reason {
                GiveUpReason::RateLimited => self.degrade(
                    give_up_error(reason),
                    give_up_reason(reason),
                    give_up_attempt(reason, self.rate_hits),
                ),
                GiveUpReason::SessionCap | GiveUpReason::BudgetExhausted => self.give_up_degrade(),
            },
            DropOutcome::Ignored => {}
        }
    }

    /// 重连预算耗尽 / 上限放弃时的终端降级。
    ///
    /// 失败注入矩阵 2026-11-28（spec/state-machine/05-link-phases.md 云端相位表）：
    /// 本场**从未 live** 时，建连失败一律按 `E_LINK_OFFLINE` 上报（reason 取最后一次失败：
    /// offline / dns / tls / proxy / timeout），不报 `E_LINK_DROP.exhausted`——连接从未建立，
    /// 用户该看到「连不上云端同传服务」而不是「连接断了」。曾 live 过则维持
    /// `E_LINK_DROP.exhausted`（spec/errors.md：重连阶梯耗尽）。
    fn give_up_degrade(&mut self) {
        if self.live_since.is_none() {
            if let Some(failure) = self.last_failure {
                let (code, reason) = terminal_failure(true, failure);
                if code == LinkError::Offline {
                    self.degrade(code, reason, None);
                    return;
                }
            }
        }
        self.degrade(LinkError::Drop, Some(DegradedReason::Exhausted), None);
    }

    /// 放弃所有还在闸里排队的券；不清暂停（暂停是服务端事实，与请求方无关）。
    fn release_tickets(&mut self) {
        if let Some(ticket) = self.connect_ticket.take() {
            self.gate.cancel(ticket);
        }
        if let Some(ticket) = self.prebuild_ticket.take() {
            self.gate.cancel(ticket);
        }
        self.connect_attempt = 0;
        self.prebuild_attempt = 0;
    }

    fn became_live(&mut self, now_ms: u64, reconnected: bool) {
        // fix-04：本次恢复前阶梯内失败的次数（阶梯成功后才清零，先留快照给 `link_recovered`）。
        let attempts = self.attempts;
        // 新一轮稳定连接开始：豆包的「一次快速重试」重新可用（同一场里再次断线仍只给一次）。
        self.quick_retry_used = false;
        // 重新 live 后允许下一轮预建重新使用完整的退避预算。
        self.prebuild_failures = 0;
        self.prebuild_retry_at = None;
        // 票 07：每段连接独立计用量；重连前的最终值已在 `reconnecting` 时刷给写入端。
        self.reset_usage();
        if reconnected {
            if let Some(cycle) = self.cycle.take() {
                self.reconnector.reconnected(now_ms, cycle);
            }
            self.attempts = 0;
            // 契约：voice_frame.seq 重连后从 0 重新计数（origin 相反，不清零）。
            self.trimmer.reset_seq();
            self.outbox.clear();
        } else {
            while let Some(chunk) = self.prebuf.pop_front() {
                self.outbox.push_back(chunk);
            }
            self.prebuf_samples = 0;
        }
        self.live_since = Some(now_ms);
        self.goaway = false;
        self.goaway_deadline_ms = None;
        self.connecting_since = None;
        self.last_audio_sent_at = None;
        self.reset_heartbeat(now_ms);
        self.set_phase(LinkPhase::Live, None);
        // fix-04：断线后的自动重建成功——在 `link_state{cloud,live}` 之后补一条恢复事实，
        // 供字幕窗给「已重启，本场继续」轻提示。首次建连（reconnected=false）与会话轮换不发。
        // 与降级互斥：走到这里说明阶梯没有耗尽，本次断线不会再有 `degraded`。
        if reconnected {
            self.publish(InterpreterEvent::LinkRecovered(LinkRecoveredEvent {
                direction: self.direction,
                attempts,
            }));
        }
    }

    /// 心跳基准：以「任意入站帧」为判据，而不是以音频/转写为判据。
    fn reset_heartbeat(&mut self, now_ms: u64) {
        let (supported, seq) = match self.session.as_ref() {
            Some(session) => (
                self.profile.heartbeat && session.supports_heartbeat(),
                session.inbound_seq(),
            ),
            None => (false, 0),
        };
        if supported {
            self.heartbeat_since_ms = Some(now_ms);
            self.last_inbound_seq = seq;
            self.next_ping_at_ms = now_ms.saturating_add(self.heartbeat_ms);
        } else {
            self.heartbeat_since_ms = None;
            self.last_inbound_seq = 0;
            self.next_ping_at_ms = 0;
        }
    }

    /// 返回 false 表示已判定 dead 并转入重连/降级，调用方必须停止本 tick 的后续动作。
    async fn tick_heartbeat(&mut self, now_ms: u64) -> bool {
        let Some(_) = self.heartbeat_since_ms else {
            return true;
        };
        let seq = match self.session.as_ref() {
            Some(session) => session.inbound_seq(),
            None => return true,
        };
        if seq != self.last_inbound_seq {
            // 任意入站帧（文本 / Ping / Pong）都算活着；静音会议不会因此误判断线。
            self.last_inbound_seq = seq;
            self.heartbeat_since_ms = Some(now_ms);
        }
        let last = self.heartbeat_since_ms.unwrap_or(now_ms);
        let dead_after = self
            .heartbeat_ms
            .saturating_mul(u64::from(HEARTBEAT_MISS_LIMIT));
        if now_ms.saturating_sub(last) >= dead_after {
            // 半开连接：对端静默消失 / NAT 超时。按既有阶梯重连，不是直接降级。
            self.handle_failure(now_ms, LinkFailure::Drop(DropReason::Timeout));
            return false;
        }
        if now_ms >= self.next_ping_at_ms {
            let sent = match self.session.as_mut() {
                Some(session) => session.send_ping().await.is_ok(),
                None => false,
            };
            if !sent {
                self.handle_failure(now_ms, LinkFailure::Drop(DropReason::Closed));
                return false;
            }
            self.next_ping_at_ms = now_ms.saturating_add(self.heartbeat_ms);
        }
        true
    }

    fn degrade(&mut self, code: LinkError, reason: Option<DegradedReason>, attempt: Option<u32>) {
        if self.phase == LinkPhase::Degraded {
            return;
        }
        // 句边界（spec/state-machine/05-link-phases.md）：降级换方案前，在途句要么完成定稿、
        // 要么明确取消——不允许半句被静默丢弃后直接上 `degraded`。`abandon` 有在途内容时发
        // `subtitle_draft{stage:"cancel"}`；无在途内容时是 no-op（部分调用点已提前 abort，重复安全）。
        self.abort_in_flight();
        self.session = None;
        self.prebuild = None;
        self.tails.clear();
        self.outbox.clear();
        self.heartbeat_since_ms = None;
        self.release_tickets();
        self.reconnector.finish();
        self.publish(InterpreterEvent::Degraded(DegradedEvent {
            direction: self.direction,
            code,
            from: Scheme::Cloud,
            // 内核不知道 `fallback_local`（装配层按配置改写）：这里如实记「云腿自己停」，由
            // 装配层在发射前换成 `local`（回本地）或保留 `cloud`（挂起/音频不换源）。
            to: Scheme::Cloud,
            reason,
            attempt,
        }));
        self.set_phase(LinkPhase::Degraded, Some(code));
    }

    // ---------- 在线 ----------

    async fn tick_live(&mut self, now_ms: u64) {
        // 1) 收：一次 tick 限量处理，保证控制面有响应。
        for _ in 0..MAX_EVENTS_PER_TICK {
            let outcome = match self.session.as_mut() {
                Some(session) => session.next().now_or_never(),
                None => break,
            };
            match outcome {
                Some(Ok(Some(events))) => {
                    if !self.on_server_events(events, now_ms) {
                        return;
                    }
                }
                Some(Ok(None)) => {
                    self.handle_failure(now_ms, LinkFailure::Drop(DropReason::Closed));
                    return;
                }
                Some(Err(failure)) => {
                    self.handle_failure(now_ms, failure);
                    return;
                }
                None => break,
            }
        }

        // 2) 心跳：先判活（任意入站帧），再发 Ping；dead 走既有重连阶梯。
        if !self.tick_heartbeat(now_ms).await {
            return;
        }

        // 3) 发：100ms 分片；发送失败按断线处理并保留该分片。
        let mut sent_any = false;
        while let Some(chunk) = self.outbox.pop_front() {
            let sent = match self.session.as_mut() {
                Some(session) => session.send_audio(&chunk).await.is_ok(),
                None => false,
            };
            if !sent {
                self.outbox.push_front(chunk);
                self.handle_failure(now_ms, LinkFailure::Drop(DropReason::Closed));
                return;
            }
            // 票 07：只计**真正送出**的上行采样（预建/缓存尚未发出的不计）。
            self.uplink_samples = self.uplink_samples.saturating_add(chunk.len() as u64);
            sent_any = true;
        }
        if sent_any {
            // 刚发出的音频对应转写还没回来前，轮换不得判空闲（R2 残留：先发后判的 1 tick 窗口）。
            self.last_audio_sent_at = Some(now_ms);
        }

        // 4) 无标点静音判句：距最后一条**服务端转写** ≥1.5s 定稿（不是本地音频静音，
        //    卡 20：云端句边界只认服务端）；同时推进误打断恢复窗口，超时作废。
        //    票 25：这是 Gemini 方言的兜底；豆包方言在装配器内直接不生效（只认 `*End`）。
        let gap = self
            .last_text_at
            .map_or(0, |last| now_ms.saturating_sub(last));
        let updates = self.assembler.tick(now_ms, gap);
        if !updates.is_empty() {
            self.last_text_at = None;
            self.apply_updates(updates);
        }

        // 5) 会话轮换：8 分钟（或服务端 goAway）预建下一会话。
        //    切换点：空闲即切；goAway 有 timeLeft 时在「截止前留收尾余量」强制切；
        //    定时轮换以段硬上限（10 分钟）为最后兜底。旧会话先关时由预建接管（见 handle_failure）。
        if self.rotation_due(now_ms) {
            self.begin_prebuild(now_ms).await;
        }
        if self.prebuild.is_some() {
            self.poll_prebuild(now_ms).await;
        }
        if self.prebuild_ready_at.is_some() && self.rotation_should_switch(now_ms) {
            if let Some(next) = self.prebuild.take() {
                self.switch_session(next, now_ms).await;
            }
        }
        self.poll_tails(now_ms);
    }

    /// 返回 false = 本批事件里已转入降级/失败路径，调用方必须停止本 tick 的后续动作。
    fn on_server_events(&mut self, events: Vec<ServerEvent>, now_ms: u64) -> bool {
        for event in events {
            match event {
                ServerEvent::InputTranscription(_) | ServerEvent::OutputTranscription(_) => {
                    // 新会话已经开口：旧会话尾巴若还没收完，停止接续，避免同一 origin 混源。
                    for tail in &mut self.tails {
                        tail.forward_origin = None;
                    }
                    self.last_text_at = Some(now_ms);
                    self.last_audio_sent_at = None;
                    // Gemini 的译文文本会先按句末标点定稿并推进 origin，译音帧随后才到；
                    // 在处理文本**之前**记下所在句，Audio 按它打标签（豆包不适用，保持原行为）。
                    if self.dialect == SentenceDialect::Gemini
                        && matches!(&event, ServerEvent::OutputTranscription(_))
                    {
                        self.voice_utt = Some(self.assembler.origin());
                    }
                    let updates = self.assembler.on_event(&event, now_ms);
                    self.apply_updates(updates);
                }
                ServerEvent::Audio {
                    samples,
                    sample_rate,
                } => {
                    // 豆包恒 None（未设置），回退到到达时刻的 origin，行为与既有实现一致。
                    let utt_id = Some(
                        self.voice_utt
                            .map(u64::from)
                            .unwrap_or(u64::from(self.assembler.origin())),
                    );
                    let frames = self
                        .trimmer
                        .push(self.direction, utt_id, &samples, sample_rate);
                    self.publish_frames(frames);
                }
                ServerEvent::TurnComplete | ServerEvent::GenerationComplete => {
                    let updates = self.assembler.on_event(&event, now_ms);
                    if updates.is_empty() {
                        // 空回合也收尾译音（避免最后一帧悬空）。
                        let frames = self.trimmer.boundary(self.direction);
                        self.publish_frames(frames);
                    } else {
                        self.last_text_at = None;
                        self.apply_updates(updates);
                    }
                    self.voice_utt = None;
                }
                ServerEvent::Interrupted => {
                    let updates = self.assembler.on_event(&event, now_ms);
                    self.last_text_at = None;
                    self.apply_updates(updates);
                    self.voice_utt = None;
                }
                ServerEvent::GoAway { time_left } => {
                    // 服务端要关段：立即预建下一会话，并用 timeLeft 决定最晚何时必须切。
                    self.goaway = true;
                    self.goaway_deadline_ms = time_left
                        .as_deref()
                        .and_then(protocol::parse_time_left_ms)
                        .map(|ms| now_ms.saturating_add(ms));
                }
                // ---- 豆包 AST 2.0 ----
                ServerEvent::SourceStart {
                    start_ms,
                    ref speaker_id,
                    ..
                } => {
                    // 先让装配器收尾上一句（用上一句的 person/span），再切到新句。
                    let updates = self.assembler.on_event(&event, now_ms);
                    self.apply_updates(updates);
                    // 协议未提供 diarization 开关时，没有 speaker_id 就只能按 13 降级为「不分说话人」。
                    self.current_person = speaker_id.clone();
                    self.current_span = Some((start_ms, start_ms));
                    self.note_text_arrived(now_ms);
                }
                ServerEvent::TranslationStart {
                    start_ms,
                    speaker_id,
                    ..
                } => {
                    if speaker_id.is_some() {
                        self.current_person = speaker_id.clone();
                    }
                    self.current_span = Some((start_ms, start_ms));
                    self.note_text_arrived(now_ms);
                }
                ServerEvent::SourceEnd {
                    start_ms, end_ms, ..
                }
                | ServerEvent::TranslationEnd {
                    start_ms, end_ms, ..
                } => {
                    self.current_span = Some((start_ms, end_ms));
                    self.note_text_arrived(now_ms);
                    let updates = self.assembler.on_event(&event, now_ms);
                    self.apply_updates(updates);
                }
                ServerEvent::SessionFailed { status_code } => {
                    self.handle_failure(now_ms, doubao::classify_session_failure(status_code));
                    return false;
                }
                // 服务端明确本句不出音：丢掉在途译音，避免悬空帧。
                ServerEvent::AudioMuted => self.trimmer.clear(),
                // 票 07：供应商回报的 token 计入本段快照（音频时长按实际上行采样计）。
                ServerEvent::Usage { .. } => self.observe_usage(&event),
                // 卡 03 已开启 session_resumption（setup 内），此处不发时钟也不记句柄（红线 2）。
                ServerEvent::SessionResumption { .. } | ServerEvent::SetupComplete => {}
                ServerEvent::SessionFinished => {
                    let updates = self.assembler.on_event(&event, now_ms);
                    self.last_text_at = None;
                    self.apply_updates(updates);
                    self.voice_utt = None;
                }
            }
        }
        true
    }

    fn note_text_arrived(&mut self, now_ms: u64) {
        for tail in &mut self.tails {
            tail.forward_origin = None;
        }
        self.last_text_at = Some(now_ms);
        self.last_audio_sent_at = None;
    }

    fn rotation_due(&self, now_ms: u64) -> bool {
        if !self.profile.rotate {
            return false;
        }
        let Some(since) = self.live_since else {
            return false;
        };
        if self.prebuild.is_some() {
            return false;
        }
        self.goaway || now_ms >= since.saturating_add(SEGMENT_PREBUILD_MS)
    }

    async fn begin_prebuild(&mut self, now_ms: u64) {
        if self.prebuild.is_some() {
            return;
        }
        if let Some(retry_at) = self.prebuild_retry_at {
            if now_ms < retry_at {
                return;
            }
        }
        let ticket = match self.prebuild_ticket {
            Some(ticket) => ticket,
            None => {
                let ticket = self.gate.submit(Priority::Live);
                self.prebuild_ticket = Some(ticket);
                self.prebuild_attempt = 0;
                ticket
            }
        };
        if !self.gate.admit_ticket(now_ms, ticket) {
            return; // 与主会话共用同一张闸：暂停期间预建也等
        }
        match self.connector.connect(now_ms).await {
            Ok(transport) => {
                self.gate.complete(ticket);
                self.prebuild_ticket = None;
                self.prebuild_attempt = 0;
                self.prebuild_failures = 0;
                self.prebuild = Some(Session::with_wire(transport, (self.profile.make_wire)()));
                self.prebuild_retry_at = None;
                self.prebuild_since = Some(now_ms);
                self.prebuild_ready_at = None;
            }
            Err(LinkFailure::Rate) => {
                self.prebuild_attempt = self.prebuild_attempt.saturating_add(1);
                match self
                    .gate
                    .on_429(now_ms, ticket, self.prebuild_attempt, None)
                {
                    RateOutcome::RetryIn(_) => {}
                    RateOutcome::GiveUp => {
                        self.prebuild_ticket = None;
                        self.prebuild_attempt = 0;
                        self.prebuild_retry_at = Some(now_ms.saturating_add(PREBUILD_RETRY_MS));
                    }
                }
            }
            Err(failure) => {
                // 预建失败与正式连接同口径：不可重试的鉴权/配置错误立即降级（按 `E_LINK_*` 提示）；
                // 网络类按 1/2/4/8s 有界退避并记录 `last_failure`，不影响当前会话。
                self.gate.complete(ticket);
                self.prebuild_ticket = None;
                self.prebuild_attempt = 0;
                self.on_prebuild_failure(now_ms, failure);
            }
        }
    }

    async fn poll_prebuild(&mut self, now_ms: u64) {
        let Some(mut prebuild) = self.prebuild.take() else {
            return;
        };
        if !prebuild.ready() {
            let outcome = prebuild.handshake().now_or_never();
            match outcome {
                Some(Ok(())) => {
                    if prebuild.supports_heartbeat() {
                        self.prebuild_heartbeat_since_ms = Some(now_ms);
                        self.prebuild_last_inbound_seq = prebuild.inbound_seq();
                        self.prebuild_next_ping_at_ms = now_ms.saturating_add(self.heartbeat_ms);
                    }
                    self.prebuild = Some(prebuild);
                    if self.prebuild_ready_at.is_none() {
                        self.prebuild_ready_at = Some(now_ms);
                    }
                }
                Some(Err(_)) => {
                    self.drop_prebuild(now_ms);
                }
                None => {
                    let expired = self.prebuild_since.is_some_and(|since| {
                        now_ms.saturating_sub(since) >= protocol::HANDSHAKE_TIMEOUT_MS
                    });
                    if expired {
                        // 预建握手也不能无限等：丢掉重试，绝不阻塞轮换主路径。
                        self.drop_prebuild(now_ms);
                    } else {
                        self.prebuild = Some(prebuild);
                    }
                }
            }
            return;
        }

        // 就绪 ≠ 可以放着不管：服务端可能在等待期关掉它。读帧 + 心跳判活，
        // 收到 goAway（它自己也要到期了）或关闭就丢弃重试，等真正切换时不会拿到死会话。
        let mut invalid = false;
        for _ in 0..MAX_EVENTS_PER_TICK {
            match prebuild.next().now_or_never() {
                Some(Ok(Some(events))) => {
                    if events
                        .iter()
                        .any(|e| matches!(e, ServerEvent::GoAway { .. }))
                    {
                        invalid = true;
                        break;
                    }
                }
                Some(Ok(None)) | Some(Err(_)) => {
                    invalid = true;
                    break;
                }
                None => break,
            }
        }
        if invalid {
            self.drop_prebuild(now_ms);
            return;
        }

        if prebuild.supports_heartbeat() {
            let seq = prebuild.inbound_seq();
            if seq != self.prebuild_last_inbound_seq {
                self.prebuild_last_inbound_seq = seq;
                self.prebuild_heartbeat_since_ms = Some(now_ms);
            }
            if let Some(since) = self.prebuild_heartbeat_since_ms {
                let dead_after = self
                    .heartbeat_ms
                    .saturating_mul(u64::from(HEARTBEAT_MISS_LIMIT));
                if now_ms.saturating_sub(since) >= dead_after {
                    self.drop_prebuild(now_ms);
                    return;
                }
                if now_ms >= self.prebuild_next_ping_at_ms {
                    if prebuild.send_ping().await.is_err() {
                        self.drop_prebuild(now_ms);
                        return;
                    }
                    self.prebuild_next_ping_at_ms = now_ms.saturating_add(self.heartbeat_ms);
                }
            }
        }
        self.prebuild = Some(prebuild);
    }

    /// 预建连失败（非 429）：不可重试错误立即降级；可重试错误按有界退避重试。
    fn on_prebuild_failure(&mut self, now_ms: u64, failure: LinkFailure) {
        self.last_failure = Some(failure);
        if !failure.retryable() {
            self.prebuild_retry_at = None;
            self.abort_in_flight();
            self.degrade(
                core_error(failure.kind()),
                degraded_reason(failure),
                degraded_attempt(failure, self.rate_hits),
            );
            return;
        }
        self.prebuild_failures = self.prebuild_failures.saturating_add(1);
        self.prebuild_retry_at = if self.prebuild_failures >= PREBUILD_MAX_FAILURES {
            // 有界预算耗尽：本场不再预建；当前 `live` 会话继续，终态仍由断线/重连阶梯决定。
            Some(u64::MAX)
        } else {
            Some(now_ms.saturating_add(prebuild_backoff_ms(self.prebuild_failures)))
        };
    }

    fn drop_prebuild(&mut self, now_ms: u64) {
        self.prebuild = None;
        self.prebuild_since = None;
        self.prebuild_ready_at = None;
        self.prebuild_heartbeat_since_ms = None;
        self.prebuild_last_inbound_seq = 0;
        self.prebuild_next_ping_at_ms = 0;
        self.prebuild_failures = 0;
        self.prebuild_retry_at = Some(now_ms.saturating_add(PREBUILD_RETRY_MS));
    }

    /// 轮换安全点：没有未定稿文字、上行音频已送出**且转写已追上**、译音没有在途帧。
    /// 只有这时切换才不会把一句切两半（句中切换会丢旧段尾字并提前 `is_last`）。
    fn rotation_idle(&self) -> bool {
        self.last_text_at.is_none()
            && self.last_audio_sent_at.is_none()
            && self.snapshot.source.is_empty()
            && self.snapshot.translation.is_empty()
            && self.outbox.is_empty()
            && self.prebuf.is_empty()
            && self.trimmer.is_idle()
    }

    /// 是否该切到预建会话（预建已就绪、调用方已确认）。
    /// - 空闲 → 立刻切（不牺牲任何句尾）；
    /// - goAway 带了 timeLeft → 最晚在 `截止 - 收尾余量` 强制切，绝不等服务端把旧会话关掉；
    /// - 定时轮换 → 以段硬上限（10 分钟）兜底，避免预建会话白建。
    fn rotation_should_switch(&self, now_ms: u64) -> bool {
        if self.rotation_idle() {
            return true;
        }
        let deadline = if self.goaway {
            self.goaway_deadline_ms
                .map(|at| at.saturating_sub(GOAWAY_SWITCH_MARGIN_MS))
        } else {
            self.live_since
                .map(|since| since.saturating_add(protocol::SEGMENT_LIMIT_MS))
        };
        deadline.is_some_and(|at| now_ms >= at)
    }

    async fn switch_session(&mut self, next: Session<Box<dyn Transport>>, now_ms: u64) {
        if let Some(mut old) = self.session.take() {
            let _ = old.send_audio_end().await;
            // 强制切换时旧段可能还有在途转写：短窗内继续消费并按 origin 去重接续，
            // 让同一句在切换后收尾，而不是断行（票面「字幕不断行」）。
            let forward_origin = if self.has_in_flight_turn() {
                Some(self.assembler.origin())
            } else {
                None
            };
            self.tails.push(TailSession {
                session: old,
                deadline_ms: now_ms.saturating_add(TAIL_RECEIVE_MS),
                forward_origin,
            });
        }
        self.session = Some(next);
        self.live_since = Some(now_ms);
        self.goaway = false;
        self.goaway_deadline_ms = None;
        self.connecting_since = None;
        self.prebuild_since = None;
        self.prebuild_ready_at = None;
        self.prebuild_heartbeat_since_ms = None;
        self.prebuild_last_inbound_seq = 0;
        self.prebuild_next_ping_at_ms = 0;
        self.last_audio_sent_at = None;
        // 会话轮换：旧会话的在途回合作废，译音归属不再跨会话沿用。
        self.voice_utt = None;
        self.reset_heartbeat(now_ms);
        // 空闲点切换时这里通常是空操作；强制切换（goAway/段上限）时收尾在途译音。
        let frames = self.trimmer.boundary(self.direction);
        self.publish_frames(frames);
    }

    /// 旧会话在 goAway/关段时先于我们关闭：预建会话直接接管，不清草稿、不走重连。
    fn promote_prebuild(&mut self, now_ms: u64) {
        let Some(next) = self.prebuild.take() else {
            return;
        };
        self.session = Some(next);
        self.live_since = Some(now_ms);
        self.goaway = false;
        self.goaway_deadline_ms = None;
        self.connecting_since = None;
        self.prebuild_since = None;
        self.prebuild_ready_at = None;
        self.prebuild_heartbeat_since_ms = None;
        self.prebuild_last_inbound_seq = 0;
        self.prebuild_next_ping_at_ms = 0;
        // 新会话没收到旧会话在途的那块音频；在途草稿保留，由 1.5s 静音判句收尾。
        self.last_audio_sent_at = None;
        self.reset_heartbeat(now_ms);
    }

    fn has_in_flight_turn(&self) -> bool {
        !self.snapshot.source.is_empty() || !self.snapshot.translation.is_empty()
    }

    /// 旧会话尾部：收译音；强制切换后在途回合的剩余转写也接续收（按 origin 去重）。
    fn poll_tails(&mut self, now_ms: u64) {
        let tails = std::mem::take(&mut self.tails);
        let mut keep = Vec::with_capacity(tails.len());
        for mut tail in tails {
            if now_ms >= tail.deadline_ms {
                continue;
            }
            let mut closed = false;
            for _ in 0..MAX_EVENTS_PER_TICK {
                let outcome = tail.session.next().now_or_never();
                match outcome {
                    Some(Ok(Some(events))) => {
                        for event in events {
                            self.on_tail_event(&mut tail, event, now_ms);
                        }
                    }
                    Some(Ok(None)) | Some(Err(_)) => {
                        closed = true;
                        break;
                    }
                    None => break,
                }
            }
            if !closed {
                keep.push(tail);
            }
        }
        self.tails = keep;
    }

    fn on_tail_event(&mut self, tail: &mut TailSession, event: ServerEvent, now_ms: u64) {
        match event {
            ServerEvent::Audio {
                samples,
                sample_rate,
            } => {
                // 与主会话同口径：Gemini 优先用当前译文的句标识，未设置时回退到切换时的在途 origin。
                let utt_id = if self.dialect == SentenceDialect::Gemini {
                    self.voice_utt
                        .map(u64::from)
                        .or_else(|| tail.forward_origin.map(u64::from))
                } else {
                    tail.forward_origin.map(u64::from)
                };
                let frames = self
                    .trimmer
                    .push(self.direction, utt_id, &samples, sample_rate);
                self.publish_frames(frames);
            }
            ServerEvent::InputTranscription(_)
            | ServerEvent::OutputTranscription(_)
            | ServerEvent::TurnComplete
            | ServerEvent::GenerationComplete
            | ServerEvent::Interrupted => {
                // 只在「切换时确有在途回合」且 origin 尚未推进时接续，避免旧尾字混进新回合。
                if tail.forward_origin == Some(self.assembler.origin()) {
                    self.last_text_at = Some(now_ms);
                    let updates = self.assembler.on_event(&event, now_ms);
                    self.apply_updates(updates);
                }
            }
            ServerEvent::GoAway { .. } | ServerEvent::SessionResumption { .. } => {}
            ServerEvent::SetupComplete => {}
            // 轮换尾巴上的用量回包仍属同一段连接：token 计入快照。
            ServerEvent::Usage { .. } => self.observe_usage(&event),
            // 豆包无轮换/无尾巴会话；即使收到也不接续（预建路径对它关闭）。
            ServerEvent::SourceStart { .. }
            | ServerEvent::SourceEnd { .. }
            | ServerEvent::TranslationStart { .. }
            | ServerEvent::TranslationEnd { .. }
            | ServerEvent::SessionFailed { .. }
            | ServerEvent::AudioMuted
            | ServerEvent::SessionFinished => {}
        }
    }

    // ---------- 字幕发布 ----------

    fn apply_updates(&mut self, updates: Vec<Update>) {
        let mut finals: Vec<Final> = Vec::new();
        let mut cancel_origin = None;
        for update in updates {
            match update {
                Update::Draft(draft) => {
                    match draft.lane {
                        Lane::Source => self.snapshot.source = draft.text,
                        Lane::Translation => self.snapshot.translation = draft.text,
                    }
                    self.snapshot.stable_len = self.snapshot.stable_len.max(draft.stable_len);
                    self.publish_draft(draft.origin);
                }
                Update::Final(final_update) => finals.push(final_update),
                Update::Cancel(cancel) => cancel_origin = Some(cancel.origin),
            }
        }
        if !finals.is_empty() {
            let origin = finals.first().map(|f| f.origin).unwrap_or(0);
            // 打断收尾：两路都标 interrupted；正常回合边界为 false（卡 20）。
            let interrupted = finals.iter().any(|f| f.interrupted);
            let stable = self.snapshot.stable_len;
            let mut source = String::new();
            let mut translation = None;
            for final_update in finals {
                match final_update.lane {
                    Lane::Source => source = final_update.text,
                    Lane::Translation => translation = Some(final_update.text),
                }
            }
            let raw = if source.is_empty() {
                translation.clone().unwrap_or_default()
            } else {
                source
            };
            self.publish_final(origin, raw, translation, stable, interrupted);
            self.snapshot = TurnSnapshot::default();
            self.current_span = None;
            self.last_text_at = None;
            self.finish_voice();
        } else if let Some(origin) = cancel_origin {
            let stable = self.snapshot.stable_len;
            self.publish_cancel(origin, stable);
            self.snapshot = TurnSnapshot::default();
            self.current_span = None;
            self.last_text_at = None;
            self.finish_voice();
        }
    }

    fn finish_voice(&mut self) {
        let frames = self.trimmer.boundary(self.direction);
        self.publish_frames(frames);
    }

    fn publish_draft(&mut self, origin: u32) {
        let event = SubtitleDraftEvent {
            direction: self.direction,
            utt_id: u64::from(origin),
            scheme: Scheme::Cloud,
            speaker: String::new(),
            speaker_uncertain: false,
            raw: text_opt(&self.snapshot.source),
            translated: text_opt(&self.snapshot.translation),
            stage: SubtitleStage::Draft,
            append: false,
            origin: Some(origin),
            stable_len: Some(self.snapshot.stable_len),
            heard: None,
            person: self.current_person.clone(),
        };
        self.publish(InterpreterEvent::SubtitleDraft(event));
    }

    fn publish_final(
        &mut self,
        origin: u32,
        raw: String,
        translated: Option<String>,
        stable: u32,
        interrupted: bool,
    ) {
        // 豆包给的是**句级** startTime/endTime（词级不提供）：用单条 heard 承载句内时长，
        // 前端按「供应商不提供词级时间」处理即可；Gemini 无 span → 缺省。
        let heard = self.current_span.and_then(|(start, end)| {
            let span = end.saturating_sub(start);
            if span == 0 {
                None
            } else {
                Some(vec![ptt_core::interpreter::HeardWord {
                    text: Text::new(raw.clone()),
                    start_ms: 0,
                    end_ms: span,
                }])
            }
        });
        let event = SubtitleFinalEvent {
            direction: self.direction,
            utt_id: u64::from(origin),
            scheme: Scheme::Cloud,
            speaker: String::new(),
            speaker_uncertain: false,
            raw: Text::new(raw),
            translated: translated.map(Text::new),
            same_lang: false,
            engine: Some(self.profile.engine().to_owned()),
            ended_ago_ms: 0,
            interrupted,
            origin: Some(origin),
            stable_len: Some(stable),
            heard,
            person: self.current_person.clone(),
        };
        self.publish(InterpreterEvent::SubtitleFinal(event));
        // 票 07：句末刷新真实用量（写入端覆盖同一条行，不需要每句新建）。
        self.report_usage();
    }

    fn publish_cancel(&mut self, origin: u32, stable: u32) {
        let event = SubtitleDraftEvent {
            direction: self.direction,
            utt_id: u64::from(origin),
            scheme: Scheme::Cloud,
            speaker: String::new(),
            speaker_uncertain: false,
            raw: text_opt(&self.snapshot.source),
            translated: text_opt(&self.snapshot.translation),
            stage: SubtitleStage::Cancel,
            append: false,
            origin: Some(origin),
            stable_len: Some(stable),
            heard: None,
            person: self.current_person.clone(),
        };
        self.publish(InterpreterEvent::SubtitleDraft(event));
    }

    fn publish_frames(&mut self, frames: Vec<VoiceFrame>) {
        for frame in frames {
            self.publish(InterpreterEvent::VoiceFrame(frame));
        }
    }

    fn publish(&mut self, event: InterpreterEvent) {
        self.sink.publish(event);
    }

    fn set_phase(&mut self, phase: LinkPhase, error: Option<LinkError>) {
        // 票 07：断连（重连/降级/停止）是最后一次写入点；连接中/在线不刷。
        if matches!(
            phase,
            LinkPhase::Reconnecting | LinkPhase::Degraded | LinkPhase::Stopped
        ) {
            self.report_usage();
        }
        self.phase = phase;
        let state = LinkState {
            direction: self.direction,
            scheme: Scheme::Cloud,
            provider: Some(self.profile.provider()),
            mode: Some(self.profile.mode()),
            phase,
            error,
        };
        self.publish(InterpreterEvent::LinkState(state));
    }

    fn abort_in_flight(&mut self) {
        let updates = self.assembler.abandon();
        self.apply_updates(updates);
        self.trimmer.clear();
        // 在途回合作废：译音归属随会话/回合一起丢弃（stop、降级、断线重连共用此清空点）。
        self.voice_utt = None;
    }
}

#[derive(Debug, Default)]
struct TurnSnapshot {
    source: String,
    translation: String,
    stable_len: u32,
}

struct TailSession {
    session: Session<Box<dyn Transport>>,
    deadline_ms: u64,
    /// 切换时确有在途回合才有值：该 origin 的剩余转写可接续；origin 推进后自动失效。
    forward_origin: Option<u32>,
}

fn text_opt(value: &str) -> Option<Text> {
    if value.is_empty() {
        None
    } else {
        Some(Text::new(value))
    }
}

fn core_error(kind: LinkErrorKind) -> LinkError {
    match kind {
        LinkErrorKind::Auth => LinkError::Auth,
        LinkErrorKind::Unconfigured => LinkError::Unconfigured,
        LinkErrorKind::Offline => LinkError::Offline,
        LinkErrorKind::Rate => LinkError::Rate,
        LinkErrorKind::Drop => LinkError::Drop,
        LinkErrorKind::Audio => LinkError::Audio,
    }
}

/// 终端降级的 `(错误码, detail.reason)`。
///
/// 失败注入矩阵 2026-11-28：本场**从未 live** 时，建连类失败按 `E_LINK_OFFLINE` 归因——
/// `Offline` 取自身分类（offline / dns / tls / proxy / timeout，Other 无 reason）；
/// 握手超时（`Drop(Timeout)`，服务端不回应 setup）同属建连超时 → `E_LINK_OFFLINE.timeout`。
/// 其余失败保持自身分类（曾 live 过的断线仍是 `E_LINK_DROP`）。
fn terminal_failure(never_live: bool, failure: LinkFailure) -> (LinkError, Option<DegradedReason>) {
    if never_live {
        match failure {
            LinkFailure::Offline(_) => return (LinkError::Offline, degraded_reason(failure)),
            LinkFailure::Drop(DropReason::Timeout) => {
                return (LinkError::Offline, Some(DegradedReason::Timeout))
            }
            _ => {}
        }
    }
    (core_error(failure.kind()), degraded_reason(failure))
}

fn give_up_error(reason: GiveUpReason) -> LinkError {
    match reason {
        GiveUpReason::RateLimited => LinkError::Rate,
        GiveUpReason::SessionCap | GiveUpReason::BudgetExhausted => LinkError::Drop,
    }
}

/// `detail.reason` 的端口侧取值（`spec/errors.md`）；无法归因时留空，不猜。
fn degraded_reason(failure: LinkFailure) -> Option<DegradedReason> {
    match failure {
        LinkFailure::Offline(reason) => match reason {
            OfflineReason::Offline => Some(DegradedReason::Offline),
            OfflineReason::Dns => Some(DegradedReason::Dns),
            OfflineReason::Tls => Some(DegradedReason::Tls),
            OfflineReason::Proxy => Some(DegradedReason::Proxy),
            OfflineReason::Timeout => Some(DegradedReason::Timeout),
            OfflineReason::Other => None,
        },
        LinkFailure::Drop(reason) => match reason {
            DropReason::Closed => Some(DegradedReason::Closed),
            DropReason::Timeout => Some(DegradedReason::Timeout),
            DropReason::Exhausted => Some(DegradedReason::Exhausted),
        },
        LinkFailure::Auth(_)
        | LinkFailure::Config
        | LinkFailure::Unconfigured
        | LinkFailure::Rate
        | LinkFailure::Audio => None,
    }
}

fn degraded_attempt(failure: LinkFailure, rate_hits: u32) -> Option<u32> {
    matches!(failure, LinkFailure::Rate).then(|| rate_hits.max(1))
}

fn give_up_reason(reason: GiveUpReason) -> Option<DegradedReason> {
    match reason {
        GiveUpReason::RateLimited => None,
        GiveUpReason::SessionCap | GiveUpReason::BudgetExhausted => Some(DegradedReason::Exhausted),
    }
}

fn give_up_attempt(reason: GiveUpReason, rate_hits: u32) -> Option<u32> {
    matches!(reason, GiveUpReason::RateLimited).then(|| rate_hits.max(1))
}

fn samples_for_ms(rate: u32, ms: u32) -> usize {
    (rate as usize * ms as usize) / 1000
}

/// 预建连第 `failures` 次失败后的等待：1s、2s、4s、8s 封顶。
fn prebuild_backoff_ms(failures: u32) -> u64 {
    let shift = failures.saturating_sub(1).min(3);
    PREBUILD_RETRY_MS
        .saturating_mul(1_u64 << shift)
        .min(PREBUILD_BACKOFF_MAX_MS)
}

// ---------- 译音裁剪 ----------

#[derive(Clone)]
struct HeldFrame {
    samples: Arc<[i16]>,
    sample_rate: u32,
    utt_id: Option<u64>,
}

/// 译音尾部零能量裁剪 + 逐帧 `is_last`。
///
/// 规则（研究记录 §7「14s 输入返回 47s 音频，后 21s 静音」）：
/// - 连续静音**暂存**，只有后面又出现语音时才作为「句中停顿」补发；
/// - 回合边界（定稿/取消/轮换切换）丢弃暂存静音，并把最后一个语音帧标成 `is_last`。
struct AudioTrimmer {
    pending: Option<HeldFrame>,
    silence: VecDeque<HeldFrame>,
    held_samples: usize,
    seq: u64,
}

impl AudioTrimmer {
    fn new() -> Self {
        Self {
            pending: None,
            silence: VecDeque::new(),
            held_samples: 0,
            seq: 0,
        }
    }

    fn reset_seq(&mut self) {
        self.pending = None;
        self.silence.clear();
        self.held_samples = 0;
        self.seq = 0;
    }

    fn is_idle(&self) -> bool {
        self.pending.is_none() && self.silence.is_empty()
    }

    fn clear(&mut self) {
        self.pending = None;
        self.silence.clear();
        self.held_samples = 0;
    }

    fn push(
        &mut self,
        direction: Direction,
        utt_id: Option<u64>,
        samples: &[i16],
        sample_rate: u32,
    ) -> Vec<VoiceFrame> {
        let mut out = Vec::new();
        if self.pending.as_ref().is_some_and(|p| p.utt_id != utt_id) {
            out.extend(self.boundary(direction));
        }
        let frame = HeldFrame {
            samples: Arc::from(samples),
            sample_rate,
            utt_id,
        };
        if is_silent(&frame.samples) {
            // 开头静音直接丢；句中停顿先暂存，等后续语音确认不是尾部。
            if self.pending.is_some() || !self.silence.is_empty() {
                let cap = samples_for_ms(sample_rate, MAX_HELD_SILENCE_MS);
                if self.held_samples + frame.samples.len() <= cap {
                    self.held_samples += frame.samples.len();
                    self.silence.push_back(frame);
                }
            }
            return out;
        }

        if let Some(pending) = self.pending.take() {
            out.push(self.emit(direction, pending, false));
        }
        while let Some(silence) = self.silence.pop_front() {
            out.push(self.emit(direction, silence, false));
        }
        self.held_samples = 0;
        self.pending = Some(frame);
        out
    }

    /// 句边界：丢掉尾部静音，最后一个语音帧 `is_last=true`。
    fn boundary(&mut self, direction: Direction) -> Vec<VoiceFrame> {
        self.silence.clear();
        self.held_samples = 0;
        self.pending
            .take()
            .map(|pending| vec![self.emit(direction, pending, true)])
            .unwrap_or_default()
    }

    fn emit(&mut self, direction: Direction, frame: HeldFrame, is_last: bool) -> VoiceFrame {
        let voice = VoiceFrame {
            direction,
            seq: self.seq,
            sample_rate: frame.sample_rate,
            samples: frame.samples,
            is_last,
            utt_id: frame.utt_id,
        };
        self.seq = self.seq.saturating_add(1);
        voice
    }
}

fn is_silent(samples: &[i16]) -> bool {
    samples
        .iter()
        .all(|sample| sample.unsigned_abs() <= SILENCE_PEAK.unsigned_abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trimmer_drops_only_trailing_silence_and_marks_last() {
        let mut trimmer = AudioTrimmer::new();
        let speech = vec![100_i16; 480];
        let silence = vec![0_i16; 480];
        let frames = trimmer.push(Direction::Listen, Some(0), &speech, 24_000);
        assert!(frames.is_empty(), "先暂存，等边界确认");
        let frames = trimmer.push(Direction::Listen, Some(0), &silence, 24_000);
        assert!(frames.is_empty());
        let frames = trimmer.boundary(Direction::Listen);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].is_last && frames[0].seq == 0);
        assert_eq!(frames[0].utt_id, Some(0));
    }

    #[test]
    fn trimmer_keeps_midstream_pause() {
        let mut trimmer = AudioTrimmer::new();
        let speech = vec![100_i16; 480];
        let silence = vec![0_i16; 480];
        assert!(trimmer
            .push(Direction::Listen, Some(1), &speech, 24_000)
            .is_empty());
        assert!(trimmer
            .push(Direction::Listen, Some(1), &silence, 24_000)
            .is_empty());
        let frames = trimmer.push(Direction::Listen, Some(1), &speech, 24_000);
        assert_eq!(frames.len(), 2, "前一语音帧 + 句中停顿");
        assert!(frames.iter().all(|f| f.utt_id == Some(1)));
        let frames = trimmer.boundary(Direction::Listen);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].is_last);
        assert_eq!(frames[0].utt_id, Some(1));
    }

    #[test]
    fn trimmer_flushes_previous_utt_with_is_last_when_utt_id_changes() {
        let mut trimmer = AudioTrimmer::new();
        let s1 = vec![100_i16; 480];
        let s2 = vec![200_i16; 480];
        assert!(trimmer
            .push(Direction::Speak, Some(0), &s1, 24_000)
            .is_empty());
        let flushed = trimmer.push(Direction::Speak, Some(1), &s2, 24_000);
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].utt_id, Some(0));
        assert!(flushed[0].is_last);
        let tail = trimmer.boundary(Direction::Speak);
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].utt_id, Some(1));
        assert!(tail[0].is_last);
    }

    #[test]
    fn trimmer_14s_speech_with_33s_zero_tail_emits_no_silence() {
        // 研究记录 §7：13.95s 输入返回 44.5s 音频（尾部零填充）。这里放大到 14s 语音 +
        // 33s 全零（47s 出），断言一帧静音都不会被播出去。
        let mut trimmer = AudioTrimmer::new();
        let chunk = 2_400; // 100ms @ 24k
        let speech = vec![300_i16; chunk];
        let silence = vec![0_i16; chunk];
        let mut emitted = Vec::new();
        for _ in 0..140 {
            emitted.extend(trimmer.push(Direction::Listen, Some(0), &speech, 24_000));
        }
        for _ in 0..330 {
            emitted.extend(trimmer.push(Direction::Listen, Some(0), &silence, 24_000));
        }
        emitted.extend(trimmer.boundary(Direction::Listen));
        assert_eq!(emitted.len(), 140, "只有 14s 语音成帧");
        assert!(
            emitted
                .iter()
                .all(|f| f.samples.iter().any(|s| s.unsigned_abs() > 0)),
            "尾部 33s 静音不得进入任何一帧"
        );
        assert!(emitted.last().unwrap().is_last);
    }

    /// 失败注入矩阵 2026-11-28：`terminal_failure` 的映射表（纯函数，逐格断言）。
    #[test]
    fn terminal_failure_maps_never_live_connect_failures_to_offline() {
        use crate::error::{DropReason, OfflineReason};
        use LinkFailure::*;
        assert_eq!(
            terminal_failure(true, Offline(OfflineReason::Dns)),
            (LinkError::Offline, Some(DegradedReason::Dns))
        );
        assert_eq!(
            terminal_failure(true, Offline(OfflineReason::Proxy)),
            (LinkError::Offline, Some(DegradedReason::Proxy))
        );
        assert_eq!(
            terminal_failure(true, Offline(OfflineReason::Other)),
            (LinkError::Offline, None)
        );
        assert_eq!(
            terminal_failure(true, Drop(DropReason::Timeout)),
            (LinkError::Offline, Some(DegradedReason::Timeout))
        );
        // 建连阶段被服务端关闭仍是 DROP(closed)；曾 live 的断线维持自身分类。
        assert_eq!(
            terminal_failure(true, Drop(DropReason::Closed)),
            (LinkError::Drop, Some(DegradedReason::Closed))
        );
        assert_eq!(
            terminal_failure(false, Offline(OfflineReason::Dns)),
            (LinkError::Offline, Some(DegradedReason::Dns))
        );
    }

    #[test]
    fn prebuild_backoff_is_bounded_at_the_configured_attempts() {
        // 票 14：预建网络类失败 1/2/4/8s 有界退避；第 4 次即耗尽，不再无限盲重试。
        assert_eq!(prebuild_backoff_ms(1), PREBUILD_RETRY_MS);
        assert_eq!(prebuild_backoff_ms(2), 2_000);
        assert_eq!(prebuild_backoff_ms(3), 4_000);
        assert_eq!(prebuild_backoff_ms(4), PREBUILD_BACKOFF_MAX_MS);
        assert_eq!(prebuild_backoff_ms(99), PREBUILD_BACKOFF_MAX_MS);
        assert_eq!(PREBUILD_MAX_FAILURES, 4);
    }

    #[test]
    fn rate_limit_maps_to_e_link_rate_and_degraded_precedes_link_state() {
        // 用最小假实现验证 GiveUpReason → 错误码与事件顺序（阶梯本身在 reconnect.rs 测）。
        struct NoopConnector;
        impl Connector for NoopConnector {
            fn connect(
                &mut self,
                _now_ms: u64,
            ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
                Box::pin(async { Err(LinkFailure::Offline(crate::error::OfflineReason::Other)) })
            }
        }
        struct NullSink;
        impl EventSink for NullSink {
            fn publish(&mut self, _event: InterpreterEvent) {}
        }
        let mut rt = CloudRuntime::new(
            Direction::Listen,
            LiveConfig::translate("p1", "en"),
            Arc::new(crate::assembler::IdentityNormalizer),
            Box::new(NoopConnector),
            Box::new(NullSink),
        )
        .unwrap();
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        struct RecordSink(Arc<std::sync::Mutex<Vec<&'static str>>>);
        impl EventSink for RecordSink {
            fn publish(&mut self, event: InterpreterEvent) {
                let tag = match event {
                    InterpreterEvent::Degraded(_) => "degraded",
                    InterpreterEvent::LinkState(_) => "link_state",
                    _ => "other",
                };
                self.0.lock().unwrap().push(tag);
            }
        }
        rt.sink = Box::new(RecordSink(order.clone()));
        rt.degrade(
            give_up_error(GiveUpReason::RateLimited),
            give_up_reason(GiveUpReason::RateLimited),
            give_up_attempt(GiveUpReason::RateLimited, 3),
        );
        assert_eq!(rt.phase(), LinkPhase::Degraded);
        assert_eq!(*order.lock().unwrap(), vec!["degraded", "link_state"]);
    }

    #[test]
    fn degrade_carries_detail_and_does_not_hardcode_local() {
        // spec/ipc/19 / spec/errors.md：detail 只放代号；`to` 由装配层按 `fallback_local` 改写，
        // 内核如实记「云腿自己停」。破坏性自检：把 `to` 改回 `Scheme::Local` → 本断言变红。
        struct NoopConnector;
        impl Connector for NoopConnector {
            fn connect(
                &mut self,
                _now_ms: u64,
            ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
                Box::pin(async { Err(LinkFailure::Offline(crate::error::OfflineReason::Other)) })
            }
        }
        struct SharedSink(Arc<std::sync::Mutex<Vec<InterpreterEvent>>>);
        impl EventSink for SharedSink {
            fn publish(&mut self, event: InterpreterEvent) {
                self.0.lock().unwrap().push(event);
            }
        }
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut rt = CloudRuntime::new(
            Direction::Listen,
            LiveConfig::translate("p1", "en"),
            Arc::new(crate::assembler::IdentityNormalizer),
            Box::new(NoopConnector),
            Box::new(SharedSink(events.clone())),
        )
        .unwrap();
        rt.degrade(LinkError::Drop, Some(DegradedReason::Closed), None);
        let got = events.lock().unwrap();
        let d = got
            .iter()
            .find_map(|e| match e {
                InterpreterEvent::Degraded(d) => Some(*d),
                _ => None,
            })
            .expect("应发布 degraded");
        assert_eq!(d.code, LinkError::Drop);
        assert_eq!(d.from, Scheme::Cloud);
        assert_eq!(d.to, Scheme::Cloud);
        assert_eq!(d.reason, Some(DegradedReason::Closed));
        assert_eq!(d.attempt, None);
    }

    #[test]
    fn degrade_cancels_in_flight_sentence_before_degraded() {
        // P2-3：降级前有在途半句时，必须先发明确的 cancel（句边界），再发 degraded / link_state；
        // 事件序列不得出现「半句被清掉、也没有 final/cancel」。
        struct NoopConnector;
        impl Connector for NoopConnector {
            fn connect(
                &mut self,
                _now_ms: u64,
            ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
                Box::pin(async {
                    std::future::pending::<Result<Box<dyn Transport>, LinkFailure>>().await
                })
            }
        }
        #[derive(Default)]
        struct NullSink;
        impl EventSink for NullSink {
            fn publish(&mut self, _event: InterpreterEvent) {}
        }
        let mut rt = CloudRuntime::new(
            Direction::Listen,
            LiveConfig::translate("p1", "en"),
            Arc::new(crate::assembler::IdentityNormalizer),
            Box::new(NoopConnector),
            Box::new(NullSink),
        )
        .unwrap();
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        struct RecordSink(Arc<std::sync::Mutex<Vec<&'static str>>>);
        impl EventSink for RecordSink {
            fn publish(&mut self, event: InterpreterEvent) {
                let tag = match event {
                    InterpreterEvent::Degraded(_) => "degraded",
                    InterpreterEvent::LinkState(_) => "link_state",
                    InterpreterEvent::SubtitleDraft(d) if d.stage == SubtitleStage::Cancel => {
                        "cancel"
                    }
                    InterpreterEvent::SubtitleFinal(_) => "final",
                    _ => "other",
                };
                self.0.lock().unwrap().push(tag);
            }
        }
        rt.sink = Box::new(RecordSink(order.clone()));
        // 构造在途半句（服务端已推原文、尚未 turnComplete）。
        assert!(rt.assembler.input_text("半句", 0).is_some());
        let tags = {
            rt.degrade(LinkError::Auth, None, None);
            let g = order.lock().unwrap().clone();
            g
        };
        assert_eq!(
            tags,
            vec!["cancel", "degraded", "link_state"],
            "在途句必须在 degraded 前明确取消（句边界），不得静默丢弃"
        );
        assert_eq!(rt.phase(), LinkPhase::Degraded);
    }
}
