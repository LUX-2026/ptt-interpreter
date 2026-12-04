//! 引擎内置语种标签（09c）：真模型下验证 **FFI 通路与能力位**，不验证语种判定的业务映射（那在 app 层）。
//!
//! 真跑（需模型，缺模型时 skip；路径给仓库根下的 `.cache/models` 绝对路径）：
//!   `PTT_MODELS_DIR=$PWD/.cache/models cargo test -p ptt-asr --features sherpa --test lid -- --ignored --nocapture`
//!
//! 断言什么、为什么：
//! - `lid=true` 且 `language=auto` → 结果 JSON 的 `lang` 能被读出来（非空），且**同一次 decode** 就得到文本
//!   （`transcribe` 与 `transcribe_labeled().text` 一致，不重复解码）。
//! - `lid=false`（模型能力位 `capabilities.lid:false`）→ 相同音频不报标签。
//! - 固定语种（`language=zh`）→ 即便 `lid=true` 也不报（那是输入回显，不是检测）。
//! - 固定夹具 `tests/audio-golden/lid/{zh,en}.wav`（16k）→ 标签分别是 `zh`/`en`，且文本 CER 不劣于夹具参考
//!   （模型自带的 `test_wavs` 只打印实测标签供换权重核对，不断言具体值）。
#![allow(clippy::expect_used)] // 集成测试文件：失败即 panic

#[test]
#[ignore = "需要真模型；见文件头"]
fn golden_real_lid_plumbing() {
    #[cfg(not(feature = "sherpa"))]
    eprintln!(
        "SKIP: 未启用 feature sherpa。启用步骤见 crates/asr/Cargo.toml 的 sherpa feature 注释。"
    );
    #[cfg(feature = "sherpa")]
    real::run();
}

/// 固定夹具（`tests/audio-golden/lid/`）：中文/英文各一句，标签必须是 zh/en，且文本不回退。
#[test]
#[ignore = "需要真模型；见文件头"]
fn golden_real_lid_fixtures_report_the_right_language() {
    #[cfg(not(feature = "sherpa"))]
    eprintln!(
        "SKIP: 未启用 feature sherpa。启用步骤见 crates/asr/Cargo.toml 的 sherpa feature 注释。"
    );
    #[cfg(feature = "sherpa")]
    real::run_fixtures();
}

#[cfg(feature = "sherpa")]
mod real {
    use ptt_asr::{AsrEngine, SherpaModelPaths, SherpaSenseVoice};
    use std::path::{Path, PathBuf};

