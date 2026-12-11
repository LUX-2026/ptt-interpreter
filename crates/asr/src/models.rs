//! 模型目录定位（纯文件系统，只读，不下载）。
//!
//! 调用方给出每个成员的**精确路径**（生产侧由 `ModelRoots::resolve_member` + 清单 `artifact.name`
//! 得到；开发/测试用 `.cache/models`），本模块只校验，不再扫描根目录猜版本。

use std::path::{Path, PathBuf};

use crate::AsrError;

/// 流式草稿识别（x-asr zipformer）的 5 个文件。**可选**：轻量包未拉取、C 档 x86 清单里没有时整组缺失，
/// 不影响旁听启动（V2-01）。
#[derive(Debug, Clone)]
pub struct StreamModelPaths {
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
    pub bpe: PathBuf,
}

/// 四个成员的位置（调用方按清单 `artifact.name` 精确给出）：vad 是文件，其余是目录。
#[derive(Debug, Clone, Copy)]
pub struct SherpaModelDirs<'a> {
    pub vad: &'a Path,
    pub asr: &'a Path,
    pub asr_stream: Option<&'a Path>,
    pub punct: Option<&'a Path>,
}

/// 模型文件路径，分两组：
/// - **旁听必需集**：VAD（silero）+ 定稿识别（SenseVoice）。缺任一项 `from_dirs` 返回错误，旁听起不来。
/// - **可选集**：流式草稿（`stream`）与标点（`punct_model`）。缺失只记在 `optional_missing`（调用方打 info），不阻止启动。
#[derive(Debug, Clone)]
pub struct SherpaModelPaths {
    pub vad_model: PathBuf,
    pub sense_voice_model: PathBuf,
    pub sense_voice_tokens: PathBuf,
    pub stream: Option<StreamModelPaths>,
    pub punct_model: Option<PathBuf>,
    /// 缺失的可选模型名（`asr_stream` / `punct`），供调用方记 info 日志。
    pub optional_missing: Vec<&'static str>,
}

