//! 虚拟麦界面接线的唯一后端入口（工单 #21）。
//!
//! 判断全部来自 [`ptt_platform::vmic_guide`]（#18）；本模块只负责三件事：
//! 1. 把配置里的目标、平台四态、设备清单拼成一个前端可渲染的只读快照；
//! 2. 把用户选择的目标写成 `devices.virtual_mic_uid` / `devices.virtual_mic`，并按 #18
//!    的规则复位 `devices.virtual_mic_ack`；
//! 3. 打开清单里的官方下载页（不再使用随包 pkg）。
//!
//! 不在这里写第二套“麦克风是否已装”的判断；物理输出拦截、缺失目标、确认卡待办
//! 都直接调用 #18 的函数。

use std::sync::Arc;

use ptt_core::{AppError, Config};
use ptt_platform::vmic_guide::{
    ack_after_target_change, confirmation_pending, known_virtual_mic, restart_actions,
    selected_target_missing, selection_verdict, suggest_known_virtual_mics, RestartKind,
    SelectionVerdict, VirtualMicState, VirtualMicTarget,
};
use ptt_platform::{AudioDevice, InstallGuide, Transport, VirtualMicProvider};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::State;

use crate::composition::Services;
use crate::ipc::{AppErrorDto, AppState, Res};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct VirtualMicDeviceDto {
    pub id: String,
    pub uid: String,
    pub name: String,
    /// `built_in|usb|bluetooth|virtual|aggregate|other`
    pub transport: String,
    /// 已知虚拟麦（界面标「虚拟」）；物理输出为 false。
    pub known_virtual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct VirtualMicRestartDto {
    /// `app|audio_service|computer`
    pub kind: String,
    /// 只给可复制命令；应用不代执行。
    pub command: Option<String>,
    pub app_can_execute: bool,
}

/// 前端唯一消费的虚拟麦快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct VirtualMicStatusDto {
    /// `ready|not_installed|driver_on_disk_not_visible|read_failed`
    pub state: String,
    /// 给用户看的设备名（就绪时是设备实名，否则是配置名/推荐名）。
    pub display_name: String,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub target_uid: String,
    pub target_name: String,
    pub acknowledged: bool,
    /// 设备可用且未确认 → 首次发言 / 进设置时给一次性卡。
    pub confirmation_pending: bool,
    /// 先前显式选过、现在不可用 → 「之前选的设备不在了」。
    pub selected_target_missing: bool,
    /// 配置只读：选择/确认会被拒绝，界面不得假装成功。
    pub read_only: bool,
    /// 输出设备清单（含物理输出；界面用 `known_virtual` 标「虚拟」）。
    pub devices: Vec<VirtualMicDeviceDto>,
    /// 已知虚拟麦建议（只读；不自动选中）。
    pub suggestions: Vec<VirtualMicDeviceDto>,
    /// 平台给的安装/恢复步骤；就绪时为空。
    pub steps: Vec<String>,
    pub needs_admin: bool,
    /// 清单 `driver.urls.official`；没有时为空。
    pub official_url: Option<String>,
    /// 三种重启，互不替代。
    pub restarts: Vec<VirtualMicRestartDto>,
}

/// 选择结果（纯函数，便于单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetChoice {
    Accepted(VirtualMicTarget),
    PhysicalOutput,
    UnknownDevice,
}

/// 配置里的虚拟麦目标：uid 优先，名称兜底。
pub fn target_from_config(cfg: &Config) -> VirtualMicTarget {
    VirtualMicTarget {
        uid: cfg
            .get_str("devices.virtual_mic_uid")
            .unwrap_or_default()
            .to_string(),
        name: cfg
            .get_str("devices.virtual_mic")
            .unwrap_or_default()
            .to_string(),
    }
}

