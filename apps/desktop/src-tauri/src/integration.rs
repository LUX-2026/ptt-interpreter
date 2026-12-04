//! 系统集成的纯逻辑层（T-0026）：单实例 pid 登记、开机自启开关、登录项启动检测、宿主权限（麦克风/输入监控/辅助功能）。
//!
//! 本模块不含 `cfg(target_os)` 也不引用任何插件：插件胶水（`tauri-plugin-single-instance` /
//! `tauri-plugin-autostart` / `tauri-plugin-macos-permissions`）只在 `platform.rs`，经这里的 trait 注入，
//! 因此单测用 mock 即可，不会真的注册系统登录项、也不会启动第二个实例。
//! “系统音频录制”权限**不在此处**：它仍走 `ptt_platform::perm_probe::SystemAudioPermProbe`。

use crate::tray::InstanceGuard;
use ptt_core::session::instance::{InstanceDecision, PidRecord};
use ptt_platform::{PermKind, PermState};
use std::path::{Path, PathBuf};

/// 开机自启时附加给应用的启动参数。启动时若带它，说明是被登录项拉起（只常驻菜单栏、不弹主窗口）。
pub const LOGIN_LAUNCH_ARG: &str = "--launched-at-login";

/// pid 登记文件名（位于应用数据目录）。
pub const PID_FILE_NAME: &str = "instance.pid";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum IntegrationError {
    #[error("autostart: {0}")]
    Autostart(String),
    #[error("host permission: {0}")]
    HostPerm(String),
}

// ---------------------------------------------------------------- 登录项启动检测

/// 本次启动是否由登录项拉起：命令行（首个元素为可执行路径，被跳过）里带 [`LOGIN_LAUNCH_ARG`]。
/// autostart 插件没有“是否由登录项启动”的 API，推荐做法就是给登录项加启动参数并在此检测。
pub fn launched_at_login<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .skip(1)
        .any(|a| a.as_ref() == LOGIN_LAUNCH_ARG)
}

// ---------------------------------------------------------------- 开机自启开关

/// 开机自启后端（真实实现 = autostart 插件，见 `platform::TauriAutostart`）。
pub trait AutostartService: Send + Sync {
    fn is_enabled(&self) -> Result<bool, IntegrationError>;
    fn enable(&self) -> Result<(), IntegrationError>;
    fn disable(&self) -> Result<(), IntegrationError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartChange {
    Unchanged,
    Enabled,
    Disabled,
}

/// 响应用户在设置里显式切换“登录时自动启动”（`general.autostart`）：幂等，已是目标状态不重复写系统登录项。
/// **不得在启动时用配置值“对账”调用**：默认关闭，只有用户主动打开才注册，不擅自改系统登录项。
pub fn set_autostart(
    svc: &dyn AutostartService,
    want: bool,
) -> Result<AutostartChange, IntegrationError> {
    let now = svc.is_enabled()?;
    match (now, want) {
        (false, true) => svc.enable().map(|()| AutostartChange::Enabled),
        (true, false) => svc.disable().map(|()| AutostartChange::Disabled),
        _ => Ok(AutostartChange::Unchanged),
    }
}

// ---------------------------------------------------------------- 单实例 pid 登记

/// 单实例守卫的插件实现。tauri-plugin-single-instance 在 `Builder` 阶段就拦截第二实例（第二实例转发参数后立即退出，
/// 到不了 `run`），所以能走到这里就一定是首个实例；磁盘上已有的 pid 记录必然是上次遗留（过期），只需覆盖。
/// 保留 `RecordInstanceGuard`（pid+进程核对）作为测试用实现与 mock。
pub struct PluginInstanceGuard {
    pub previous: Option<PidRecord>,
}

impl InstanceGuard for PluginInstanceGuard {
    fn try_acquire(&self) -> InstanceDecision {
        InstanceDecision::Proceed {
            stale_record: self.previous.is_some(),
        }
    }
}

/// 序列化 pid 记录（不含任何识别/翻译文本，只有进程身份）。
pub fn render_pid_record(rec: &PidRecord) -> String {
    format!(
        "pid={}\nname={}\nstarted_at_ms={}\n",
        rec.pid, rec.name, rec.started_at_ms
    )
}

/// 解析 pid 记录；任何字段缺失/非法一律 None（按无记录处理）。
pub fn parse_pid_record(s: &str) -> Option<PidRecord> {
    let (mut pid, mut name, mut started) = (None, None, None);
    for line in s.lines() {
        let (k, v) = line.split_once('=')?;
        match k {
            "pid" => pid = v.parse().ok(),
            "name" => name = Some(v.to_string()),
            "started_at_ms" => started = v.parse().ok(),
            _ => {}
        }
    }
    Some(PidRecord {
        pid: pid?,
        name: name.filter(|n| !n.is_empty())?,
        started_at_ms: started?,
    })
}

pub fn pid_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(PID_FILE_NAME)
}

