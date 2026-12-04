//! Kokoro 固定音色（sherpa-onnx `OfflineTts`）。
//!
//! - [`KokoroPaths::locate`]：纯文件系统、只读，永远可编译可测；缺文件 → `EngineError::ModelMissing`。
//! - `KokoroEngine`：仅在 `feature = "sherpa"` 下编译（默认关，同 `ptt-asr` 的做法）。sherpa-onnx 尚未声明为依赖，
//!   故该部分**未经编译/链接/真机验证**，只按 sherpa-onnx 2.0.0 源码与官方 Rust 示例
//!   （`kokoro_tts_zh_en_lexicon.rs`）对照书写；联网启用步骤见 docs/pitfalls.md。
//! - 不设 `rule_fsts`（模型自带 number/date/phone FST）：数字读法已在 `numeric_norm` 里统一处理，避免二次改写。

use std::path::{Path, PathBuf};

use super::types::EngineError;

/// 模型包目录名前缀（`spec/models-manifest.json` 的 `tts_fixed`，压缩包解压后顶层目录）。
pub const KOKORO_DIR_PREFIX: &str = "kokoro-int8-multi-lang-v1_1";

/// Kokoro 所需文件路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KokoroPaths {
    pub model: PathBuf,
    pub voices: PathBuf,
    pub tokens: PathBuf,
    pub lexicon_en: PathBuf,
    pub lexicon_zh: PathBuf,
}

impl KokoroPaths {
    /// 在模型根目录（`.cache/models` 或 `ModelStore` 给出的目录）下定位；多个同前缀目录取字典序最新。
    pub fn locate(root: &Path) -> Result<Self, EngineError> {
        let mut hits: Vec<PathBuf> = std::fs::read_dir(root)
            .map_err(|_| EngineError::ModelMissing)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(KOKORO_DIR_PREFIX))
            })
            .collect();
        hits.sort();
        let dir = hits.pop().ok_or(EngineError::ModelMissing)?;
        Self::from_dir(&dir)
    }

    /// 已知模型目录时直接校验。
    pub fn from_dir(dir: &Path) -> Result<Self, EngineError> {
        let p = Self {
            model: dir.join("model.int8.onnx"),
            voices: dir.join("voices.bin"),
            tokens: dir.join("tokens.txt"),
            lexicon_en: dir.join("lexicon-us-en.txt"),
            lexicon_zh: dir.join("lexicon-zh.txt"),
        };
        for f in [&p.model, &p.voices, &p.tokens, &p.lexicon_en, &p.lexicon_zh] {
            if !f.is_file() {
                return Err(EngineError::ModelMissing);
            }
        }
        Ok(p)
    }
}

/// 把 `voice.fixed_voice` 映射为 sherpa 的说话人 id（无语言上下文的兼容入口）：
/// 数字字符串落在 0–102 内直接映射，其余取默认音色 0。完整目录见 [`super::voices`]。
pub fn speaker_id(voice: Option<&str>) -> i32 {
    super::voices::speaker_id(voice)
}

/// 按目标语言解析说话人 id（合成路径，N-1125）：显式 id 原样；`default`/非法值按语言取默认
/// （中文 → 25「温柔女声」、英文 → 0「英文女声」）。
pub fn speaker_id_for(lang: &str, voice: Option<&str>) -> i32 {
    super::voices::speaker_id_for(lang, voice)
}

/// 按目标语言 + 待合成文本解析说话人 id（Kokoro 合成路径，N-1136）：显式 id 原样；
/// `default`/非法值在 `zh`/`en` 目标下按**文本语言**兜底（英文主体 → 0，否则按配置语言）。
pub fn speaker_id_for_text(lang: &str, voice: Option<&str>, text: &str) -> i32 {
    super::voices::speaker_id_for_text(lang, voice, text)
}

