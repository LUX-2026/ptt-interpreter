//! 真实进程查询/终止：`ptt_core::session::instance::ProcessControl` 的 sysinfo 实现。
//!
//! sysinfo 跨平台，无需 `cfg(target_os)`。注意：
//! - `probe` 返回的“进程名”是 sysinfo 的 `name()`（macOS 取可执行文件名，可能被系统截断）；pid 记录里的进程名必须同源。
//! - `start_time` 精度为秒，核对容差见 `START_TOLERANCE_MS`（2s）；本进程自己的记录取“登记时刻”，可能比系统启动时间晚
//!   一两秒，所以**不要**用它判断本进程是否存活（`decide_instance` 对自身 pid 已特判）。

use std::sync::Mutex;

use ptt_core::session::instance::{ProcError, ProcInfo, ProcessControl};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};

/// sysinfo 实现。每次 probe 只刷新目标 pid，开销很小。
#[derive(Default)]
pub struct SysProcessControl {
    sys: Mutex<System>,
}

impl SysProcessControl {
    pub fn new() -> Self {
        Self::default()
    }

    fn with_process<T>(&self, pid: u32, f: impl FnOnce(&sysinfo::Process) -> T) -> Option<T> {
        let mut sys = self.sys.lock().unwrap_or_else(|e| e.into_inner());
        let p = Pid::from_u32(pid);
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[p]),
            true,
            ProcessRefreshKind::nothing(),
        );
        sys.process(p).map(f)
    }

    fn signal(&self, pid: u32, sig: Signal) -> Result<(), ProcError> {
        // `kill_with` 返回 None=本平台不支持该信号；Some(false)=发送失败（多为权限）。
        match self.with_process(pid, |p| p.kill_with(sig)) {
            None => Err(ProcError::NotFound),
            Some(Some(true)) => Ok(()),
            Some(Some(false)) => Err(ProcError::Denied),
            Some(None) => self.with_process(pid, sysinfo::Process::kill).map_or(
                Err(ProcError::NotFound),
                |ok| {
                    if ok {
                        Ok(())
                    } else {
                        Err(ProcError::Denied)
                    }
                },
            ),
        }
    }
}

impl ProcessControl for SysProcessControl {
    fn probe(&self, pid: u32) -> Option<ProcInfo> {
        self.with_process(pid, |p| ProcInfo {
            name: p.name().to_string_lossy().into_owned(),
            started_at_ms: i64::try_from(p.start_time())
                .unwrap_or(i64::MAX / 1000)
                .saturating_mul(1000),
        })
    }
    fn terminate(&mut self, pid: u32) -> Result<(), ProcError> {
        self.signal(pid, Signal::Term)
    }
    fn kill(&mut self, pid: u32) -> Result<(), ProcError> {
        self.signal(pid, Signal::Kill)
    }
}

/// 模型目录所在卷的剩余空间（`ptt_capability::wizard_steps::DiskProbe` 的 sysinfo 实现）。
/// 取“挂载点是路径前缀且最长”的那块盘；找不到返回 None（界面按“读不到剩余空间”处理）。
pub struct SysDiskProbe {
    pub dir: std::path::PathBuf,
}

impl ptt_capability::wizard_steps::DiskProbe for SysDiskProbe {
    fn free_bytes(&self) -> Option<u64> {
        let dir = std::fs::canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        let disks = sysinfo::Disks::new_with_refreshed_list();
        disks
            .list()
            .iter()
            .filter(|d| dir.starts_with(d.mount_point()))
            .max_by_key(|d| d.mount_point().as_os_str().len())
            .map(sysinfo::Disk::available_space)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_capability::wizard_steps::DiskProbe;
    use ptt_core::session::instance::{is_alive, PidRecord};

    fn now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(0))
            .unwrap_or(0)
    }

    #[test]
    fn probe_self_reports_name_and_plausible_start_time() {
        let ctl = SysProcessControl::new();
        let info = ctl.probe(std::process::id()).expect("self visible");
        assert!(!info.name.is_empty());
        assert!(info.started_at_ms > 0 && info.started_at_ms <= now_ms() + 2_000);
    }

    #[test]
    fn probe_missing_pid_is_none() {
        // u32::MAX - 1 不会是真实 pid。
        assert!(SysProcessControl::new().probe(u32::MAX - 1).is_none());
    }

    #[test]
    fn identity_check_uses_name_and_start_time() {
        let ctl = SysProcessControl::new();
        let info = ctl.probe(std::process::id()).unwrap();
        let rec = PidRecord {
            pid: std::process::id(),
            name: info.name.clone(),
            started_at_ms: info.started_at_ms,
        };
        assert!(is_alive(&rec, &ctl));
        let reused = PidRecord {
            name: "some-other-process".into(),
            ..rec
        };
        assert!(
            !is_alive(&reused, &ctl),
            "pid 复用（名称不符）不得当作同一进程"
        );
    }

    #[cfg(unix)]
    #[test]
    fn terminate_stops_a_real_child_and_probe_then_misses_it() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();
        let mut ctl = SysProcessControl::new();
        assert!(ctl.probe(pid).is_some());
        ctl.terminate(pid).expect("term");
        // 回收子进程（否则它是僵尸，probe 仍能看到）。
        // 允许丢弃：等待后台任务/线程结束，结果不参与断言
        let _ = child.wait();
        assert!(ctl.probe(pid).is_none());
        assert_eq!(ctl.terminate(pid), Err(ProcError::NotFound));
    }

    #[test]
    fn disk_probe_finds_free_space_for_temp_dir() {
        let d = tempfile::tempdir().unwrap();
        let p = SysDiskProbe {
            dir: d.path().to_path_buf(),
        };
        assert!(p.free_bytes().is_some());
    }
}
