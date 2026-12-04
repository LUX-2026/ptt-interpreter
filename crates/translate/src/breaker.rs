//! 熔断器：Closed → Open（连续失败达阈值，或滑窗内请求数≥N 且失败率≥阈值；任一满足）→ HalfOpen（冷却后放行一次探测）。纯逻辑，时钟注入。

use crate::Clock;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Debug, Clone, Copy)]
pub struct BreakerConfig {
    pub failure_threshold: u32,
    pub cooldown_ms: u64,
    /// HalfOpen 探测超时：超过则视为探测丢失（按失败重新熔断，允许之后再探测）。
    pub probe_timeout_ms: u64,
    /// 失败率熔断的滑动窗口（spec/core-api.md §4.4：60s）。
    pub rate_window_ms: u64,
    /// 窗口内至少多少次请求才评估失败率（spec：4）。`u32::MAX` 等于关闭。
    pub rate_min_requests: u32,
    /// 失败率阈值（spec：0.5，≥ 即 Open）。
    pub rate_threshold: f32,
}

impl Default for BreakerConfig {
    fn default() -> Self {
        Self {
            failure_threshold: 5,
            cooldown_ms: 30_000,
            probe_timeout_ms: 15_000,
            rate_window_ms: 60_000,
            rate_min_requests: 4,
            rate_threshold: 0.5,
        }
    }
}

pub struct CircuitBreaker<C: Clock> {
    cfg: BreakerConfig,
    clock: C,
    state: BreakerState,
    failures: u32,
    opened_at: u64,
    probe_in_flight: bool,
    probe_started_at: u64,
    /// Closed 期间的 (时间, 是否成功) 记录，供失败率判定。
    window: VecDeque<(u64, bool)>,
}

impl<C: Clock> CircuitBreaker<C> {
    pub fn new(cfg: BreakerConfig, clock: C) -> Self {
        Self {
            cfg,
            clock,
            state: BreakerState::Closed,
            failures: 0,
            opened_at: 0,
            probe_in_flight: false,
            probe_started_at: 0,
            window: VecDeque::new(),
        }
    }

    fn push_window(&mut self, ok: bool) {
        let now = self.clock.now_ms();
        self.window.push_back((now, ok));
        while self
            .window
            .front()
            .is_some_and(|(t, _)| now.saturating_sub(*t) > self.cfg.rate_window_ms)
        {
            self.window.pop_front();
        }
    }

    fn rate_tripped(&self) -> bool {
        let total = self.window.len();
        if total < self.cfg.rate_min_requests as usize {
            return false;
        }
        let fails = self.window.iter().filter(|(_, ok)| !ok).count();
        fails as f32 / total as f32 >= self.cfg.rate_threshold
    }

    /// 当前状态（会按冷却时间把 Open 推进为 HalfOpen；探测超时视为失败并重新熔断）。
    pub fn state(&mut self) -> BreakerState {
        let now = self.clock.now_ms();
        if self.state == BreakerState::Open {
            if now < self.opened_at {
                // 时钟回拨：重置起点，避免冷却被无限拉长。
                self.opened_at = now;
            }
            if now.saturating_sub(self.opened_at) >= self.cfg.cooldown_ms {
                self.state = BreakerState::HalfOpen;
                self.probe_in_flight = false;
            }
        }
        if self.state == BreakerState::HalfOpen && self.probe_in_flight {
            if now < self.probe_started_at {
                self.probe_started_at = now;
            }
            if now.saturating_sub(self.probe_started_at) >= self.cfg.probe_timeout_ms {
                // 探测丢失：按失败处理，重新冷却。
                self.open();
            }
        }
        self.state
    }

    /// 是否允许发起请求。HalfOpen 只放行一个探测。
    pub fn allow(&mut self) -> bool {
        match self.state() {
            BreakerState::Closed => true,
            BreakerState::Open => false,
            BreakerState::HalfOpen => {
                if self.probe_in_flight {
                    false
                } else {
                    self.probe_in_flight = true;
                    self.probe_started_at = self.clock.now_ms();
                    true
                }
            }
        }
    }

    /// 仅 Closed/HalfOpen 接受成功；Open 期间迟到的成功不得闭合。
    pub fn record_success(&mut self) {
        match self.state() {
            BreakerState::Closed => {
                // 连续失败计数清零，但失败率窗口保留（间歇性失败仍可触发失败率熔断）。
                self.failures = 0;
                self.push_window(true);
            }
            BreakerState::HalfOpen => self.close(),
            BreakerState::Open => {}
        }
    }

    /// 调用方放弃了已放行的探测（如任务被取消）：释放探测名额，状态保持 HalfOpen。
    pub fn cancel_probe(&mut self) {
        if self.state == BreakerState::HalfOpen {
            self.probe_in_flight = false;
        }
    }

    /// 记一次失败。调用方应先用 `TranslateError::counts_for_breaker`（Auth/Quota 等不计入）过滤。
    pub fn record_failure(&mut self) {
        match self.state() {
            BreakerState::HalfOpen => self.open(),
            BreakerState::Closed => {
                self.failures += 1;
                self.push_window(false);
                if self.failures >= self.cfg.failure_threshold || self.rate_tripped() {
                    self.open();
                }
            }
            BreakerState::Open => {}
        }
    }

    fn close(&mut self) {
        self.failures = 0;
        self.window.clear();
        self.probe_in_flight = false;
        self.state = BreakerState::Closed;
    }

    /// 手动重试（用户点“重试”）：直接复位。
    pub fn reset(&mut self) {
        self.close();
    }

