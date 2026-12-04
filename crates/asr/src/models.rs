//! 模型目录定位（纯文件系统，只读，不下载）。
//!
//! 根目录由调用方给出：应用侧用 `ptt_models::ModelStore::model_path(id)`（压缩包型模型返回安装目录），
//! 开发/测试用 `.cache/models`。sherpa 压缩包解压后顶层目录名带日期后缀，故按前缀匹配。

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

/// 模型文件路径，分两组：
/// - **旁听必需集**：VAD（silero）+ 定稿识别（SenseVoice）。缺任一项 `locate` 返回错误，旁听起不来。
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

fn find_dir(root: &Path, prefix: &str) -> Option<PathBuf> {
    let mut hits: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix))
        })
        .collect();
    hits.sort();
    hits.pop() // 多个版本时取字典序最新
}

/// 同 [`find_dir`]，但 `preferred`（清单条目的目录名）存在时优先它：同一前缀下留了两份解压目录
/// （如换权重后旧的没删）时，字典序更大的旧版本会盖过清单里的现装版本；以清单为准。
fn find_dir_pref(root: &Path, prefix: &str, preferred: Option<&str>) -> Option<PathBuf> {
    if let Some(name) = preferred {
        if name.starts_with(prefix) {
            let p = root.join(name);
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    find_dir(root, prefix)
}

impl SherpaModelPaths {
    /// 在 `root` 下定位已解压的模型；缺失项汇总在错误里（含启用步骤）。
    pub fn locate(root: &Path) -> Result<Self, AsrError> {
        Self::locate_preferring(root, None)
    }

    /// 同 [`Self::locate`]，`preferred_sense_voice` 给清单里现装 `asr` 的目录名：多版本共存时以它为准
    /// （字典序不可靠，换到名字更早的权重后会选错，见 `spec/models-manifest.json` 的 `asr`）。
    pub fn locate_preferring(
        root: &Path,
        preferred_sense_voice: Option<&str>,
    ) -> Result<Self, AsrError> {
        let mut missing: Vec<String> = Vec::new();
        let mut need = |p: PathBuf| {
            if !p.is_file() {
                missing.push(p.display().to_string());
            }
            p
        };
        let vad_model = need(root.join("silero_vad.onnx"));
        let sv = find_dir_pref(root, "sherpa-onnx-sense-voice", preferred_sense_voice)
            .unwrap_or_else(|| root.join("<sense-voice 目录>"));
        let paths_required = (
            vad_model,
            need(sv.join("model.int8.onnx")),
            need(sv.join("tokens.txt")),
        );
        // 可选集：整组齐全才算有；缺文件只记名字。
        let mut optional_missing: Vec<&'static str> = Vec::new();
        let stream = find_dir(root, "sherpa-onnx-x-asr").and_then(|st| {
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
        let punct_model = find_dir(root, "sherpa-onnx-punct")
            .map(|d| d.join("model.int8.onnx"))
            .filter(|p| p.is_file());
        if punct_model.is_none() {
            optional_missing.push("punct");
        }
        let paths = Self {
            vad_model: paths_required.0,
            sense_voice_model: paths_required.1,
            sense_voice_tokens: paths_required.2,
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
    fn locate_reports_missing_and_finds_complete_set() {
        let root = std::env::temp_dir().join(format!("ptt-asr-models-{}", std::process::id()));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        // 允许丢弃：测试夹具准备，失败会在后续断言中暴露
        let _ = std::fs::create_dir_all(&root);
        assert!(SherpaModelPaths::locate(&root).is_err());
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
        ] {
            touch(&root.join(f));
        }
        let p = SherpaModelPaths::locate(&root);
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        let p = p.unwrap();
        assert!(p.stream.is_some() && p.punct_model.is_some() && p.optional_missing.is_empty());
    }

    /// V2-01 回归：轻量包未拉 asr_stream（或 C 档清单里根本没有）时，旁听必需集（VAD+SenseVoice）齐全就应通过。
    #[test]
    fn locate_passes_without_optional_stream_and_punct_models() {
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
        let p = SherpaModelPaths::locate(&root);
        // 流式目录存在但文件不全：同样只算“可选缺失”。
        touch(&root.join("sherpa-onnx-x-asr-480ms-2026/encoder.int8.onnx"));
        let p2 = SherpaModelPaths::locate(&root);
        // 必需集缺 VAD：仍然失败。
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_file(root.join("silero_vad.onnx"));
        let p3 = SherpaModelPaths::locate(&root);
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        for p in [p.unwrap(), p2.unwrap()] {
            assert!(p.stream.is_none() && p.punct_model.is_none());
            assert_eq!(p.optional_missing, vec!["asr_stream", "punct"]);
        }
        assert!(p3.is_err(), "必需集缺失仍须报错");
    }

    /// 换权重后旧目录仍在（名字字典序更大）时，以清单里的现装目录为准，不能靠字典序。
    #[test]
    fn preferred_sense_voice_dir_wins_over_the_lexicographically_later_one() {
        let root = std::env::temp_dir().join(format!("ptt-asr-models-pref-{}", std::process::id()));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        for f in [
            "silero_vad.onnx",
            "sherpa-onnx-sense-voice-old-2025/model.int8.onnx",
            "sherpa-onnx-sense-voice-old-2025/tokens.txt",
            "sherpa-onnx-sense-voice-new-2024/model.int8.onnx",
            "sherpa-onnx-sense-voice-new-2024/tokens.txt",
        ] {
            touch(&root.join(f));
        }
        // 不指定：仍是字典序最新（旧行为）
        let p = SherpaModelPaths::locate(&root).unwrap();
        assert!(p
            .sense_voice_model
            .starts_with(root.join("sherpa-onnx-sense-voice-old-2025")));
        // 指定清单目录：即使字典序更早也选它
        let p =
            SherpaModelPaths::locate_preferring(&root, Some("sherpa-onnx-sense-voice-new-2024"))
                .unwrap();
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        assert!(p
            .sense_voice_model
            .starts_with(root.join("sherpa-onnx-sense-voice-new-2024")));
    }
}
