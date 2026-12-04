//! 断网、限流与降级的分类逻辑（T-0036）：网络故障种类（离线/DNS/TLS/代理）、
//! HTTP/传输/畸形响应 → `TranslateError`、密钥状态检查。
//!
//! genai 不可用，故分类基于可注入的错误种类枚举（[`RawFailure`]），由真实后端适配层填充。
//! 重试沿用 `retry.rs`，熔断沿用 `breaker.rs`；这里不含文本与密钥，`detail` 只写 `reason=…`。

use ptt_core::ErrorCode;

use crate::secret::{SecretError, SecretStore};
use crate::{TrKind, TranslateError};

/// E_TR_NET 的 detail.reason（与 spec/errors.md 一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetFault {
    Offline,
    Dns,
    Tls,
    Proxy,
}

impl NetFault {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Dns => "dns",
            Self::Tls => "tls",
            Self::Proxy => "proxy",
        }
    }
}

/// E_TR_QUOTA 的 detail.reason。
pub const QUOTA_PAYMENT: &str = "payment_required";
pub const QUOTA_RATE: &str = "quota_exceeded";
pub const QUOTA_BUDGET: &str = "budget_cap";

fn with_reason(kind: TrKind, reason: &str) -> TranslateError {
    TranslateError::new(kind).with_detail(format!("reason={reason}"))
}

pub fn net_error(fault: NetFault) -> TranslateError {
    with_reason(TrKind::Net, fault.reason())
}

/// 达到 `llm.budget` 上限且 `on_cap≠continue`。
pub fn budget_cap_error() -> TranslateError {
    with_reason(TrKind::Quota, QUOTA_BUDGET)
}

/// 传输层错误种类（由真实后端把 reqwest/hyper 错误映射到此枚举）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    ConnectRefused,
    Timeout,
    Net(NetFault),
    /// 连接被重置/流中断。
    Reset,
    Other,
}

/// 一次失败调用的原始信号（不含文本）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawFailure {
    Http {
        status: u16,
        /// 响应体表明额度/余额不足（见 [`body_signals_quota`]）。
        quota: bool,
        retry_after_ms: Option<u64>,
    },
    Transport(TransportKind),
    /// 响应体不是合法/预期的 JSON，或内容为空。
    BadBody,
}

/// 分类。`local`=本地后端：连接被拒=本地后端未运行（E_TR_LOCAL_DOWN），其余同云。
pub fn classify(local: bool, f: &RawFailure) -> TranslateError {
    match f {
        RawFailure::Http {
            status,
            quota,
            retry_after_ms,
        } => {
            // 407 = 前置代理要求认证：链路问题，归 E_TR_NET.reason=proxy（失败注入矩阵 2026-11-28）。
            // 绝不能报成“响应异常/鉴权失败”——那会把用户引到错误的设置页。
            if *status == 407 {
                return net_error(NetFault::Proxy);
            }
            let mut e = TranslateError::from_http(*status, *quota, *retry_after_ms);
            if e.kind == TrKind::Quota {
                let r = if *status == 402 {
                    QUOTA_PAYMENT
                } else {
                    QUOTA_RATE
                };
                e.detail = Some(format!("reason={r}"));
            }
            if local && matches!(e.kind, TrKind::Server | TrKind::Timeout) && *status == 503 {
                // 本地后端加载模型期间常返回 503。
                return with_reason(TrKind::LocalDown, "loading");
            }
            e
        }
        RawFailure::Transport(t) => match t {
            TransportKind::ConnectRefused if local => with_reason(TrKind::LocalDown, "not_running"),
            TransportKind::ConnectRefused => net_error(NetFault::Offline),
            TransportKind::Timeout => TranslateError::new(TrKind::Timeout),
            TransportKind::Net(fault) => net_error(*fault),
            TransportKind::Reset => TranslateError::new(TrKind::Net).with_detail("reason=reset"),
            TransportKind::Other => TranslateError::new(TrKind::Net),
        },
        RawFailure::BadBody => TranslateError::new(TrKind::Bad),
    }
}

/// 429/4xx 响应体是否表示额度/余额不足。只做关键字判断，不保留、不记录 body。
pub fn body_signals_quota(body: &str) -> bool {
    let b = body.to_ascii_lowercase();
    [
        "insufficient_quota",
        "insufficient balance",
        "insufficient_balance",
        "exceeded your current quota",
        "quota exceeded",
        "quota_exceeded",
        "out of credit",
        "insufficient credit",
        "余额不足",
        "额度已用尽",
        "额度不足",
        "额度已耗尽",
        "超出额度",
    ]
    .iter()
    .any(|k| b.contains(k))
}