impl SherpaModelPaths {
    /// 按调用方给出的四个精确成员路径校验；缺失项汇总在错误里（含启用步骤）。
    ///
    /// 不做目录前缀扫描：同一根下即使有名字更接近/字典序更大的旧目录，也只认这里给出的位置。
    pub fn from_dirs(dirs: SherpaModelDirs<'_>) -> Result<Self, AsrError> {
        let mut missing: Vec<String> = Vec::new();
        let mut need = |p: PathBuf| {
            if !p.is_file() {
                missing.push(p.display().to_string());
            }
            p
        };
        let vad_model = need(dirs.vad.to_path_buf());
        let sense_voice_model = need(dirs.asr.join("model.int8.onnx"));
        let sense_voice_tokens = need(dirs.asr.join("tokens.txt"));
        // 可选集：整组齐全才算有；缺文件只记名字。
        let mut optional_missing: Vec<&'static str> = Vec::new();
        let stream = dirs.asr_stream.and_then(|st| {
            let s = StreamModelPaths {
                encoder: st.join("encoder.int8.onnx"),
                decoder: st.join("decoder.onnx"),
                joiner: st.join("joiner.int8.onnx"),
                tokens: st.join("tokens.txt"),
                bpe: st.join("bpe.model"),
            };
            [&s.encoder, &s.decoder, &s.joiner, &s.tokens, &s.bpe]
                .iter()
                .all(|p| p.is_file())
                .then_some(s)
        });
        if stream.is_none() {
            optional_missing.push("asr_stream");
        }
        // 标点目录按清单 `marker_files`（model.int8.onnx + tokens.json）判定齐全；
        // 缺任一文件都当作“可选缺失”，不把半套目录交给引擎。
        let punct_model = dirs
            .punct
            .filter(|d| d.join("model.int8.onnx").is_file() && d.join("tokens.json").is_file())
            .map(|d| d.join("model.int8.onnx"));
        if punct_model.is_none() {
            optional_missing.push("punct");
        }
        let paths = Self {
            vad_model,
            sense_voice_model,
            sense_voice_tokens,
            stream,
            punct_model,
            optional_missing,
        };
        if missing.is_empty() {
            Ok(paths)
        } else {
            Err(AsrError::ModelUnavailable(format!(
                "缺少模型文件（先 `bash scripts/fetch-models.sh` 并解压 .tar.bz2）: {}",
                missing.join(", ")
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        if let Some(d) = p.parent() {
            // 允许丢弃：测试夹具准备，失败会在后续断言中暴露
            let _ = std::fs::create_dir_all(d);
        }
        // 允许丢弃：测试夹具准备，失败会在后续断言中暴露
        let _ = std::fs::write(p, b"x");
    }

    #[test]
    fn from_dirs_reports_missing_and_finds_complete_set() {
        let root = std::env::temp_dir().join(format!("ptt-asr-models-{}", std::process::id()));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        // 允许丢弃：测试夹具准备，失败会在后续断言中暴露
        let _ = std::fs::create_dir_all(&root);
        let vad = root.join("silero_vad.onnx");
        let asr = root.join("sherpa-onnx-sense-voice-x-2025");
        let stream = root.join("sherpa-onnx-x-asr-480ms-2026");
        let punct = root.join("sherpa-onnx-punct-ct-2024");
        assert!(SherpaModelPaths::from_dirs(SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: Some(&stream),
            punct: Some(&punct),
        })
        .is_err());
        for f in [
            "silero_vad.onnx",
            "sherpa-onnx-sense-voice-x-2025/model.int8.onnx",
            "sherpa-onnx-sense-voice-x-2025/tokens.txt",
            "sherpa-onnx-x-asr-480ms-2026/encoder.int8.onnx",
            "sherpa-onnx-x-asr-480ms-2026/decoder.onnx",
            "sherpa-onnx-x-asr-480ms-2026/joiner.int8.onnx",
            "sherpa-onnx-x-asr-480ms-2026/tokens.txt",
            "sherpa-onnx-x-asr-480ms-2026/bpe.model",
            "sherpa-onnx-punct-ct-2024/model.int8.onnx",
            "sherpa-onnx-punct-ct-2024/tokens.json",
        ] {
            touch(&root.join(f));
        }
        let p = SherpaModelPaths::from_dirs(SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: Some(&stream),
            punct: Some(&punct),
        });
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        let p = p.unwrap();
        assert!(p.stream.is_some() && p.punct_model.is_some() && p.optional_missing.is_empty());
        assert_eq!(p.sense_voice_model, asr.join("model.int8.onnx"));
        assert_eq!(p.punct_model, Some(punct.join("model.int8.onnx")));
    }

    /// V2-01 回归：轻量包未拉 asr_stream（或 C 档清单里根本没有）时，旁听必需集（VAD+SenseVoice）齐全就应通过。
    #[test]
    fn from_dirs_passes_without_optional_stream_and_punct_models() {
        let root = std::env::temp_dir().join(format!("ptt-asr-models-opt-{}", std::process::id()));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        for f in [
            "silero_vad.onnx",
            "sherpa-onnx-sense-voice-x-2025/model.int8.onnx",
            "sherpa-onnx-sense-voice-x-2025/tokens.txt",
        ] {
            touch(&root.join(f));
        }
        let vad = root.join("silero_vad.onnx");
        let asr = root.join("sherpa-onnx-sense-voice-x-2025");
        let stream = root.join("sherpa-onnx-x-asr-480ms-2026");
        let punct = root.join("sherpa-onnx-punct-ct-2024");
        let p = SherpaModelPaths::from_dirs(SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: None,
            punct: None,
        });
        // 流式目录存在但文件不全：同样只算“可选缺失”。
        touch(&root.join("sherpa-onnx-x-asr-480ms-2026/encoder.int8.onnx"));
        let p2 = SherpaModelPaths::from_dirs(SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: Some(&stream),
            punct: Some(&punct),
        });
        // 必需集缺 VAD：仍然失败。
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_file(root.join("silero_vad.onnx"));
        let p3 = SherpaModelPaths::from_dirs(SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: None,
            punct: None,
        });
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        for p in [p.unwrap(), p2.unwrap()] {
            assert!(p.stream.is_none() && p.punct_model.is_none());
            assert_eq!(p.optional_missing, vec!["asr_stream", "punct"]);
        }
        assert!(p3.is_err(), "必需集缺失仍须报错");
    }

    /// 同一根下即使有同前缀、字典序更大的完整诱饵目录，也只认调用方给出的精确成员路径。
    #[test]
    fn exact_dirs_win_over_lookalike_directories() {
        let root = std::env::temp_dir().join(format!("ptt-asr-models-pref-{}", std::process::id()));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        let vad = root.join("silero_vad.onnx");
        let asr = root.join("sherpa-onnx-sense-voice-new-2024");
        let stream = root.join("sherpa-onnx-x-asr-new-2024");
        let punct = root.join("sherpa-onnx-punct-new-2024");
        for f in [
            "silero_vad.onnx",
            "sherpa-onnx-sense-voice-new-2024/model.int8.onnx",
            "sherpa-onnx-sense-voice-new-2024/tokens.txt",
            "sherpa-onnx-x-asr-new-2024/encoder.int8.onnx",
            "sherpa-onnx-x-asr-new-2024/decoder.onnx",
            "sherpa-onnx-x-asr-new-2024/joiner.int8.onnx",
            "sherpa-onnx-x-asr-new-2024/tokens.txt",
            "sherpa-onnx-x-asr-new-2024/bpe.model",
            "sherpa-onnx-punct-new-2024/model.int8.onnx",
            "sherpa-onnx-punct-new-2024/tokens.json",
        ] {
            touch(&root.join(f));
        }
        // 诱饵：字典序更大的同前缀完整目录。
        for f in [
            "sherpa-onnx-sense-voice-old-2025/model.int8.onnx",
            "sherpa-onnx-sense-voice-old-2025/tokens.txt",
            "sherpa-onnx-x-asr-old-2025/encoder.int8.onnx",
            "sherpa-onnx-x-asr-old-2025/decoder.onnx",
            "sherpa-onnx-x-asr-old-2025/joiner.int8.onnx",
            "sherpa-onnx-x-asr-old-2025/tokens.txt",
            "sherpa-onnx-x-asr-old-2025/bpe.model",
            "sherpa-onnx-punct-old-2025/model.int8.onnx",
        ] {
            touch(&root.join(f));
        }
        let p = SherpaModelPaths::from_dirs(SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: Some(&stream),
            punct: Some(&punct),
        })
        .unwrap();
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(p.sense_voice_model, asr.join("model.int8.onnx"));
        assert_eq!(
            p.stream.map(|s| s.encoder),
            Some(stream.join("encoder.int8.onnx"))
        );
        assert_eq!(p.punct_model, Some(punct.join("model.int8.onnx")));
    }
}
