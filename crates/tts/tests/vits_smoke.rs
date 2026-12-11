//! 真实模型合成冒烟（Melo / VCTK，sherpa-onnx）。需要本地模型；缺模型时跳过并打印说明。
//!
//! 运行：
//! ```bash
//! cargo nextest run -p ptt-tts --features sherpa --test vits_smoke --no-capture
//! # 或自定义模型目录：
//! PTT_TTS_MELO_DIR=... PTT_TTS_VCTK_DIR=... cargo test -p ptt-tts --features sherpa --test vits_smoke -- --nocapture
//! ```
#![cfg(feature = "sherpa")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::time::Instant;

use ptt_tts::engine::{MeloEngine, MeloPaths, SynthRequest, TtsEngine, VctkEngine, VctkPaths};

fn dir_from_env_or(var: &str, rel: &str) -> Option<PathBuf> {
    let p = std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel));
    p.is_dir().then_some(p)
}

fn req(text: &str, lang: &str, voice: Option<&str>) -> SynthRequest {
    SynthRequest {
        text: text.into(),
        lang: lang.into(),
        voice: voice.map(str::to_string),
        speed: 1.0,
    }
}

#[test]
fn melo_synthesizes_chinese_english_mixed() {
    let Some(dir) = dir_from_env_or(
        "PTT_TTS_MELO_DIR",
        "../../.cache/models/vits-melo-tts-zh_en",
    ) else {
        eprintln!("skip: melo 模型目录不存在（设置 PTT_TTS_MELO_DIR 可指定）");
        return;
    };
    let paths = MeloPaths::from_dir(&dir).expect("melo 模型文件齐");
    let t0 = Instant::now();
    let engine = MeloEngine::new(&paths, 4).expect("加载 melo");
    let load = t0.elapsed();
    let t1 = Instant::now();
    let audio = engine
        .synth(&req("你好，我们开始今天的会议。", "zh", None))
        .expect("合成中文");
    let first = t1.elapsed();
    assert!(!audio.samples.is_empty());
    eprintln!(
        "melo: sample_rate={} samples={} load={:?} first={:?} audio_ms={}",
        audio.sample_rate,
        audio.samples.len(),
        load,
        first,
        audio.duration_ms()
    );
    assert_eq!(audio.sample_rate, 44_100, "melo 原生 44.1kHz");
    let mixed = engine
        .synth(&req("我们讨论 GPU 和 AI 的 budget。", "zh", None))
        .expect("中英混读");
    assert!(!mixed.samples.is_empty());
}

#[test]
fn vctk_synthesizes_english_with_verified_speakers() {
    let Some(dir) = dir_from_env_or(
        "PTT_TTS_VCTK_DIR",
        "../../.cache/models-probe/vctk-archive/vits-vctk",
    ) else {
        eprintln!("skip: vctk 模型目录不存在（设置 PTT_TTS_VCTK_DIR 可指定）");
        return;
    };
    let paths = VctkPaths::from_dir(&dir).expect("vctk 模型文件齐（官方归档形态）");
    let t0 = Instant::now();
    let engine = VctkEngine::new(&paths, 4).expect("加载 vctk");
    let load = t0.elapsed();
    let t1 = Instant::now();
    let audio = engine
        .synth(&req(
            "Hello everyone, let's start today's meeting.",
            "en",
            Some("p259"),
        ))
        .expect("合成英文 p259");
    let first = t1.elapsed();
    assert!(!audio.samples.is_empty());
    eprintln!(
        "vctk: sample_rate={} samples={} load={:?} first={:?} audio_ms={} num_speakers={}",
        audio.sample_rate,
        audio.samples.len(),
        load,
        first,
        audio.duration_ms(),
        engine_num_speakers(&paths)
    );
    assert_eq!(audio.sample_rate, 22_050, "vctk 原生 22.05kHz");
    for sid in ["p254", "p330"] {
        let a = engine
            .synth(&req("This is a speaker check.", "en", Some(sid)))
            .expect("已验证男声应能合成");
        assert!(!a.samples.is_empty(), "{sid}");
    }
}

/// 仅用于报告：从 sherpa 读 speaker 数（引擎内部不暴露）。
fn engine_num_speakers(paths: &VctkPaths) -> i32 {
    use sherpa_onnx::{
        OfflineTts, OfflineTtsConfig, OfflineTtsModelConfig, OfflineTtsVitsModelConfig,
    };
    let s = |p: &std::path::Path| Some(p.to_string_lossy().into_owned());
    let cfg = OfflineTtsConfig {
        model: OfflineTtsModelConfig {
            vits: OfflineTtsVitsModelConfig {
                model: s(&paths.model),
                lexicon: s(&paths.lexicon),
                tokens: s(&paths.tokens),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    OfflineTts::create(&cfg).map_or(-1, |t| t.num_speakers())
}
