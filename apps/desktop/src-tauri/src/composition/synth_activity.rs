//! 合成活动登记（R-A2）：引擎的“计划内维护”要持锁约 35s，只能在发言链路确实空闲时做。
//!
//! 此前每句合成结束就无条件 `tick(true)`；live 模式下队列里常有下一句，命中内存线/探活失败就会重启，
//! 后续句子全部卡住（断流）。现在合成期间登记在途数与最近结束时刻，空档维护要求“无在途 + 静默满 `QUIET_MS`”。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// 最近一次合成结束后需静默多久才算“空档”（足够覆盖 live 下一句的识别+翻译间隔）。
pub const QUIET: Duration = Duration::from_millis(3_000);

#[derive(Default)]
pub struct SynthActivity {
    inflight: AtomicUsize,
    last_end: Mutex<Option<Instant>>,
}

/// 在途合成的守卫：析构（含 future 被取消）时登记结束。
pub struct ActivityGuard(Arc<SynthActivity>);

impl SynthActivity {
    pub fn begin(self: &Arc<Self>) -> ActivityGuard {
        self.inflight.fetch_add(1, Ordering::SeqCst);
        ActivityGuard(Arc::clone(self))
    }

    pub fn inflight(&self) -> usize {
        self.inflight.load(Ordering::SeqCst)
    }

    /// 最近一次合成结束的时刻（从未合成过返回 `None`；空闲卸载用）。
    pub fn last_end(&self) -> Option<Instant> {
        *self.last_end.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 空档判定：无在途合成，且距最近一次结束已满 `quiet`。
    pub fn is_quiet(&self, now: Instant, quiet: Duration) -> bool {
        if self.inflight() > 0 {
            return false;
        }
        let last = *self.last_end.lock().unwrap_or_else(PoisonError::into_inner);
        last.is_none_or(|t| now.saturating_duration_since(t) >= quiet)
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        *self
            .0
            .last_end
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        self.0.inflight.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_while_inflight_then_quiet_only_after_window() {
        let a = Arc::new(SynthActivity::default());
        let t0 = Instant::now();
        assert!(a.is_quiet(t0, QUIET), "从未合成过 = 空档");
        let g = a.begin();
        assert!(
            !a.is_quiet(t0 + Duration::from_secs(60), QUIET),
            "在途 = 忙"
        );
        drop(g);
        let now = Instant::now();
        assert!(
            !a.is_quiet(now, QUIET),
            "刚结束，窗口内仍算忙（live 下一句可能马上到）"
        );
        assert!(a.is_quiet(now + QUIET + Duration::from_millis(1), QUIET));
    }

    #[test]
    fn overlapping_synths_all_counted() {
        let a = Arc::new(SynthActivity::default());
        let (g1, g2) = (a.begin(), a.begin());
        drop(g1);
        assert_eq!(a.inflight(), 1);
        drop(g2);
        assert_eq!(a.inflight(), 0);
    }
}
