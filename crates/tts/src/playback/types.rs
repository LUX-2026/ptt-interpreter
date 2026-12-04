//! 播放队列的公共类型（T-0024）。

use ptt_core::catchup::TtsPlanner;

use crate::engine::{ChunkOptions, EngineError, Routed, SynthAudio, SynthRequest};

/// 播放参数。默认值取自 `spec/config.schema.json`（`pipeline.tts_queue_max`、`audio.*`、`voice.catchup.*`），
/// 标“自拟”的是 spec 未给的初值。
#[derive(Debug, Clone)]
pub struct PlaybackConfig {
    /// `pipeline.tts_queue_max`（默认 3）。队列深度超过它且 `skip_to_latest` 时，按 L2 规则只读最新。
    pub queue_max: usize,
    /// `audio.cooldown_ms`（默认 400）：播放结束后回声门控继续关闭的时长。
    pub cooldown_ms: u64,
    /// `audio.jitter_buffer_ms`（默认 120）：句首累计到该时长或整句到齐才开播。
    pub jitter_ms: u64,
    /// 抖动缓冲最长等待（自拟，默认 500ms）：首块就绪后超过它不管缓冲是否攒够都放行，防止后续块迟迟不来时停滞。
    pub jitter_max_wait_ms: u64,
    /// 在途合成块的回收超时（自拟，默认 30s）：超过仍无结果则 `tick` 放弃该块（`abandon_inflight`）。
    pub inflight_timeout_ms: u64,
    /// 句间静音（spec §7.4，120ms）。
    pub gap_ms: u64,
    /// `voice.speed`（0.7–1.5，默认 1.0）：与追赶倍率相乘。
    pub base_speed: f32,
    /// `voice.catchup.enabled`。关闭则不加速、不跳句、不作废、不暂停（用户明确不要追赶）。
    pub catchup_enabled: bool,
    /// 决策器：`max_rate`/`tts_expire_s`/`skip_to_latest`，复用 `ptt_core::TtsPlanner`。
    pub planner: TtsPlanner,
    /// 同时在途的合成请求数（默认 1：同一时刻只发一个 TTS 请求，见 docs/pitfalls.md）。自拟。
    pub max_inflight: usize,
    /// 已合成未交给播放端的块上限（控制预合成，取消时浪费的算力有上限）。自拟，默认 2。
    pub ready_ahead: usize,
    /// 交给播放端未播完的块上限（保证块间不空洞又不过早锁死）。自拟，默认 2。
    pub sink_ahead: usize,
    /// 被略过/失败的句子保留多少条文本供“未朗读 ▶”补读。自拟，默认 20。
    pub skipped_keep: usize,
    /// `audio.replay_cache_n`（默认 5）。
    pub replay_n: usize,
    pub chunk: ChunkOptions,
}

impl PlaybackConfig {
    pub fn new(chunk: ChunkOptions) -> Self {
        Self {
            queue_max: 3,
            cooldown_ms: 400,
            jitter_ms: 120,
            jitter_max_wait_ms: 500,
            inflight_timeout_ms: 30_000,
            gap_ms: 120,
            base_speed: 1.0,
            catchup_enabled: true,
            planner: TtsPlanner::new(1.3, 12, true),
            max_inflight: 1,
            ready_ahead: 2,
            sink_ahead: 2,
            skipped_keep: 20,
            replay_n: 5,
            chunk,
        }
    }
}

/// 一句待朗读的译文。`Debug` 不输出文本。
#[derive(Clone)]
pub struct Utterance {
    pub utt_id: u64,
    pub text: String,
    pub lang: String,
    pub voice: Option<String>,
    /// 用户主动触发（点“未朗读 ▶”补读/重播）：不被跳过、不作废、L5 下也读。
    pub user_initiated: bool,
}

impl Utterance {
    pub fn new(utt_id: u64, text: impl Into<String>, lang: impl Into<String>) -> Self {
        Self {
            utt_id,
            text: text.into(),
            lang: lang.into(),
            voice: None,
            user_initiated: false,
        }
    }
}

impl std::fmt::Debug for Utterance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Utterance")
            .field("utt_id", &self.utt_id)
            .field("text_chars", &self.text.chars().count())
            .field("lang", &self.lang)
            .field("user_initiated", &self.user_initiated)
            .finish()
    }
}

