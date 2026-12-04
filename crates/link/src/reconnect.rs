//! 重连策略（卡 04/12）：阶梯、预算、抖动（flap）与双重上限。
//!
//! 出处：sokuji 参考实现的 `session/reconnect.ts`（20-37 行）与 `dropped()`（239-273 行），
//! 常量与判定**逐值**复刻：
//!
//! | 出处常量 | 本模块 |
//! | --- | --- |
//! | `RECONNECT_DELAYS_MS = [0,250,500,1000,2000,4000]` | [`DELAYS_MS`] |
//! | `RECONNECT_REPEAT_MS = 4000` | [`REPEAT_MS`] |
//! | `RECONNECT_BUDGET_MS = 30000` | [`BUDGET_MS`] |
//! | `FLAP_WINDOW_MS = 10000` | [`FLAP_WINDOW_MS`] |
//! | `FLAP_MIN_REMAINING_MS = 5000` | [`FLAP_MIN_REMAINING_MS`] |
//! | `MAX_RECONNECTS = 100` | [`MAX_RECONNECTS`] |
//! | `MAX_RECONNECTS_PER_MINUTE = 10` | [`MAX_RECONNECTS_PER_MINUTE`] |
//!
//! 语义要点（与出处一致，勿「优化」）：
//! - 阶梯是**每次尝试之前**的等待，第 1 次为 0；超过第 6 档后固定 [`REPEAT_MS`]。
//! - 断线后 10s 内又成功重连 = 抖动（flap）：**不新建预算**，沿用上一轮
//!   `max(上一轮截止, now + 5s)`；连续第 k 次抖动从阶梯第 k 档起步。
//! - 1 分钟内成功重连达 10 次后，下一次断线直接放弃（`E_LINK_RATE`）；全程 100 次断线是兜底。
//!
//! 所有判定接收 `now_ms`（不读系统时钟），可用假时钟逐条断言。

/// 阶梯（毫秒）：第 1..6 次尝试之前的等待。
pub const DELAYS_MS: [u64; 6] = [0, 250, 500, 1_000, 2_000, 4_000];
/// 超出台阶后的固定等待。
pub const REPEAT_MS: u64 = 4_000;
/// 单轮断线预算（从断线到放弃）。
pub const BUDGET_MS: u64 = 30_000;
/// 断线发生在上次重连成功后的该窗口内 → 视为抖动。
pub const FLAP_WINDOW_MS: u64 = 10_000;
/// 抖动共享预算的下限：至少给这么长，让尝试有真实机会。
pub const FLAP_MIN_REMAINING_MS: u64 = 5_000;
/// 全程断线次数兜底。
pub const MAX_RECONNECTS: u32 = 100;
/// 1 分钟内成功重连次数上限：达到后下一次断线放弃。
pub const MAX_RECONNECTS_PER_MINUTE: u32 = 10;
const MINUTE_MS: u64 = 60_000;

/// 放弃本轮（及后续）重连的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiveUpReason {
    /// 全程断线次数超过 [`MAX_RECONNECTS`]。
    SessionCap,
    /// 1 分钟内重连次数达到 [`MAX_RECONNECTS_PER_MINUTE`]（交限流闸，`E_LINK_RATE`）。
    RateLimited,
    /// 本轮预算耗尽（曾 `live` → `E_LINK_DROP.exhausted`；本场从未 `live` → `E_LINK_OFFLINE`，
    /// 见 `runtime::give_up_degrade` 与失败注入矩阵 2026-11-28）。
    BudgetExhausted,
}

/// `dropped()` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropOutcome {
    /// 开始一轮重连：调用方按 [`ReconnectCycle::delay_before`] 与
    /// [`ReconnectCycle::expired`] 驱动尝试。
    Cycle(ReconnectCycle),
    /// 不再重连。
    GiveUp(GiveUpReason),
    /// 已在一轮重连中（重复的断线通知）或已结束：忽略。
    Ignored,
}

/// 一轮重连的预算与阶梯起点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectCycle {
    dropped_at_ms: u64,
    deadline_ms: u64,
    shared: bool,
    step: u32,
}

impl ReconnectCycle {
    /// 本轮断线发生的时刻。
    pub fn dropped_at_ms(self) -> u64 {
        self.dropped_at_ms
    }

    /// 本轮预算截止时刻。
    pub fn deadline_ms(self) -> u64 {
        self.deadline_ms
    }

    /// 是否沿用了上一轮的预算（抖动）。
    pub fn shared(self) -> bool {
        self.shared
    }

    /// 阶梯起始档（连续第 k 次抖动为 k）。
    pub fn step(self) -> u32 {
        self.step
    }