/// 用户选择的目标：必须命中一个输出设备；命中的是物理输出则拦截。
///
/// - uid 非空：只按 uid 匹配输出设备；不存在即 `UnknownDevice`，绝不按名称冒充。
/// - uid 为空、名称非空：按名称（大小写不敏感）匹配输出设备。
/// - uid 与名称都空：回落到推荐目标。
pub fn choose_target(uid: &str, name: &str, devices: &[AudioDevice]) -> TargetChoice {
    let uid = uid.trim();
    let name = name.trim();
    if uid.is_empty() && name.is_empty() {
        return TargetChoice::Accepted(VirtualMicTarget::recommended());
    }
    let found = if !uid.is_empty() {
        devices.iter().find(|d| d.is_output && d.uid == uid)
    } else {
        devices
            .iter()
            .find(|d| d.is_output && d.name.trim().eq_ignore_ascii_case(name))
    };
    let Some(d) = found else {
        return TargetChoice::UnknownDevice;
    };
    if selection_verdict(d) == SelectionVerdict::PhysicalOutput {
        return TargetChoice::PhysicalOutput;
    }
    TargetChoice::Accepted(VirtualMicTarget {
        uid: d.uid.clone(),
        name: d.name.clone(),
    })
}

/// 平台四态 → 前端字符串。
pub fn state_str(state: &VirtualMicState) -> &'static str {
    match state {
        VirtualMicState::Ready { .. } => "ready",
        VirtualMicState::NotInstalled => "not_installed",
        VirtualMicState::DriverOnDiskNotVisible => "driver_on_disk_not_visible",
        VirtualMicState::ReadFailed => "read_failed",
    }
}

pub fn transport_str(t: Transport) -> &'static str {
    match t {
        Transport::BuiltIn => "built_in",
        Transport::Usb => "usb",
        Transport::Bluetooth => "bluetooth",
        Transport::Virtual => "virtual",
        Transport::Aggregate => "aggregate",
        Transport::Other => "other",
    }
}

/// 单个输出设备 → 前端 DTO。物理输出 `known_virtual = false`。
pub fn device_dto(d: &AudioDevice) -> VirtualMicDeviceDto {
    VirtualMicDeviceDto {
        id: d.id.0.clone(),
        uid: d.uid.clone(),
        name: d.name.clone(),
        transport: transport_str(d.transport).to_string(),
        known_virtual: known_virtual_mic(d).is_some(),
    }
}

/// 输出设备清单（按平台枚举顺序）。
pub fn output_devices(devices: &[AudioDevice]) -> Vec<VirtualMicDeviceDto> {
    devices
        .iter()
        .filter(|d| d.is_output)
        .map(device_dto)
        .collect()
}

/// 已知虚拟麦建议（只读，不自动选中）。
pub fn suggestions_of(devices: &[AudioDevice]) -> Vec<VirtualMicDeviceDto> {
    suggest_known_virtual_mics(devices)
        .into_iter()
        .map(|s| device_dto(s.device))
        .collect()
}

fn restart_dtos() -> Vec<VirtualMicRestartDto> {
    restart_actions()
        .into_iter()
        .map(|a| VirtualMicRestartDto {
            kind: match a.kind {
                RestartKind::App => "app",
                RestartKind::AudioService => "audio_service",
                RestartKind::Computer => "computer",
            }
            .to_string(),
            command: a.command.map(str::to_string),
            app_can_execute: a.app_can_execute,
        })
        .collect()
}

/// 组装前端快照（纯函数）。
#[allow(clippy::too_many_arguments)]
pub fn build_status(
    target: VirtualMicTarget,
    state: VirtualMicState,
    devices: Vec<AudioDevice>,
    acknowledged: bool,
    read_only: bool,
    steps: Vec<String>,
    needs_admin: bool,
    official_url: Option<String>,
) -> VirtualMicStatusDto {
    let device_id = state.device_id().map(|d| d.0.clone());
    let device_name = state.display_name().map(str::to_string);
    let display_name = device_name
        .clone()
        .unwrap_or_else(|| target.display_label().to_string());
    VirtualMicStatusDto {
        state: state_str(&state).to_string(),
        display_name,
        device_id,
        device_name,
        target_uid: target.uid.clone(),
        target_name: target.name.clone(),
        acknowledged,
        confirmation_pending: confirmation_pending(&state, acknowledged),
        selected_target_missing: selected_target_missing(&target, &state),
        read_only,
        devices: output_devices(&devices),
        suggestions: suggestions_of(&devices),
        steps,
        needs_admin,
        official_url,
        restarts: restart_dtos(),
    }
}

