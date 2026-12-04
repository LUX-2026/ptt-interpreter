//! VCTK 英文槽来源（sherpa-onnx `OfflineTts` + VITS）。
//!
//! 模型条目见 `spec/models-manifest.json` 的 `tts_vctk`（`vits-vctk`，Apache-2.0 + VCTK CC BY 4.0）。
//! 官方归档（k2-fsa tts-models release）内文件名是 `vits-vctk.onnx` / `lexicon.txt` / `tokens.txt`；
//! 三件齐才算已安装，缺任一 → [`EngineError::ModelMissing`]。仅英文（中文句由槽解析退回系统声音）。
//!
//! 说话人编号：配置 `voice.vctk_sid` 存 VCTK 语料的 `pNNN`（默认 259），合成前映射成 sherpa speaker id。
//! 映射按模型实际 speaker 表（VCTK 109 人，按说话人编号升序）：p259→32、p254→27、p330→90
//! （N-1154 用官方归档实测核对）。未知 `pNNN` 回退默认 p259。
//!
//! 模型自带 lexicon（归档版约 35MB），加载约 1.3s、常驻约 430MB；由 `LazyEngine` 惰性加载 + 空闲卸载。
//! 完整包随包的是清单 `bundle_overrides` 指定的 HF 版 lexicon（3.7MB，123,551 行）：加载约 0.3s、常驻约 295MB，
//! 实测英文 CER 与归档版持平（N-1160）。词表只决定文本→音素，speaker id 来自 onnx 自身，映射不受影响。

use std::path::{Path, PathBuf};

use super::types::EngineError;

/// 模型包目录名（`spec/models-manifest.json` 的 `tts_vctk.name`）。
pub const VCTK_DIR_PREFIX: &str = "vits-vctk";

/// 必需文件（相对模型目录；官方归档形态）。
pub const VCTK_MARKER_FILES: [&str; 3] = ["vits-vctk.onnx", "lexicon.txt", "tokens.txt"];

/// 默认说话人（`voice.vctk_sid` 默认 259）。
pub const DEFAULT_VCTK_SID: u16 = 259;

/// VCTK `pNNN` → sherpa speaker id（按模型 speaker 表升序；109 人）。
///
/// 断言锚点：`259→32`、`254→27`、`330→90`（N-1154 官方归档实测）。
pub const VCTK_SPEAKERS: [(u16, i32); 109] = [
    (225, 0),
    (226, 1),
    (227, 2),
    (228, 3),
    (229, 4),
    (230, 5),
    (231, 6),
    (232, 7),
    (233, 8),
    (234, 9),
    (236, 10),
    (237, 11),
    (238, 12),
    (239, 13),
    (240, 14),
    (241, 15),
    (243, 16),
    (244, 17),
    (245, 18),
    (246, 19),
    (247, 20),
    (248, 21),
    (249, 22),
    (250, 23),
    (251, 24),
    (252, 25),
    (253, 26),
    (254, 27),
    (255, 28),
    (256, 29),
    (257, 30),
    (258, 31),
    (259, 32),
    (260, 33),
    (261, 34),
    (262, 35),
    (263, 36),
    (264, 37),
    (265, 38),
    (266, 39),
    (267, 40),
    (268, 41),
    (269, 42),
    (270, 43),
    (271, 44),
    (272, 45),
    (273, 46),
    (274, 47),
    (275, 48),
    (276, 49),
    (277, 50),
    (278, 51),
    (279, 52),
    (280, 53),
    (281, 54),
    (282, 55),
    (283, 56),
    (284, 57),
    (285, 58),
    (286, 59),
    (287, 60),
    (288, 61),
    (292, 62),
    (293, 63),
    (294, 64),
    (295, 65),
    (297, 66),
    (298, 67),
    (299, 68),
    (300, 69),
    (301, 70),
    (302, 71),
    (303, 72),
    (304, 73),
    (305, 74),
    (306, 75),
    (307, 76),
    (308, 77),
    (310, 78),
    (311, 79),
    (312, 80),
    (313, 81),
    (314, 82),
    (316, 83),
    (317, 84),
    (318, 85),
    (323, 86),
    (324, 87),
    (326, 88),
    (329, 89),
    (330, 90),
    (333, 91),
    (334, 92),
    (335, 93),
    (336, 94),
    (339, 95),
    (340, 96),
    (341, 97),
    (343, 98),
    (345, 99),
    (347, 100),
    (351, 101),
    (360, 102),
    (361, 103),
    (362, 104),
    (363, 105),
    (364, 106),
    (374, 107),
    (376, 108),
];

/// `pNNN` → sherpa speaker id；未知编号回退 [`DEFAULT_VCTK_SID`]（再回退 0）。
pub fn speaker_id(p_number: u16) -> i32 {
    VCTK_SPEAKERS
        .iter()
        .find(|(p, _)| *p == p_number)
        .or_else(|| VCTK_SPEAKERS.iter().find(|(p, _)| *p == DEFAULT_VCTK_SID))
        .map_or(0, |(_, sid)| *sid)
}

