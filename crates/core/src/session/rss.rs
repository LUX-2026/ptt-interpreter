//! 长会议内存增长监控：RSS 采样与告警阈值。
//! 采样源与时钟全部注入（`RssSource`、`now_ms` 参数）；不读真实进程。
//!
//! 阈值均为自拟初值（见 `RssConfig::default` 注释），需用 T-0028 的 16GB 联合内存压测与
//! 2–4 小时长会议真机数据复核，改动同步 README.md「已知限制」。

use std::collections::VecDeque;

const MB: u64 = 1024 * 1024;

/// RSS 采样源（字节）。None=本次取不到（进程不存在/无权限），不影响历史。
pub trait RssSource {
    fn sample_bytes(&mut self) -> Option<u64>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RssConfig {
    /// 采样间隔。自拟 30s。
    pub interval_ms: i64,
    /// 趋势窗口（保留与比较的时长）。自拟 30min。
    pub window_ms: i64,
    /// 窗口内至少跨越多久才判增长（避免启动期加载模型的瞬时抬升）。自拟 10min。
    pub min_span_ms: i64,
    /// 增长速率告警线（MB/小时）。自拟 512。
    pub growth_mb_per_h: u64,
    /// 绝对值提示线（MB）。自拟 4096。
    pub high_mb: u64,
    /// 绝对值严重线（MB）。自拟 6144。
    pub critical_mb: u64,
    /// 同级别重复告警冷却。自拟 10min；升级（High→Critical）不受冷却限制。
    pub cooldown_ms: i64,
}

impl Default for RssConfig {
    fn default() -> Self {
        Self {
            interval_ms: 30_000,
            window_ms: 30 * 60_000,
            min_span_ms: 10 * 60_000,
            growth_mb_per_h: 512,
            high_mb: 4096,
            critical_mb: 6144,
            cooldown_ms: 10 * 60_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RssAlert {
    /// 超过提示线。
    High { mb: u64 },
    /// 超过严重线。
    Critical { mb: u64 },
    /// 窗口内持续增长：速率（MB/h）与窗口内增量（MB）。
    Growth { mb_per_h: u64, delta_mb: u64 },
}

impl RssAlert {
    fn severity(&self) -> u8 {
        match self {
            RssAlert::Growth { .. } => 1,
            RssAlert::High { .. } => 2,
            RssAlert::Critical { .. } => 3,
        }
    }
}

pub struct RssMonitor<S: RssSource> {
    cfg: RssConfig,
    src: S,
    /// (时间 ms, 字节)，按时间升序，仅保留窗口内。
    samples: VecDeque<(i64, u64)>,
    last_sample_at: Option<i64>,
    last_alert: Option<(i64, u8)>,
}

impl<S: RssSource> RssMonitor<S> {
    pub fn new(cfg: RssConfig, src: S) -> Self {
        Self {
            cfg,
            src,
            samples: VecDeque::new(),
            last_sample_at: None,
            last_alert: None,
        }
    }

    /// 最近一次采样（字节）。
    pub fn latest_bytes(&self) -> Option<u64> {
        self.samples.back().map(|s| s.1)
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// 由定时器频繁调用：未到采样间隔时直接返回 None。返回需要展示/记录的告警（已做冷却）。
    pub fn poll(&mut self, now_ms: i64) -> Option<RssAlert> {
        if let Some(l) = self.last_sample_at {
            if now_ms >= l && now_ms - l < self.cfg.interval_ms {
                return None;
            }
        }
        self.last_sample_at = Some(now_ms);
        let bytes = self.src.sample_bytes()?;
        self.samples.push_back((now_ms, bytes));
        let horizon = now_ms.saturating_sub(self.cfg.window_ms);
        while self.samples.front().is_some_and(|s| s.0 < horizon) {
            self.samples.pop_front();
        }
        let alert = self.evaluate(bytes)?;
        let sev = alert.severity();
        if let Some((t, prev)) = self.last_alert {
            let cooling = now_ms >= t && now_ms - t < self.cfg.cooldown_ms;
            if cooling && sev <= prev {
                return None;
            }
        }
        self.last_alert = Some((now_ms, sev));
        Some(alert)
    }

    fn evaluate(&self, bytes: u64) -> Option<RssAlert> {
        let mb = bytes / MB;
        if mb >= self.cfg.critical_mb {
            return Some(RssAlert::Critical { mb });
        }
        if mb >= self.cfg.high_mb {
            return Some(RssAlert::High { mb });
        }
        let (t0, b0) = *self.samples.front()?;
        let (t1, b1) = *self.samples.back()?;
        let span = t1 - t0;
        if span < self.cfg.min_span_ms || b1 <= b0 {
            return None;
        }
        let delta_mb = (b1 - b0) / MB;
        let span_u = u64::try_from(span).ok().filter(|s| *s > 0)?;
        let mb_per_h = (b1 - b0).saturating_mul(3_600_000) / span_u / MB;
        (mb_per_h >= self.cfg.growth_mb_per_h).then_some(RssAlert::Growth { mb_per_h, delta_mb })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Script(VecDeque<Option<u64>>);
    impl RssSource for Script {
        fn sample_bytes(&mut self) -> Option<u64> {
            self.0.pop_front().flatten()
        }
    }

    const MIN: i64 = 60_000;

    fn mon(values: &[Option<u64>]) -> RssMonitor<Script> {
        RssMonitor::new(
            RssConfig::default(),
            Script(values.iter().copied().collect()),
        )
    }

    #[test]
    fn rss_interval_gates_sampling() {
        let mut m = mon(&[Some(100 * MB), Some(100 * MB)]);
        assert_eq!(m.poll(0), None);
        assert_eq!(m.sample_count(), 1);
        assert_eq!(m.poll(29_999), None);
        assert_eq!(m.sample_count(), 1); // 未到间隔，没采
        m.poll(30_000);
        assert_eq!(m.sample_count(), 2);
    }

    #[test]
    fn rss_absolute_thresholds_and_escalation_bypass_cooldown() {
        let mut m = mon(&[Some(4096 * MB), Some(4100 * MB), Some(6200 * MB)]);
        assert_eq!(m.poll(0), Some(RssAlert::High { mb: 4096 }));
        assert_eq!(m.poll(30_000), None); // 冷却内同级不重复
        assert_eq!(m.poll(60_000), Some(RssAlert::Critical { mb: 6200 })); // 升级立即报
    }

    #[test]
    fn rss_same_alert_repeats_after_cooldown() {
        let mut m = mon(&[Some(5000 * MB), Some(5000 * MB), Some(5000 * MB)]);
        assert!(m.poll(0).is_some());
        assert!(m.poll(10 * MIN - 30_000).is_none()); // 冷却内
        assert!(m.poll(10 * MIN).is_some()); // 恰好冷却结束
    }

    #[test]
    fn rss_growth_needs_min_span_then_alerts_on_rate() {
        // 每 30s 采样，每次 +10MB => 1200MB/h > 512
        let vals: Vec<Option<u64>> = (0..30).map(|i| Some((500 + 10 * i) * MB)).collect();
        let mut m = mon(&vals);
        let mut first = None;
        for i in 0..30 {
            if let Some(a) = m.poll(i * 30_000) {
                first.get_or_insert((i, a));
            }
        }
        let (i, a) = first.unwrap();
        assert!(i * 30_000 >= 10 * MIN); // 跨度不足 10 分钟前不报
        assert!(matches!(a, RssAlert::Growth { mb_per_h, .. } if mb_per_h >= 512));
    }

    #[test]
    fn rss_slow_growth_below_rate_never_alerts() {
        // 每 30s +1MB => 120MB/h
        let vals: Vec<Option<u64>> = (0..120).map(|i| Some((500 + i) * MB)).collect();
        let mut m = mon(&vals);
        for i in 0..120 {
            assert_eq!(m.poll(i * 30_000), None);
        }
    }

    #[test]
    fn rss_window_prunes_old_samples_and_failed_sample_is_skipped() {
        let mut vals = vec![Some(100 * MB), None];
        vals.extend((0..100).map(|_| Some(100 * MB)));
        let mut m = mon(&vals);
        m.poll(0);
        m.poll(30_000); // None：不入样
        assert_eq!(m.sample_count(), 1);
        for i in 2..102 {
            m.poll(i * 30_000);
        }
        // 窗口 30min / 30s ≈ 60 个
        assert!(m.sample_count() <= 62);
        assert_eq!(m.latest_bytes(), Some(100 * MB));
    }

    #[test]
    fn rss_shrinking_memory_is_not_growth() {
        let vals: Vec<Option<u64>> = (0..30).map(|i| Some((2000 - 10 * i) * MB)).collect();
        let mut m = mon(&vals);
        for i in 0..30 {
            assert_eq!(m.poll(i * 30_000), None);
        }
    }
}
