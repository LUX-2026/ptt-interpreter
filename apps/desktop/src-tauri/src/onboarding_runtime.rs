//! 引导期采集闸的进程内状态（票 35，WA-13）。
//!
//! `onboarding.done` 只在四项地基全通时写入；`done-degraded` 走完本次流程但不写完成标记。
//! 为了让降级完成的这一次运行也能放行采集与字幕，这里记一个**不落盘**的「本次流程已走完」；
//! 重启后清零，回落到 `onboarding.done`（见 `docs/design/DESIGN.md`）。
//!
//! 纯口径在 `ptt_core::run::onboarding_capture_gate`；配置只读（更新版本 / 迁移失败）时
//! `onboarding.done` 不可信，直接视为已 onboarded 放行（path-review-1201/01）。

use std::sync::atomic::{AtomicBool, Ordering};

static FLOW_FINISHED: AtomicBool = AtomicBool::new(false);

/// 本次运行走完了引导流程（`done` 或 `done-degraded`）。
pub fn mark_flow_finished() {
    FLOW_FINISHED.store(true, Ordering::Release);
}

pub fn flow_finished() -> bool {
    FLOW_FINISHED.load(Ordering::Acquire)
}

/// 引导期采集闸是否已放行：已写 `onboarding.done`、配置只读（视为已 onboarded）或本次流程走完。
pub fn released(cfg: &ptt_core::Config, read_only: bool) -> bool {
    released_when(cfg, read_only, flow_finished())
}

/// 同 [`released`]，`read_only` 与 `flow_finished` 由调用方传入（可单测；不读全局）。
pub fn released_when(cfg: &ptt_core::Config, read_only: bool, flow_finished: bool) -> bool {
    // 只读（数据来自更新版本 / 迁移失败）：`onboarding.done` 不可信，按已 onboarded 放行采集与字幕。
    read_only
        || ptt_core::run::onboarding_capture_gate(
            cfg.get_bool("onboarding.done").unwrap_or(false),
            flow_finished,
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::config_svc::ConfigService;
    use ptt_store::ReadOnlyReason;
    use std::fs;

    /// 真实 config.json → `ConfigService::open` 的同一条装配路径（不 mock 文件系统）。
    fn open(contents: &[u8]) -> (tempfile::TempDir, ConfigService) {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("config.json"), contents).unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        (d, s)
    }

    /// 票 path-review-1201/01：数据来自更新版本的只读配置视为已 onboarded，采集闸放行。
    #[test]
    fn read_only_newer_version_releases_gate() {
        let (_d, s) = open(br#"{"schema_version": 99}"#);
        assert_eq!(
            s.notes().read_only,
            Some(ReadOnlyReason::NewerVersion { found: 99 })
        );
        let read_only = s.notes().read_only.is_some();
        assert!(released(&s.get(), read_only), "只读（更新版本）放行采集");
    }

    /// 票 path-review-1201/01：迁移失败的只读配置同样放行。
    #[test]
    fn read_only_migration_failure_releases_gate() {
        let (_d, s) = open(br#"{"schema_version": 0}"#);
        assert!(
            matches!(
                s.notes().read_only,
                Some(ReadOnlyReason::MigrationFailed { found: 0 })
            ),
            "前置：进入迁移失败只读，实际 {:?}",
            s.notes().read_only
        );
        let read_only = s.notes().read_only.is_some();
        assert!(released(&s.get(), read_only), "只读（迁移失败）放行采集");
    }

    /// 票 path-review-1201/01 回归：正常可写首启（`onboarding.done=false`、本次流程未走完）仍按引导期拦截。
    #[test]
    fn writable_first_run_stays_gated() {
        let d = tempfile::tempdir().unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        assert_eq!(s.notes().read_only, None);
        assert!(!s.get().get_bool("onboarding.done").unwrap_or(false));
        assert!(!released_when(&s.get(), false, false));
        assert!(!released(&s.get(), false));
    }
}