/// 语速入模型前的保护（B231）：`f32::clamp` 对 NaN 不处理（原样返回 NaN），所以先判 `is_finite`，非有限值回退 1.0。
#[cfg_attr(not(feature = "sherpa"), allow(dead_code))]
pub fn safe_speed(speed: f32) -> f32 {
    if speed.is_finite() {
        speed.clamp(0.5, 2.0)
    } else {
        1.0
    }
}

#[cfg(test)]
mod speed_tests {
    use super::safe_speed;

    #[test]
    fn nan_and_infinite_speed_fall_back_to_one_and_finite_is_clamped() {
        assert!((safe_speed(f32::NAN) - 1.0).abs() < f32::EPSILON);
        assert!((safe_speed(f32::INFINITY) - 1.0).abs() < f32::EPSILON);
        assert!((safe_speed(f32::NEG_INFINITY) - 1.0).abs() < f32::EPSILON);
        assert!((safe_speed(9.0) - 2.0).abs() < f32::EPSILON);
        assert!((safe_speed(0.1) - 0.5).abs() < f32::EPSILON);
        assert!((safe_speed(1.2) - 1.2).abs() < f32::EPSILON);
    }
}

#[cfg(feature = "sherpa")]
mod real {
    use super::{safe_speed, speaker_id_for_text, KokoroPaths};
    use crate::engine::types::{
        main_lang, EngineError, EngineId, Health, SynthAudio, SynthRequest, TtsEngine,
    };
    use sherpa_onnx::{
        GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsKokoroModelConfig,
        OfflineTtsModelConfig,
    };

    pub struct KokoroEngine {
        tts: OfflineTts,
    }

    impl KokoroEngine {
        /// 加载模型（耗时，调用方放 `spawn_blocking`；空闲卸载=丢弃本对象，见 `perf.idle_unload_min`）。
        pub fn new(paths: &KokoroPaths, num_threads: i32) -> Result<Self, EngineError> {
            let s = |p: &std::path::Path| Some(p.to_string_lossy().into_owned());
            let cfg = OfflineTtsConfig {
                model: OfflineTtsModelConfig {
                    kokoro: OfflineTtsKokoroModelConfig {
                        model: s(&paths.model),
                        voices: s(&paths.voices),
                        tokens: s(&paths.tokens),
                        lexicon: Some(format!(
                            "{},{}",
                            paths.lexicon_en.to_string_lossy(),
                            paths.lexicon_zh.to_string_lossy()
                        )),
                        length_scale: 1.0,
                        ..Default::default()
                    },
                    num_threads,
                    debug: false,
                    ..Default::default()
                },
                ..Default::default()
            };
            let tts = OfflineTts::create(&cfg).ok_or(EngineError::LoadFailed)?;
            Ok(Self { tts })
        }
    }

    impl TtsEngine for KokoroEngine {
        fn id(&self) -> EngineId {
            EngineId::Kokoro
        }

        fn health(&self) -> Health {
            Health::Ready
        }

        /// 多语言 v1.1：中文与英文（其余语言交给系统 TTS）。
        fn supports_lang(&self, lang: &str) -> bool {
            matches!(main_lang(lang).as_str(), "zh" | "en")
        }

        fn supports_speed(&self) -> bool {
            true
        }

        fn synth(&self, req: &SynthRequest) -> Result<SynthAudio, EngineError> {
            let cfg = GenerationConfig {
                sid: speaker_id_for_text(&req.lang, req.voice.as_deref(), &req.text),
                speed: safe_speed(req.speed),
                ..Default::default()
            };
            let audio = self
                .tts
                .generate_with_config(&req.text, &cfg, None::<fn(&[f32], f32) -> bool>)
                .ok_or_else(|| EngineError::Failed("generate".into()))?;
            Ok(SynthAudio {
                samples: audio.samples().to_vec(),
                sample_rate: u32::try_from(audio.sample_rate()).unwrap_or(24_000),
            })
        }
    }
}

#[cfg(feature = "sherpa")]
pub use real::KokoroEngine;