pub fn read_pid_record(path: &Path) -> Option<PidRecord> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| parse_pid_record(&s))
}

pub fn write_pid_record(path: &Path, rec: &PidRecord) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    ptt_platform::fs_perm::write_atomic(path, render_pid_record(rec).as_bytes())
}

/// 登记本进程并把**旧记录**交还调用方（不改变默认行为：照旧覆盖写入）。
/// 接线遗留孤儿进程清理（T-0037）时必须先用返回的旧记录核对/清理，再依赖已写入的新记录——
/// 旧记录在这次调用里已被覆盖，之后无法再读到（见 docs/pitfalls.md）。
pub fn register_pid_record(path: &Path, now_ms: i64) -> (Option<PidRecord>, std::io::Result<()>) {
    let previous = read_pid_record(path);
    let written = write_pid_record(path, &current_pid_record(now_ms));
    (previous, written)
}

/// 退出时只删自己登记的记录（别的实例的记录不动）。
pub fn remove_pid_record_if_mine(path: &Path, my_pid: u32) {
    if read_pid_record(path).is_some_and(|r| r.pid == my_pid) {
        let _ = std::fs::remove_file(path);
    }
}

/// 当前进程的记录。`started_at_ms` 取登记时刻（与系统报告的进程启动时间差在 `START_TOLERANCE_MS` 内才算同一进程）。
pub fn current_pid_record(now_ms: i64) -> PidRecord {
    let name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "ptt-app".to_string());
    PidRecord {
        pid: std::process::id(),
        name,
        started_at_ms: now_ms,
    }
}

// ---------------------------------------------------------------- 宿主权限（不含系统音频录制）

/// macos-permissions 插件覆盖的权限子集。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPerm {
    Microphone,
    InputMonitoring,
    Accessibility,
}

/// `PermKind` → 插件可检测的权限；`SystemAudio` 返回 None：它必须走 `SystemAudioPermProbe`，不得经这里。
pub fn host_perm_for(kind: PermKind) -> Option<HostPerm> {
    match kind {
        PermKind::Microphone => Some(HostPerm::Microphone),
        PermKind::InputMonitoring => Some(HostPerm::InputMonitoring),
        PermKind::Accessibility => Some(HostPerm::Accessibility),
        PermKind::SystemAudio => None,
    }
}

/// 宿主权限探测（真实实现在 `platform.rs`，macOS 用插件；其它平台返回“无此概念”）。
pub trait HostPermProbe: Send + Sync {
    /// `Some(true/false)` = 已授权/未授权；`None` = 本平台没有该权限概念。
    /// 注意：插件只给布尔值，无法区分“拒绝”与“尚未询问”。
    fn is_granted(&self, perm: HostPerm) -> Option<bool>;
    /// 触发系统授权：麦克风/辅助功能弹系统提示（已拒绝后不再弹）；输入监控直接打开系统设置对应面板。
    fn request(&self, perm: HostPerm) -> Result<(), IntegrationError>;
}