/// 清单里的官方下载页（`driver.urls.official`）。解析失败/缺失返回 None。
pub fn official_url_from_json(json: &str) -> Option<String> {
    let manifest = ptt_models::manifest::Manifest::parse(json).ok()?;
    let entry = manifest.get("driver").ok()?;
    entry.urls.get("official").cloned().flatten()
}

/// 设备枚举失败 → `ReadFailed`，不把“读不到”伪装成“没装”。
#[allow(clippy::too_many_arguments)]
fn assemble(
    target: VirtualMicTarget,
    state: VirtualMicState,
    devices: Result<Vec<AudioDevice>, ptt_platform::PlatformError>,
    acknowledged: bool,
    read_only: bool,
    guide: InstallGuide,
    official_url: Option<String>,
) -> VirtualMicStatusDto {
    let (state, devices) = match devices {
        Ok(list) => (state, list),
        Err(_) => (VirtualMicState::ReadFailed, Vec::new()),
    };
    let steps = if state.is_ready() {
        Vec::new()
    } else {
        guide.steps
    };
    build_status(
        target,
        state,
        devices,
        acknowledged,
        read_only,
        steps,
        guide.needs_admin,
        official_url,
    )
}

fn provider(svc: &Services) -> &Arc<dyn VirtualMicProvider> {
    svc.vmic
        .get()
        .unwrap_or_else(|| &crate::platform::services().vmic)
}

fn read_status(svc: &Services) -> VirtualMicStatusDto {
    let cfg = svc.config.get();
    let target = target_from_config(&cfg);
    let state = provider(svc).guide_state();
    let devices = crate::platform::services().output.list_devices();
    assemble(
        target,
        state,
        devices,
        cfg.get_bool("devices.virtual_mic_ack").unwrap_or(false),
        svc.config.notes().read_only.is_some(),
        provider(svc).install_guide(),
        official_url_from_json(crate::ipc_models::MANIFEST_JSON),
    )
}

/// 设置页/向导共用：当前状态、设备清单、建议与动作。
#[tauri::command]
#[specta::specta]
pub fn virtual_mic_status(state: State<'_, AppState>) -> Res<VirtualMicStatusDto> {
    Ok(read_status(state.services()))
}

/// 选择并写入目标（命令的副作用核心，可单测）：物理输出/未知设备拒绝，且拒绝时不写任何键。
pub(crate) fn write_target(
    config: &crate::composition::config_svc::ConfigService,
    uid: &str,
    name: &str,
    devices: &[AudioDevice],
) -> Result<VirtualMicTarget, AppErrorDto> {
    let cfg = config.get();
    let previous = target_from_config(&cfg);
    let previous_ack = cfg.get_bool("devices.virtual_mic_ack").unwrap_or(false);
    let target = match choose_target(uid, name, devices) {
        TargetChoice::Accepted(t) => t,
        TargetChoice::PhysicalOutput => {
            return Err(AppErrorDto::rejected(
                "vmic_physical_output",
                "选的是普通扬声器，译文会外放。请选一个虚拟麦克风。",
            ))
        }
        TargetChoice::UnknownDevice => {
            return Err(AppErrorDto::rejected(
                "vmic_unknown_device",
                "这台设备现在不在系统里，请重新选择。",
            ))
        }
    };
    let ack = ack_after_target_change(&previous, &target, previous_ack);
    config
        .set_patch(&serde_json::json!({
            "devices": {
                "virtual_mic_uid": target.uid,
                "virtual_mic": target.name,
                "virtual_mic_ack": ack,
            }
        }))
        .map_err(AppErrorDto::from)?;
    Ok(target)
}

