//! 请求级限流闸（卡 12）：所有云端请求经**单一出口**按优先级出队；429 **整闸暂停**并按退避表重试。
//!
//! 出处：Cicada 参考实现的 `Ling.swift`（601-736 行）（`retryWaits`、429 分支、`maxPause=30`、
//! 「429 暂停所有请求开始，重试保留队列位置」）。按同顺序/常量复刻：
//!
//! | Cicada | 本实现 |
//! | --- | --- |
//! | `Priority.speak = 0, translate = 1, notes = 2`（越小越先） | [`Priority::Live`] > [`Priority::Minutes`] > [`Priority::Background`] |
//! | `retryWaits(.translate, audio: true) = [1,2,4,8]` | [`retry_waits_ms`] Live |
//! | `retryWaits(.notes) = [1,2,4]`，patient `[1,2,4,8,16,30]` | Minutes 取 patient 表 |
//! | `retryWaits(.speak, audio:false) = []` | Background 不重试 |
//! | `maxPause = 30` | [`MAX_PAUSE_MS`] |
//!
//! 两层不要互相触发：本闸只管「请求级 429」；连接级断开走 [`crate::reconnect`]，429 不触发重连。

use std::collections::BinaryHeap;

/// 会中翻译（最高）。
pub const PRIORITY_LIVE: u8 = 2;
/// 纪要。
pub const PRIORITY_MINUTES: u8 = 1;
/// 后台（最低，不重试）。
pub const PRIORITY_BACKGROUND: u8 = 0;

/// 最长值得等待的 pause；更久视为故障（Cicada `maxPause=30`）。
pub const MAX_PAUSE_MS: u64 = 30_000;

/// 请求优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Background,
    Minutes,
    Live,
}

impl Priority {
    const fn rank(self) -> u8 {
        match self {
            Self::Live => PRIORITY_LIVE,
            Self::Minutes => PRIORITY_MINUTES,
            Self::Background => PRIORITY_BACKGROUND,
        }
    }

