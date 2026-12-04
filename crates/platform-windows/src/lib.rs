//! 占位：未来 Windows 实现，当前全部返回 Unsupported。
//!
//! 骨架：trait 实现按任务卡逐个补齐（T-0045，v1 后），见 spec/platform-abstraction.md。

use ptt_platform::unsupported::{empty_caps, unsupported_services};
use ptt_platform::{PlatformId, PlatformServices};

pub const PLATFORM: PlatformId = PlatformId::Windows;

// TODO(T-0045): 逐 trait 实现 Windows 后端；在此之前不得 panic，一律 Unsupported。
pub fn services() -> PlatformServices {
    unsupported_services(empty_caps(PLATFORM))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::{CaptureOpts, PlatformError};

    #[test]
    fn windows_services_pass_platform_contract() {
        let v = ptt_platform::contract::check_services(&services());
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn services_report_platform_and_are_unsupported() {
        let s = services();
        assert_eq!(s.caps.platform, PlatformId::Windows);
        assert_eq!(
            s.capture.start(CaptureOpts::default()).unwrap_err(),
            PlatformError::Unsupported
        );
    }
}
