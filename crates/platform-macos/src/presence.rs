//! 人不在场事实（GE-2）：键鼠空闲秒数 + 屏幕锁定状态。
//!
//! 只读系统事实，不做业务判断（停记录/回执在 app 层）。两组都是同步读取、无副作用：
//! - 空闲：`CGEventSourceSecondsSinceLastEventType(HIDSystemState, kCGAnyInputEventType)`，墙钟秒数，
//!   睡眠期间照常累计；
//! - 锁屏：`CGSessionCopyCurrentDictionary()` 的 `CGSSessionScreenIsLocked` 布尔值（无会话字典 = 未锁定）。
//!
//! app 层按心跳轮询（约 500ms）；本模块不启动线程、不注册观察者。真机验收见 README.md「已知限制」。

#![allow(unsafe_code)]

use objc2_core_foundation::{CFBoolean, CFString};
use objc2_core_graphics::{
    CGEventSource, CGEventSourceStateID, CGEventType, CGSessionCopyCurrentDictionary,
};
use ptt_platform::{PResult, PlatformError, ScreenLockState, UserIdleMonitor};

pub struct MacPresence;

impl MacPresence {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MacPresence {
    fn default() -> Self {
        Self::new()
    }
}

impl UserIdleMonitor for MacPresence {
    fn idle_seconds(&self) -> PResult<u64> {
        // kCGAnyInputEventType = ~0u32；负数表示系统暂时无法给出时长，按 Unsupported 交给上层跳过本轮。
        let secs = CGEventSource::seconds_since_last_event_type(
            CGEventSourceStateID::HIDSystemState,
            CGEventType(u32::MAX),
        );
        if !secs.is_finite() || secs < 0.0 {
            return Err(PlatformError::Unsupported);
        }
        Ok(secs.floor() as u64)
    }
}

impl ScreenLockState for MacPresence {
    fn locked(&self) -> PResult<bool> {
        let Some(dict) = CGSessionCopyCurrentDictionary() else {
            // 没有会话字典（例如非图形会话）：不能据此判断“人在场”，交给上层跳过本轮。
            return Err(PlatformError::Unsupported);
        };
        let dict = unsafe { dict.cast_unchecked::<CFString, CFBoolean>() };
        let key = CFString::from_static_str("CGSSessionScreenIsLocked");
        Ok(dict.get(&key).is_some_and(|v| v.as_bool()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机：只读两个系统事实，无副作用。
    #[test]
    #[ignore = "真机未验证：读取真实空闲秒数与锁屏状态"]
    fn native_reads_real_presence() {
        let p = MacPresence::new();
        assert!(p.idle_seconds().is_ok());
        assert!(p.locked().is_ok());
    }
}
