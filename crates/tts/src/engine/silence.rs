//! 块边界静音修剪（N-1132）。
//!
//! Kokoro 每次合成都会在音频首尾带上自己的静音/低电平尾音。分块合成时这些静音会累加到每个
//! **句内**块边界上：块越多，播报越长、周期性凹陷越明显。本模块只修剪请求的边缘（由调用方按
//! “是否句末边界”决定），不改变块内音频与语气停顿。
//!
//! 判据用相对峰值：低于 `EDGE_SILENCE_RATIO`（约 −38 dBFS 相对峰值）的样本视为边缘静音；
//! 修剪后各保留 `EDGE_GUARD_MS` 的余量，避免削掉字尾/字头的衰减。整块都低于阈值时不修剪
//! （那是合法的小声/静音块，不能吞掉）。

/// 边缘静音判据：相对块峰值约 −38 dBFS（20·log10(0.012) ≈ −38.4）。
pub const EDGE_SILENCE_RATIO: f32 = 0.012;
/// 修剪后保留的余量（毫秒），防止削掉衰减边缘造成截断感。
pub const EDGE_GUARD_MS: u32 = 10;

/// 按需修剪 `samples` 的首/尾边缘静音；返回是否有改动。
///
/// `lead`/`trail` 由调用方按“上一块/本块是否句末”给出：句末边界不修剪，保留 Kokoro 自带的
/// 句间停顿。块内高电平样本不受影响；全静音块原样返回。
pub fn trim_edges(samples: &mut Vec<f32>, sample_rate: u32, lead: bool, trail: bool) -> bool {
    if (!lead && !trail) || samples.is_empty() || sample_rate == 0 {
        return false;
    }
    let peak = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    let threshold = peak * EDGE_SILENCE_RATIO;
    if !threshold.is_finite() || threshold <= 0.0 {
        return false;
    }
    let Some(first) = samples.iter().position(|s| s.abs() > threshold) else {
        return false; // 整块没有可听样本：原样保留。
    };
    let last = samples
        .iter()
        .rposition(|s| s.abs() > threshold)
        .unwrap_or(first);
    let guard = (u64::from(sample_rate) * u64::from(EDGE_GUARD_MS) / 1000) as usize;
    let start = if lead { first.saturating_sub(guard) } else { 0 };
    let end = if trail {
        (last + 1 + guard).min(samples.len())
    } else {
        samples.len()
    };
    if start >= end || (start == 0 && end == samples.len()) {
        return false;
    }
    samples.truncate(end);
    if start > 0 {
        samples.drain(..start);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 24_000;

    /// 100ms 静音 + 200ms 正弦 + 250ms 静音。
    fn padded() -> Vec<f32> {
        let silence = |ms: u32| vec![0.0_f32; (RATE * ms / 1000) as usize];
        let tone: Vec<f32> = (0..RATE / 5)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / RATE as f32).sin())
            .collect();
        let mut v = silence(100);
        v.extend(tone);
        v.extend(silence(250));
        v
    }

    #[test]
    fn trims_both_non_sentence_edges_but_keeps_guard() {
        let mut v = padded();
        let before = v.len();
        assert!(trim_edges(&mut v, RATE, true, true));
        // 只剩 200ms 语音 + 两侧各 10ms 余量 ≈ 220ms。
        let ms = v.len() as u32 * 1000 / RATE;
        assert!((210..=240).contains(&ms), "修剪后 {ms} ms");
        assert!(v.len() < before);
    }

    #[test]
    fn sentence_boundary_edges_are_left_untouched() {
        let mut v = padded();
        let before = v.clone();
        assert!(!trim_edges(&mut v, RATE, false, false));
        assert_eq!(v, before, "句末边界不得吞掉句间停顿");
    }

    #[test]
    fn only_requested_edge_is_trimmed() {
        let mut lead_only = padded();
        assert!(trim_edges(&mut lead_only, RATE, true, false));
        assert_eq!(lead_only.last(), padded().last(), "尾部应保留");
        let mut trail_only = padded();
        assert!(trim_edges(&mut trail_only, RATE, false, true));
        assert_eq!(trail_only.first(), padded().first(), "首部应保留");
    }

    #[test]
    fn all_silence_or_tiny_audio_is_not_emptied() {
        let mut quiet = vec![0.0_f32; RATE as usize / 2];
        let before = quiet.clone();
        assert!(!trim_edges(&mut quiet, RATE, true, true));
        assert_eq!(quiet, before);
        let mut short = vec![0.0_f32; 10];
        short[5] = 0.4;
        let before = short.clone();
        // 语音只有 1 个样本、被 guard 全覆盖：不动。
        assert!(!trim_edges(&mut short, RATE, true, true));
        assert_eq!(short, before);
    }

    #[test]
    fn low_level_noise_below_threshold_counts_as_silence() {
        let mut v = vec![0.001_f32; RATE as usize / 10]; // −60 dBFS，相对峰值也低于阈值
        v.extend(std::iter::repeat_n(0.5_f32, RATE as usize / 10));
        v.extend(std::iter::repeat_n(0.001_f32, RATE as usize / 10));
        assert!(trim_edges(&mut v, RATE, true, true));
        assert!(v.len() < RATE as usize * 3 / 10);
    }
}
