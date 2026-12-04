//! 平台层产生的“用户提示”载体（T-0033/T-0034/T-0035）。
//!
//! 只含错误码与固定枚举原因，**不含音频或文本内容**（C2：事件/日志不带转写与音频）。
//! 文案由前端按 `spec/errors.md` / UI设计 §14 查表，这里不拼接用户可见字符串。

/// 提示种类（给前端选文案与按钮）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoticeReason {
    /// 蓝牙耳机进入通话模式（HFP），采样率骤降。
    BluetoothHfp,
    /// 设备被独占/采样率被外部改动（如 BlackHole 采样率被改）。
    RateChanged,
    /// 发热降频。
    Thermal,
    /// 设备被拔出，已回落默认设备。
    DeviceRemoved,
    /// 原固定设备已回来（不自动切回，仅提示）。
    OriginalDeviceBack,
    /// 朗读输出不是耳机类。
    OutputNotHeadphone,
    /// 虚拟声卡消失。
    DriverMissing,
    /// 系统默认输出被设为虚拟声卡。
    DefaultOutputIsVirtual,
    /// 唤醒后超时仍未恢复。
    WakeRecoveryTimeout,
    /// 正在恢复（非错误横幅）。
    Recovering,
    /// 建议插电（低电量/电池供电）。
    SuggestPlugIn,
    /// 权限被撤销。
    PermissionRevoked,
    /// 有设备但无声（非权限问题）。
    SilentSource,
    /// 权限状态无法确认（Unverified 不得断言已授权）。
    PermissionUnknown,
}

/// 一条提示：错误码（可为 `None` 表示纯信息提示）+ 原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notice {
    pub code: Option<&'static str>,
    pub reason: NoticeReason,
}

impl Notice {
    pub const fn new(code: &'static str, reason: NoticeReason) -> Self {
        Self {
            code: Some(code),
            reason,
        }
    }
    pub const fn info(reason: NoticeReason) -> Self {
        Self { code: None, reason }
    }
}

pub const E_DEVICE_LOST: &str = "E_DEVICE_LOST";
pub const E_DEVICE_SAME: &str = "E_DEVICE_SAME";
pub const E_DEVICE_DEGRADED: &str = "E_DEVICE_DEGRADED";
pub const E_DRIVER_NOT_LOADED: &str = "E_DRIVER_NOT_LOADED";
pub const E_PERM_MIC: &str = "E_PERM_MIC";
pub const E_PERM_SYSAUDIO: &str = "E_PERM_SYSAUDIO";
pub const E_PERM_REVOKED: &str = "E_PERM_REVOKED";
