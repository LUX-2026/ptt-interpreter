//! 真实 CAM++（sherpa-onnx）冒烟：维度、确定性、过短片段行为（T-0027 核实项）。需要模型，默认忽略。
//!   `cargo test -p ptt-diar --features sherpa --test sherpa_real -- --ignored --nocapture`
//! 模型位置：`PTT_MODELS_DIR`（默认 `.cache/models`）下的 `3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx`；
//! 首次编译需预编译静态库：设 `SHERPA_ONNX_ARCHIVE_DIR`（见 scripts/fetch-sherpa-libs.sh「sherpa-onnx 静态库」）。
//! 缺模型则 skip 并提示 `bash scripts/fetch-models.sh`。

#![cfg(feature = "sherpa")]

use std::error::Error;
use std::path::{Path, PathBuf};

use ptt_diar::{EmbeddingExtractor, SherpaCamPlus};

const MODEL: &str = "3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx";

/// 确定性“类语音”信号：基频 + 谐波 + 慢包络（够模型出一个有限、非零的嵌入，不代表真实说话人）。
fn synth(secs: f32) -> Vec<f32> {
    let n = (16_000.0 * secs) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / 16_000.0;
            let env = 0.5 + 0.5 * (2.0 * std::f32::consts::PI * 3.0 * t).sin();
            let f0 = 140.0 + 20.0 * (2.0 * std::f32::consts::PI * 0.7 * t).sin();
            let ph = 2.0 * std::f32::consts::PI * f0 * t;
            0.3 * env * (ph.sin() + 0.5 * (2.0 * ph).sin() + 0.25 * (3.0 * ph).sin())
        })
        .collect()
}

#[test]
#[ignore = "需要 CAM++ 模型；见文件头"]
fn campp_dim_determinism_and_short() -> Result<(), Box<dyn Error>> {
    let root = std::env::var("PTT_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.cache/models"));
    let model = root.join(MODEL);
    if !model.is_file() {
        eprintln!(
            "SKIP: 缺 {}。下一步：bash scripts/fetch-models.sh",
            model.display()
        );
        return Ok(());
    }
    let mut ex = SherpaCamPlus::new(&model, 2)?;
    assert_eq!(ex.dim(), 192, "CAM++ 嵌入维度应为 192");
    let pcm = synth(2.0);
    let mut a = vec![0.0f32; 192];
    let mut b = vec![0.0f32; 192];
    ex.extract_into(&pcm, &mut a)?;
    ex.extract_into(&pcm, &mut b)?;
    assert!(a.iter().all(|x| x.is_finite()) && a.iter().any(|x| *x != 0.0));
    let diff = a
        .iter()
        .zip(&b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0f32, f32::max);
    assert!(diff < 1e-4, "同一输入应得到同一嵌入（最大差 {diff}）");
    // 空输入：sherpa 的 is_ready 为假 → TooShort（短到几毫秒仍 ready，最短时长由上层 min_embed_secs=0.8s 把关）。
    assert!(ex.extract_into(&[], &mut a).is_err());
    Ok(())
}
