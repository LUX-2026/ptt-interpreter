//! 变速不变调（积压追赶 `speed_catchup`、重播变速，T-0031）。
//!
//! 不自研：用成熟库 Signalsmith Stretch（`signalsmith-stretch` crate，MIT）。整句一次处理（`exact`），
//! 单声道；追赶倍率上限由 `ptt_core::TtsPlanner`（`voice.catchup.max_rate`，默认 1.3）决定，这里只做数值夹取。
//! 引擎原生支持 speed 的（Kokoro）不需要经过这里（见 `PlayChunk.tempo`）。

use signalsmith_stretch::Stretch;

/// 允许的倍率范围（超出夹取；过快/过慢的拉伸失真明显，且 spec 的追赶上限远小于 2）。
pub const MIN_TEMPO: f32 = 0.5;
pub const MAX_TEMPO: f32 = 2.0;
/// 与 1.0 的差小于它视为原速，直接返回副本（省一次 FFT 处理）。
const EPS: f32 = 0.01;

/// 把单声道 PCM 按 `tempo` 倍速播放的时长重排：`tempo>1` 变快（更短）、`<1` 变慢，音高不变。
/// 输出长度 = `round(len / tempo)`。`sample_rate==0` 或空输入原样返回。
pub fn time_stretch(samples: &[f32], sample_rate: u32, tempo: f32) -> Vec<f32> {
    let tempo = if tempo.is_finite() {
        tempo.clamp(MIN_TEMPO, MAX_TEMPO)
    } else {
        1.0
    };
    if samples.is_empty() || sample_rate == 0 || (tempo - 1.0).abs() < EPS {
        return samples.to_vec();
    }
    let out_len = ((samples.len() as f64 / f64::from(tempo)).round() as usize).max(1);
    let mut out = vec![0.0_f32; out_len];
    let mut st = Stretch::preset_default(1, sample_rate);
    st.exact(samples, &mut out);
    out
}

/// 交错多声道版本：按声道拆开分别拉伸再交错（各声道长度一致，输出长度 = `round(frames / tempo) * channels`）。
/// 单声道直接走 [`time_stretch`]；`channels==0` 或倍率≈1 原样返回。
pub fn time_stretch_interleaved(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    tempo: f32,
) -> Vec<f32> {
    let ch = usize::from(channels);
    if ch <= 1 {
        return time_stretch(samples, sample_rate, tempo);
    }
    if samples.is_empty() || (tempo - 1.0).abs() < EPS || !tempo.is_finite() {
        return samples.to_vec();
    }
    let per: Vec<Vec<f32>> = (0..ch)
        .map(|c| {
            let mono: Vec<f32> = samples.iter().skip(c).step_by(ch).copied().collect();
            time_stretch(&mono, sample_rate, tempo)
        })
        .collect();
    let frames = per.first().map_or(0, Vec::len);
    let mut out = Vec::with_capacity(frames * ch);
    for i in 0..frames {
        for p in &per {
            out.push(p.get(i).copied().unwrap_or(0.0));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, rate: u32, ms: u32) -> Vec<f32> {
        let n = (u64::from(rate) * u64::from(ms) / 1000) as usize;
        (0..n)
            .map(|k| 0.5 * (2.0 * std::f32::consts::PI * freq * k as f32 / rate as f32).sin())
            .collect()
    }

    /// 过零率估计频率（Hz），跳过首尾各 20% 的过渡段。
    fn zero_cross_hz(x: &[f32], rate: u32) -> f32 {
        let (a, b) = (x.len() / 5, x.len() * 4 / 5);
        let seg = &x[a..b];
        let zc = seg.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        zc as f32 / (seg.len() as f32 / rate as f32)
    }

    #[test]
    fn faster_tempo_shortens_duration_and_keeps_pitch() {
        let x = sine(440.0, 24_000, 2_000);
        let y = time_stretch(&x, 24_000, 1.3);
        let expect = (x.len() as f64 / 1.3).round() as usize;
        assert_eq!(y.len(), expect);
        let hz = zero_cross_hz(&y, 24_000);
        assert!((hz - 440.0).abs() < 15.0, "音高应不变，实测 {hz} Hz");
        // 中段幅度应保持（首尾有过渡，不计）。
        let mid = &y[y.len() / 5..y.len() * 4 / 5];
        let peak = mid.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.35 && peak < 0.7, "幅度应保持，实测峰值 {peak}");
    }

    #[test]
    fn slower_tempo_lengthens_and_unity_is_identity() {
        let x = sine(300.0, 24_000, 1_000);
        assert_eq!(
            time_stretch(&x, 24_000, 0.8).len(),
            (24_000.0_f64 / 0.8) as usize
        );
        assert_eq!(time_stretch(&x, 24_000, 1.0), x);
        assert_eq!(time_stretch(&x, 24_000, 1.005), x);
    }

    #[test]
    fn degenerate_inputs_are_safe() {
        assert!(time_stretch(&[], 24_000, 1.5).is_empty());
        assert_eq!(time_stretch(&[0.1, 0.2], 0, 1.5), vec![0.1, 0.2]);
        // NaN 倍率按原速；超界倍率夹取（不 panic、长度合理）
        let x = sine(200.0, 16_000, 500);
        assert_eq!(time_stretch(&x, 16_000, f32::NAN), x);
        assert_eq!(time_stretch(&x, 16_000, 10.0).len(), x.len() / 2);
    }

    #[test]
    fn interleaved_stereo_keeps_channels_and_scales_length() {
        let m = sine(440.0, 24_000, 1_000);
        let st: Vec<f32> = m.iter().flat_map(|&v| [v, -v]).collect();
        let y = time_stretch_interleaved(&st, 24_000, 2, 1.25);
        assert_eq!(y.len() % 2, 0);
        let frames = y.len() / 2;
        let expect = (m.len() as f64 / 1.25).round() as usize;
        assert_eq!(frames, expect);
        // 右声道与左声道反相（互相关为负）
        let dot: f32 = y
            .chunks(2)
            .skip(frames / 4)
            .take(frames / 2)
            .map(|f| f[0] * f[1])
            .sum();
        assert!(dot < 0.0);
        assert_eq!(time_stretch_interleaved(&st, 24_000, 2, 1.0), st);
    }

    #[test]
    fn catchup_range_durations_within_5_percent() {
        let x = sine(250.0, 24_000, 3_000);
        for t in [1.1_f32, 1.2, 1.3] {
            let y = time_stretch(&x, 24_000, t);
            let want = x.len() as f32 / t;
            assert!((y.len() as f32 - want).abs() / want < 0.05, "tempo {t}");
            let hz = zero_cross_hz(&y, 24_000);
            assert!((hz - 250.0).abs() < 12.0, "tempo {t} 音高 {hz}");
        }
    }
}
