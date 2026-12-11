//! 注入时钟：纯逻辑一律经 `Clock` 取单调毫秒，测试用 `ManualClock` 手动推进，**不睡眠**。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// 单调毫秒时钟（起点任意，只比较差值）。
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// 手动推进的时钟（测试/回放用）。
#[derive(Debug, Default)]
pub struct ManualClock(AtomicU64);

impl ManualClock {
    pub fn new(start_ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(start_ms)))
    }

    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }

    pub fn set(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}
