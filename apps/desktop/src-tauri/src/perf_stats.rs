//! `sys_stats` 采样（spec/ipc/01：`chain:"global"`，1Hz，`{cpu_pct,mem_mb}`）。
//!
//! **只在 e2e 钩子开启（`PTT_E2E=1`，spec/ipc/18）时由组合根启动**：普通运行不采集、不发事件，
//! 不为常驻指标付 CPU。采样用 `sysinfo`（Cargo.lock 已有）。
//!
//! 口径：`cpu_pct`=本进程 CPU 占用百分比（相邻两次刷新的 CPU 时间差 / 墙钟，多核可 >100；
//! e2e 的退化路径 `tests/e2e/ptt_e2e/perf.py` 按同一口径采样）；`mem_mb`=本进程 RSS。

use std::time::Duration;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::ipc_events::SysStatsData;

/// 事件间隔（spec/ipc/01：1Hz）。首次采样在启动后 1 个间隔，CPU 差值是真实的 1 秒窗口。
pub const TICK_INTERVAL: Duration = Duration::from_secs(1);

const BYTES_PER_MB: f64 = 1024.0 * 1024.0;

/// 是否需要采集：只有 e2e 钩子总闸打开时才为真（缺省构建的 `enabled()` 恒为 false）。
pub fn stats_wanted() -> bool {
    crate::e2e_hooks::enabled()
}

/// 进程采样器。持有 sysinfo 的进程表，相邻两次 [`Self::sample`] 之间算 CPU 时间差。
pub struct SysStatsSampler {
    sys: System,
    me: Pid,
}

impl SysStatsSampler {
    pub fn new() -> Self {
        let mut sys = System::new();
        let me = Pid::from_u32(std::process::id());
        // 先刷新一次建立 CPU 基线；下一次刷新（≥ `TICK_INTERVAL` 后）才有可用的差值。
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[me]),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        Self { sys, me }
    }

    /// 采一条。进程表刷新失败时 CPU 沿用上次值（sysinfo 语义），内存取不到按 0 处理不会发生
    /// （自身进程一直在表里）。
    pub fn sample(&mut self) -> SysStatsData {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[self.me]),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let (cpu_pct, mem_mb) = self
            .sys
            .process(self.me)
            .map(|p| (f64::from(p.cpu_usage()), p.memory() as f64 / BYTES_PER_MB))
            .unwrap_or((0.0, 0.0));
        SysStatsData {
            cpu_pct: round2(cpu_pct),
            mem_mb: round1(mem_mb),
            // 旁听计数由组合根用 `ListenPipeline::stats()` 填入（本采样器只负责进程 CPU/内存）。
            asr_live_depth: 0,
            asr_drop_total: 0,
            draft_drop_total: 0,
        }
    }
}

impl Default for SysStatsSampler {
    fn default() -> Self {
        Self::new()
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_is_one_second() {
        // spec/ipc/01：sys_stats 1Hz。
        assert_eq!(TICK_INTERVAL, Duration::from_secs(1));
    }

    #[test]
    fn stats_are_not_wanted_outside_e2e() {
        // 缺省测试构建不带 e2e-hooks（enabled() 恒 false）；普通运行不采集。
        #[cfg(not(feature = "e2e-hooks"))]
        assert!(!stats_wanted());
    }

    #[test]
    fn sample_reports_self_cpu_and_mem() {
        let mut s = SysStatsSampler::new();
        std::thread::sleep(Duration::from_millis(250));
        let d = s.sample();
        assert!(
            d.cpu_pct.is_finite() && d.cpu_pct >= 0.0,
            "cpu_pct={}",
            d.cpu_pct
        );
        assert!(d.mem_mb > 0.0, "mem_mb={}", d.mem_mb);
    }
}