    /// 第 `attempt` 次尝试之前的等待（`attempt` 从 1 起）。超出台阶固定 [`REPEAT_MS`]。
    pub fn delay_before(self, attempt: u32) -> u64 {
        let index = self.step.saturating_add(attempt.saturating_sub(1));
        usize::try_from(index)
            .ok()
            .and_then(|i| DELAYS_MS.get(i).copied())
            .unwrap_or(REPEAT_MS)
    }

    /// 预算是否已耗尽（`now_ms >= deadline`；到点即不放行下一次尝试）。
    pub fn expired(self, now_ms: u64) -> bool {
        now_ms >= self.deadline_ms
    }
}

/// 长生命周期重连策略：一个云端腿会话持有一个实例，跨多次断线。
#[derive(Debug, Default)]
pub struct Reconnector {
    drops: u32,
    flaps: u32,
    last_reconnected_at: Option<u64>,
    last_deadline: u64,
    recent: Vec<u64>,
    finished: bool,
    in_cycle: bool,
}

impl Reconnector {
    pub fn new() -> Self {
        Self::default()
    }

    /// 连接断了（且调用方判定可重试）。
    pub fn dropped(&mut self, now_ms: u64) -> DropOutcome {
        if self.finished || self.in_cycle {
            return DropOutcome::Ignored;
        }
        self.drops = self.drops.saturating_add(1);
        // 只统计最近 1 分钟内**成功**的重连（出处的 `recent`）。
        self.recent
            .retain(|t| now_ms.saturating_sub(*t) < MINUTE_MS);
        if self.drops > MAX_RECONNECTS {
            self.finished = true;
            return DropOutcome::GiveUp(GiveUpReason::SessionCap);
        }
        if u32::try_from(self.recent.len()).unwrap_or(u32::MAX) >= MAX_RECONNECTS_PER_MINUTE {
            self.finished = true;
            return DropOutcome::GiveUp(GiveUpReason::RateLimited);
        }
        // 断线发生在上一轮成功重连的抖动窗内 → 抖动：沿用预算，并逐次降档。
        let shared = self
            .last_reconnected_at
            .is_some_and(|t| now_ms.saturating_sub(t) <= FLAP_WINDOW_MS);
        self.flaps = if shared {
            self.flaps.saturating_add(1)
        } else {
            0
        };
        let deadline_ms = if shared {
            self.last_deadline
                .max(now_ms.saturating_add(FLAP_MIN_REMAINING_MS))
        } else {
            now_ms.saturating_add(BUDGET_MS)
        };
        self.in_cycle = true;
        DropOutcome::Cycle(ReconnectCycle {
            dropped_at_ms: now_ms,
            deadline_ms,
            shared,
            step: self.flaps,
        })
    }

    /// 本轮重连成功：记录时间与预算，作为下一次抖动判定的基准。
    pub fn reconnected(&mut self, now_ms: u64, cycle: ReconnectCycle) {
        self.last_reconnected_at = Some(now_ms);
        self.last_deadline = cycle.deadline_ms;
        self.recent.push(now_ms);
        self.in_cycle = false;
    }

