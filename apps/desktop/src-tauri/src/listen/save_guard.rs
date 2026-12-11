//! 写库失败保护（spec/state-machine.md「磁盘满 E_DISK_FULL」：会话保存暂停、内存保留、横幅）。
//!
//! 纯状态机（时间由调用方传入），旁听 actor 在每次写库前后各问一次：
//! - 磁盘满（`StoreError::DiskFull`）一次即进入“暂停保存”；其他写库失败连续 [`PAUSE_AFTER_FAILS`] 次才暂停；
//! - 暂停期间不逐句重试（避免失败风暴）：每隔 [`PROBE_GAP_MS`] 才放行**一次**探测写，成功即自动恢复并撤横幅；
//! - 暂停期间被跳过的句子留在内存（字幕不受影响）、`store_id = None`，后续回填/编辑看到 `None` 就跳过。

use ptt_store::StoreError;

/// 非磁盘满的写库失败，连续多少次才进入暂停。
pub(super) const PAUSE_AFTER_FAILS: u32 = 3;
/// 暂停后探测写的最小间隔（毫秒）。
pub(super) const PROBE_GAP_MS: u64 = 10_000;
/// 暂停后连续成功多少次写才算恢复并撤横幅。
pub(super) const RESUME_AFTER_OKS: u32 = 3;

/// 一次写库结果记录后的状态迁移（调用方据此上/撤横幅）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SaveChange {
    None,
    Paused,
    Resumed,
}

#[derive(Debug, Default)]
pub(super) struct SaveGuard {
    fails: u32,
    paused: bool,
    /// 暂停中已连续成功的探测写次数。
    ok_streak: u32,
    last_probe_ms: u64,
}

impl SaveGuard {
    pub(super) fn is_paused(&self) -> bool {
        self.paused
    }

    /// 这一次要不要真的去写库。未暂停恒真；暂停时间隔到了放行一次探测（并记下探测时刻）。
    pub(super) fn should_attempt(&mut self, now_ms: u64) -> bool {
        // 未暂停，或探测已开始成功（正在凑连续成功次数）：每句都写。
        if !self.paused || self.ok_streak > 0 {
            return true;
        }
        if now_ms.saturating_sub(self.last_probe_ms) >= PROBE_GAP_MS {
            self.last_probe_ms = now_ms;
            return true;
        }
        false
    }

    /// 记录一次写库结果。
    pub(super) fn record(&mut self, res: &Result<(), StoreError>, now_ms: u64) -> SaveChange {
        match res {
            Ok(()) => {
                self.fails = 0;
                if !self.paused {
                    return SaveChange::None;
                }
                // 暂停中：连续成功 RESUME_AFTER_OKS 次才算恢复（避免临界抖动时横幅一闪一闪）。
                self.ok_streak += 1;
                if self.ok_streak >= RESUME_AFTER_OKS {
                    self.paused = false;
                    self.ok_streak = 0;
                    SaveChange::Resumed
                } else {
                    SaveChange::None
                }
            }
            // 找不到行/约束冲突是逻辑问题，不说明存储不可用：既不计入失败也不当成恢复。
            Err(StoreError::NotFound(_) | StoreError::Constraint(_)) => SaveChange::None,
            Err(e) => {
                self.fails = self.fails.saturating_add(1);
                self.ok_streak = 0;
                if self.paused {
                    return SaveChange::None;
                }
                if e.is_disk_full() || self.fails >= PAUSE_AFTER_FAILS {
                    self.paused = true;
                    self.last_probe_ms = now_ms;
                    SaveChange::Paused
                } else {
                    SaveChange::None
                }
            }
        }
    }

    /// 新会话开始：清零（新会话重新判断；若库仍坏会很快再次进入暂停）。返回是否需要撤横幅。
    pub(super) fn reset(&mut self) -> SaveChange {
        self.fails = 0;
        self.ok_streak = 0;
        if std::mem::take(&mut self.paused) {
            SaveChange::Resumed
        } else {
            SaveChange::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn io() -> Result<(), StoreError> {
        Err(StoreError::Io("x".into()))
    }

    #[test]
    fn disk_full_pauses_at_once_and_probe_is_rate_limited() {
        let mut g = SaveGuard::default();
        assert!(g.should_attempt(0));
        assert_eq!(
            g.record(&Err(StoreError::DiskFull), 100),
            SaveChange::Paused
        );
        assert!(g.is_paused());
        // 暂停后每句都被跳过，直到间隔到了才放行一次探测。
        assert!(!g.should_attempt(101));
        assert!(!g.should_attempt(100 + PROBE_GAP_MS - 1));
        assert!(g.should_attempt(100 + PROBE_GAP_MS));
        assert!(!g.should_attempt(100 + PROBE_GAP_MS + 1), "探测后重新计时");
        // 探测仍失败：保持暂停，不重复上横幅。
        assert_eq!(g.record(&Err(StoreError::DiskFull), 200), SaveChange::None);
        // 探测成功：此后每句都写，连续成功 RESUME_AFTER_OKS 次才恢复；中途失败则重新计数。
        assert!(g.should_attempt(100 + 2 * PROBE_GAP_MS));
        assert_eq!(g.record(&Ok(()), 300), SaveChange::None);
        assert!(g.is_paused());
        assert!(g.should_attempt(301), "开始成功后不再限流");
        assert_eq!(g.record(&Err(StoreError::DiskFull), 302), SaveChange::None);
        assert!(!g.should_attempt(303), "失败后回到限流探测");
        assert!(g.should_attempt(100 + 3 * PROBE_GAP_MS));
        for _ in 0..RESUME_AFTER_OKS - 1 {
            assert_eq!(g.record(&Ok(()), 400), SaveChange::None);
            assert!(g.should_attempt(401));
        }
        assert_eq!(g.record(&Ok(()), 402), SaveChange::Resumed);
        assert!(!g.is_paused());
        assert!(g.should_attempt(403));
    }

    #[test]
    fn other_errors_need_consecutive_failures_and_success_resets_the_streak() {
        let mut g = SaveGuard::default();
        for _ in 0..PAUSE_AFTER_FAILS - 1 {
            assert_eq!(g.record(&io(), 0), SaveChange::None);
        }
        assert_eq!(g.record(&Ok(()), 0), SaveChange::None);
        for _ in 0..PAUSE_AFTER_FAILS - 1 {
            assert_eq!(g.record(&io(), 0), SaveChange::None);
        }
        assert!(!g.is_paused());
        assert_eq!(g.record(&io(), 0), SaveChange::Paused);
    }

    #[test]
    fn logic_errors_do_not_count_as_storage_failures() {
        let mut g = SaveGuard::default();
        for _ in 0..10 {
            assert_eq!(
                g.record(&Err(StoreError::NotFound("row")), 0),
                SaveChange::None
            );
            assert_eq!(
                g.record(&Err(StoreError::Constraint("fk")), 0),
                SaveChange::None
            );
        }
        assert!(!g.is_paused());
    }

    #[test]
    fn reset_clears_pause_once() {
        let mut g = SaveGuard::default();
        g.record(&Err(StoreError::DiskFull), 0);
        assert_eq!(g.reset(), SaveChange::Resumed);
        assert_eq!(g.reset(), SaveChange::None);
        assert!(g.should_attempt(1));
    }
}