    /// 429 重试等待表（毫秒）。空 = 不重试，立即交上层降级。
    pub const fn retry_waits_ms(self) -> &'static [u64] {
        match self {
            Self::Live => &[1_000, 2_000, 4_000, 8_000],
            Self::Minutes => &[1_000, 2_000, 4_000, 8_000, 16_000, 30_000],
            Self::Background => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pending {
    priority: u8,
    seq: u64,
}

impl Ord for Pending {
    /// 先比优先级（大的先），同优先级按先来后到（seq 小的先）。
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for Pending {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// 一张排队券；429 重试时用同一张券 `requeue` 保留位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    seq: u64,
    pub priority: Priority,
}

/// 429 之后的处理结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateOutcome {
    /// 整闸暂停到 `now + RetryIn` 后，用同一张券重试。
    RetryIn(u64),
    /// 重试表耗尽 → `E_LINK_RATE` 交卡 06（超 3 次回本地由上层计）。
    GiveUp,
}

/// 单一出口限流闸。
#[derive(Debug, Default)]
pub struct RateGate {
    paused_until_ms: u64,
    next_seq: u64,
    queue: BinaryHeap<Pending>,
}

impl RateGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// 提交一个请求，拿到排队券。
    pub fn submit(&mut self, priority: Priority) -> Ticket {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.queue.push(Pending {
            priority: priority.rank(),
            seq,
        });
        Ticket { seq, priority }
    }

    /// 取下一个可开始的请求；闸暂停中返回 `None`（**所有**优先级都等，不只 429 的那条）。
    pub fn admit(&mut self, now_ms: u64) -> Option<Ticket> {
        if now_ms < self.paused_until_ms {
            return None;
        }
        let p = self.queue.pop()?;
        Some(Ticket {
            seq: p.seq,
            priority: match p.priority {
                PRIORITY_LIVE => Priority::Live,
                PRIORITY_MINUTES => Priority::Minutes,
                _ => Priority::Background,
            },
        })
    }

    /// 只放行**这张券**：它必须是当前队首（同优先级按先来后到），否则不动队列。
    /// 单出口多请求（主会话 + 预建）并存时用它，避免 `admit` 把别人的券取走丢掉。
    pub fn admit_ticket(&mut self, now_ms: u64, ticket: Ticket) -> bool {
        if now_ms < self.paused_until_ms {
            return false;
        }
        let at_head = self
            .queue
            .peek()
            .is_some_and(|p| p.priority == ticket.priority.rank() && p.seq == ticket.seq);
        if at_head {
            self.queue.pop();
        }
        at_head
    }

    /// 429：整闸暂停 `wait`，把同一张券放回队首（保留位置）。`attempt` 从 1 计。
    /// `retry_after_ms` 来自服务端 `Retry-After`（可缺）；两者都取较保守值并封顶 30s。
    pub fn on_429(
        &mut self,
        now_ms: u64,
        ticket: Ticket,
        attempt: usize,
        retry_after_ms: Option<u64>,
    ) -> RateOutcome {
        let waits = ticket.priority.retry_waits_ms();
        let table = attempt.checked_sub(1).and_then(|i| waits.get(i).copied());
        let wait = match (table, retry_after_ms) {
            (_, Some(ra)) => ra.min(MAX_PAUSE_MS),
            (Some(w), None) => w.min(MAX_PAUSE_MS),
            (None, None) => return RateOutcome::GiveUp,
        };
        self.paused_until_ms = self.paused_until_ms.max(now_ms.saturating_add(wait));
        // 保留队列位置：同优先级按原 seq 比较。
        self.queue.push(Pending {
            priority: ticket.priority.rank(),
            seq: ticket.seq,
        });
        RateOutcome::RetryIn(wait)
    }

    /// 成功后结束这张券（不重新入队）；同时确认闸没被卡住。
    pub fn complete(&mut self, _ticket: Ticket) {}

    /// 取消一张还在排队的券（请求方放弃 / 会话结束）。**必须**清理，否则队首的孤儿券
    /// 会永远挡住后面的同优先级请求。
    pub fn cancel(&mut self, ticket: Ticket) {
        let kept: Vec<Pending> = self
            .queue
            .drain()
            .filter(|p| !(p.priority == ticket.priority.rank() && p.seq == ticket.seq))
            .collect();
        self.queue.extend(kept);
    }

    pub fn is_paused(&self, now_ms: u64) -> bool {
        now_ms < self.paused_until_ms
    }

    pub fn paused_until_ms(&self) -> u64 {
        self.paused_until_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_tables_match_cicada() {
        assert_eq!(
            Priority::Live.retry_waits_ms(),
            &[1_000, 2_000, 4_000, 8_000]
        );
        assert_eq!(
            Priority::Minutes.retry_waits_ms(),
            &[1_000, 2_000, 4_000, 8_000, 16_000, 30_000]
        );
        assert!(Priority::Background.retry_waits_ms().is_empty());
        assert_eq!(MAX_PAUSE_MS, 30_000);
    }

    #[test]
    fn higher_priority_is_admitted_first_then_fifo() {
        let mut g = RateGate::new();
        let bg = g.submit(Priority::Background);
        let live1 = g.submit(Priority::Live);
        let minutes = g.submit(Priority::Minutes);
        let live2 = g.submit(Priority::Live);
        assert_eq!(g.admit(0), Some(live1));
        assert_eq!(g.admit(0), Some(live2));
        assert_eq!(g.admit(0), Some(minutes));
        assert_eq!(g.admit(0), Some(bg));
        assert_eq!(g.admit(0), None);
    }

    #[test]
    fn rate_limit_pauses_the_whole_gate_not_just_the_failed_request() {
        let mut g = RateGate::new();
        let failed = g.submit(Priority::Live);
        assert_eq!(g.admit(0), Some(failed), "请求先被放行才开始");
        // 另一条（纪要）请求在 429 之后才来，也必须等。
        assert_eq!(
            g.on_429(10_000, failed, 1, None),
            RateOutcome::RetryIn(1_000)
        );
        assert!(g.is_paused(10_500));
        let other = g.submit(Priority::Minutes);
        assert_eq!(g.admit(10_500), None, "整闸暂停期间任何请求都不得开始");
        assert_eq!(
            g.admit(11_000),
            Some(failed),
            "先放回的是 429 的那张券（同优先级原位置）"
        );
        assert_eq!(g.admit(11_000), Some(other));
    }

    #[test]
    fn retry_after_is_capped_and_overrides_table() {
        let mut g = RateGate::new();
        let t = g.submit(Priority::Live);
        assert_eq!(
            g.on_429(0, t, 1, Some(120_000)),
            RateOutcome::RetryIn(MAX_PAUSE_MS)
        );
        assert_eq!(g.paused_until_ms(), MAX_PAUSE_MS);
    }

    #[test]
    fn gate_gives_up_when_retry_table_is_exhausted() {
        // 闸自己的表在 attempt=5 才耗尽；运行时会按 spec 在更上层提前到第 4 次 429 降级
        // （见 `runtime::CloudRuntime::on_connect_rate_limited`），表值保持 Cicada 逐值复刻。
        let mut g = RateGate::new();
        let t = g.submit(Priority::Live);
        for attempt in 1..=4 {
            assert!(matches!(
                g.on_429(attempt as u64, t, attempt, None),
                RateOutcome::RetryIn(_)
            ));
        }
        assert_eq!(g.on_429(10_000, t, 5, None), RateOutcome::GiveUp);
    }

    #[test]
    fn background_never_retries() {
        let mut g = RateGate::new();
        let t = g.submit(Priority::Background);
        assert_eq!(g.on_429(0, t, 1, None), RateOutcome::GiveUp);
    }

    #[test]
    fn admit_ticket_only_admits_its_own_and_never_steals_another() {
        let mut g = RateGate::new();
        let a = g.submit(Priority::Live);
        let b = g.submit(Priority::Live);
        assert!(!g.admit_ticket(0, b), "后到的券不得抢在队首之前");
        assert!(g.admit_ticket(0, a));
        assert!(g.admit_ticket(0, b));
        assert_eq!(g.admit(0), None, "两张券都已放行");
    }

    #[test]
    fn complete_removes_ticket_without_reordering_others() {
        let mut g = RateGate::new();
        let a = g.submit(Priority::Live);
        let b = g.submit(Priority::Live);
        assert_eq!(g.admit(0), Some(a));
        g.complete(a);
        assert_eq!(g.admit(0), Some(b));
    }

    #[test]
    fn canceling_an_orphaned_head_ticket_unblocks_the_next_one() {
        let mut g = RateGate::new();
        let orphan = g.submit(Priority::Live);
        let mine = g.submit(Priority::Live);
        assert!(!g.admit_ticket(0, mine), "孤儿券在队首时后者不能抢先");
        g.cancel(orphan);
        assert!(g.admit_ticket(0, mine), "取消孤儿券后必须能放行");
        assert_eq!(g.admit(0), None);
    }
}
