//! 识别层：AsrEngine/StreamingAsr/Punctuator trait、HypothesisBuffer（稳定前缀）、增量分句、CER/WER。
//!
//! sherpa-onnx 真实后端在 feature `sherpa`（默认关闭）：默认构建与测试不依赖模型、联网与 sherpa 链接。
//! 规则见 spec/audio-pipeline.md §2–3。

mod engine;
mod hotword;
mod hypothesis;
mod incremental;
mod metrics;
mod models;
#[cfg(feature = "sherpa")]
mod sherpa;

pub use engine::{
    already_punctuated, cap_threads, normalize_punct_for_latin, postprocess_punctuation,
    restore_sentence_case, sense_voice_lang, transcribe_segments, AsrEngine, AsrError, Punctuator,
    StreamingAsr, Transcription, MAX_INFER_THREADS,
};
pub use hotword::{
    pinyin_preview, Correction, CratePinyin, FuzzyConfig, HotwordConfig, HotwordCorrector,
    MatchKind, PinyinPreview, PinyinSource, Replacement, MAX_HOTWORDS, MAX_HOTWORD_CHARS,
    MIN_NEAR_LEN,
};
pub use hypothesis::{tokenize, HypothesisBuffer};
pub use incremental::{DraftSession, IncrementalConfig, SessionUpdate};
pub use metrics::{cer, wer};
pub use models::{SherpaModelDirs, SherpaModelPaths, StreamModelPaths};
#[cfg(feature = "sherpa")]
pub use sherpa::{SherpaPunctuator, SherpaSenseVoice, SherpaStreaming, SherpaVad};
