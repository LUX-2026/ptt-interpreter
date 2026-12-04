//! 房间麦自适应噪声门（票 A3）：`both` 下环境底噪不能把 VAD/识别不断吵醒。
//!
//! 跨语言重实现 Cicada `Sources/Cicada/RoomMic.swift:44-70`（`VoiceGate`）的做法与常量：
//! - 门限 = 最近 30 秒「每秒最静点」的第 1/5 分位 ×2，夹在 [`LOWEST`]–[`CEIL`]；
//! - 观察不足 3 秒时用 [`WARMUP`]（Cicada 同一分支）；
//! - 低于门限的帧就地置零（时间轴保持连续），再交给同一个 `Segmenter`；等价于 Cicada 的
//!   “未过门的声音不计入语音”。
//!
//! 滞回：门限每秒按最近 30 秒的静点重算（慢变），开关抖动由下游 VAD 的概率滞回承担
//! （`crates/audio/src/vad.rs`：threshold 0.5 / hysteresis 0.15）。自适应门**不**叠加第二套振幅滞回——
//! Cicada `VoiceActivity.swift:82` 对自适应门取 `hold = 1`（“房间的线本来就在噪声的两倍，再减半会把风扇当语音”）。

use std::collections::VecDeque;

/// 门限下限（Cicada `VoiceGate.lowest`）。
pub(super) const LOWEST: f32 = 0.0015;
/// 门限上限（Cicada `VoiceGate.fixed`，-40 dBFS）。
pub(super) const CEIL: f32 = 0.01;
/// 观察不足 3 秒时的门限（Cicada 同分支）。
pub(super) const WARMUP: f32 = 0.004;
/// 门限 = 静点 × 该倍数（Cicada `VoiceGate.threshold` 的 `floor * 2`）。
pub(super) const NOISE_FACTOR: f32 = 2.0;
/// 参与分位的“每秒最静点”个数（Cicada `quietest.count > 30` 移除）。
pub(super) const HISTORY_S: usize = 30;
/// 至少积累多少秒才改用自适应门限（Cicada `quietest.count >= 3`）。
pub(super) const WARMUP_S: usize = 3;

/// 自适应 RMS 门。时间由音频样本数推进（不依赖墙钟），便于确定性测试。
#[derive(Debug, Clone)]
pub(super) struct AdaptiveGate {
    quietest: VecDeque<f32>,
    second_min: f32,
    elapsed_s: f32,
}

impl Default for AdaptiveGate {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveGate {
    pub(super) fn new() -> Self {
        Self {
            quietest: VecDeque::with_capacity(HISTORY_S),
            second_min: f32::INFINITY,
            elapsed_s: 0.0,
        }
    }

    /// 当前门限（下一帧的判决线）。
    pub(super) fn threshold(&self) -> f32 {
        if self.quietest.len() < WARMUP_S {
            return WARMUP;
        }
        let mut sorted: Vec<f32> = self.quietest.iter().copied().collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let floor = sorted[sorted.len() / 5];
        (floor * NOISE_FACTOR).clamp(LOWEST, CEIL)
    }

    /// 处理一帧：返回是否过门；未过门时把样本就地置零。
    pub(super) fn process(&mut self, samples: &mut [f32], sample_rate: u32) -> bool {
        if samples.is_empty() || sample_rate == 0 {
            return false;
        }
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
        let voiced = rms >= self.threshold();
        self.observe(rms, samples.len() as f32 / sample_rate as f32);
        if !voiced {
            samples.iter_mut().for_each(|s| *s = 0.0);
        }
        voiced
    }

    /// 记入本帧 RMS；每满一秒落一个“最静点”，并按最近 30 秒重算门限。
    fn observe(&mut self, rms: f32, seconds: f32) {
        if rms < self.second_min {
            self.second_min = rms;
        }
        self.elapsed_s += seconds;
        if self.elapsed_s + 1e-9 >= 1.0 {
            self.quietest.push_back(self.second_min);
            while self.quietest.len() > HISTORY_S {
                self.quietest.pop_front();
            }
            self.second_min = f32::INFINITY;
            self.elapsed_s = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 16_000;

    fn feed(gate: &mut AdaptiveGate, amp: f32, ms: usize) -> bool {
        let mut samples = vec![amp; RATE as usize * ms / 1000];
        let voiced = gate.process(&mut samples, RATE);
        if !voiced {
            assert!(
                samples.iter().all(|s| *s == 0.0),
                "未过门的帧必须置零（时间轴连续）"
            );
        } else {
            assert!(
                samples.iter().all(|s| (*s - amp).abs() < 1e-6),
                "过门的帧原样保留"
            );
        }
        voiced
    }

    #[test]
    fn steady_room_noise_is_gated_after_warm_up() {
        let mut gate = AdaptiveGate::new();
        // 稳态底噪 0.003：预热期门限 0.004 已挡住；之后门限 = 2×0.003 = 0.006，继续挡住。
        for _ in 0..5 {
            assert!(!feed(&mut gate, 0.003, 1000));
        }
        assert!(
            (gate.threshold() - 0.006).abs() < 1e-5,
            "{}",
            gate.threshold()
        );
    }

    #[test]
    fn speech_over_a_quiet_room_passes() {
        let mut gate = AdaptiveGate::new();
        // 安静房间 0.0005 两秒 → 门限由热身 0.004 降到下限附近。
        assert!(!feed(&mut gate, 0.0005, 1000));
        assert!(!feed(&mut gate, 0.0005, 1000));
        assert!(!feed(&mut gate, 0.0005, 1000));
        assert!(
            (gate.threshold() - LOWEST).abs() < 1e-6,
            "{}",
            gate.threshold()
        );
        // 说话 0.1 远高于门限：保留。
        assert!(feed(&mut gate, 0.1, 300));
        // 说话间的短静音（0.001）低于门限：置零，不触发识别。
        assert!(!feed(&mut gate, 0.001, 200));
    }

    #[test]
    fn threshold_is_clamped_to_the_cicada_range() {
        let mut gate = AdaptiveGate::new();
        for _ in 0..4 {
            // 允许丢弃：本用例只断言门限；每帧判决已在 `feed` 内部校验过。
            let _ = feed(&mut gate, 0.5, 1000);
        }
        assert!(
            (gate.threshold() - CEIL).abs() < 1e-6,
            "{}",
            gate.threshold()
        );
        let mut quiet = AdaptiveGate::new();
        for _ in 0..4 {
            // 允许丢弃：本用例只断言门限；每帧判决已在 `feed` 内部校验过。
            let _ = feed(&mut quiet, 0.00001, 1000);
        }
        assert!(
            (quiet.threshold() - LOWEST).abs() < 1e-6,
            "{}",
            quiet.threshold()
        );
    }

    #[test]
    fn warm_up_uses_the_reference_line() {
        let gate = AdaptiveGate::new();
        assert!((gate.threshold() - WARMUP).abs() < 1e-6);
    }

    #[test]
    fn history_keeps_the_last_thirty_seconds() {
        let mut gate = AdaptiveGate::new();
        for _ in 0..40 {
            // 允许丢弃：本用例只断言历史长度；每帧判决已在 `feed` 内部校验过。
            let _ = feed(&mut gate, 0.002, 1000);
        }
        assert_eq!(gate.quietest.len(), HISTORY_S);
    }
}
