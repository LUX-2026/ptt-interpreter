//! 音频算法：VAD 分段、停顿分块（纯算法，无设备 IO，不依赖模型）。
//!
//! 引擎以 [`VadEngine`] trait 抽象；真实 Silero/TEN 后端（sherpa-onnx）由上层按需实现该 trait。
//! 规则见 spec/audio-pipeline.md §2；来源见 git 历史 R-01。

mod chunking;
pub mod draft_cut;
mod pause_split;
mod vad;

pub use chunking::{plan_pause_chunks, ChunkPlan};
pub use pause_split::{PauseCfg, PauseSplitter};
pub use vad::{
    pad_short, speech_span, Pause, Segment, Segmenter, SmoothedVad, TrimCfg, VadConfig, VadEngine,
    VadError,
};
