//! 最近发出内容（`get_outbound_log` / `clear_outbound_log`，N-363）的内存环形缓冲。
//!
//! 只记**发往翻译接口的原文**（旁听=`peer_to_me`、发言=`me_to_peer`），最多 50 条、每条按字符截断到
//! 120 字；纪要/背景的原始补全请求不计入。缓冲只在本进程内存，不落盘、不进日志/诊断包/导出。
//! `privacy.log_outbound=false` 时由命令层返回空，见 `spec/ipc/02-addenda-platform.md`。

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use specta::Type;

/// 环形缓冲上限（条）。
pub const OUTBOUND_LOG_CAP: usize = 50;
/// 单条文本的字符上限（按字符边界截断，不切坏多字节字符）。
pub const OUTBOUND_TEXT_MAX_CHARS: usize = 120;

/// 一条最近发出内容。`dir` 只用 `peer_to_me` / `me_to_peer` 两个固定串。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct OutboundEntry {
    /// 毫秒时间戳。
    pub ts: i64,
    pub dir: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct OutboundLog {
    entries: Mutex<VecDeque<OutboundEntry>>,
}

impl OutboundLog {
    /// 记录一次外发原文；空文本不记。超过上限丢最旧一条。
    pub fn record(&self, ts: i64, dir: &str, text: &str) {
        let text = truncate_chars(text.trim(), OUTBOUND_TEXT_MAX_CHARS);
        if text.is_empty() {
            return;
        }
        let mut g = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        g.push_back(OutboundEntry {
            ts,
            dir: dir.to_string(),
            text,
        });
        while g.len() > OUTBOUND_LOG_CAP {
            g.pop_front();
        }
    }

    /// 最近一条的时间戳（毫秒）；没有记录时为 `None`（`get_network_peers` 判近期活动用）。
    pub fn last_ts(&self) -> Option<i64> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .back()
            .map(|e| e.ts)
    }

    /// 快照（旧→新，最多 50 条）。
    pub fn snapshot(&self) -> Vec<OutboundEntry> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// 清空；之后不会自行复活。
    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// 按字符截断（不是字节），超长时保留前 `max` 个字符。
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn records_directions_and_caps_at_fifty() {
        let log = OutboundLog::default();
        for i in 0..60 {
            log.record(
                i,
                if i % 2 == 0 {
                    "peer_to_me"
                } else {
                    "me_to_peer"
                },
                "hello",
            );
        }
        let s = log.snapshot();
        assert_eq!(s.len(), OUTBOUND_LOG_CAP);
        assert_eq!(s.first().unwrap().ts, 10);
        assert_eq!(s.last().unwrap().ts, 59);
        assert_eq!(log.last_ts(), Some(59));
    }

    #[test]
    fn truncates_by_chars_and_skips_empty() {
        let log = OutboundLog::default();
        let long = "中文🙂".repeat(50);
        log.record(1, "peer_to_me", &long);
        log.record(2, "me_to_peer", "   ");
        let s = log.snapshot();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].text.chars().count(), OUTBOUND_TEXT_MAX_CHARS);
        assert!(long.starts_with(&s[0].text));
    }

    #[test]
    fn clear_does_not_resurrect() {
        let log = OutboundLog::default();
        log.record(1, "peer_to_me", "a");
        log.clear();
        assert!(log.snapshot().is_empty());
        assert_eq!(log.last_ts(), None);
    }
}
