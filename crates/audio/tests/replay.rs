//! 合成音频回放：能量 VAD → Segmenter，验证停顿切分与 15s 强切（无模型、无联网）。

use ptt_audio::{Segmenter, VadConfig, VadEngine, VadError};

struct EnergyVad;
impl VadEngine for EnergyVad {
    fn frame_len(&self) -> usize {
        512
    }
    fn probability(&mut self, f: &[f32]) -> Result<f32, VadError> {
        let e = (f.iter().map(|x| x * x).sum::<f32>() / f.len().max(1) as f32).sqrt();
        Ok((e * 20.0).min(1.0))
    }
}

fn synth(spec: &[(f32, f32)]) -> Vec<f32> {
    let mut v = Vec::new();
    for &(amp, secs) in spec {
        let n = (secs * 16000.0) as usize;
        for i in 0..n {
            v.push(amp * (i as f32 * 0.3).sin());
        }
    }
    v
}

#[test]
fn replay_synthetic_splits_pause_and_forces_cut() {
    let audio = synth(&[(0.0, 1.0), (0.3, 2.0), (0.0, 1.0), (0.3, 20.0), (0.0, 1.0)]);
    let mut seg = Segmenter::new(EnergyVad, VadConfig::default()).expect("cfg");
    let mut out = Vec::new();
    for chunk in audio.chunks(1600) {
        out.extend(seg.push(chunk).expect("push"));
    }
    out.extend(seg.flush());
    assert!(
        out.len() >= 3,
        "2s 一段 + 20s 被强切为至少两段，实际 {}",
        out.len()
    );
    assert!(out.iter().any(|s| s.forced));
    assert!(out.iter().all(|s| s.samples.len() <= 16000 * 16));
}