/// 从合成请求的音色字段（`pNNN` 或纯数字）解析 speaker id；`None`/非法 → 默认 p259。
pub fn speaker_id_from_voice(voice: Option<&str>) -> i32 {
    let Some(v) = voice else {
        return speaker_id(DEFAULT_VCTK_SID);
    };
    let digits = v.trim().strip_prefix('p').unwrap_or(v.trim());
    match digits.parse::<u16>() {
        Ok(n) => speaker_id(n),
        Err(_) => speaker_id(DEFAULT_VCTK_SID),
    }
}

/// VCTK 所需文件路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VctkPaths {
    pub model: PathBuf,
    pub lexicon: PathBuf,
    pub tokens: PathBuf,
}

impl VctkPaths {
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
                        .is_some_and(|n| n.starts_with(VCTK_DIR_PREFIX))
            })
            .collect();
        hits.sort();
        let dir = hits.pop().ok_or(EngineError::ModelMissing)?;
        Self::from_dir(&dir)
    }

    /// 已知模型目录时直接校验。
    pub fn from_dir(dir: &Path) -> Result<Self, EngineError> {
        let p = Self {
            model: dir.join("vits-vctk.onnx"),
            lexicon: dir.join("lexicon.txt"),
            tokens: dir.join("tokens.txt"),
        };
        for f in [&p.model, &p.lexicon, &p.tokens] {
            if !f.is_file() {
                return Err(EngineError::ModelMissing);
            }
        }
        Ok(p)
    }
}

#[cfg(feature = "sherpa")]
mod real {
    use super::{speaker_id_from_voice, VctkPaths};
    use crate::engine::kokoro::safe_speed;
    use crate::engine::types::{
        main_lang, EngineError, EngineId, Health, SynthAudio, SynthRequest, TtsEngine,
    };
    use sherpa_onnx::{
        GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsModelConfig,
        OfflineTtsVitsModelConfig,
    };

    pub struct VctkEngine {
        tts: OfflineTts,
    }

    impl VctkEngine {
        /// 加载模型（耗时、占用大，调用方放 `spawn_blocking`；空闲卸载=丢弃本对象）。
        pub fn new(paths: &VctkPaths, num_threads: i32) -> Result<Self, EngineError> {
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
                ..Default::default()
            };
            let tts = OfflineTts::create(&cfg).ok_or(EngineError::LoadFailed)?;
            Ok(Self { tts })
        }
    }

    impl TtsEngine for VctkEngine {
        fn id(&self) -> EngineId {
            EngineId::Vctk
        }

        fn health(&self) -> Health {
            Health::Ready
        }

        /// 仅英文；中文句被槽解析退回系统声音。
        fn supports_lang(&self, lang: &str) -> bool {
            main_lang(lang) == "en"
        }

        fn supports_speed(&self) -> bool {
            true
        }

        fn synth(&self, req: &SynthRequest) -> Result<SynthAudio, EngineError> {
            let cfg = GenerationConfig {
                sid: speaker_id_from_voice(req.voice.as_deref()),
                speed: safe_speed(req.speed),
                ..Default::default()
            };
            let audio = self
                .tts
                .generate_with_config(&req.text, &cfg, None::<fn(&[f32], f32) -> bool>)
                .ok_or_else(|| EngineError::Failed("generate".into()))?;
            Ok(SynthAudio {
                samples: audio.samples().to_vec(),
                sample_rate: u32::try_from(audio.sample_rate()).unwrap_or(22_050),
            })
        }
    }
}

#[cfg(feature = "sherpa")]
pub use real::VctkEngine;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_mapping_matches_verified_anchors() {
        // N-1154 官方归档实测：p259→32、p254→27、p330→90。
        assert_eq!(speaker_id(259), 32);
        assert_eq!(speaker_id(254), 27);
        assert_eq!(speaker_id(330), 90);
        assert_eq!(speaker_id(326), 88);
    }

    #[test]
    fn voice_field_accepts_p_prefixed_or_bare_numbers_and_falls_back() {
        assert_eq!(speaker_id_from_voice(Some("p259")), 32);
        assert_eq!(speaker_id_from_voice(Some("254")), 27);
        assert_eq!(speaker_id_from_voice(Some("330")), 90);
        assert_eq!(speaker_id_from_voice(None), 32);
        assert_eq!(speaker_id_from_voice(Some("default")), 32);
        assert_eq!(speaker_id_from_voice(Some("999")), 32);
    }

    #[test]
    fn paths_require_official_archive_file_names() {
        let d = std::env::temp_dir().join(format!(
            "ptt-vctk-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&d).expect("mkdir");
        // HF 版文件名（model.onnx）不算安装：manifest marker_files 以归档为准。
        std::fs::write(d.join("model.onnx"), b"x").expect("write");
        std::fs::write(d.join("lexicon.txt"), b"x").expect("write");
        std::fs::write(d.join("tokens.txt"), b"x").expect("write");
        assert_eq!(VctkPaths::from_dir(&d), Err(EngineError::ModelMissing));
        std::fs::write(d.join("vits-vctk.onnx"), b"x").expect("write");
        assert!(VctkPaths::from_dir(&d).is_ok());
        // 允许丢弃：测试临时目录清理，失败不影响断言。
        let _ = std::fs::remove_dir_all(&d);
    }
}