/// 检测一种权限。未授权统一记为 `NotDetermined`（不断言“已拒绝”，避免把首次未询问误报为被撤销）；
/// 本平台无该概念 → `NotApplicable`；`SystemAudio` → None（调用方改走 `SystemAudioPermProbe`）。
pub fn check_perm(probe: &dyn HostPermProbe, kind: PermKind) -> Option<PermState> {
    let perm = host_perm_for(kind)?;
    Some(match probe.is_granted(perm) {
        Some(true) => PermState::Granted,
        Some(false) => PermState::NotDetermined,
        None => PermState::NotApplicable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeAutostart {
        on: Mutex<bool>,
        writes: Mutex<u32>,
        fail: bool,
    }
    impl AutostartService for FakeAutostart {
        fn is_enabled(&self) -> Result<bool, IntegrationError> {
            if self.fail {
                return Err(IntegrationError::Autostart("boom".into()));
            }
            Ok(*self.on.lock().unwrap())
        }
        fn enable(&self) -> Result<(), IntegrationError> {
            *self.on.lock().unwrap() = true;
            *self.writes.lock().unwrap() += 1;
            Ok(())
        }
        fn disable(&self) -> Result<(), IntegrationError> {
            *self.on.lock().unwrap() = false;
            *self.writes.lock().unwrap() += 1;
            Ok(())
        }
    }

    #[test]
    fn login_launch_detected_only_from_marker_arg() {
        assert!(launched_at_login([
            "/Applications/ptt.app/Contents/MacOS/ptt-app",
            LOGIN_LAUNCH_ARG
        ]));
        assert!(!launched_at_login(["ptt-app"]));
        assert!(!launched_at_login(["ptt-app", "--other"]));
        // 首个元素是可执行路径，不参与判断
        assert!(!launched_at_login([LOGIN_LAUNCH_ARG]));
        assert!(!launched_at_login(Vec::<String>::new()));
    }

    #[test]
    fn autostart_toggle_is_idempotent_and_default_untouched() {
        let f = FakeAutostart::default();
        // 关→关：不碰系统登录项
        assert_eq!(set_autostart(&f, false), Ok(AutostartChange::Unchanged));
        assert_eq!(*f.writes.lock().unwrap(), 0);
        assert_eq!(set_autostart(&f, true), Ok(AutostartChange::Enabled));
        assert_eq!(set_autostart(&f, true), Ok(AutostartChange::Unchanged));
        assert_eq!(set_autostart(&f, false), Ok(AutostartChange::Disabled));
        assert_eq!(*f.writes.lock().unwrap(), 2);
    }

    #[test]
    fn autostart_error_is_propagated() {
        let f = FakeAutostart {
            fail: true,
            ..Default::default()
        };
        assert!(set_autostart(&f, true).is_err());
        assert_eq!(*f.writes.lock().unwrap(), 0);
    }

    #[test]
    fn plugin_guard_always_proceeds_and_flags_stale_record() {
        let rec = PidRecord {
            pid: 42,
            name: "ptt-app".into(),
            started_at_ms: 1,
        };
        let with = PluginInstanceGuard {
            previous: Some(rec),
        };
        assert_eq!(
            crate::tray::startup_gate(&with),
            crate::tray::StartupGate::Continue { stale_record: true }
        );
        let none = PluginInstanceGuard { previous: None };
        assert_eq!(
            crate::tray::startup_gate(&none),
            crate::tray::StartupGate::Continue {
                stale_record: false
            }
        );
    }

    #[test]
    fn plugin_guard_proceeds_whether_old_pid_alive_or_dead() {
        // 旧 pid 是当前进程（存活）与几乎不可能存在的 pid（已死）：守卫都放行并标记 stale，
        // 因为插件已保证本进程是首个实例；是否清理孤儿由调用方依据旧记录决定。
        for pid in [std::process::id(), u32::MAX - 1] {
            let g = PluginInstanceGuard {
                previous: Some(PidRecord {
                    pid,
                    name: "ptt-app".into(),
                    started_at_ms: 1,
                }),
            };
            assert_eq!(
                crate::tray::startup_gate(&g),
                crate::tray::StartupGate::Continue { stale_record: true },
                "pid={pid}"
            );
        }
    }

    #[test]
    fn plugin_guard_register_returns_previous_record_then_overwrites() {
        let dir = std::env::temp_dir().join(format!("ptt-reg-test-{}", std::process::id()));
        let path = pid_file_path(&dir);
        let old = PidRecord {
            pid: u32::MAX - 1,
            name: "ptt-app".into(),
            started_at_ms: 3,
        };
        write_pid_record(&path, &old).unwrap();
        let (prev, res) = register_pid_record(&path, 100);
        assert!(res.is_ok());
        assert_eq!(prev, Some(old), "旧记录必须交还调用方");
        let now = read_pid_record(&path).unwrap();
        assert_eq!((now.pid, now.started_at_ms), (std::process::id(), 100));
        // 再登记一次：交还的是上一次的（本进程）记录。
        let (prev2, _) = register_pid_record(&path, 200);
        assert_eq!(prev2.map(|r| r.pid), Some(std::process::id()));
        remove_pid_record_if_mine(&path, std::process::id());
        let (none, _) = register_pid_record(&path, 1);
        assert!(none.is_none(), "无记录时返回 None");
        remove_pid_record_if_mine(&path, std::process::id());
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn pid_record_roundtrip_and_rejects_garbage() {
        let rec = PidRecord {
            pid: 123,
            name: "ptt-app".into(),
            started_at_ms: 1_700_000_000_000,
        };
        assert_eq!(parse_pid_record(&render_pid_record(&rec)), Some(rec));
        assert_eq!(parse_pid_record(""), None);
        assert_eq!(parse_pid_record("pid=abc\nname=x\nstarted_at_ms=1\n"), None);
        assert_eq!(parse_pid_record("pid=1\nname=\nstarted_at_ms=1\n"), None);
        assert_eq!(parse_pid_record("pid=1\nname=x\n"), None);
        assert_eq!(parse_pid_record("not a record"), None);
    }

    #[test]
    fn pid_file_write_read_and_remove_only_if_mine() {
        let dir = std::env::temp_dir().join(format!("ptt-pid-test-{}", std::process::id()));
        let path = pid_file_path(&dir);
        let rec = PidRecord {
            pid: 5,
            name: "ptt-app".into(),
            started_at_ms: 9,
        };
        write_pid_record(&path, &rec).unwrap();
        assert_eq!(read_pid_record(&path), Some(rec));
        remove_pid_record_if_mine(&path, 6);
        assert!(path.exists());
        remove_pid_record_if_mine(&path, 5);
        assert!(!path.exists());
        assert_eq!(read_pid_record(&path), None);
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn current_record_uses_own_pid() {
        let r = current_pid_record(7);
        assert_eq!(r.pid, std::process::id());
        assert_eq!(r.started_at_ms, 7);
        assert!(!r.name.is_empty());
    }

    struct FakeProbe(Option<bool>);
    impl HostPermProbe for FakeProbe {
        fn is_granted(&self, _perm: HostPerm) -> Option<bool> {
            self.0
        }
        fn request(&self, _perm: HostPerm) -> Result<(), IntegrationError> {
            Ok(())
        }
    }

    #[test]
    fn system_audio_never_goes_through_host_probe() {
        assert_eq!(host_perm_for(PermKind::SystemAudio), None);
        assert_eq!(
            check_perm(&FakeProbe(Some(true)), PermKind::SystemAudio),
            None
        );
        for k in [
            PermKind::Microphone,
            PermKind::InputMonitoring,
            PermKind::Accessibility,
        ] {
            assert!(host_perm_for(k).is_some());
        }
    }

    #[test]
    fn host_perm_state_mapping() {
        let k = PermKind::Microphone;
        assert_eq!(
            check_perm(&FakeProbe(Some(true)), k),
            Some(PermState::Granted)
        );
        assert_eq!(
            check_perm(&FakeProbe(Some(false)), k),
            Some(PermState::NotDetermined)
        );
        assert_eq!(
            check_perm(&FakeProbe(None), k),
            Some(PermState::NotApplicable)
        );
    }
}