/// 解析 OpenAI 兼容的非流式响应体，取 `choices[0].message.content`。
/// 非 JSON、结构不符、内容为空（或只有空白）一律 `Bad`；错误里不含 body。
pub fn parse_chat_body(body: &str) -> Result<String, TranslateError> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|_| TranslateError::new(TrKind::Bad))?;
    let text = v
        .pointer("/choices/0/message/content")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match text {
        Some(t) => Ok(t.to_string()),
        None => Err(TranslateError::new(TrKind::Bad)),
    }
}

/// 云后端密钥状态（`SecretStore` 的 key 为后端 id，如 `llm_deepseek`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStatus {
    Present,
    Missing,
    /// 配置文件不可读/损坏/被拒绝（提示“密钥文件读不出来”，不含内容）。
    Unreadable,
}

pub fn key_status(store: &dyn SecretStore, id: &str) -> KeyStatus {
    match store.get(id) {
        Ok(Some(s)) if !s.is_empty() => KeyStatus::Present,
        Ok(_) => KeyStatus::Missing,
        Err(SecretError::Backend(_)) => KeyStatus::Unreadable,
    }
}

/// 密钥不可用时的错误（E_TR_UNCONFIGURED，reason 区分缺失/不可读）。
pub fn key_error(status: KeyStatus) -> Option<TranslateError> {
    match status {
        KeyStatus::Present => None,
        KeyStatus::Missing => Some(with_reason(TrKind::Unconfigured, "key_missing")),
        KeyStatus::Unreadable => Some(with_reason(TrKind::Unconfigured, "secret_unreadable")),
    }
}

