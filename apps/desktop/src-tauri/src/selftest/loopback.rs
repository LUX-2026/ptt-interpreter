//! 送出通道写端健康判据（G23 被动模式，D59）：只读 `vmic_stats`，**不写任何信号、不开任何输入流、不读回、不做设备占用检测**。
//!
//! 判据（07 §D2/G23，阈值为**占位值，需真机标定（R20）**）：
//! 1. 底噪线程未运行（`running=false`：直通关/静音/全停/未开麦）或指标不可得 → `Unavailable`（无法确认，**不是**失败）；
//! 2. 写入端没打开或 `is_alive=false`（设备消失/格式变了）→ `DeviceError`；
//! 3. 最近一次写回调距今 > [`CB_STALL_MS`]（或从未回调）→ `Stalled`；
//! 4. 观察窗内（≥ [`WINDOW_MS`]，两次取样）欠载或丢弃计数增量 > 0 → `Underrun`；
//! 5. 其余 `Ok`。
//!
//! `DeviceError/Stalled/Underrun` = 没通过（`loop_broken`）；`Unavailable` = 无法确认；`Ok` = 通过（**不能**证明会议软件选对了麦克风）。

use crate::speak::vmic::VmicStats;

/// 写回调间隔上限（毫秒）：占位值，需真机标定（R20）。
pub const CB_STALL_MS: u64 = 500;
/// 观察窗（毫秒，两次取样的间隔）：占位值，需真机标定（R20）。
pub const WINDOW_MS: u64 = 1_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ok,
    DeviceError,
    Stalled,
    Underrun,
    Unavailable,
}

impl Health {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::DeviceError => "device_error",
            Self::Stalled => "stalled",
            Self::Underrun => "underrun",
            Self::Unavailable => "unavailable",
        }
    }

    /// 没通过（`loop_broken`）。
    pub const fn is_bad(self) -> bool {
        matches!(self, Self::DeviceError | Self::Stalled | Self::Underrun)
    }
}

/// 纯判定：`first`/`second` = 观察窗起止两次取样（`None` = 指标不可得）。
pub fn judge(first: Option<VmicStats>, second: Option<VmicStats>) -> Health {
    let (Some(a), Some(b)) = (first, second) else {
        return Health::Unavailable;
    };
    if !a.running || !b.running {
        return Health::Unavailable;
    }
    if !b.is_alive {
        return Health::DeviceError;
    }
    if b.cb_age_ms.is_none_or(|ms| ms > CB_STALL_MS) {
        return Health::Stalled;
    }
    if b.underruns > a.underruns || b.dropped > a.dropped {
        return Health::Underrun;
    }
    Health::Ok
}

/// 被动观察：取样 → 等 `window_ms` → 再取样（等待期间每 `step_ms` 回调一次 `on_sample`，供"进行中"反馈带实时读数）。
pub async fn observe(
    sample: &(dyn Fn() -> Option<VmicStats> + Send + Sync),
    window_ms: u64,
    step_ms: u64,
    on_sample: &(dyn Fn(Option<VmicStats>, u64) + Send + Sync),
) -> (Option<VmicStats>, Option<VmicStats>) {
    let first = sample();
    on_sample(first, 0);
    let mut waited = 0;
    while waited < window_ms {
        let d = step_ms.min(window_ms - waited).max(1);
        tokio::time::sleep(std::time::Duration::from_millis(d)).await;
        waited += d;
        if waited < window_ms {
            on_sample(sample(), waited);
        }
    }
    let second = sample();
    on_sample(second, waited);
    (first, second)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> VmicStats {
        VmicStats {
            running: true,
            cb_age_ms: Some(5),
            callbacks: 100,
            underruns: 0,
            dropped: 0,
            is_alive: true,
            rate_hz: 48_000,
            channels: 2,
        }
    }

    #[test]
    fn judge_table() {
        let a = st();
        let adv = |f: fn(&mut VmicStats)| {
            let mut b = st();
            f(&mut b);
            b
        };
        let cases: Vec<(&str, Option<VmicStats>, Option<VmicStats>, Health)> = vec![
            ("正常", Some(a), Some(st()), Health::Ok),
            (
                "指标不可得（第一次）",
                None,
                Some(st()),
                Health::Unavailable,
            ),
            ("指标不可得（第二次）", Some(a), None, Health::Unavailable),
            (
                "底噪线程未运行",
                Some(adv(|s| s.running = false)),
                Some(adv(|s| s.running = false)),
                Health::Unavailable,
            ),
            (
                "观察中途停了",
                Some(a),
                Some(adv(|s| s.running = false)),
                Health::Unavailable,
            ),
            (
                "设备消失",
                Some(a),
                Some(adv(|s| s.is_alive = false)),
                Health::DeviceError,
            ),
            (
                "回调中断（间隔>500）",
                Some(a),
                Some(adv(|s| s.cb_age_ms = Some(501))),
                Health::Stalled,
            ),
            (
                "回调间隔恰好 500 算正常",
                Some(a),
                Some(adv(|s| s.cb_age_ms = Some(500))),
                Health::Ok,
            ),
            (
                "从未回调",
                Some(a),
                Some(adv(|s| s.cb_age_ms = None)),
                Health::Stalled,
            ),
            (
                "欠载增量",
                Some(a),
                Some(adv(|s| s.underruns = 1)),
                Health::Underrun,
            ),
            (
                "丢弃增量",
                Some(a),
                Some(adv(|s| s.dropped = 480)),
                Health::Underrun,
            ),
            // 历史累计不为 0 但窗内无增量 = 正常
            (
                "历史欠载无增量",
                Some(adv(|s| s.underruns = 7)),
                Some(adv(|s| s.underruns = 7)),
                Health::Ok,
            ),
        ];
        for (name, x, y, want) in cases {
            assert_eq!(judge(x, y), want, "{name}");
        }
        assert!(
            Health::DeviceError.is_bad() && Health::Stalled.is_bad() && Health::Underrun.is_bad()
        );
        assert!(
            !Health::Ok.is_bad() && !Health::Unavailable.is_bad(),
            "无法确认不是失败"
        );
    }

    #[tokio::test]
    async fn observe_samples_twice_over_the_window_and_reports_progress() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::{Arc, Mutex};
        let n = Arc::new(AtomicU64::new(0));
        let n2 = Arc::clone(&n);
        let sample = move || {
            let mut s = st();
            s.callbacks = n2.fetch_add(1, Ordering::SeqCst);
            Some(s)
        };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = Arc::clone(&seen);
        let (a, b) = observe(&sample, 60, 20, &move |_, at| {
            seen2.lock().unwrap().push(at)
        })
        .await;
        assert!(a.unwrap().callbacks < b.unwrap().callbacks);
        let v = seen.lock().unwrap().clone();
        assert_eq!(v.first(), Some(&0));
        assert_eq!(v.last(), Some(&60));
        assert!(v.len() >= 3, "等待期间有中间进度：{v:?}");
    }
}
