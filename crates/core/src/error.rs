//! 错误类型：与 spec/errors.md 逐行一致（由测试解析 md 对照）。
//!
//! 前端只显示 `user_message` 与按钮；`detail` 仅供诊断包，**不得写入识别/翻译文本或密钥**。

use std::fmt;
use thiserror::Error;

/// 自动重试策略（errors.md「自动重试」列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    No,
    Yes,
    Backoff,
    /// 重试 N 次。
    Times(u8),
    /// 重试后降级（E_TTS_FAIL）。
    ThenDegrade,
    /// 重试 N 次后降级（E_TTS_FAIL）。
    TimesThenDegrade(u8),
}

macro_rules! error_codes {
    ($( $var:ident = ($code:literal, $msg:literal, $btn:expr, $retry:expr), )*) => {
        /// 全部错误码（spec/errors.md）。
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum ErrorCode { $( $var, )* }

        impl ErrorCode {
            /// 全部错误码，顺序同 errors.md。
            pub const ALL: &'static [ErrorCode] = &[ $( ErrorCode::$var, )* ];

            /// 码字符串，如 `E_TR_TIMEOUT`。
            pub const fn as_str(self) -> &'static str {
                match self { $( ErrorCode::$var => $code, )* }
            }
            /// 默认中文文案（可含 `{X}` 占位符，由调用方替换）。
            pub const fn default_message(self) -> &'static str {
                match self { $( ErrorCode::$var => $msg, )* }
            }
            /// 按钮标签（zh）。
            pub const fn buttons(self) -> &'static [&'static str] {
                match self { $( ErrorCode::$var => $btn, )* }
            }
            pub const fn retry(self) -> Retry {
                match self { $( ErrorCode::$var => $retry, )* }
            }
            /// 解析码字符串。
            pub fn parse(s: &str) -> Option<ErrorCode> {
                match s { $( $code => Some(ErrorCode::$var), )* _ => None }
            }
        }
    };
}