/// 一次性确认写入（命令的副作用核心，可单测）：仅在待确认时写 `devices.virtual_mic_ack`。
/// 不待确认 = 空操作，绝不把确认位从 false 翻成 true。
pub(crate) fn write_ack(
    config: &crate::composition::config_svc::ConfigService,
    confirmation_pending: bool,
) -> Result<(), AppErrorDto> {
    if !confirmation_pending {
        return Ok(());
    }
    config
        .set_patch(&serde_json::json!({
            "devices": { "virtual_mic_ack": true }
        }))
        .map_err(AppErrorDto::from)?;
    Ok(())
}

/// 导入/恢复配置后校正一次性确认：设备身份变了就按 #18 规则复位（同 uid 保留导入值）。
pub(crate) fn reconcile_ack_after_import(
    config: &crate::composition::config_svc::ConfigService,
    old: &Config,
    new: &Config,
) -> Result<(), AppErrorDto> {
    let previous = target_from_config(old);
    let current = target_from_config(new);
    let acknowledged = new.get_bool("devices.virtual_mic_ack").unwrap_or(false);
    let ack = ack_after_target_change(&previous, &current, acknowledged);
    if ack != acknowledged {
        config
            .set_patch(&serde_json::json!({
                "devices": { "virtual_mic_ack": ack }
            }))
            .map_err(AppErrorDto::from)?;
    }
    Ok(())
}

/// 选择目标：物理输出拦截；未知设备拒绝；已知虚拟麦立即生效。
#[tauri::command]
#[specta::specta]
pub fn virtual_mic_set_target(
    state: State<'_, AppState>,
    uid: String,
    name: String,
) -> Res<VirtualMicStatusDto> {
    let svc = state.services();
    let devices = crate::platform::services()
        .output
        .list_devices()
        .map_err(|_| {
            AppErrorDto::rejected(
                "virtual_mic_probe_failed",
                "读不到系统的声音设备，请稍后再试。",
            )
        })?;
    let target = write_target(&svc.config, &uid, &name, &devices)?;
    crate::platform::set_virtual_mic_target(target);
    Ok(read_status(svc))
}

/// 一次性确认：设备可用且未确认时，用户点「知道了」后不再出现。
#[tauri::command]
#[specta::specta]
pub fn virtual_mic_acknowledge(state: State<'_, AppState>) -> Res<VirtualMicStatusDto> {
    let svc = state.services();
    let pending = read_status(svc).confirmation_pending;
    write_ack(&svc.config, pending)?;
    Ok(read_status(svc))
}

