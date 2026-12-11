//! 系统音频录制权限探测抽象（T-0013，adopted R-13）。
//!
//! macOS 没有公开 API 预检“系统音频录制”权限。首选 hyprnote 同款私有接口
//! `TCCAccessPreflight("kTCCServiceAudioCapture")`（仅自用，随系统更新可能失效）；
//! 其不可用时回退为“实际尝试创建 tap 并立即销毁”。私有 FFI 只允许出现在 `platform-macos`，
//! 本模块只含 trait 与纯逻辑，无系统 API。

use crate::{PResult, PermState, PlatformError};

/// 私有预检的原始结果：0=已授权，1=拒绝，2=未询问，其他（含 -1）=调用失败/符号缺失。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TccPreflight {
    Granted,
    Denied,
    NotDetermined,
    /// 符号缺失或调用失败：必须回退到“尝试创建 tap”。
    Unavailable,
}

impl TccPreflight {
    pub fn from_raw(code: i32) -> Self {
        match code {
            0 => Self::Granted,
            1 => Self::Denied,
            2 => Self::NotDetermined,
            _ => Self::Unavailable,
        }
    }
}

/// 探测模式。创建 tap 在未授权/未询问时会触发系统授权弹窗，故需显式区分。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeMode {
    /// 只读预检；预检不可用时不回退创建 tap，结果记为 `NotDetermined`（不弹窗）。
    Passive,
    /// 允许回退为尝试创建 tap（可能弹出系统授权弹窗；用于向导授权步骤/用户主动检测）。
    Active,
}

/// 尝试创建 tap 成功后的结论强度。
///
/// 无“系统音频录制”权限时 tap 也可能创建成功，只是数据全零，所以“创建成功”本身
/// 不能断言已授权；只有短时拉流并确认非全零的实现才可返回 `Verified`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapProbe {
    /// 已拉流并确认有非零数据：权限已授予。
    Verified,
    /// tap 创建成功但未验证数据（可能全零）：权限状态未知。
    Unverified,
}

pub trait SystemAudioPermProbe: Send + Sync {
    /// 私有 TCCAccessPreflight 预检（不弹窗）。
    fn preflight(&self) -> TccPreflight;
    /// blocking：尝试创建（排除自身的）系统音频 tap 并立即销毁。被拒返回
    /// `PermissionDenied(SystemAudio)`；创建成功时按是否验证过数据返回 [`TapProbe`]，
    /// 未验证不得当作已授权。
    fn try_create_tap(&self) -> PResult<TapProbe>;
    /// blocking（最长约 2.5 秒）：**真实探测**——建 tap 并拉流，窗口内见到非零样本 = `true`（系统确实在给本进程数据，
    /// 即已授权，不管私有预检怎么说）；全零/失败 = `false`（不能断言未授权：可能只是没人在放声音）。默认 `false`。
    fn verify_signal(&self) -> bool {
        false
    }
    /// 本进程的系统声音采集是否已在收真实（非零）数据：已授权的铁证，优先于私有预检。默认 `false`。
    fn live_signal_seen(&self) -> bool {
        false
    }
}

/// 以真实探测校正被动预检：预检已是 `Granted` 直接信；否则做一次真实探测，见到非零样本 = `Granted`
/// （预检陈旧/签名条目对不上等都会让预检说“没授权”，而数据是真的在来），没见到则保持预检结论。
pub fn verify_system_audio(p: &dyn SystemAudioPermProbe, passive: PermState) -> PermState {
    if passive == PermState::Granted {
        return passive;
    }
    if p.verify_signal() {
        PermState::Granted
    } else {
        passive
    }
}

