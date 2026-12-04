//! 纪要术语回灌（票 18）：纪要引擎每轮产出的专名（人名/产品名/项目名）→ 旁听定稿句翻译的
//! 文档级上下文。仅内存、仅本场：按 `session_id` 隔离，不落库、不跨会话累积。
//!
//! 生产者：`composition::minutes_svc::MinutesDriver` 在每轮 `Applied` 后发布；
//! 消费者：`listen::actor` 每句定稿翻译前按 [`TERMS_REFRESH_MS`] 节流读取。

use std::sync::{Mutex, PoisonError};

/// 读取侧最短重读间隔（毫秒，对齐 Cicada `Notes.swift` 的 45s 轮次口径）。
pub const TERMS_REFRESH_MS: i64 = 45_000;

#[derive(Default)]
struct Board {
    session_id: Option<i64>,
    terms: Vec<String>,
}

/// 会话术语板。`publish` 覆盖为本场最新集合（术语表只增不减由引擎保证）。
#[derive(Default)]
pub struct TermsBoard {
    inner: Mutex<Board>,
}

impl TermsBoard {
    /// 发布某场会议的术语集合。旧场次的集合随之失效（读取方按 `session_id` 过滤）。
    pub fn publish(&self, session_id: i64, terms: Vec<String>) {
        let mut b = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        b.session_id = Some(session_id);
        b.terms = terms;
    }

    /// 读某场会议的术语；不是这一场或还没发布过 → 空。
    pub fn terms_for(&self, session_id: i64) -> Vec<String> {
        let b = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if b.session_id == Some(session_id) {
            b.terms.clone()
        } else {
            Vec::new()
        }
    }
}

/// 读取侧节流判定：从未读过 → 立即；距上次不足 [`TERMS_REFRESH_MS`] → 复用上一版；
/// 时钟倒退（系统时间被调回）→ 视为到期，避免永久冻结。
pub fn refresh_due(last_ms: Option<i64>, now_ms: i64) -> bool {
    match last_ms {
        None => true,
        Some(t) => now_ms < t || now_ms.saturating_sub(t) >= TERMS_REFRESH_MS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_is_per_session_and_replaces() {
        let b = TermsBoard::default();
        assert!(b.terms_for(1).is_empty());
        b.publish(1, vec!["Nova".into(), "李雷".into()]);
        assert_eq!(b.terms_for(1), vec!["Nova".to_string(), "李雷".into()]);
        assert!(b.terms_for(2).is_empty(), "新场次看不到上一场");
        b.publish(2, vec!["Acme".into()]);
        assert_eq!(b.terms_for(2), vec!["Acme".to_string()]);
        assert!(b.terms_for(1).is_empty(), "发布新场次后旧场次失效");
        b.publish(2, vec!["Acme".into(), "Uniswap".into()]);
        assert_eq!(b.terms_for(2).len(), 2, "覆盖而不是追加");
    }

    #[test]
    fn refresh_follows_45s_with_fake_clock() {
        assert!(refresh_due(None, 0), "从未读过 → 立即");
        assert!(!refresh_due(Some(1_000), 1_000 + TERMS_REFRESH_MS - 1));
        assert!(refresh_due(Some(1_000), 1_000 + TERMS_REFRESH_MS));
        assert!(refresh_due(Some(1_000), 1_000 + TERMS_REFRESH_MS * 2));
        assert!(refresh_due(Some(1_000), 999), "时钟倒退视为到期");
    }
}