/// 「下载并安装」：打开清单里的官方下载页；不再找随包 pkg（验收 15）。
#[tauri::command]
#[specta::specta]
pub fn virtual_mic_open_installer() -> Res<()> {
    let url = official_url_from_json(crate::ipc_models::MANIFEST_JSON).ok_or_else(|| {
        AppErrorDto::rejected(
            "vmic_installer_missing",
            "没找到下载地址，请重新下载完整安装版。",
        )
    })?;
    crate::platform::open_url(&url)
        .map_err(|e| AppError::internal(format!("vmic_open_official:{e}")).into())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::composition::config_svc::ConfigService;
    use ptt_platform::vmic_guide::AUDIO_SERVICE_RESTART_COMMAND;
    use ptt_platform::DeviceId;
    use serde_json::json;

    fn dev(id: &str, uid: &str, name: &str, transport: Transport) -> AudioDevice {
        AudioDevice {
            id: DeviceId(id.into()),
            uid: uid.into(),
            name: name.into(),
            is_input: true,
            is_output: true,
            transport,
        }
    }

    fn bh() -> AudioDevice {
        dev(
            "bh",
            "BlackHole2ch_UID",
            "BlackHole 2ch",
            Transport::Virtual,
        )
    }
    fn loopback() -> AudioDevice {
        dev("lb", "lb-uid", "Loopback Audio", Transport::Virtual)
    }
    fn speakers() -> AudioDevice {
        dev("spk", "spk-uid", "MacBook Pro Speakers", Transport::BuiltIn)
    }
    fn ready(id: &str, name: &str) -> VirtualMicState {
        VirtualMicState::Ready {
            device_id: DeviceId(id.into()),
            display_name: name.into(),
        }
    }

    #[test]
    fn state_names_match_the_four_way_contract() {
        assert_eq!(state_str(&ready("bh", "BlackHole 2ch")), "ready");
        assert_eq!(state_str(&VirtualMicState::NotInstalled), "not_installed");
        assert_eq!(
            state_str(&VirtualMicState::DriverOnDiskNotVisible),
            "driver_on_disk_not_visible"
        );
        assert_eq!(state_str(&VirtualMicState::ReadFailed), "read_failed");
    }

    #[test]
    fn choose_target_uid_priority_and_no_name_impersonation() {
        let devices = [bh(), loopback(), speakers()];
        assert_eq!(
            choose_target("lb-uid", "", &devices),
            TargetChoice::Accepted(VirtualMicTarget {
                uid: "lb-uid".into(),
                name: "Loopback Audio".into()
            })
        );
        // uid 不存在：不得按同名设备冒充。
        assert_eq!(
            choose_target("missing-uid", "BlackHole 2ch", &devices),
            TargetChoice::UnknownDevice
        );
        // uid 为空才按名称兜底。
        assert_eq!(
            choose_target("", "blackhole 2CH", &devices),
            TargetChoice::Accepted(VirtualMicTarget {
                uid: "BlackHole2ch_UID".into(),
                name: "BlackHole 2ch".into()
            })
        );
    }

    #[test]
    fn choose_target_rejects_physical_outputs_and_accepts_other_virtual_mics() {
        let devices = [bh(), loopback(), speakers()];
        assert_eq!(
            choose_target("spk-uid", "", &devices),
            TargetChoice::PhysicalOutput
        );
        assert_eq!(
            choose_target("", "MacBook Pro Speakers", &devices),
            TargetChoice::PhysicalOutput
        );
        assert_eq!(
            choose_target("", "Loopback Audio", &devices),
            TargetChoice::Accepted(VirtualMicTarget {
                uid: "lb-uid".into(),
                name: "Loopback Audio".into()
            })
        );
        // 空选择回落到推荐目标。
        assert_eq!(
            choose_target("", "", &devices),
            TargetChoice::Accepted(VirtualMicTarget::recommended())
        );
    }

    #[test]
    fn status_marks_ready_device_ack_and_missing_selection() {
        let target = VirtualMicTarget {
            uid: "lb-uid".into(),
            name: "Loopback Audio".into(),
        };
        let status = build_status(
            target.clone(),
            ready("lb", "Loopback Audio"),
            vec![bh(), loopback(), speakers()],
            false,
            false,
            vec![],
            false,
            Some("https://example.test/driver.pkg".into()),
        );
        assert_eq!(status.state, "ready");
        assert_eq!(status.display_name, "Loopback Audio");
        assert_eq!(status.device_id.as_deref(), Some("lb"));
        assert!(status.confirmation_pending, "可用且未确认 → 待确认");
        assert!(!status.selected_target_missing);
        assert_eq!(
            status
                .devices
                .iter()
                .find(|d| d.uid == "lb-uid")
                .map(|d| d.known_virtual),
            Some(true)
        );
        assert_eq!(
            status
                .devices
                .iter()
                .find(|d| d.uid == "spk-uid")
                .map(|d| d.known_virtual),
            Some(false)
        );
        assert!(status
            .suggestions
            .iter()
            .any(|d| d.name == "Loopback Audio"));
        assert_eq!(status.restarts.len(), 3);
        assert!(status
            .restarts
            .iter()
            .any(|r| r.kind == "app" && r.app_can_execute));
        assert!(status.restarts.iter().any(|r| r.kind == "audio_service"
            && r.command.as_deref() == Some(AUDIO_SERVICE_RESTART_COMMAND)));
        // 确认后不再待确认。
        let acked = build_status(
            target,
            ready("lb", "Loopback Audio"),
            vec![],
            true,
            false,
            vec![],
            false,
            None,
        );
        assert!(!acked.confirmation_pending);
    }

    #[test]
    fn status_distinguishes_missing_selected_device_from_never_installed() {
        let selected = VirtualMicTarget {
            uid: "lb-uid".into(),
            name: "Loopback Audio".into(),
        };
        let missing = build_status(
            selected,
            VirtualMicState::NotInstalled,
            vec![bh()],
            false,
            false,
            vec!["先装驱动".into()],
            true,
            None,
        );
        assert!(missing.selected_target_missing);
        assert_eq!(missing.display_name, "Loopback Audio");
        let never = build_status(
            VirtualMicTarget::recommended(),
            VirtualMicState::NotInstalled,
            vec![bh()],
            false,
            false,
            vec!["先装驱动".into()],
            true,
            None,
        );
        assert!(!never.selected_target_missing, "推荐默认缺失走安装引导");
    }

    #[test]
    fn official_url_comes_from_the_manifest_driver_entry() {
        assert_eq!(official_url_from_json("{not json"), None);
        // 仓库真实清单必须能读到官方下载页（不是随包 pkg）。
        let url = official_url_from_json(crate::ipc_models::MANIFEST_JSON)
            .expect("driver.urls.official 必须存在");
        assert!(url.starts_with("https://"), "{url}");
        assert!(url.ends_with(".pkg"), "{url}");
    }

    #[test]
    fn target_comes_from_uid_then_name() {
        let cfg = Config::default();
        let t = target_from_config(&cfg);
        assert_eq!(t.uid, "");
        assert_eq!(t.name, "BlackHole 2ch");
        let cfg = Config::from_value(json!({
            "devices": {
                "virtual_mic_uid": "lb-uid",
                "virtual_mic": "Loopback Audio"
            }
        }))
        .unwrap();
        let t = target_from_config(&cfg);
        assert_eq!(t.uid, "lb-uid");
        assert_eq!(t.name, "Loopback Audio");
    }

    #[test]
    fn ack_resets_only_when_target_actually_changes() {
        let bh_target = VirtualMicTarget {
            uid: "BlackHole2ch_UID".into(),
            name: "BlackHole 2ch".into(),
        };
        let lb_target = VirtualMicTarget {
            uid: "lb-uid".into(),
            name: "Loopback Audio".into(),
        };
        assert!(ack_after_target_change(&bh_target, &bh_target, true));
        assert!(!ack_after_target_change(&bh_target, &lb_target, true));
        // 推荐默认（uid 空）→ 同一台 BlackHole（uid 有值）按名称视为同一台。
        assert!(ack_after_target_change(
            &VirtualMicTarget::recommended(),
            &bh_target,
            true
        ));
    }

    /// 导入配置换了虚拟麦目标：一次性确认必须复位。
    #[test]
    fn import_with_a_new_target_resets_ack() {
        let (_d, cfg) = open_config(br#"{"schema_version": 6}"#);
        cfg.set_patch(&serde_json::json!({
            "devices": {
                "virtual_mic_uid": "old-uid",
                "virtual_mic": "Old Virtual Mic",
                "virtual_mic_ack": true
            }
        }))
        .unwrap();
        let old = cfg.get();
        cfg.set_patch(&serde_json::json!({
            "devices": {
                "virtual_mic_uid": "lb-uid",
                "virtual_mic": "Loopback Audio",
                "virtual_mic_ack": true
            }
        }))
        .unwrap();
        let new = cfg.get();
        reconcile_ack_after_import(&cfg, &old, &new).unwrap();
        assert!(
            !cfg.get()
                .get_bool("devices.virtual_mic_ack")
                .unwrap_or(true),
            "导入换了目标后必须重新确认"
        );
    }

    /// 导入同一目标：保留导入里的确认位，不无故复位。
    #[test]
    fn import_with_the_same_target_keeps_ack() {
        let (_d, cfg) = open_config(br#"{"schema_version": 6}"#);
        cfg.set_patch(&serde_json::json!({
            "devices": {
                "virtual_mic_uid": "lb-uid",
                "virtual_mic": "Loopback Audio"
            }
        }))
        .unwrap();
        let old = cfg.get();
        cfg.set_patch(&serde_json::json!({
            "devices": {
                "virtual_mic_uid": "lb-uid",
                "virtual_mic": "Loopback Audio",
                "virtual_mic_ack": true
            }
        }))
        .unwrap();
        let new = cfg.get();
        reconcile_ack_after_import(&cfg, &old, &new).unwrap();
        assert!(
            cfg.get()
                .get_bool("devices.virtual_mic_ack")
                .unwrap_or(false),
            "同一设备目标的导入确认位应保留"
        );
    }

    fn open_config(contents: &[u8]) -> (tempfile::TempDir, ConfigService) {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("config.json"), contents).unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        (d, s)
    }

    /// 命令核心：`virtual_mic_acknowledge` 真的写 `devices.virtual_mic_ack=true`。
    #[test]
    fn acknowledge_core_writes_virtual_mic_ack() {
        let (_d, cfg) = open_config(br#"{"schema_version": 6}"#);
        assert!(!cfg
            .get()
            .get_bool("devices.virtual_mic_ack")
            .unwrap_or(false));
        write_ack(&cfg, true).unwrap();
        assert!(
            cfg.get()
                .get_bool("devices.virtual_mic_ack")
                .unwrap_or(false),
            "点「知道了」后必须落 `devices.virtual_mic_ack=true`"
        );
    }

    /// 不待确认时 `virtual_mic_acknowledge` 必须是空操作，不能凭空把确认位写 true。
    #[test]
    fn acknowledge_core_is_noop_when_not_pending() {
        let (d, cfg) = open_config(br#"{"schema_version": 6}"#);
        let before = std::fs::read(d.path().join("config.json")).unwrap();
        write_ack(&cfg, false).unwrap();
        assert!(
            !cfg.get()
                .get_bool("devices.virtual_mic_ack")
                .unwrap_or(false),
            "不待确认不得写确认位"
        );
        assert_eq!(
            std::fs::read(d.path().join("config.json")).unwrap(),
            before,
            "不待确认不得写配置"
        );
    }

    /// 命令核心：物理输出被拒，且拒绝时一个键都不写。
    #[test]
    fn set_target_core_rejects_physical_output_without_writing() {
        let (d, cfg) = open_config(br#"{"schema_version": 6}"#);
        let before = std::fs::read(d.path().join("config.json")).unwrap();
        let err =
            write_target(&cfg, "spk-uid", "MacBook Pro Speakers", &[bh(), speakers()]).unwrap_err();
        assert_eq!(err.detail.as_deref(), Some("rejected:vmic_physical_output"));
        assert_eq!(
            std::fs::read(d.path().join("config.json")).unwrap(),
            before,
            "物理输出拒绝不得写配置"
        );
    }

    /// 命令核心：只读配置写入被拒，原文件保持逐字节不变。
    #[test]
    fn acknowledge_core_writes_nothing_on_read_only_config() {
        let (d, cfg) = open_config(br#"{"schema_version": 99}"#);
        assert!(cfg.notes().read_only.is_some());
        let before = std::fs::read(d.path().join("config.json")).unwrap();
        let err = write_ack(&cfg, true).unwrap_err();
        assert_eq!(err.detail.as_deref(), Some("config_read_only"));
        assert_eq!(
            std::fs::read(d.path().join("config.json")).unwrap(),
            before,
            "只读配置不得被改写"
        );
    }

    /// 命令核心：选中的已知虚拟麦写 uid/name，并把一次性确认复位为 false。
    #[test]
    fn set_target_core_writes_uid_name_and_resets_ack() {
        let (_d, cfg) = open_config(br#"{"schema_version": 6}"#);
        write_ack(&cfg, true).unwrap();
        let t = write_target(&cfg, "lb-uid", "Loopback Audio", &[bh(), loopback()]).unwrap();
        assert_eq!(t.uid, "lb-uid");
        let got = cfg.get();
        assert_eq!(got.get_str("devices.virtual_mic_uid"), Some("lb-uid"));
        assert_eq!(got.get_str("devices.virtual_mic"), Some("Loopback Audio"));
        assert!(
            !got.get_bool("devices.virtual_mic_ack").unwrap_or(true),
            "换目标后必须重新确认"
        );
    }
}
