//! 翻译错误与 core 错误码映射（spec/errors.md）。

use ptt_core::{AppError, ErrorCode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrKind {
    Timeout,
    Auth,
    RateLimited,
    Server,
    /// 网络不通（含断流）。
    Net,
    Quota,
    LocalDown,
    /// 响应无法解析/乱码/空。
    Bad,
    Unconfigured,
    /// 熔断打开，未发请求。
    BreakerOpen,
    /// 系统翻译语言包未安装（`state=supported`）。
    SystemMtPack,
    /// 系统翻译不支持该语言对或系统版本不足。
    SystemMtUnsupported,
    /// 系统翻译 helper 不可用（缺失/崩溃/超时）。
    SystemMtUnavailable,
}

/// 翻译错误；`detail` 禁止含文本与密钥。Display 仅输出错误码，不含 `detail`。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.code())]
pub struct TranslateError {
    pub kind: TrKind,
    pub retry_after_ms: Option<u64>,
    pub detail: Option<String>,
}

impl TranslateError {
    pub fn new(kind: TrKind) -> Self {
        Self {
            kind,
            retry_after_ms: None,
            detail: None,
        }
    }
    pub fn with_retry_after(mut self, ms: u64) -> Self {
        self.retry_after_ms = Some(ms);
        self
    }
    pub fn with_detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(d.into());
        self
    }

    /// 由 HTTP 状态码分类。`quota` 表示响应体表明额度/余额不足（402 或 429+quota）。
    /// 407（代理要求认证）归 `Net`：这是链路问题，不是后端/凭据问题（reason=proxy 由
    /// `resilience::classify` 补上）。
    pub fn from_http(status: u16, quota: bool, retry_after_ms: Option<u64>) -> Self {
        let kind = match status {
            408 => TrKind::Timeout,
            401 | 403 => TrKind::Auth,
            402 => TrKind::Quota,
            407 => TrKind::Net,
            429 if quota => TrKind::Quota,
            429 => TrKind::RateLimited,
            500..=599 => TrKind::Server,
            _ => TrKind::Bad,
        };
        Self {
            kind,
            retry_after_ms,
            detail: Some(format!("http {status}")),
        }
    }

    /// 429/5xx/超时/断流/本地后端未就绪（spec/errors.md）及乱码(Bad，仅 1 次，见 `max_retries_for`)可重试；
    /// 额度、鉴权、未配置、熔断不重试。
    pub fn is_retryable(&self) -> bool {
        matches!(
            self.kind,
            TrKind::Timeout
                | TrKind::RateLimited
                | TrKind::Server
                | TrKind::Net
                | TrKind::LocalDown
                | TrKind::Bad
                | TrKind::SystemMtUnavailable
        )
    }

    /// 该错误类型的重试次数独立上限（None=只受全局 max_retries 限制）。
    pub fn kind_retry_cap(&self) -> Option<u32> {
        match self.kind {
            // 乱码与系统翻译 helper 不可用都只自动重试 1 次（spec/errors.md）。
            TrKind::Bad | TrKind::SystemMtUnavailable => Some(1),
            _ => None,
        }
    }

    /// 是否计入熔断失败：Auth/Quota/Unconfigured/BreakerOpen 是配置/额度问题，换时间不会好，
    /// 且不代表后端不可用，不计入；Bad 计入（后端持续返回乱码视为不健康）。
    pub fn counts_for_breaker(&self) -> bool {
        !matches!(
            self.kind,
            TrKind::Auth
                | TrKind::Quota
                | TrKind::Unconfigured
                | TrKind::BreakerOpen
                | TrKind::SystemMtPack
                | TrKind::SystemMtUnsupported
        )
    }

    pub fn code(&self) -> ErrorCode {
        match self.kind {
            TrKind::Timeout => ErrorCode::TrTimeout,
            TrKind::Auth => ErrorCode::TrAuth,
            TrKind::RateLimited => ErrorCode::TrRate,
            TrKind::Server => ErrorCode::TrServer,
            TrKind::Net => ErrorCode::TrNet,
            TrKind::Quota => ErrorCode::TrQuota,
            TrKind::LocalDown => ErrorCode::TrLocalDown,
            TrKind::Bad => ErrorCode::TrBad,
            TrKind::Unconfigured => ErrorCode::TrUnconfigured,
            TrKind::BreakerOpen => ErrorCode::TrBreaker,
            TrKind::SystemMtPack => ErrorCode::TrSysmtPack,
            TrKind::SystemMtUnsupported => ErrorCode::TrSysmtUnsupported,
            TrKind::SystemMtUnavailable => ErrorCode::TrSysmtUnavailable,
        }
    }

    pub fn to_app_error(&self) -> AppError {
        match &self.detail {
            Some(d) => AppError::with_detail(self.code(), d.clone()),
            None => AppError::new(self.code()),
        }
    }
}

impl From<TranslateError> for AppError {
    fn from(e: TranslateError) -> Self {
        e.to_app_error()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_is_code_only_and_never_includes_detail() {
        let e = TranslateError::new(TrKind::Bad).with_detail("PAYLOAD-SENTINEL");
        assert_eq!(e.to_string(), e.code().to_string());
        assert!(!e.to_string().contains("PAYLOAD-SENTINEL"));
        let _: &dyn std::error::Error = &e;
    }

    #[test]
    fn http_mapping() {
        let k = |s, q| TranslateError::from_http(s, q, None).kind;
        assert_eq!(k(401, false), TrKind::Auth);
        assert_eq!(k(403, false), TrKind::Auth);
        assert_eq!(k(402, false), TrKind::Quota);
        assert_eq!(k(429, true), TrKind::Quota);
        assert_eq!(k(429, false), TrKind::RateLimited);
        assert_eq!(k(503, false), TrKind::Server);
        assert_eq!(k(418, false), TrKind::Bad);
        assert_eq!(k(408, false), TrKind::Timeout);
        assert_eq!(k(407, false), TrKind::Net);
    }

    #[test]
    fn breaker_counting() {
        assert!(!TranslateError::new(TrKind::Auth).counts_for_breaker());
        assert!(!TranslateError::new(TrKind::Quota).counts_for_breaker());
        assert!(TranslateError::new(TrKind::Bad).counts_for_breaker());
        assert!(TranslateError::new(TrKind::Server).counts_for_breaker());
    }

    #[test]
    fn codes_and_retryability() {
        use TrKind::*;
        let cases = [
            (Timeout, ErrorCode::TrTimeout, true),
            (Auth, ErrorCode::TrAuth, false),
            (RateLimited, ErrorCode::TrRate, true),
            (Server, ErrorCode::TrServer, true),
            (Net, ErrorCode::TrNet, true),
            (Quota, ErrorCode::TrQuota, false),
            (LocalDown, ErrorCode::TrLocalDown, true),
            (Bad, ErrorCode::TrBad, true),
            (Unconfigured, ErrorCode::TrUnconfigured, false),
            (BreakerOpen, ErrorCode::TrBreaker, false),
        ];
        for (k, c, r) in cases {
            let e = TranslateError::new(k);
            assert_eq!(e.code(), c);
            assert_eq!(e.is_retryable(), r, "{k:?}");
            assert_eq!(AppError::from(e).code, c);
        }
    }
}
