//! 播放队列与堆积追赶（T-0024）：纯逻辑、注入时钟、不碰设备。
//!
//! 与 app 层的分工：`ptt_app` 的 `SpeechSynth`/`VirtualMicSink`/`EchoGate` 端口留在 app；这里只提供可被适配的类型——
//! `SynthJob`（交给 [`crate::engine::EngineRouter`]）、`PlayChunk`（交给输出端）、`PlaybackEvent`（映射 `tts_skipped`/`playback_backlog`
//! 与回声门控的开关时刻）。

mod clock;
mod queue;
mod replay;
mod types;

#[cfg(test)]
mod tests;

pub use clock::{Clock, ManualClock};
pub use queue::{EnqueueOutcome, PlaybackQueue};
pub use replay::{ReplayCache, ReplayItem, SkippedText};
pub use types::{
    CancelEffect, ChunkResult, GateEvent, PlayChunk, PlaybackConfig, PlaybackEvent, PlaybackStats,
    SkipReason, SynthJob, Utterance,
};
