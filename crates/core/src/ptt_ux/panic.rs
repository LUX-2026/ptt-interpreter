//! 一键全停（`hotkeys.panic`，默认 ⌃⌥X）的输出包络与锁定（T-0032 ③）。
//!
//! 状态机侧（`step` 的 `PanicStop`）负责取消两条链路、清队列、关闸、置 `output_locked`；
//! 这里负责**音频侧**的可测承诺：
//! - 20ms 线性淡出，避免硬切爆音；
//! - 淡出结束后包络恒为 0（输出锁定），直到 PTT 再按（或上层同步 `OutputUnlock`）才解除；
//! - 从触发到输出归零不超过 150ms（含设备侧已缓冲的音频），否则调用方必须硬清缓冲（`SpeakCfg` 的 `sink.clear()`）。
//!
//! 时间全部是注入的毫秒数，测试不依赖真实时钟。

/// 淡出时长（ms）。
pub const PANIC_FADE_MS: u32 = 20;
/// 触发到输出归零的上限（ms，ux-principles §7 第 7 条）。
pub const PANIC_ZERO_DEADLINE_MS: u32 = 150;

/// 触发回执：给上层/测试断言用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanicReport {
    pub fade_ms: u32,
    /// 绝对截止时刻（触发时刻 + 150ms）。
    pub zero_by_ms: u64,
    /// 本次是否为首次触发（重复触发不重启淡出）。
    pub first: bool,
}

/// 输出包络：持有“是否锁定”与淡出起点。
#[derive(Debug, Clone, Default)]
pub struct OutputGuard {
    fade_start_ms: Option<u64>,
}

impl OutputGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// 触发一键全停。幂等：已锁定时不重启淡出，`first=false`。
    pub fn panic(&mut self, now_ms: u64) -> PanicReport {
        let first = self.fade_start_ms.is_none();
        if first {
            self.fade_start_ms = Some(now_ms);
        }
        PanicReport {
            fade_ms: PANIC_FADE_MS,
            zero_by_ms: self.fade_start_ms.unwrap_or(now_ms) + u64::from(PANIC_ZERO_DEADLINE_MS),
            first,
        }
    }

    pub fn is_locked(&self) -> bool {
        self.fade_start_ms.is_some()
    }

    /// PTT 再按解除锁定；返回此前是否处于锁定。
    pub fn on_ptt_press(&mut self) -> bool {
        self.fade_start_ms.take().is_some()
    }

    /// 播放时刻 `t_ms`（毫秒，可带小数）的增益：触发前 1.0，淡出期线性到 0，之后（锁定中）恒 0。
    pub fn gain_at(&self, t_ms: f64) -> f32 {
        match self.fade_start_ms {
            None => 1.0,
            Some(start) => {
                let dt = t_ms - start as f64;
                if dt <= 0.0 {
                    1.0
                } else if dt >= f64::from(PANIC_FADE_MS) {
                    0.0
                } else {
                    (1.0 - dt / f64::from(PANIC_FADE_MS)) as f32
                }
            }
        }
    }

    /// 输出在 `now_ms` 是否已归零。
    pub fn is_silent_at(&self, now_ms: u64) -> bool {
        self.gain_at(now_ms as f64) == 0.0
    }

    /// 对交错样本块施加包络。`block_start_ms` 为该块第一帧的播放时刻。
    pub fn apply(&self, block: &mut [f32], channels: u16, sample_rate: u32, block_start_ms: u64) {
        if self.fade_start_ms.is_none() || sample_rate == 0 {
            return;
        }
        let ch = usize::from(channels.max(1));
        for (i, frame) in block.chunks_mut(ch).enumerate() {
            let t = block_start_ms as f64 + i as f64 * 1000.0 / f64::from(sample_rate);
            let g = self.gain_at(t);
            for s in frame {
                *s *= g;
            }
        }
    }
}

/// 触发到输出归零的总时延（ms）= 淡出 + 设备侧已缓冲的音频。超过 150ms 时调用方必须硬清缓冲。
pub fn zero_latency_ms(device_buffered_ms: u32) -> u32 {
    PANIC_FADE_MS.saturating_add(device_buffered_ms)
}

/// 在给定设备缓冲下，仅靠淡出是否能在 150ms 内归零。
pub fn fade_meets_deadline(device_buffered_ms: u32) -> bool {
    zero_latency_ms(device_buffered_ms) <= PANIC_ZERO_DEADLINE_MS
}
