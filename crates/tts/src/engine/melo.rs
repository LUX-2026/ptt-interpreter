//! Melo 中文槽来源（sherpa-onnx `OfflineTts` + VITS）。
//!
//! 模型条目见 `spec/models-manifest.json` 的 `tts_melo`（`vits-melo-tts-zh_en`，MIT）：
//! 单说话人、44.1 kHz、中英混读。文件校验与 Kokoro 同口径：目录名按清单 `name` 解析，
//! `model.onnx` / `lexicon.txt` / `tokens.txt` 齐才算已安装；缺任一 → [`EngineError::ModelMissing`]。
//!
//! 数字/日期读法在 `numeric_norm` 已统一归一；模型自带 4 个规则 FST（日期/数字/电话/多音字），
//! 按 spike 结论随模型一并挂到顶层 `rule_fsts`（存在才挂），提升多音字与格式读法。

use std::path::{Path, PathBuf};

use super::types::EngineError;

/// 模型包目录名（`spec/models-manifest.json` 的 `tts_melo.name`）。
pub const MELO_DIR_PREFIX: &str = "vits-melo-tts-zh_en";

/// 必需文件（相对模型目录）。
pub const MELO_MARKER_FILES: [&str; 3] = ["model.onnx", "lexicon.txt", "tokens.txt"];

/// 可选规则 FST（相对模型目录；存在才挂）。
const MELO_RULE_FSTS: [&str; 4] = ["date.fst", "number.fst", "phone.fst", "new_heteronym.fst"];

/// Melo 所需文件路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeloPaths {
    pub model: PathBuf,
    pub lexicon: PathBuf,
    pub tokens: PathBuf,
    /// 存在的规则 FST（逗号拼接后交给 sherpa 顶层 `rule_fsts`）。
    pub rule_fsts: Vec<PathBuf>,
}

impl MeloPaths {
    /// 在模型根目录下按清单名定位；多个同前缀目录取字典序最新。
    pub fn locate(root: &Path) -> Result<Self, EngineError> {
        let mut hits: Vec<PathBuf> = std::fs::read_dir(root)
            .map_err(|_| EngineError::ModelMissing)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(MELO_DIR_PREFIX))
            })
            .collect();
        hits.sort();
        let dir = hits.pop().ok_or(EngineError::ModelMissing)?;
        Self::from_dir(&dir)
    }

    /// 已知模型目录时直接校验。
    pub fn from_dir(dir: &Path) -> Result<Self, EngineError> {
        let p = Self {
            model: dir.join("model.onnx"),
            lexicon: dir.join("lexicon.txt"),
            tokens: dir.join("tokens.txt"),
            rule_fsts: MELO_RULE_FSTS
                .iter()
                .map(|f| dir.join(f))
                .filter(|f| f.is_file())
                .collect(),
        };
        for f in [&p.model, &p.lexicon, &p.tokens] {
            if !f.is_file() {
                return Err(EngineError::ModelMissing);
            }
        }
        Ok(p)
    }

    /// 交给 sherpa 的 `rule_fsts` 字符串；没有 FST 时为 `None`。
    pub fn rule_fsts_arg(&self) -> Option<String> {
        (!self.rule_fsts.is_empty()).then(|| {
            self.rule_fsts
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(",")
        })
    }
}

#[cfg(feature = "sherpa")]
mod real {
    use super::{safe_speed, MeloPaths};
    use crate::engine::types::{
        main_lang, EngineError, EngineId, Health, SynthAudio, SynthRequest, TtsEngine,
    };
    use sherpa_onnx::{
        GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsModelConfig,
        OfflineTtsVitsModelConfig,
    };

    pub struct MeloEngine {
        tts: OfflineTts,
    }

    impl MeloEngine {
        /// 加载模型（耗时，调用方放 `spawn_blocking`；空闲卸载=丢弃本对象）。
        /// 单说话人，合成固定 `sid = 0`。
        pub fn new(paths: &MeloPaths, num_threads: i32) -> Result<Self, EngineError> {
            let s = |p: &std::path::Path| Some(p.to_string_lossy().into_owned());
            let cfg = OfflineTtsConfig {
                model: OfflineTtsModelConfig {
                    vits: OfflineTtsVitsModelConfig {
                        model: s(&paths.model),
                        lexicon: s(&paths.lexicon),
                        tokens: s(&paths.tokens),
                        length_scale: 1.0,
                        ..Default::default()
                    },
                    num_threads,
                    debug: false,
                    ..Default::default()
                },
                rule_fsts: paths.rule_fsts_arg(),
                ..Default::default()
            };
            let tts = OfflineTts::create(&cfg).ok_or(EngineError::LoadFailed)?;
            Ok(Self { tts })
        }
    }

    impl TtsEngine for MeloEngine {
        fn id(&self) -> EngineId {
            EngineId::Melo
        }

        fn health(&self) -> Health {
            Health::Ready
        }

        /// 中英混读（含英文），中文槽与英文槽都可承接。
        fn supports_lang(&self, lang: &str) -> bool {
            matches!(main_lang(lang).as_str(), "zh" | "en")
        }

        fn supports_speed(&self) -> bool {
            true
        }

        fn synth(&self, req: &SynthRequest) -> Result<SynthAudio, EngineError> {
            let cfg = GenerationConfig {
                sid: 0,
                speed: safe_speed(req.speed),
                ..Default::default()
            };
            let audio = self
                .tts
                .generate_with_config(&req.text, &cfg, None::<fn(&[f32], f32) -> bool>)
                .ok_or_else(|| EngineError::Failed("generate".into()))?;
            Ok(SynthAudio {
                samples: audio.samples().to_vec(),
                sample_rate: u32::try_from(audio.sample_rate()).unwrap_or(44_100),
            })
        }
    }
}

#[cfg(feature = "sherpa")]
pub use real::MeloEngine;

// `safe_speed` 在 kokoro.rs（非 feature 门控）；这里仅重导出给 real 模块用。
#[cfg(feature = "sherpa")]
use super::kokoro::safe_speed;

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "ptt-melo-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&d).expect("tmpdir");
        d
    }

    #[test]
    fn missing_markers_is_model_missing() {
        let d = tmpdir("missing");
        std::fs::write(d.join("model.onnx"), b"x").expect("write");
        assert_eq!(MeloPaths::from_dir(&d), Err(EngineError::ModelMissing));
        // 允许丢弃：测试临时目录清理，失败不影响断言。
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn present_markers_and_optional_rule_fsts_are_collected() {
        let root = tmpdir("ok");
        let dir = root.join(MELO_DIR_PREFIX);
        std::fs::create_dir_all(&dir).expect("mkdir");
        for f in MELO_MARKER_FILES {
            std::fs::write(dir.join(f), b"x").expect("write");
        }
        std::fs::write(dir.join("date.fst"), b"x").expect("write");
        let p = MeloPaths::locate(&root).expect("located");
        assert_eq!(p.model, dir.join("model.onnx"));
        assert_eq!(p.rule_fsts, vec![dir.join("date.fst")]);
        assert!(p.rule_fsts_arg().is_some());
        // 允许丢弃：测试临时目录清理，失败不影响断言。
        let _ = std::fs::remove_dir_all(&root);
    }
}
