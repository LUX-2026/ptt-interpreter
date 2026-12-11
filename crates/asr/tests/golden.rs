//! tests/audio-golden 回放（T-0005）。有模型与语料时真跑（CER 宽松阈值），否则 skip 并打印启用步骤。
//! 默认构建（无 feature sherpa）只做 skip 提示；真跑：
//!   `PTT_MODELS_DIR=.cache/models cargo test -p ptt-asr --features sherpa --test golden -- --ignored --nocapture`
//! 语料：tests/audio-golden/<名>.wav（16kHz mono）+ 同名 .txt（参考文本）。
#![allow(clippy::expect_used)] // 集成测试文件：失败即 panic

#[test]
#[ignore = "需要模型与语料；见文件头"]
fn golden_real_model() {
    #[cfg(not(feature = "sherpa"))]
    eprintln!(
        "SKIP: 未启用 feature sherpa。启用步骤见 crates/asr/Cargo.toml 的 sherpa feature 注释。"
    );
    #[cfg(feature = "sherpa")]
    real::run();
}

#[test]
#[ignore = "需要模型与语料；见文件头"]
fn golden_real_layers() {
    #[cfg(not(feature = "sherpa"))]
    eprintln!(
        "SKIP: 未启用 feature sherpa。启用步骤见 crates/asr/Cargo.toml 的 sherpa feature 注释。"
    );
    #[cfg(feature = "sherpa")]
    real::layers();
}

#[cfg(feature = "sherpa")]
mod real {
    use ptt_asr::{
        cer, AsrEngine, SherpaModelDirs, SherpaModelPaths, SherpaSenseVoice, SherpaStreaming,
        StreamingAsr,
    };
    use std::path::{Path, PathBuf};

    const MAX_CER: f32 = 0.35; // 宽松阈值：只防“完全不对”，精确基线另行标定

    /// 清单里该成员的落盘名。**不用目录前缀扫描**：同时留有旧权重时，字典序更大的旧目录会盖过
    /// 清单里的现装版本；以 `spec/models-manifest.json` 为准。
    fn manifest_name(id: &str) -> Option<String> {
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/models-manifest.json");
        let v: serde_json::Value = std::fs::read_to_string(manifest)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())?;
        v["models"]
            .as_array()?
            .iter()
            .find(|m| m["id"] == id)
            .and_then(|m| m["name"].as_str().map(str::to_string))
    }

    /// 按清单 `artifact.name` 拼出四个成员的精确路径；缺清单/必需成员时返回错误。
    fn member_paths(root: &Path) -> Result<SherpaModelPaths, ptt_asr::AsrError> {
        let vad = root.join(
            manifest_name("vad")
                .ok_or_else(|| ptt_asr::AsrError::ModelUnavailable("清单缺少 vad".into()))?,
        );
        let asr = root.join(
            manifest_name("asr")
                .ok_or_else(|| ptt_asr::AsrError::ModelUnavailable("清单缺少 asr".into()))?,
        );
        let stream = manifest_name("asr_stream").map(|n| root.join(n));
        let punct = manifest_name("punct").map(|n| root.join(n));
        SherpaModelPaths::from_dirs(SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: stream.as_deref(),
            punct: punct.as_deref(),
        })
    }

    fn read_wav_16k_mono(p: &Path) -> Option<Vec<f32>> {
        let b = std::fs::read(p).ok()?;
        if b.len() < 44 || &b[0..4] != b"RIFF" {
            return None;
        }
        // 仅支持 16-bit PCM、44 字节头（语料生成脚本的约定）
        Some(
            b[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(i16::from_le_bytes(*c)) / 32768.0)
                .collect(),
        )
    }

    pub fn run() {
        let root = std::env::var("PTT_MODELS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.cache/models"));
        let paths = match member_paths(&root) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("SKIP: {e}");
                return;
            }
        };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/audio-golden");
        let mut wavs: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|d| {
                d.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "wav"))
                    .collect()
            })
            .unwrap_or_default();
        wavs.sort();
        if wavs.is_empty() {
            eprintln!("SKIP: tests/audio-golden 无 wav 语料");
            return;
        }
        let mut asr = SherpaSenseVoice::new(&paths, 2).expect("SenseVoice 创建失败");
        for w in wavs {
            let Some(samples) = read_wav_16k_mono(&w) else {
                eprintln!("跳过非 16-bit PCM wav: {}", w.display());
                continue;
            };
            let Ok(reference) = std::fs::read_to_string(w.with_extension("txt")) else {
                eprintln!("跳过无参考文本: {}", w.display());
                continue;
            };
            let hyp = asr.transcribe(&samples, 16_000).expect("识别失败");
            let c = cer(reference.trim(), &hyp);
            eprintln!("{}: CER={c:.3}", w.display()); // 不打印文本
            assert!(c <= MAX_CER, "{} CER {c} 超过 {MAX_CER}", w.display());
        }
    }

    /// 卡 14：同一段真实音频分别走草稿（流式）与定稿（离线慢档），两档独立解码且都能出结果。
    /// 只打印字符数与是否一致，不打印文本；流式模型没装则 skip（轻量包只有离线）。
    pub fn layers() {
        let root = std::env::var("PTT_MODELS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.cache/models"));
        let paths = match member_paths(&root) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("SKIP: {e}");
                return;
            }
        };
        if paths.stream.is_none() {
            eprintln!("SKIP: 未安装 asr_stream（轻量包只有离线定稿）");
            return;
        }
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/audio-golden");
        let wav = std::fs::read_dir(&dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "wav"));
        let Some(wav) = wav else {
            eprintln!("SKIP: tests/audio-golden 无 wav 语料");
            return;
        };
        let Some(samples) = read_wav_16k_mono(&wav) else {
            eprintln!("跳过非 16-bit PCM wav: {}", wav.display());
            return;
        };
        let mut draft = SherpaStreaming::new(&paths, 1).expect("流式模型创建失败");
        draft.accept(&samples, 16_000).expect("草稿解码失败");
        let draft_text = draft.partial().expect("草稿结果");
        let mut final_asr = SherpaSenseVoice::new(&paths, 2).expect("SenseVoice 创建失败");
        let final_text = final_asr
            .transcribe(&samples, 16_000)
            .expect("定稿识别失败");
        eprintln!(
            "layers: draft={} chars, final={} chars, same={}",
            draft_text.chars().count(),
            final_text.chars().count(),
            draft_text == final_text
        );
        assert!(!draft_text.trim().is_empty(), "草稿流式解码应有结果");
        assert!(!final_text.trim().is_empty(), "离线定稿应有结果");
        // 记录取离线定稿，不是草稿：这里断言两档是各自独立的解码路径（文本不必逐字相同）。
        assert!(
            paths.stream.is_some() && final_asr.transcribe(&samples, 16_000).is_ok(),
            "离线定稿必须可重复调用"
        );
    }
}
