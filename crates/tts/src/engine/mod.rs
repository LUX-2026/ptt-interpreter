//! 固定音色 TTS 引擎层（T-0024）：`TtsEngine` trait、Kokoro 适配、系统 TTS 适配、分块、降级链、`MockEngine`。
//!
//! 与播放队列（[`crate::playback`]）解耦：本层只负责“把一块文本变成一块 PCM”以及“哪个引擎来合成”。
//! 真实 Kokoro 在 `feature = "sherpa"`（默认关）；系统 TTS 的平台实现不在本 crate（`ptt_platform::SystemSpeech`）。

mod chunk;
pub mod hub;
mod kokoro;
mod lazy;
mod melo;
mod mock;
mod router;
mod silence;
mod system;
mod types;
mod vctk;
mod voices;

#[cfg(test)]
mod tests;

pub use chunk::{
    clean_text, is_sentence_end, plan_chunks, split_chunks, ChunkConfig, ChunkOptions, TextChunk,
};
#[cfg(feature = "sherpa")]
pub use kokoro::KokoroEngine;
pub use kokoro::{speaker_id, speaker_id_for, speaker_id_for_text, KokoroPaths, KOKORO_DIR_PREFIX};
pub use lazy::{LangCheck, LazyEngine, Loader, UnavailableEngine};
#[cfg(feature = "sherpa")]
pub use melo::MeloEngine;
pub use melo::{MeloPaths, MELO_DIR_PREFIX, MELO_MARKER_FILES};
pub use mock::{MockCall, MockEngine};
pub use router::{
    Degrade, EngineRouter, Notice, NoticeLevel, RouteError, Routed, RouterConfig, Selection,
    SynthRoute,
};
pub use silence::{trim_edges, EDGE_GUARD_MS, EDGE_SILENCE_RATIO};
pub use system::SystemEngine;
pub use types::{
    main_lang, EngineError, EngineId, Health, SynthAudio, SynthRequest, TtsEngine, UnavailReason,
};
#[cfg(feature = "sherpa")]
pub use vctk::VctkEngine;
pub use vctk::{
    speaker_id as vctk_speaker_id, speaker_id_from_voice as vctk_speaker_id_from_voice, VctkPaths,
    DEFAULT_VCTK_SID, VCTK_DIR_PREFIX, VCTK_MARKER_FILES, VCTK_SPEAKERS,
};
pub use voices::{
    catalog as kokoro_catalog, default_id_for_lang as kokoro_default_id_for_lang,
    featured as kokoro_featured, featured_ids as kokoro_featured_ids, get as kokoro_voice,
    resolve as resolve_kokoro_voice, resolve_for as resolve_kokoro_voice_for,
    resolve_for_text as resolve_kokoro_voice_for_text, text_is_latin_majority, KokoroVoice,
    VoiceGender, VoiceLang, DEFAULT_VOICE_ID_EN, DEFAULT_VOICE_ID_ZH, KOKORO_VOICE_COUNT,
};
