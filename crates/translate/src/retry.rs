//! 重试策略：指数退避 + 抖动，仅 429/5xx/超时/断流重试，尊重 Retry-After。纯逻辑，Sleeper 注入。

use std::future::Future;

use ptt_core::state::{RETRY_AFTER_CAP_MS, RETRY_BACKOFF_MS, RETRY_JITTER_MAX};

use crate::{Sleeper, TranslateError};

#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    /// 首次之后最多重试次数。
    pub max_retries: u32,
    pub base_ms: u64,
    pub factor: u32,
    pub max_delay_ms: u64,
    /// 抖动比例 0..=1：延迟 = backoff × (1 - jitter×u)，u∈[0,1)。
    pub jitter: f64,
    /// Retry-After 上限（防止服务端要求过长等待）。
    pub max_retry_after_ms: u64,
}

/// 默认值全部取自 `ptt_core::state` 的共享常量（core-api §4：400/1200ms、抖动 ≤20%、Retry-After 上限 5s），
/// 与状态机的 `RETRY_BACKOFF_MS` 同源：base = 第一档，factor = 第二档/第一档，上限 = 最后一档。
impl Default for RetryPolicy {
    fn default() -> Self {
        let base = RETRY_BACKOFF_MS[0];
        let last = RETRY_BACKOFF_MS[RETRY_BACKOFF_MS.len() - 1];
        Self {
            max_retries: 2,
            base_ms: base,
            factor: u32::try_from(last / base.max(1)).unwrap_or(1),
            max_delay_ms: last,
            jitter: RETRY_JITTER_MAX,
            max_retry_after_ms: RETRY_AFTER_CAP_MS,
        }
    }
}

impl RetryPolicy {
    /// 第 `attempt`（从 0 起，表示第几次重试）次的延迟；`u` 为 [0,1) 随机数（由调用方注入以便确定性测试）。
    /// 有 Retry-After 时取 max(退避, Retry-After)（超过上限的情形已在 `should_retry` 放弃，此处仍保险截断）。
    pub fn delay_ms(&self, attempt: u32, retry_after_ms: Option<u64>, u: f64) -> u64 {
        let pow = (self.factor as u64).saturating_pow(attempt);
        let raw = self.base_ms.saturating_mul(pow).min(self.max_delay_ms);
        let j = self.jitter.clamp(0.0, 1.0) * u.clamp(0.0, 1.0);
        let backoff = (raw as f64 * (1.0 - j)).round() as u64;
        match retry_after_ms {
            Some(ra) => backoff.max(ra.min(self.max_retry_after_ms)),
            None => backoff,
        }
    }

    /// Retry-After 超过 `max_retry_after_ms` 时不重试（调用方应切备用/上抛），而不是截断后提前重试。
    /// 注意：仅支持秒数形式的 Retry-After（HTTP-date 形式由上游解析层忽略，视为无 Retry-After）。
    pub fn should_retry(&self, err: &TranslateError, retries_done: u32) -> bool {
        if retries_done >= self.max_retries || !err.is_retryable() {
            return false;
        }
        if let Some(cap) = err.kind_retry_cap() {
            if retries_done >= cap {
                return false;
            }
        }
        !matches!(err.retry_after_ms, Some(ra) if ra > self.max_retry_after_ms)
    }
}