/// 会前预检结果的一行（后端名 + 通过/错误码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightItem {
    pub backend: String,
    pub result: Result<(), ErrorCode>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::{FileSecretStore, MemorySecretStore, Secret};

    fn reason(e: &TranslateError) -> Option<&str> {
        e.detail.as_deref().and_then(|d| d.strip_prefix("reason="))
    }

    #[test]
    fn http_429_401_402() {
        let rl = classify(
            false,
            &RawFailure::Http {
                status: 429,
                quota: false,
                retry_after_ms: Some(1500),
            },
        );
        assert_eq!(
            (rl.kind, rl.retry_after_ms),
            (TrKind::RateLimited, Some(1500))
        );
        assert!(rl.is_retryable());
        let auth = classify(
            false,
            &RawFailure::Http {
                status: 401,
                quota: false,
                retry_after_ms: None,
            },
        );
        assert_eq!(auth.kind, TrKind::Auth);
        assert!(!auth.is_retryable() && !auth.counts_for_breaker());
        let q402 = classify(
            false,
            &RawFailure::Http {
                status: 402,
                quota: false,
                retry_after_ms: None,
            },
        );
        assert_eq!(
            (q402.kind, reason(&q402)),
            (TrKind::Quota, Some(QUOTA_PAYMENT))
        );
        let q429 = classify(
            false,
            &RawFailure::Http {
                status: 429,
                quota: true,
                retry_after_ms: None,
            },
        );
        assert_eq!(
            (q429.kind, reason(&q429)),
            (TrKind::Quota, Some(QUOTA_RATE))
        );
        assert!(!q429.is_retryable());
    }

    #[test]
    fn network_reasons() {
        for (f, r) in [
            (NetFault::Offline, "offline"),
            (NetFault::Dns, "dns"),
            (NetFault::Tls, "tls"),
            (NetFault::Proxy, "proxy"),
        ] {
            let e = classify(false, &RawFailure::Transport(TransportKind::Net(f)));
            assert_eq!((e.kind, reason(&e)), (TrKind::Net, Some(r)));
            assert!(e.is_retryable());
        }
        let t = classify(false, &RawFailure::Transport(TransportKind::Timeout));
        assert_eq!(t.kind, TrKind::Timeout);
    }

    #[test]
    fn local_refused_is_local_down_cloud_refused_is_net() {
        let r = RawFailure::Transport(TransportKind::ConnectRefused);
        let l = classify(true, &r);
        assert_eq!(
            (l.kind, reason(&l)),
            (TrKind::LocalDown, Some("not_running"))
        );
        assert_eq!(classify(false, &r).kind, TrKind::Net);
    }

    /// 失败注入矩阵 2026-11-28（代理 407）：前置代理要求认证 → E_TR_NET.reason=proxy，可重试。
    #[test]
    fn proxy_407_is_net_proxy_retryable() {
        for local in [false, true] {
            let e = classify(
                local,
                &RawFailure::Http {
                    status: 407,
                    quota: false,
                    retry_after_ms: None,
                },
            );
            assert_eq!(
                (e.kind, reason(&e)),
                (TrKind::Net, Some(NetFault::Proxy.reason())),
                "local={local}"
            );
            assert!(e.is_retryable());
        }
    }

    #[test]
    fn malformed_json_is_bad_and_leaks_nothing() {
        const SECRET: &str = "SECRET-BODY-42";
        for body in [
            "",
            "not json SECRET-BODY-42",
            "{\"choices\":[]}",
            "{\"choices\":[{\"message\":{\"content\":\"  \"}}]}",
            "{\"choices\":[{\"message\":{\"content\":123}}]}",
            "{\"choices\":[{\"message\":{\"content\":\"SECRET-BODY-42\"",
        ] {
            let e = parse_chat_body(body).unwrap_err();
            assert_eq!(e.kind, TrKind::Bad, "{body}");
            assert!(!format!("{e:?}").contains(SECRET));
        }
        let ok = parse_chat_body("{\"choices\":[{\"message\":{\"content\":\" 你好 \"}}]}");
        assert_eq!(ok.unwrap(), "你好");
        assert_eq!(classify(false, &RawFailure::BadBody).kind, TrKind::Bad);
        assert_eq!(TranslateError::new(TrKind::Bad).kind_retry_cap(), Some(1));
    }

    #[test]
    fn quota_body_detection() {
        assert!(body_signals_quota(
            "{\"error\":{\"code\":\"insufficient_quota\"}}"
        ));
        assert!(body_signals_quota("Insufficient Balance"));
        assert!(!body_signals_quota("{\"error\":\"rate limit\"}"));
        for yes in [
            "Quota exceeded for project",
            "您的余额不足",
            "账户额度已用尽",
            "out of credits",
        ] {
            assert!(body_signals_quota(yes), "{yes}");
        }
        for no in [
            "please check your billing page for rate limits",
            "请求过于频繁，已触发额度限速，请稍后重试",
            "Too many requests, slow down",
        ] {
            assert!(!body_signals_quota(no), "{no}");
        }
    }

    #[test]
    fn budget_cap_reason() {
        let e = budget_cap_error();
        assert_eq!((e.kind, reason(&e)), (TrKind::Quota, Some(QUOTA_BUDGET)));
    }

    #[test]
    fn key_states_and_no_secret_in_errors() {
        let mem = MemorySecretStore::new();
        assert_eq!(key_status(&mem, "llm_x"), KeyStatus::Missing);
        mem.set("llm_x", Secret::new("sk-PLACEHOLDER-KEY")).unwrap();
        assert_eq!(key_status(&mem, "llm_x"), KeyStatus::Present);
        assert!(key_error(KeyStatus::Present).is_none());
        mem.set("llm_e", Secret::new("")).unwrap();
        assert_eq!(key_status(&mem, "llm_e"), KeyStatus::Missing);

        // 配置文件损坏 → Unreadable，且错误不含文件内容。
        let dir = std::env::temp_dir().join(format!("ptt-res-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("secrets.json");
        std::fs::write(&p, "{broken sk-PLACEHOLDER-KEY").unwrap();
        let fs = FileSecretStore::new(&p);
        let st = key_status(&fs, "llm_x");
        assert_eq!(st, KeyStatus::Unreadable);
        let e = key_error(st).unwrap();
        assert_eq!(
            (e.kind, reason(&e)),
            (TrKind::Unconfigured, Some("secret_unreadable"))
        );
        assert!(!format!("{e:?}").contains("PLACEHOLDER"));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 所有 reason 字面量必须出现在 spec/errors.md。
    #[test]
    fn reasons_match_errors_md() {
        let spec = include_str!("../../../spec/errors.md");
        for r in [
            "offline",
            "dns",
            "tls",
            "proxy",
            "reset",
            QUOTA_PAYMENT,
            QUOTA_RATE,
            QUOTA_BUDGET,
            "not_installed",
            "not_running",
            "no_model",
            "loading",
            "key_missing",
            "secret_unreadable",
        ] {
            assert!(spec.contains(r), "errors.md 缺 reason {r}");
        }
    }
}