    /// 调用方结束本轮（放弃或会话停止）：不再接受新的断线通知。
    pub fn finish(&mut self) {
        self.finished = true;
        self.in_cycle = false;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_the_source_value_by_value() {
        assert_eq!(DELAYS_MS, [0, 250, 500, 1_000, 2_000, 4_000]);
        assert_eq!(REPEAT_MS, 4_000);
        assert_eq!(BUDGET_MS, 30_000);
        assert_eq!(FLAP_WINDOW_MS, 10_000);
        assert_eq!(FLAP_MIN_REMAINING_MS, 5_000);
        assert_eq!(MAX_RECONNECTS, 100);
        assert_eq!(MAX_RECONNECTS_PER_MINUTE, 10);
    }

    fn cycle_of(outcome: DropOutcome) -> ReconnectCycle {
        match outcome {
            DropOutcome::Cycle(c) => c,
            other => panic!("应为重连轮次，实际 {other:?}"),
        }
    }

    #[test]
    fn ladder_matches_source_and_repeats_the_last_step() {
        let mut r = Reconnector::new();
        let c = cycle_of(r.dropped(0));
        assert!(!c.shared());
        assert_eq!(c.step(), 0);
        assert_eq!(c.deadline_ms(), BUDGET_MS);
        let waits: Vec<u64> = (1..=7).map(|a| c.delay_before(a)).collect();
        assert_eq!(waits, vec![0, 250, 500, 1_000, 2_000, 4_000, 4_000]);
        // 破坏性自检：若默认从第 1 档起步，这里会红。
        assert_eq!(c.delay_before(1), 0);
    }

    #[test]
    fn flap_shares_the_previous_budget_and_starts_steps_down_the_ladder() {
        let mut r = Reconnector::new();
        let first = cycle_of(r.dropped(0));
        r.reconnected(1_000, first);

        // 1s 后又断：抖动 → 沿用上一轮截止（30s），阶梯从第 1 档起步。
        let flap1 = cycle_of(r.dropped(5_000));
        assert!(flap1.shared());
        assert_eq!(flap1.step(), 1);
        assert_eq!(flap1.deadline_ms(), 30_000);
        assert_eq!(flap1.delay_before(1), 250);
        r.reconnected(6_000, flap1);

        // 连续第 2 次抖动：阶梯第 2 档。
        let flap2 = cycle_of(r.dropped(7_000));
        assert!(flap2.shared());
        assert_eq!(flap2.step(), 2);
        assert_eq!(flap2.delay_before(1), 500);
        assert_eq!(flap2.deadline_ms(), 30_000);
    }

    #[test]
    fn flap_budget_is_never_left_below_five_seconds() {
        let mut r = Reconnector::new();
        let first = cycle_of(r.dropped(0));
        // 上一轮截止 30s；26s 才重连成功，27s 又断 → 共享预算取 max(30s, 27s+5s)=32s。
        r.reconnected(26_000, first);
        let flap = cycle_of(r.dropped(27_000));
        assert!(flap.shared());
        assert_eq!(flap.deadline_ms(), 32_000);
        assert!(!flap.expired(31_999));
        assert!(flap.expired(32_000));
    }

    #[test]
    fn non_flap_drop_resets_the_ladder_and_gets_a_fresh_budget() {
        let mut r = Reconnector::new();
        let first = cycle_of(r.dropped(0));
        r.reconnected(0, first);
        // 11s 后才断（超 10s 抖动窗）：非抖动，重置阶梯、新建 30s 预算。
        let fresh = cycle_of(r.dropped(11_000));
        assert!(!fresh.shared());
        assert_eq!(fresh.step(), 0);
        assert_eq!(fresh.deadline_ms(), 11_000 + BUDGET_MS);
        assert_eq!(fresh.delay_before(1), 0);
    }

    #[test]
    fn budget_expires_at_the_deadline_and_does_not_admit_another_attempt() {
        let mut r = Reconnector::new();
        let c = cycle_of(r.dropped(0));
        assert!(!c.expired(BUDGET_MS - 1));
        assert!(c.expired(BUDGET_MS));
    }

    #[test]
    fn ten_reconnects_inside_a_minute_rate_limit_the_next_drop() {
        let mut r = Reconnector::new();
        for i in 0..MAX_RECONNECTS_PER_MINUTE {
            let now = u64::from(i) * 1_000;
            let c = cycle_of(r.dropped(now));
            r.reconnected(now + 1, c);
        }
        // 第 11 次断线：1 分钟内已成功重连 10 次 → 交限流闸。
        assert_eq!(
            r.dropped(20_000),
            DropOutcome::GiveUp(GiveUpReason::RateLimited)
        );
        assert!(r.is_finished());
        // 结束后不再重连。
        assert_eq!(r.dropped(120_000), DropOutcome::Ignored);

        // 破坏性自检：窗口外的重连不计入。若窗口不剪枝，这里也会限流（测试变红）。
        let mut r = Reconnector::new();
        for i in 0..MAX_RECONNECTS_PER_MINUTE {
            let now = u64::from(i) * 7_000; // 每次隔 7s，最后一次在 63s
            let c = cycle_of(r.dropped(now));
            r.reconnected(now + 1, c);
        }
        // 63s 时最早的 0s 已出窗；64s 断线时窗口内只剩 8 次 → 允许。
        assert!(matches!(r.dropped(64_000), DropOutcome::Cycle(_)));
    }

    #[test]
    fn hundred_drops_is_the_backstop_across_the_whole_session() {
        let mut r = Reconnector::new();
        // 每次断线间隔 61s：避开 1 分钟限流，只测全程兜底。
        let mut now = 0;
        for _ in 0..MAX_RECONNECTS {
            let c = cycle_of(r.dropped(now));
            r.reconnected(now + 1, c);
            now += 61_000;
        }
        assert_eq!(
            r.dropped(now),
            DropOutcome::GiveUp(GiveUpReason::SessionCap)
        );
    }

    #[test]
    fn repeated_drop_notifications_during_a_cycle_are_ignored() {
        let mut r = Reconnector::new();
        assert!(matches!(r.dropped(0), DropOutcome::Cycle(_)));
        assert_eq!(r.dropped(1_000), DropOutcome::Ignored);
        assert_eq!(r.dropped(2_000), DropOutcome::Ignored);
    }

    #[test]
    fn finish_stops_all_further_reconnects() {
        let mut r = Reconnector::new();
        assert!(matches!(r.dropped(0), DropOutcome::Cycle(_)));
        r.finish();
        assert!(r.is_finished());
        assert_eq!(r.dropped(1_000), DropOutcome::Ignored);
    }
}