error_codes! {
    OsTooOld = ("E_OS_TOO_OLD", "—（不弹、不阻断）", &[], Retry::No),
    PermMic = ("E_PERM_MIC", "没有麦克风权限，无法录你的声音", &["打开系统设置"], Retry::No),
    PermSysaudio = ("E_PERM_SYSAUDIO", "听不到会议声音，可能未授权系统音频录制", &["打开系统设置", "重新检测"], Retry::No),
    PermRevoked = ("E_PERM_REVOKED", "权限已被关闭，旁听已暂停", &["打开系统设置"], Retry::No),
    DriverAbsent = ("E_DRIVER_ABSENT", "虚拟声卡未安装，对方听不到你的译音", &["安装"], Retry::No),
    DriverNotLoaded = ("E_DRIVER_NOT_LOADED", "虚拟声卡已安装但未生效", &["一键修复", "重启电脑"], Retry::No),
    DriverInstall = ("E_DRIVER_INSTALL", "驱动安装没有成功，请重试", &["重试"], Retry::Yes),
    DeviceLost = ("E_DEVICE_LOST", "音频设备已断开，**未自动切换设备**", &["重新检测", "重新选择"], Retry::No),
    DeviceSame = ("E_DEVICE_SAME", "朗读与自听需要戴耳机，否则会被旁听重新听到", &["换成耳机", "我已戴耳机", "开启冷却"], Retry::No),
    SelfExcludeUnavailable = ("E_SELF_EXCLUDE_UNAVAILABLE", "本机无法排除自己播放的声音，已改为耳机模式", &["我已戴耳机", "关闭朗读与自听"], Retry::No),
    AsrEmpty = ("E_ASR_EMPTY", "没听清，请再说一遍", &["重录"], Retry::No),
    AsrFail = ("E_ASR_FAIL", "语音识别出错", &["重试"], Retry::Times(1)),
    RecTooLong = ("E_REC_TOO_LONG", "录音不再因时长自动结束；保留码位做兼容，不再产生", &[], Retry::No),
    TrTimeout = ("E_TR_TIMEOUT", "翻译接口 {X} 秒没有响应", &["重试", "换备用"], Retry::Times(2)),
    TrAuth = ("E_TR_AUTH", "翻译接口密钥无效", &["去设置"], Retry::No),
    TrRate = ("E_TR_RATE", "翻译接口请求过多，稍后自动重试", &[], Retry::Backoff),
    TrServer = ("E_TR_SERVER", "翻译接口出错", &["重试", "换备用"], Retry::Times(2)),
    TrNet = ("E_TR_NET", "无法连接翻译接口，请检查网络", &["重试"], Retry::Yes),
    TrQuota = ("E_TR_QUOTA", "翻译额度用完了，请充值或切换到本地模型", &["去设置"], Retry::No),
    TrLocalDown = ("E_TR_LOCAL_DOWN", "本地翻译模型没有运行，请先打开它", &["检测本地模型"], Retry::Yes),
    DeviceDegraded = ("E_DEVICE_DEGRADED", "音频设备状态变差，已自动降级以保持流畅", &["查看详情"], Retry::No),
    DeviceFormatUnsupported = ("E_DEVICE_FORMAT_UNSUPPORTED", "这台设备的输入格式暂不支持", &["重新检测", "重新选择"], Retry::No),
    TrBad = ("E_TR_BAD", "翻译返回内容异常", &["重试"], Retry::Times(1)),
    TrBreaker = ("E_TR_BREAKER", "翻译接口连续失败，已暂停，原文已保留", &["重试"], Retry::No),
    TtsFail = ("E_TTS_FAIL", "合成语音失败，已改用系统声音", &["重试"], Retry::ThenDegrade),
    ModelMissing = ("E_MODEL_MISSING", "语音模型不完整", &["修复"], Retry::No),
    ModelHash = ("E_MODEL_HASH", "模型文件损坏", &["修复"], Retry::No),
    DlFail = ("E_DL_FAIL", "下载失败", &["重试", "换镜像"], Retry::Yes),
    HotkeyConflict = ("E_HOTKEY_CONFLICT", "该快捷键已被占用", &["换一个"], Retry::No),
    HotkeyLost = ("E_HOTKEY_LOST", "已自动结束录音", &[], Retry::No),
    OverlayFs = ("E_OVERLAY_FS", "全屏下无法显示悬浮字幕，已改为顶部字幕条", &[], Retry::No),
    Db = ("E_DB", "历史保存失败", &["重试"], Retry::Yes),
    DiskFull = ("E_DISK_FULL", "磁盘空间不够，还差约 {X} GB", &["重试", "打开存储设置"], Retry::No),
    ConfigCorrupt = ("E_CONFIG_CORRUPT", "设置文件读不出来，已恢复为推荐设置，原文件已备份", &["查看备份"], Retry::No),
    NoInputDevice = ("E_NO_INPUT_DEVICE", "找不到可用的麦克风", &["选择设备"], Retry::No),
    AutoDefaultRestore = ("E_AUTO_DEFAULT_RESTORE", "原来的麦克风不在了，系统默认输入还指向同传箱麦克风", &["重新选择"], Retry::No),
    ListenRoomUnset = ("E_LISTEN_ROOM_UNSET", "还没选房间麦克风，同室收音没法开始", &["去设备状态"], Retry::No),
    ListenRoomLost = ("E_LISTEN_ROOM_LOST", "房间麦克风不在了，同室收音已停（没有自动换设备）", &["重新检测", "重新选择"], Retry::No),
    ListenRoomPerm = ("E_LISTEN_ROOM_PERM", "没有麦克风权限，听不到房间里的声音", &["打开系统设置"], Retry::No),
    TrUnconfigured = ("E_TR_UNCONFIGURED", "翻译接口未设置，目前只显示原文", &["去设置"], Retry::No),
    TrSysmtPack = ("E_TR_SYSMT_PACK", "系统翻译的语言包还没下载，字幕先显示原文", &["下载语言包", "去设置"], Retry::No),
    TrSysmtUnsupported = ("E_TR_SYSMT_UNSUPPORTED", "这台电脑不支持系统翻译", &["换翻译方式"], Retry::No),
    TrSysmtUnavailable = ("E_TR_SYSMT_UNAVAILABLE", "系统翻译没能启动，字幕先显示原文", &["重试", "换翻译方式"], Retry::Times(1)),
    LinkAuth = ("E_LINK_AUTH", "云端同传的密钥无效，已停在句边界", &["去设置", "回本地"], Retry::No),
    LinkUnconfigured = ("E_LINK_UNCONFIGURED", "云端同传还没填写 Key，暂未开始", &["去设置", "回本地"], Retry::No),
    LinkOffline = ("E_LINK_OFFLINE", "连不上云端同传服务，请检查网络", &["重试", "回本地"], Retry::No),
    LinkRate = ("E_LINK_RATE", "云端同传请求过多，正在稍后重试", &["回本地"], Retry::Backoff),
    LinkDrop = ("E_LINK_DROP", "云端同传连接断了", &["回本地", "重试"], Retry::Times(3)),
    LinkAudio = ("E_LINK_AUDIO", "云端译音送不到设备，字幕还在", &["检查设备"], Retry::No),
    LanCaptionsFail = ("E_LAN_CAPTIONS_FAIL", "同网络看字幕没能打开", &["重试"], Retry::No),
    Internal = ("E_INTERNAL", "出了点问题", &["导出诊断"], Retry::No),
}

