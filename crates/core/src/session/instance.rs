//! single-instance 按 pid 清理的决策逻辑。
//!
//! 进程查询/杀进程全部经 [`ProcessControl`] trait（真实实现在 app/平台层，本模块只配 mock）。
//! 铁律：只凭 pid 不够（pid 会复用），必须同时核对“进程名 + 启动时间”才视为同一进程，
//! 核对不过一律当作记录过期、只清记录、绝不杀进程。

/// 记录的启动时间与实际查询值允许的偏差（不同来源的时间戳精度不一）。
pub const START_TOLERANCE_MS: i64 = 2_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub name: String,
    pub started_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProcError {
    #[error("process not found")]
    NotFound,
    #[error("permission denied")]
    Denied,
}

/// 进程查询与终止。`probe` 返回 None 表示进程不存在。
pub trait ProcessControl {
    fn probe(&self, pid: u32) -> Option<ProcInfo>;
    /// 礼貌终止（SIGTERM 语义）。
    fn terminate(&mut self, pid: u32) -> Result<(), ProcError>;
    /// 强制终止（SIGKILL 语义）。
    fn kill(&mut self, pid: u32) -> Result<(), ProcError>;
}

/// 进程身份：pid + 名称 + 启动时间。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PidRecord {
    pub pid: u32,
    pub name: String,
    pub started_at_ms: i64,
}

/// 记录与实际进程是否为同一个（防 pid 复用）。
pub fn same_process(rec: &PidRecord, info: &ProcInfo) -> bool {
    rec.name == info.name && (rec.started_at_ms - info.started_at_ms).abs() <= START_TOLERANCE_MS
}

/// 记录对应的进程当前是否仍存活（身份核对通过）。
pub fn is_alive(rec: &PidRecord, ctl: &dyn ProcessControl) -> bool {
    ctl.probe(rec.pid)
        .map(|i| same_process(rec, &i))
        .unwrap_or(false)
}

// ---------------------------------------------------------------- single-instance

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceDecision {
    /// 可以启动。`stale_record` 为真表示有一份过期记录需要覆盖。
    Proceed { stale_record: bool },
    /// 已有存活实例：聚焦旧窗口并退出本进程。
    AlreadyRunning { pid: u32 },
}

/// 读到上次的 pid 记录后决定能否启动。记录就是自己的 pid（重启后复用）也视为过期。
pub fn decide_instance(
    record: Option<&PidRecord>,
    my_pid: u32,
    ctl: &dyn ProcessControl,
) -> InstanceDecision {
    match record {
        None => InstanceDecision::Proceed {
            stale_record: false,
        },
        Some(r) if r.pid == my_pid => InstanceDecision::Proceed { stale_record: true },
        Some(r) if is_alive(r, ctl) => InstanceDecision::AlreadyRunning { pid: r.pid },
        Some(_) => InstanceDecision::Proceed { stale_record: true },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// 假进程表：`exits_on_term` 的进程在 terminate 后立即消失，否则需要 kill。
    #[derive(Default)]
    struct MockProcs {
        alive: HashMap<u32, ProcInfo>,
        exits_on_term: Vec<u32>,
        deny: Vec<u32>,
        terminated: Vec<u32>,
        killed: Vec<u32>,
    }

    impl ProcessControl for MockProcs {
        fn probe(&self, pid: u32) -> Option<ProcInfo> {
            self.alive.get(&pid).cloned()
        }
        fn terminate(&mut self, pid: u32) -> Result<(), ProcError> {
            if self.deny.contains(&pid) {
                return Err(ProcError::Denied);
            }
            if !self.alive.contains_key(&pid) {
                return Err(ProcError::NotFound);
            }
            self.terminated.push(pid);
            if self.exits_on_term.contains(&pid) {
                self.alive.remove(&pid);
            }
            Ok(())
        }
        fn kill(&mut self, pid: u32) -> Result<(), ProcError> {
            self.killed.push(pid);
            self.alive.remove(&pid);
            Ok(())
        }
    }

    fn info(name: &str, t: i64) -> ProcInfo {
        ProcInfo {
            name: name.into(),
            started_at_ms: t,
        }
    }
    fn rec(pid: u32, name: &str, t: i64) -> PidRecord {
        PidRecord {
            pid,
            name: name.into(),
            started_at_ms: t,
        }
    }

    #[test]
    fn same_process_requires_name_and_start_within_tolerance() {
        let r = rec(1, "app", 10_000);
        assert!(same_process(&r, &info("app", 10_000 + START_TOLERANCE_MS)));
        assert!(!same_process(
            &r,
            &info("app", 10_000 + START_TOLERANCE_MS + 1)
        ));
        assert!(!same_process(&r, &info("other", 10_000)));
    }

    #[test]
    fn instance_no_record_or_dead_process_proceeds() {
        let ctl = MockProcs::default();
        assert_eq!(
            decide_instance(None, 5, &ctl),
            InstanceDecision::Proceed {
                stale_record: false
            }
        );
        assert_eq!(
            decide_instance(Some(&rec(9, "app", 0)), 5, &ctl),
            InstanceDecision::Proceed { stale_record: true }
        );
    }

    #[test]
    fn instance_alive_same_identity_blocks_second_launch() {
        let mut ctl = MockProcs::default();
        ctl.alive.insert(9, info("app", 100));
        assert_eq!(
            decide_instance(Some(&rec(9, "app", 100)), 5, &ctl),
            InstanceDecision::AlreadyRunning { pid: 9 }
        );
    }

    #[test]
    fn instance_pid_reuse_or_own_pid_is_stale() {
        let mut ctl = MockProcs::default();
        ctl.alive.insert(9, info("chrome", 999_999));
        assert_eq!(
            decide_instance(Some(&rec(9, "app", 100)), 5, &ctl),
            InstanceDecision::Proceed { stale_record: true }
        );
        ctl.alive.insert(5, info("app", 100));
        assert_eq!(
            decide_instance(Some(&rec(5, "app", 100)), 5, &ctl),
            InstanceDecision::Proceed { stale_record: true }
        );
    }
}