/// 带重试执行。`rand` 返回 [0,1)。返回最终结果与重试次数。
pub async fn run_with_retry<T, F, Fut>(
    policy: &RetryPolicy,
    sleeper: &dyn Sleeper,
    mut rand: impl FnMut() -> f64,
    mut op: F,
) -> (Result<T, TranslateError>, u32)
where
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = Result<T, TranslateError>>,
{
    let mut retries = 0;
    loop {
        match op(retries).await {
            Ok(v) => return (Ok(v), retries),
            Err(e) => {
                if !policy.should_retry(&e, retries) {
                    return (Err(e), retries);
                }
                let d = policy.delay_ms(retries, e.retry_after_ms, rand());
                sleeper.sleep(d).await;
                retries += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::RecordingSleeper;
    use crate::{block_on, TrKind};
    use std::cell::Cell;

    #[test]
    fn backoff_sequence_deterministic() {
        let p = RetryPolicy {
            max_retries: 5,
            jitter: 0.0,
            ..Default::default()
        };
        let seq: Vec<u64> = (0..5).map(|a| p.delay_ms(a, None, 0.9)).collect();
        assert_eq!(seq, vec![400, 1200, 1200, 1200, 1200]);
    }

    #[test]
    fn jitter_bounds() {
        let p = RetryPolicy::default();
        assert_eq!(p.delay_ms(1, None, 0.0), 1200);
        assert_eq!(p.delay_ms(1, None, 1.0), 960); // 抖动 ≤20%
        assert_eq!(p.delay_ms(0, None, 1.0), 320);
    }

    #[test]
    fn retry_after_respected_and_capped() {
        let p = RetryPolicy {
            jitter: 0.0,
            ..Default::default()
        };
        assert_eq!(p.delay_ms(0, Some(2_000), 0.0), 2_000);
        assert_eq!(p.delay_ms(0, Some(100), 0.0), 400);
        assert_eq!(p.delay_ms(0, Some(60_000), 0.0), 5_000);
    }

    #[test]
    fn only_transient_kinds_retry() {
        let p = RetryPolicy::default();
        for k in [
            TrKind::Timeout,
            TrKind::RateLimited,
            TrKind::Server,
            TrKind::Net,
        ] {
            assert!(p.should_retry(&TranslateError::new(k), 0));
        }
        for k in [
            TrKind::Auth,
            TrKind::Quota,
            TrKind::Unconfigured,
            TrKind::BreakerOpen,
        ] {
            assert!(!p.should_retry(&TranslateError::new(k), 0));
        }
        assert!(!p.should_retry(&TranslateError::new(TrKind::Server), 2));
    }

    #[test]
    fn bad_retries_once_and_local_down_retries() {
        let p = RetryPolicy::default();
        assert!(p.should_retry(&TranslateError::new(TrKind::Bad), 0));
        assert!(!p.should_retry(&TranslateError::new(TrKind::Bad), 1));
        assert!(p.should_retry(&TranslateError::new(TrKind::LocalDown), 1));
    }

    #[test]
    fn retry_after_over_max_gives_up() {
        let p = RetryPolicy::default();
        let e = TranslateError::from_http(429, false, Some(60_000));
        assert!(!p.should_retry(&e, 0));
        let e = TranslateError::from_http(429, false, Some(5_000));
        assert!(p.should_retry(&e, 0));
        let e = TranslateError::from_http(429, false, Some(5_001));
        assert!(!p.should_retry(&e, 0));
    }

    /// 与 spec/core-api §4 及状态机共用同一来源。
    #[test]
    fn defaults_match_spec_and_core_constants() {
        let p = RetryPolicy::default();
        assert_eq!(RETRY_BACKOFF_MS, [400, 1200]);
        assert_eq!((p.base_ms, p.max_delay_ms), (400, 1200));
        assert_eq!(p.delay_ms(0, None, 0.0), RETRY_BACKOFF_MS[0]);
        assert_eq!(p.delay_ms(1, None, 0.0), RETRY_BACKOFF_MS[1]);
        assert!((p.jitter - 0.2).abs() < f64::EPSILON);
        assert_eq!(p.max_retry_after_ms, 5_000);
    }

    #[test]
    fn run_retries_then_succeeds() {
        let s = RecordingSleeper::default();
        let p = RetryPolicy {
            jitter: 0.0,
            ..Default::default()
        };
        let n = Cell::new(0);
        let (r, retries) = block_on(run_with_retry(
            &p,
            &s,
            || 0.0,
            |_| {
                n.set(n.get() + 1);
                let k = n.get();
                async move {
                    if k < 3 {
                        Err(TranslateError::from_http(429, false, Some(1_000)))
                    } else {
                        Ok(7)
                    }
                }
            },
        ));
        assert_eq!(r.unwrap(), 7);
        assert_eq!(retries, 2);
        assert_eq!(*s.slept.lock().unwrap(), vec![1_000, 1_200]);
    }

    #[test]
    fn run_gives_up_and_skips_non_retryable() {
        let s = RecordingSleeper::default();
        let p = RetryPolicy::default();
        let (r, retries) = block_on(run_with_retry(
            &p,
            &s,
            || 0.5,
            |_| async { Err::<(), _>(TranslateError::new(TrKind::Timeout)) },
        ));
        assert_eq!(r.unwrap_err().kind, TrKind::Timeout);
        assert_eq!(retries, 2);
        let (r, retries) = block_on(run_with_retry(
            &p,
            &s,
            || 0.5,
            |_| async { Err::<(), _>(TranslateError::new(TrKind::Auth)) },
        ));
        assert!(r.is_err());
        assert_eq!(retries, 0);
    }
}