impl ErrorCode {
    /// 用户文案键（i18n key），如 `err.E_TR_TIMEOUT.message`。
    pub fn message_key(self) -> String {
        format!("err.{}.message", self.as_str())
    }
    /// 按钮文案键。
    pub fn button_key(self, idx: usize) -> String {
        format!("err.{}.button.{}", self.as_str(), idx)
    }
    /// 用 `{名}`→值 替换默认文案里的占位符（如 E_TR_TIMEOUT 的 `{X}` 填 `translate.timeout_s`，
    /// E_DISK_FULL 的 `{X}` 填 GB）。未提供的占位符原样保留；值不得含识别/翻译文本或密钥。
    pub fn message_with(self, subs: &[(&str, &str)]) -> String {
        let mut out = self.default_message().to_string();
        for (k, v) in subs {
            out = out.replace(&format!("{{{k}}}"), v);
        }
        out
    }
    /// 是否有任何自动重试。
    pub const fn retryable(self) -> bool {
        !matches!(self.retry(), Retry::No)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 统一应用错误。`detail` 仅进诊断包，禁止放入识别/翻译文本、密钥。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{code}{}", .detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default())]
pub struct AppError {
    pub code: ErrorCode,
    pub detail: Option<String>,
}

impl AppError {
    pub const fn new(code: ErrorCode) -> Self {
        Self { code, detail: None }
    }
    pub fn with_detail(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: Some(detail.into()),
        }
    }
    /// 映射不到的错误用 `E_INTERNAL`。
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::with_detail(ErrorCode::Internal, detail)
    }
    pub fn user_message(&self) -> &'static str {
        self.code.default_message()
    }
    /// 含占位符文案的填充版（见 [`ErrorCode::message_with`]）。
    pub fn user_message_with(&self, subs: &[(&str, &str)]) -> String {
        self.code.message_with(subs)
    }
    pub fn message_key(&self) -> String {
        self.code.message_key()
    }
    pub fn buttons(&self) -> &'static [&'static str] {
        self.code.buttons()
    }
    pub fn retryable(&self) -> bool {
        self.code.retryable()
    }
}

impl From<ErrorCode> for AppError {
    fn from(code: ErrorCode) -> Self {
        Self::new(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn parse_retry(s: &str) -> Retry {
        match s {
            "否" => Retry::No,
            "是" => Retry::Yes,
            "是(退避)" => Retry::Backoff,
            "是→降级" => Retry::ThenDegrade,
            other => {
                let n: u8 = other
                    .chars()
                    .find(|c| c.is_ascii_digit())
                    .and_then(|c| c.to_digit(10))
                    .map(|d| d as u8)
                    .unwrap_or(0);
                if other.contains("后降级") {
                    Retry::TimesThenDegrade(n)
                } else {
                    Retry::Times(n)
                }
            }
        }
    }

    #[test]
    fn matches_errors_md() {
        let md = include_str!("../../../spec/errors.md");
        let mut seen = HashSet::new();
        for line in md.lines().filter(|l| l.starts_with("| E_")) {
            let c: Vec<&str> = line
                .trim()
                .trim_matches('|')
                .split(" | ")
                .map(str::trim)
                .collect();
            assert_eq!(c.len(), 5, "bad row: {line}");
            let code = ErrorCode::parse(c[0]).unwrap_or_else(|| panic!("missing code {}", c[0]));
            assert_eq!(code.default_message(), c[2], "message {}", c[0]);
            let btns: Vec<&str> = if c[3] == "—" {
                vec![]
            } else {
                c[3].split(" / ").map(str::trim).collect()
            };
            assert_eq!(code.buttons(), btns.as_slice(), "buttons {}", c[0]);
            assert_eq!(code.retry(), parse_retry(c[4]), "retry {}", c[0]);
            assert_eq!(code.retryable(), c[4] != "否");
            seen.insert(code);
        }
        assert_eq!(
            seen.len(),
            ErrorCode::ALL.len(),
            "enum has codes not in errors.md"
        );
    }

    #[test]
    fn roundtrip_and_keys() {
        for &c in ErrorCode::ALL {
            assert_eq!(ErrorCode::parse(c.as_str()), Some(c));
            assert!(c.as_str().starts_with("E_"));
            assert_eq!(c.message_key(), format!("err.{}.message", c.as_str()));
        }
        assert_eq!(ErrorCode::parse("E_NOPE"), None);
    }

    #[test]
    fn app_error_display_and_conversion() {
        let e: AppError = ErrorCode::TrTimeout.into();
        assert_eq!(e.to_string(), "E_TR_TIMEOUT");
        assert_eq!(e.user_message(), "翻译接口 {X} 秒没有响应");
        assert_eq!(e.user_message_with(&[("X", "8")]), "翻译接口 8 秒没有响应");
        assert_eq!(
            ErrorCode::TrTimeout.message_with(&[("X", "15")]),
            "翻译接口 15 秒没有响应",
            "文案随 translate.timeout_s 变化，不再写死 8 秒"
        );
        assert_eq!(
            ErrorCode::TrTimeout.message_with(&[]),
            "翻译接口 {X} 秒没有响应",
            "未提供占位符值时原样保留"
        );
        assert!(e.retryable());
        let e = AppError::with_detail(ErrorCode::Db, "locked");
        assert_eq!(e.to_string(), "E_DB: locked");
        assert_eq!(AppError::internal("x").code, ErrorCode::Internal);
        assert!(!ErrorCode::TrAuth.retryable());
    }
}