    fn open(&mut self) {
        self.state = BreakerState::Open;
        self.opened_at = self.clock.now_ms();
        self.probe_in_flight = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::ManualClock;
    use std::sync::Arc;

    fn mk() -> (CircuitBreaker<Arc<ManualClock>>, Arc<ManualClock>) {
        let c = Arc::new(ManualClock::new(1000));
        let b = CircuitBreaker::new(
            BreakerConfig {
                failure_threshold: 3,
                cooldown_ms: 10_000,
                probe_timeout_ms: 5_000,
                // 既有用例只验证“连续失败”语义，关闭失败率判定；失败率另有专测。
                rate_min_requests: u32::MAX,
                ..BreakerConfig::default()
            },
            c.clone(),
        );
        (b, c)
    }

    #[test]
    fn opens_after_consecutive_failures_only() {
        let (mut b, _) = mk();
        b.record_failure();
        b.record_failure();
        b.record_success();
        b.record_failure();
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Closed);
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open);
        assert!(!b.allow());
    }

    #[test]
    fn half_open_single_probe_then_close() {
        let (mut b, c) = mk();
        for _ in 0..3 {
            b.record_failure();
        }
        c.advance(9_999);
        assert!(!b.allow());
        c.advance(1);
        assert_eq!(b.state(), BreakerState::HalfOpen);
        assert!(b.allow());
        assert!(!b.allow(), "探测未返回前不放行第二个");
        b.record_success();
        assert_eq!(b.state(), BreakerState::Closed);
        assert!(b.allow());
    }

    #[test]
    fn half_open_failure_reopens_with_fresh_cooldown() {
        let (mut b, c) = mk();
        for _ in 0..3 {
            b.record_failure();
        }
        c.advance(10_000);
        assert!(b.allow());
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open);
        c.advance(5_000);
        assert!(!b.allow());
        c.advance(5_000);
        assert!(b.allow());
    }

    #[test]
    fn manual_reset() {
        let (mut b, _) = mk();
        for _ in 0..3 {
            b.record_failure();
        }
        b.reset();
        assert!(b.allow());
    }

    #[test]
    fn lost_probe_times_out_and_allows_new_probe() {
        let (mut b, c) = mk();
        for _ in 0..3 {
            b.record_failure();
        }
        c.advance(10_000);
        assert!(b.allow());
        c.advance(4_999);
        assert!(!b.allow());
        c.advance(1);
        // 超时 → 重新 Open，需再冷却
        assert_eq!(b.state(), BreakerState::Open);
        assert!(!b.allow());
        c.advance(10_000);
        assert!(b.allow());
    }

    #[test]
    fn cancel_probe_frees_slot() {
        let (mut b, c) = mk();
        for _ in 0..3 {
            b.record_failure();
        }
        c.advance(10_000);
        assert!(b.allow());
        assert!(!b.allow());
        b.cancel_probe();
        assert_eq!(b.state(), BreakerState::HalfOpen);
        assert!(b.allow());
    }

    #[test]
    fn late_success_while_open_does_not_close() {
        let (mut b, _) = mk();
        for _ in 0..3 {
            b.record_failure();
        }
        b.record_success();
        assert_eq!(b.state(), BreakerState::Open);
        assert!(!b.allow());
    }

    #[test]
    fn clock_going_backwards_resets_open_start() {
        let (mut b, c) = mk();
        c.advance(5_000);
        for _ in 0..3 {
            b.record_failure();
        }
        c.set(100); // 回拨
        assert_eq!(b.state(), BreakerState::Open);
        c.set(100 + 10_000);
        assert_eq!(b.state(), BreakerState::HalfOpen);
    }

    fn mk_rate() -> (CircuitBreaker<Arc<ManualClock>>, Arc<ManualClock>) {
        let c = Arc::new(ManualClock::new(1000));
        let b = CircuitBreaker::new(
            BreakerConfig {
                failure_threshold: 100,
                cooldown_ms: 10_000,
                probe_timeout_ms: 5_000,
                ..BreakerConfig::default()
            },
            c.clone(),
        );
        (b, c)
    }

    #[test]
    fn failure_rate_opens_within_window() {
        let (mut b, _) = mk_rate();
        // 成功、失败、成功：不足 4 次请求，不评估。
        b.record_success();
        b.record_failure();
        b.record_success();
        assert_eq!(b.state(), BreakerState::Closed);
        // 第 4 次请求失败：2/4=50% → Open（连续失败仅 1 次，远未达阈值）。
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open);
    }

    #[test]
    fn failure_rate_below_threshold_stays_closed() {
        let (mut b, _) = mk_rate();
        for _ in 0..3 {
            b.record_success();
        }
        b.record_failure(); // 1/4 = 25%
        assert_eq!(b.state(), BreakerState::Closed);
        b.record_success();
        b.record_failure(); // 2/6
        assert_eq!(b.state(), BreakerState::Closed);
    }

    #[test]
    fn failure_rate_window_expires_old_records() {
        let (mut b, c) = mk_rate();
        b.record_failure();
        b.record_success();
        b.record_failure(); // 3 次，未评估
        c.advance(60_001); // 旧记录滑出窗口
        b.record_failure(); // 窗口内仅 1 次
        assert_eq!(b.state(), BreakerState::Closed);
    }

    #[test]
    fn half_open_close_clears_rate_window() {
        let (mut b, c) = mk_rate();
        b.record_success();
        b.record_success();
        b.record_failure();
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open);
        c.advance(10_000);
        assert!(b.allow());
        b.record_success();
        assert_eq!(b.state(), BreakerState::Closed);
        b.record_failure();
        b.record_failure();
        b.record_failure(); // 窗口已清：仅 3 次，不评估
        assert_eq!(b.state(), BreakerState::Closed);
    }
}
