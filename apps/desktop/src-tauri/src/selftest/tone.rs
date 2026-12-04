//! 回环自测音的合成与检测（纯函数，spec/ipc/18）：短促低音量正弦 + FFT 频带能量判定。
//!
//! 合成：1 kHz 正弦、两端淡入淡出（无爆音）、低振幅，不打扰用户。
//! 检测：对“放音前基线”与“放音期间”两段单声道样本各取 Hann 窗 FFT，看目标频率 ±带宽内的能量占比与相对基线的抬升。
//! 阈值为占位值（真机标定，见 README.md「已知限制」）。只算数值，不含任何文本。

use std::f32::consts::PI;

use rustfft::{num_complex::Complex, FftPlanner};

/// 自测音频率（Hz）。
pub const TONE_HZ: f32 = 1_000.0;
/// 自测音时长（毫秒）。
pub const TONE_MS: usize = 280;
/// 自测音振幅（线性，约 −28 dBFS）。
pub const TONE_AMP: f32 = 0.04;
const FADE_MS: usize = 20;
/// 判定带宽（±Hz）。
const BAND_HZ: f32 = 60.0;
/// FFT 块长（样本）。
const BLOCK: usize = 4_096;
/// 频带能量占比下限。
pub const RATIO_MIN: f32 = 0.35;
/// 相对基线的抬升下限（dB）。
pub const LIFT_MIN_DB: f32 = 15.0;
/// 频带电平下限（dBFS）。
pub const BAND_FLOOR_DBFS: f32 = -55.0;

/// 24 kHz 单声道 s16 自测音（经默认输出写入端播放）。
pub fn tone_24k() -> Vec<i16> {
    let n = 24 * TONE_MS;
    let fade = 24 * FADE_MS;
    (0..n)
        .map(|i| {
            let t = i as f32 / 24_000.0;
            let env = if i < fade {
                i as f32 / fade as f32
            } else if i >= n - fade {
                (n - i) as f32 / fade as f32
            } else {
                1.0
            };
            let v = (2.0 * PI * TONE_HZ * t).sin() * TONE_AMP * env;
            (v * f32::from(i16::MAX)) as i16
        })
        .collect()
}

/// 多声道交错 → 单声道（取平均）。
pub fn to_mono(samples: &[f32], channels: u16) -> Vec<f32> {
    let ch = usize::from(channels.max(1));
    if ch == 1 {
        return samples.to_vec();
    }
    samples
        .chunks(ch)
        .map(|c| c.iter().sum::<f32>() / c.len() as f32)
        .collect()
}

/// 一块样本在目标频率附近的（能量占比，频带电平 dBFS）。块短于 `BLOCK` 时补零。
fn band_of(block: &[f32], rate: u32, freq: f32) -> (f32, f32) {
    let n = BLOCK;
    let rms = (block
        .iter()
        .map(|s| f64::from(*s) * f64::from(*s))
        .sum::<f64>()
        / block.len().max(1) as f64)
        .sqrt() as f32;
    if rms < 1e-6 {
        return (0.0, -120.0);
    }
    let mut buf: Vec<Complex<f32>> = (0..n)
        .map(|i| {
            let s = block.get(i).copied().unwrap_or(0.0);
            let w = 0.5 - 0.5 * (2.0 * PI * i as f32 / (n - 1) as f32).cos();
            Complex::new(s * w, 0.0)
        })
        .collect();
    FftPlanner::<f32>::new()
        .plan_fft_forward(n)
        .process(&mut buf);
    let bin_hz = rate as f32 / n as f32;
    let (lo, hi) = (
        ((freq - BAND_HZ) / bin_hz).floor().max(1.0) as usize,
        (((freq + BAND_HZ) / bin_hz).ceil() as usize).min(n / 2 - 1),
    );
    let (mut band, mut total) = (0f64, 0f64);
    for (k, c) in buf.iter().enumerate().take(n / 2).skip(1) {
        let p = f64::from(c.norm_sqr());
        total += p;
        if (lo..=hi).contains(&k) {
            band += p;
        }
    }
    if total <= 0.0 {
        return (0.0, -120.0);
    }
    let frac = (band / total) as f32;
    let band_rms = rms * frac.sqrt();
    (frac, 20.0 * band_rms.max(1e-6).log10())
}

/// 一段样本里目标频率的最大（占比，频带电平）：块长 4096、步长 1024 滑动。
fn best_band(samples: &[f32], rate: u32, freq: f32) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, -120.0);
    }
    let mut best = (0.0f32, -120.0f32);
    let mut start = 0usize;
    loop {
        let end = (start + BLOCK).min(samples.len());
        let (r, d) = band_of(&samples[start..end], rate, freq);
        if d > best.1 {
            best = (r, d);
        }
        if end >= samples.len() {
            break;
        }
        start += 1_024;
    }
    best
}