/// 综合探测：预检优先，`Unavailable` 时按模式回退。
pub fn probe_system_audio(p: &dyn SystemAudioPermProbe, mode: ProbeMode) -> PermState {
    match p.preflight() {
        TccPreflight::Granted => PermState::Granted,
        TccPreflight::Denied => PermState::Denied,
        TccPreflight::NotDetermined => PermState::NotDetermined,
        TccPreflight::Unavailable => match mode {
            ProbeMode::Passive => PermState::NotDetermined,
            ProbeMode::Active => match p.try_create_tap() {
                Ok(TapProbe::Verified) => PermState::Granted,
                // 创建成功但数据未验证（无权限时 tap 也可能创建成功但全零）：不能断言 Granted
                Ok(TapProbe::Unverified) => PermState::NotDetermined,
                Err(PlatformError::PermissionDenied(_)) => PermState::Denied,
                // 其他错误（设备缺失、Os 错误等）不能断言权限状态
                Err(_) => PermState::NotDetermined,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Fake {
        pre: TccPreflight,
        tap: PResult<TapProbe>,
        tap_calls: AtomicU32,
    }
    impl Fake {
        fn new(pre: TccPreflight, tap: PResult<TapProbe>) -> Self {
            Self {
                pre,
                tap,
                tap_calls: AtomicU32::new(0),
            }
        }
    }
    impl SystemAudioPermProbe for Fake {
        fn preflight(&self) -> TccPreflight {
            self.pre
        }
        fn try_create_tap(&self) -> PResult<TapProbe> {
            self.tap_calls.fetch_add(1, Ordering::SeqCst);
            self.tap.clone()
        }
    }

    #[test]
    fn raw_codes_map() {
        assert_eq!(TccPreflight::from_raw(0), TccPreflight::Granted);
        assert_eq!(TccPreflight::from_raw(1), TccPreflight::Denied);
        assert_eq!(TccPreflight::from_raw(2), TccPreflight::NotDetermined);
        assert_eq!(TccPreflight::from_raw(-1), TccPreflight::Unavailable);
        assert_eq!(TccPreflight::from_raw(99), TccPreflight::Unavailable);
    }

    #[test]
    fn conclusive_preflight_never_creates_tap() {
        for (pre, want) in [
            (TccPreflight::Granted, PermState::Granted),
            (TccPreflight::Denied, PermState::Denied),
            (TccPreflight::NotDetermined, PermState::NotDetermined),
        ] {
            let f = Fake::new(pre, Ok(TapProbe::Verified));
            assert_eq!(probe_system_audio(&f, ProbeMode::Active), want);
            assert_eq!(f.tap_calls.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn unavailable_falls_back_to_tap_in_active_mode() {
        let ok = Fake::new(TccPreflight::Unavailable, Ok(TapProbe::Verified));
        assert_eq!(
            probe_system_audio(&ok, ProbeMode::Active),
            PermState::Granted
        );
        // 创建成功但未验证数据：不得断言 Granted
        let unverified = Fake::new(TccPreflight::Unavailable, Ok(TapProbe::Unverified));
        assert_eq!(
            probe_system_audio(&unverified, ProbeMode::Active),
            PermState::NotDetermined
        );
        let denied = Fake::new(
            TccPreflight::Unavailable,
            Err(PlatformError::PermissionDenied(
                crate::PermKind::SystemAudio,
            )),
        );
        assert_eq!(
            probe_system_audio(&denied, ProbeMode::Active),
            PermState::Denied
        );
        let other = Fake::new(TccPreflight::Unavailable, Err(PlatformError::DeviceLost));
        assert_eq!(
            probe_system_audio(&other, ProbeMode::Active),
            PermState::NotDetermined
        );
    }

    #[test]
    fn verified_signal_overrides_a_stale_not_granted_preflight() {
        struct Sig(bool, AtomicU32);
        impl SystemAudioPermProbe for Sig {
            fn preflight(&self) -> TccPreflight {
                TccPreflight::NotDetermined
            }
            fn try_create_tap(&self) -> PResult<TapProbe> {
                Ok(TapProbe::Unverified)
            }
            fn verify_signal(&self) -> bool {
                self.1.fetch_add(1, Ordering::SeqCst);
                self.0
            }
        }
        // 数据真的在来：不管预检说什么，都是已授权。
        let yes = Sig(true, AtomicU32::new(0));
        assert_eq!(
            verify_system_audio(&yes, PermState::NotDetermined),
            PermState::Granted
        );
        assert_eq!(
            verify_system_audio(&yes, PermState::Denied),
            PermState::Granted
        );
        // 没见到数据：保持预检结论（可能只是没人放声音，不能断言被拒）。
        let no = Sig(false, AtomicU32::new(0));
        assert_eq!(
            verify_system_audio(&no, PermState::Denied),
            PermState::Denied
        );
        // 预检已授权：不再白建 tap。
        let calls = Sig(false, AtomicU32::new(0));
        assert_eq!(
            verify_system_audio(&calls, PermState::Granted),
            PermState::Granted
        );
        assert_eq!(calls.1.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn passive_mode_never_creates_tap() {
        let f = Fake::new(TccPreflight::Unavailable, Ok(TapProbe::Verified));
        assert_eq!(
            probe_system_audio(&f, ProbeMode::Passive),
            PermState::NotDetermined
        );
        assert_eq!(f.tap_calls.load(Ordering::SeqCst), 0);
    }
}
