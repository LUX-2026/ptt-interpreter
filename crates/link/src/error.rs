//! 错误分类与映射。
//!
//! 红线：任何错误串都不得包含 Access Token / Refresh Token / client_secret / API Key
//! （`spec/errors.md` 注、见 docs/pitfalls.md 第 11 条）。本模块只产出**枚举原因**，从不拼接底层库的
//! `Display`（reqwest/tungstenite 的 Display 可能带 URL 与 query），因此天然脱敏。

/// `spec/errors.md` 的 `E_LINK_*` 分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkErrorKind {
    Auth,
    Unconfigured,
    Offline,
    Rate,
    Drop,
    Audio,
}

impl LinkErrorKind {
    /// `spec/errors.md` 的错误码（不带文本）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "E_LINK_AUTH",
            Self::Unconfigured => "E_LINK_UNCONFIGURED",
            Self::Offline => "E_LINK_OFFLINE",
            Self::Rate => "E_LINK_RATE",
            Self::Drop => "E_LINK_DROP",
            Self::Audio => "E_LINK_AUDIO",
        }
    }
}

/// `E_LINK_OFFLINE.detail.reason`（`spec/errors.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineReason {
    Offline,
    Dns,
    Tls,
    Proxy,
    Timeout,
    Other,
}

impl OfflineReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Dns => "dns",
            Self::Tls => "tls",
            Self::Proxy => "proxy",
            Self::Timeout => "timeout",
            Self::Other => "other",
        }
    }
}

/// `E_LINK_DROP.detail.reason`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    Closed,
    Timeout,
    Exhausted,
}

impl DropReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Timeout => "timeout",
            Self::Exhausted => "exhausted",
        }
    }
}

/// 鉴权失败原因（只用于本地提示与日志，不含凭据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthReason {
    /// 未提供凭据（API Key 为空）。
    Missing,
    /// ADC 凭据文件读不到（macOS App Sandbox 会阻断 `~/.config`）。
    CredentialsMissing,
    /// ADC 文件存在但不是 `authorized_user` 或字段不全。
    CredentialsInvalid,
    /// OAuth 刷新被拒（refresh_token 失效 / client 被删）。
    RefreshRejected,
    /// 业务请求被拒（401/403），凭据无效或项目无权限。
    Rejected,
}

/// 云端腿失败（映射到 `E_LINK_*`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFailure {
    Auth(AuthReason),
    Offline(OfflineReason),
    Rate,
    Drop(DropReason),
    Audio,
    /// 协议校验失败（例如 `live` 未给模型）：属于配置错误，按 `E_LINK_AUTH` 处理，
    /// 提示去设置对应项（不重试）。
    Config,
    /// 凭据从未填写（与 `Auth` 不同：没有提交过任何凭据，服务端没有拒绝过什么）。
    /// 归 `E_LINK_UNCONFIGURED`，不重试。
    Unconfigured,
}

impl LinkFailure {
    pub const fn kind(self) -> LinkErrorKind {
        match self {
            Self::Auth(_) | Self::Config => LinkErrorKind::Auth,
            Self::Unconfigured => LinkErrorKind::Unconfigured,
            Self::Offline(_) => LinkErrorKind::Offline,
            Self::Rate => LinkErrorKind::Rate,
            Self::Drop(_) => LinkErrorKind::Drop,
            Self::Audio => LinkErrorKind::Audio,
        }
    }

    /// 是否值得按重连阶梯重试（鉴权与配置错误不重试）。
    pub const fn retryable(self) -> bool {
        matches!(self, Self::Offline(_) | Self::Rate | Self::Drop(_))
    }
}

/// HTTP 状态码 → 失败分类（OAuth 刷新、WebSocket 握手与 REST 探活共用）。
///
/// 407 是代理要求认证（隧道/代理凭据缺失或错误），属于**链路**问题而不是凭据问题：
/// 归 `E_LINK_OFFLINE.reason=proxy`，可重试，绝不能让用户去重登云端服务。
pub const fn classify_http_status(status: u16) -> LinkFailure {
    match status {
        401 | 403 => LinkFailure::Auth(AuthReason::Rejected),
        407 => LinkFailure::Offline(OfflineReason::Proxy),
        429 => LinkFailure::Rate,
        500..=599 => LinkFailure::Drop(DropReason::Closed),
        _ => LinkFailure::Drop(DropReason::Closed),
    }
}

/// 把 `reqwest` 错误压成**不含 URL** 的原因枚举。只读取错误链的类别，不格式化它。
pub fn classify_reqwest(err: &reqwest::Error) -> OfflineReason {
    if err.is_timeout() {
        return OfflineReason::Timeout;
    }
    if err.is_connect() {
        // reqwest 把 DNS / TCP / TLS 都归为 connect；TLS 事实由 source 链里的 rustls 出现判断。
        if error_chain_contains(err, "tls") || error_chain_contains(err, "certificate") {
            return OfflineReason::Tls;
        }
        if error_chain_contains(err, "dns") || error_chain_contains(err, "name or service") {
            return OfflineReason::Dns;
        }
        if error_chain_contains(err, "proxy") {
            return OfflineReason::Proxy;
        }
        return OfflineReason::Offline;
    }
    OfflineReason::Other
}

/// 遍历 `source()` 链，检查是否含某个小写关键字（不把内容带出本函数）。
fn error_chain_contains(err: &(dyn std::error::Error + 'static), needle: &str) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        if e.to_string().to_ascii_lowercase().contains(needle) {
            return true;
        }
        cur = e.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_match_spec() {
        assert_eq!(LinkErrorKind::Auth.as_str(), "E_LINK_AUTH");
        assert_eq!(LinkErrorKind::Unconfigured.as_str(), "E_LINK_UNCONFIGURED");
        assert_eq!(LinkErrorKind::Offline.as_str(), "E_LINK_OFFLINE");
        assert_eq!(LinkErrorKind::Rate.as_str(), "E_LINK_RATE");
        assert_eq!(LinkErrorKind::Drop.as_str(), "E_LINK_DROP");
        assert_eq!(LinkErrorKind::Audio.as_str(), "E_LINK_AUDIO");
    }

    #[test]
    fn auth_and_config_are_not_retryable() {
        assert!(!classify_http_status(401).retryable());
        assert!(!classify_http_status(403).retryable());
        assert!(!LinkFailure::Config.retryable());
        assert!(classify_http_status(429).retryable());
        assert!(classify_http_status(503).retryable());
    }

    #[test]
    fn proxy_407_is_offline_with_proxy_reason_not_auth() {
        // 失败注入矩阵 2026-11-28：407 是代理认证，不是云端凭据问题。
        let f = classify_http_status(407);
        assert_eq!(f, LinkFailure::Offline(OfflineReason::Proxy));
        assert_eq!(f.kind(), LinkErrorKind::Offline);
        assert!(f.retryable(), "代理 407 必须走重连阶梯，不得让用户重登");
    }

    #[test]
    fn reasons_match_spec_detail_tokens() {
        assert_eq!(OfflineReason::Dns.as_str(), "dns");
        assert_eq!(OfflineReason::Tls.as_str(), "tls");
        assert_eq!(OfflineReason::Proxy.as_str(), "proxy");
        assert_eq!(DropReason::Exhausted.as_str(), "exhausted");
    }
}