    /// 只定位 SenseVoice（本测试不用 VAD，`locate` 却要求 silero_vad.onnx；这里直接组路径，缺模型时 skip）。
    /// 目录以 `spec/models-manifest.json` 里 `asr` 条目的名字为准：换权重后旧解压目录还在时，字典序会选错。
    fn sense_voice_paths(root: &Path) -> Option<SherpaModelPaths> {
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/models-manifest.json");
        let want: Option<String> = std::fs::read_to_string(manifest)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| {
                v["models"].as_array()?.iter().find_map(|m| {
                    (m["id"] == "asr").then(|| m["name"].as_str().map(str::to_string))?
                })
            });
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("sherpa-onnx-sense-voice"))
            })
            .collect();
        dirs.sort();
        let dir = want
            .map(|n| root.join(n))
            .filter(|p| p.is_dir())
            .or_else(|| dirs.pop())?;
        let (model, tokens) = (dir.join("model.int8.onnx"), dir.join("tokens.txt"));
        if !model.is_file() || !tokens.is_file() {
            return None;
        }
        Some(SherpaModelPaths {
            vad_model: root.join("silero_vad.onnx"),
            sense_voice_model: model,
            sense_voice_tokens: tokens,
            stream: None,
            punct_model: None,
            optional_missing: Vec::new(),
        })
    }

    fn read_wav_16k_mono(p: &Path) -> Option<Vec<f32>> {
        let b = std::fs::read(p).ok()?;
        if b.len() < 44 || &b[0..4] != b"RIFF" {
            return None;
        }
        // 仅支持 16-bit PCM、44 字节头（模型自带 test_wavs 的约定）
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
        let paths = match sense_voice_paths(&root) {
            Some(p) => p,
            None => {
                eprintln!(
                    "SKIP: {} 下没有解压好的 SenseVoice（model.int8.onnx + tokens.txt）",
                    root.display()
                );
                return;
            }
        };
        let wavs_dir = paths
            .sense_voice_model
            .parent()
            .map(|d| d.join("test_wavs"))
            .expect("模型路径有父目录");
        let cases: Vec<(&str, PathBuf)> = ["zh", "en"]
            .iter()
            .map(|n| (*n, wavs_dir.join(format!("{n}.wav"))))
            .filter(|(_, p)| p.is_file())
            .collect();
        if cases.is_empty() {
            eprintln!("SKIP: 模型目录里没有 test_wavs/zh.wav、en.wav");
            return;
        }

        // ① auto + 能力位可用 → 文本与标签来自同一次 decode。
        let mut labeled =
            SherpaSenseVoice::new_with_opts(&paths, 2, None, true, true).expect("create");
        let mut raw = SherpaSenseVoice::new_with_opts(&paths, 2, None, true, true).expect("create");
        // ② auto + 能力位不可用 → 不报标签。
        let mut gated =
            SherpaSenseVoice::new_with_opts(&paths, 2, None, true, false).expect("create");
        // ③ 固定语种 → 即便能力位可用也不报（输入回显）。
        let mut fixed =
            SherpaSenseVoice::new_with_opts(&paths, 2, Some("zh"), true, true).expect("create");

        for (name, path) in &cases {
            let Some(pcm) = read_wav_16k_mono(path) else {
                eprintln!("SKIP {name}: 读不出 16-bit PCM");
                continue;
            };
            let t = labeled
                .transcribe_labeled(&pcm, 16_000)
                .expect("labeled transcribe");
            assert!(!t.text.trim().is_empty(), "{name}: 应有正文");
            let again = raw.transcribe(&pcm, 16_000).expect("plain transcribe");
            assert_eq!(t.text, again, "{name}: 同一次 decode 的文本应一致");
            let lang = t.lang.as_deref().expect("lid=true 时应报标签");
            eprintln!(
                "{}: lang={lang}（实测；换权重时核对是否与本段音频相符）",
                name
            );

            let g = gated
                .transcribe_labeled(&pcm, 16_000)
                .expect("gated transcribe");
            assert_eq!(g.text, t.text, "{name}: 只挡标签，不挡文本");
            assert_eq!(g.lang, None, "{name}: 能力位 lid=false 时不得报标签");

            let f = fixed
                .transcribe_labeled(&pcm, 16_000)
                .expect("fixed transcribe");
            assert_eq!(f.lang, None, "{name}: 固定语种时不得报标签（回显不是检测）");
        }
    }

    /// 固定夹具（入 git）：`tests/audio-golden/lid/{zh,en}.wav` 是 16k/单声道/16-bit，
    /// 由 `tests/audio-golden/m3a_zh_request.wav` 与 `tests/fixtures/synthetic/en_0_A.wav` 线性重采样后截取前 5 秒。
    /// 断言标签 zh/en + 文本 CER 不超过 0.35（防换权重后识别明显回退；现权重实测 zh≈0.06、en≈0.11）。
    pub fn run_fixtures() {
        let root = std::env::var("PTT_MODELS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.cache/models"));
        let Some(paths) = sense_voice_paths(&root) else {
            eprintln!("SKIP: {} 下没有解压好的 SenseVoice", root.display());
            return;
        };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/audio-golden/lid");
        let cases = [
            ("zh", "请在明天会议开始之前把报告发给我", dir.join("zh.wav")),
            (
                "en",
                "Please send the report before the meeting starts tomorrow",
                dir.join("en.wav"),
            ),
        ];
        let mut eng = SherpaSenseVoice::new_with_opts(&paths, 2, None, true, true).expect("create");
        for (name, expected, path) in cases {
            assert!(
                path.is_file(),
                "缺夹具 {}（见 tests/audio-golden/README.md）",
                path.display()
            );
            let pcm = read_wav_16k_mono(&path).expect("读夹具 wav");
            let t = eng.transcribe_labeled(&pcm, 16_000).expect("transcribe");
            let lang = t.lang.as_deref().expect("应有语种标签");
            assert!(lang.contains(name), "{name}: 标签应含 {name}，实测 {lang}");
            let score = ptt_asr::cer(expected, &t.text);
            eprintln!("{name}: lang={lang} cer={score:.3}（夹具断言上限 0.35）");
            assert!(
                score <= 0.35,
                "{name}: 识别较夹具参考明显回退（cer={score:.3}）"
            );
        }
    }
}