/// 要交给引擎合成的一块。
#[derive(Clone, PartialEq)]
pub struct SynthJob {
    pub utt_id: u64,
    pub chunk_idx: usize,
    pub text: String,
    pub lang: String,
    pub voice: Option<String>,
    /// 本块请求的语速（`base_speed × 追赶倍率`）。
    pub speed: f32,
    pub is_first: bool,
    pub is_last: bool,
}

impl SynthJob {
    pub fn request(&self) -> SynthRequest {
        SynthRequest {
            text: self.text.clone(),
            lang: self.lang.clone(),
            voice: self.voice.clone(),
            speed: self.speed,
        }
    }
}

impl std::fmt::Debug for SynthJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SynthJob")
            .field("utt_id", &self.utt_id)
            .field("chunk_idx", &self.chunk_idx)
            .field("text_chars", &self.text.chars().count())
            .field("speed", &self.speed)
            .finish()
    }
}

/// 一块合成结果（含引擎是否原生支持语速）。
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkResult {
    pub audio: SynthAudio,
    pub native_speed: bool,
}

impl From<Routed> for ChunkResult {
    fn from(r: Routed) -> Self {
        Self {
            audio: r.audio,
            native_speed: r.native_speed,
        }
    }
}

/// 交给播放端的一块。
#[derive(Debug, Clone, PartialEq)]
pub struct PlayChunk {
    pub utt_id: u64,
    pub chunk_idx: usize,
    pub audio: SynthAudio,
    /// 需要播放端做的时间拉伸倍率（引擎不支持 speed 时 = 请求语速，否则 1.0；WSOLA 留给播放端，见 audio-pipeline §8）。
    pub tempo: f32,
    /// 块前静音（句间 120ms；一段连续朗读的第一句为 0）。
    pub lead_silence_ms: u64,
    pub is_utt_first: bool,
    pub is_utt_last: bool,
}

/// 略过朗读的原因；对应 `tts_skipped.reason`（spec/ipc.md）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    SkipLatest,
    Expired,
    Paused,
}

impl SkipReason {
    pub const fn ipc_reason(self) -> &'static str {
        match self {
            Self::SkipLatest => "skip_latest",
            Self::Expired => "expired",
            Self::Paused => "paused",
        }
    }
}

/// 回声门控事件。`EchoGate` 在 app 层，这里只给事件与时间点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateEvent {
    /// 开始出声（取消尚未到期的“重新开门”定时）。
    PlaybackStarted,
    /// 播放端排空；`reopen_at_ms` = 结束时刻 + `cooldown_ms`，此前采集段应标 `echo_suspect`。
    PlaybackEnded { reopen_at_ms: u64 },
}

/// 队列对外事件（`drain_events` 取走）。
#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackEvent {
    /// 该句不朗读（字幕、翻译、识别不受影响；可 `replay` 补读）→ `tts_skipped`。
    Skipped {
        utt_id: u64,
        reason: SkipReason,
    },
    /// 朗读堆积状态变化（加速/跳句）→ `playback_backlog`。
    Backlog {
        depth: usize,
        rate: f32,
        skipped: Vec<u64>,
    },
    UtteranceStarted {
        utt_id: u64,
    },
    /// 整句读完（未被截断/取消）。
    UtteranceDone {
        utt_id: u64,
    },
    Cancelled {
        utt_id: u64,
    },
    /// 某块合成失败（已含引擎降级链全部失败）；该句剩余块不再合成，可 `replay`。
    SynthFailed {
        utt_id: u64,
        chunk_idx: usize,
        error: EngineError,
    },
    Gate(GateEvent),
}

/// 取消的影响范围（取消粒度=一块：在途的那块无法打断，只能丢弃结果）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CancelEffect {
    /// 播放端还有已交付的块，需要 `sink.clear()` + 尾部淡出。
    pub clear_sink: bool,
    /// 仍在引擎里跑的块（结果到达时会被丢弃）。
    pub inflight_discarded: Vec<(u64, usize)>,
}

/// 计数（诊断用，不含文本）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaybackStats {
    /// 迟到/重复/未知的合成结果与播放回执个数。
    pub stale_results: u64,
}