/// 检测结果（仅数值）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneReading {
    pub ratio: f32,
    pub band_dbfs: f32,
    pub lift_db: f32,
    pub heard: bool,
}

/// 判定“放音期间”是否收到了自测音：占比 ≥ [`RATIO_MIN`]，或相对基线抬升 ≥ [`LIFT_MIN_DB`]（吵环境下占比被稀释时），
/// 且频带电平 ≥ [`BAND_FLOOR_DBFS`]。
pub fn detect(pre: &[f32], during: &[f32], rate: u32, freq: f32) -> ToneReading {
    let (_, base_db) = best_band(pre, rate, freq);
    let (ratio, band_db) = best_band(during, rate, freq);
    let lift = band_db - base_db;
    let heard = band_db >= BAND_FLOOR_DBFS && (ratio >= RATIO_MIN || lift >= LIFT_MIN_DB);
    ToneReading {
        ratio,
        band_dbfs: band_db,
        lift_db: lift,
        heard,
    }
}

/// 100 ms 窗 RMS（dBFS）的 20 分位 = 底噪；全零 = −120。输入为单声道。
pub fn noise_floor_dbfs(samples: &[f32], rate: u32) -> f32 {
    let win = (rate as usize / 10).max(1);
    let mut v: Vec<f32> = samples
        .chunks(win)
        .filter(|c| c.len() >= win / 2)
        .map(|c| {
            let r = (c.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / c.len() as f64)
                .sqrt();
            if r < 1e-6 {
                -120.0
            } else {
                (20.0 * r.log10()) as f32
            }
        })
        .collect();
    if v.is_empty() {
        return -120.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v[(v.len() - 1) / 5]
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sine(rate: u32, ms: usize, hz: f32, amp: f32) -> Vec<f32> {
        (0..rate as usize * ms / 1000)
            .map(|i| (2.0 * PI * hz * i as f32 / rate as f32).sin() * amp)
            .collect()
    }

    fn noise(n: usize, amp: f32) -> Vec<f32> {
        let mut x = 12_345u32;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((x >> 8) as f32 / 8_388_608.0 - 1.0) * amp
            })
            .collect()
    }

    #[test]
    fn tone_is_short_quiet_and_faded() {
        let t = tone_24k();
        assert_eq!(t.len(), 24 * TONE_MS);
        assert_eq!(t[0], 0, "淡入起点为 0（无爆音）");
        assert!(t.last().is_some_and(|v| v.abs() < 50), "淡出终点≈0");
        let peak = t.iter().map(|v| v.abs()).max().unwrap();
        let peak_lin = f32::from(peak) / f32::from(i16::MAX);
        assert!(peak_lin <= TONE_AMP + 0.002 && peak_lin > TONE_AMP * 0.9);
    }

    #[test]
    fn detects_tone_over_quiet_baseline() {
        let pre = noise(12_000, 0.001);
        let during: Vec<f32> = sine(48_000, 300, TONE_HZ, TONE_AMP)
            .iter()
            .zip(noise(14_400, 0.001))
            .map(|(a, b)| a + b)
            .collect();
        let r = detect(&pre, &during, 48_000, TONE_HZ);
        assert!(r.heard, "{r:?}");
        assert!(r.ratio > 0.8);
    }

    #[test]
    fn digital_silence_and_plain_noise_are_not_heard() {
        let pre = vec![0.0; 12_000];
        assert!(!detect(&pre, &vec![0.0; 14_400], 48_000, TONE_HZ).heard);
        let r = detect(&noise(12_000, 0.01), &noise(14_400, 0.01), 48_000, TONE_HZ);
        assert!(!r.heard, "宽带噪声不是自测音：{r:?}");
    }

    #[test]
    fn other_frequency_is_not_the_tone() {
        let r = detect(
            &noise(12_000, 0.001),
            &sine(48_000, 300, 3_000.0, 0.05),
            48_000,
            TONE_HZ,
        );
        assert!(!r.heard, "{r:?}");
    }

    #[test]
    fn tone_survives_loud_background_via_lift() {
        // 背景是 0.05 的宽带噪声（占比被稀释），自测音 0.2 仍应被识别。
        let pre = noise(12_000, 0.05);
        let during: Vec<f32> = sine(48_000, 300, TONE_HZ, 0.2)
            .iter()
            .zip(noise(14_400, 0.05))
            .map(|(a, b)| a + b)
            .collect();
        assert!(detect(&pre, &during, 48_000, TONE_HZ).heard);
    }

    #[test]
    fn mono_mix_and_noise_floor() {
        assert_eq!(to_mono(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert!(noise_floor_dbfs(&vec![0.0; 16_000], 16_000) <= -119.0);
        let f = noise_floor_dbfs(&noise(16_000, 0.01), 16_000);
        assert!((-60.0..-30.0).contains(&f), "{f}");
    }
}
