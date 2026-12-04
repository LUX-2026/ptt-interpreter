//! 系统声音采集的“真实信号”事实（自测/诊断读取，旁听 actor 写入）。
//!
//! 为什么需要：`ListenHealth::Ok` 只说明“帧在到”，数字全零的静音帧（没有系统声音录制权限时 tap 也会创建成功但全零）
//! 也算 `Ok`；自测的识别验证用 TTS 现场合成注入，绕开了采集。只有“本次采集出现过 ≥ −50 dBFS 的真实帧”才能证明
//! 采集链路真的在送声音。进程内单例（一条旁听链路）；`reset` 在采集开始/停止时调用。

use std::sync::atomic::{AtomicU8, Ordering};

use super::health::TOO_QUIET_DBFS;

static SIGNAL: AtomicU8 = AtomicU8::new(0);

/// 本次采集收到的系统声音帧情况。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureSignal {
    /// 采集开始后还没收到任何帧（或采集没在跑）。
    NoFrames,
    /// 收到了帧，但没出现过 ≥ −50 dBFS 的声音（全静音：没在播放声音，或没有系统声音录制权限）。
    SilentFrames,
    /// 出现过正常音量的真实声音：采集链路确实在送声音。
    Heard,
}

/// 采集开始/停止：清零。
pub fn reset() {
    SIGNAL.store(0, Ordering::Relaxed);
}

/// 每帧（原始峰值，线性 0..1）调用一次；只升不降。
pub fn on_frame(peak: f32) {
    let heard = 20.0 * peak.max(0.0).log10() >= TOO_QUIET_DBFS;
    SIGNAL.fetch_max(if heard { 2 } else { 1 }, Ordering::Relaxed);
}

pub fn get() -> CaptureSignal {
    match SIGNAL.load(Ordering::Relaxed) {
        0 => CaptureSignal::NoFrames,
        1 => CaptureSignal::SilentFrames,
        _ => CaptureSignal::Heard,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 全局单例：同一个测试里顺序断言，避免并行测试互相干扰。
    #[test]
    fn signal_only_rises_and_resets() {
        reset();
        assert_eq!(get(), CaptureSignal::NoFrames);
        on_frame(0.0);
        assert_eq!(get(), CaptureSignal::SilentFrames, "全零帧 = 静音");
        on_frame(0.001); // -60 dBFS
        assert_eq!(get(), CaptureSignal::SilentFrames);
        on_frame(0.1);
        assert_eq!(get(), CaptureSignal::Heard);
        on_frame(0.0);
        assert_eq!(get(), CaptureSignal::Heard, "只升不降");
        reset();
        assert_eq!(get(), CaptureSignal::NoFrames);
    }
}
