//! 会前自检（U8 15b，契约见 spec/ipc/12-u8-ux-skeleton.md）：一屏红黄绿 + 回环自测。
//!
//! 纯判定 [`evaluate`] 只吃 [`Inputs`]（权限/虚拟麦/设备/网络/模型/回环结果）与配置；[`collect`] 从**真实平台服务**取输入。
//! “探测不到”永远是 `unknown`（计入黄），不冒充通过；回环自测只证明“应用→虚拟麦”一段（蓝牙等漏判见 N-105）。

use std::sync::Mutex;

use ptt_core::Config;
use ptt_platform::device_events::DeviceInventory;
use ptt_platform::{
    AudioDevice, NetworkPath, PermKind, PermState, PlatformServices, Transport, VirtualMicOpener,
    VmicState,
};
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PreflightFix {
    /// `request_perm` | `open_settings` | `open_route` | `open_wizard` | `run_loopback` | `copy` | `hint`
    pub kind: String,
    pub arg: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PreflightItem {
    pub id: String,
    /// `ok` | `warn` | `bad` | `unknown` | `info`
    pub level: String,
    /// 探测到的事实（设备名等），不含密钥与文本。
    pub detail: Option<String>,
    pub fix: Option<PreflightFix>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PreflightReport {
    /// `ok` | `warn` | `bad`
    pub overall: String,
    pub items: Vec<PreflightItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PreflightLoopback {
    /// `level` | `silent` | `no_device` | `busy`；被动模式（G23）恒为 `passive`。
    pub result: String,
    pub peak_dbfs: Option<f64>,
    /// 被动模式的写端健康：`ok` | `device_error` | `stalled` | `underrun` | `unavailable`（G23；主动模式为空）。
    pub health: Option<String>,
    /// 被动模式的写端指标（仅数值，不含音频）。
    pub stats: Option<crate::selftest::VmicDetail>,
}

/// 上次回环结果（本进程内）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Loop {
    Level(f32),
    Silent,
    NoDevice,
}

/// 低于该峰值（dBFS）算“信号很弱”：测试音 0.3 满幅≈-10.5，经虚拟麦应接近。
pub const WEAK_DBFS: f32 = -40.0;

#[derive(Debug, Clone)]
pub struct DeviceBrief {
    pub name: String,
    pub transport: Transport,
}

/// 判定输入；`None` = 探测不到。
#[derive(Debug, Clone)]
pub struct Inputs {
    pub mic: Option<PermState>,
    pub system_audio: Option<PermState>,
    pub vmic: Option<VmicState>,
    pub vmic_name: String,
    pub input: Option<DeviceBrief>,
    pub output: Option<DeviceBrief>,
    pub inventory_known: bool,
    pub network: Option<NetworkPath>,
    pub models_ok: Option<bool>,
    pub loopback: Option<Loop>,
}

fn item(
    id: &str,
    level: &str,
    detail: Option<String>,
    fix: Option<(&str, Option<&str>)>,
) -> PreflightItem {
    PreflightItem {
        id: id.into(),
        level: level.into(),
        detail,
        fix: fix.map(|(k, a)| PreflightFix {
            kind: k.into(),
            arg: a.map(str::to_string),
        }),
    }
}

fn perm_item(id: &str, kind: &str, s: Option<PermState>) -> PreflightItem {
    match s {
        Some(PermState::Granted | PermState::NotApplicable) => item(id, "ok", None, None),
        Some(PermState::NotDetermined) => {
            item(id, "warn", None, Some(("request_perm", Some(kind))))
        }
        Some(PermState::Denied | PermState::NeedsSystemSettings) => {
            item(id, "bad", None, Some(("open_settings", Some(kind))))
        }
        None => item(id, "unknown", None, None),
    }
}

fn device_item(id: &str, d: &Option<DeviceBrief>, known: bool, is_output: bool) -> PreflightItem {
    let Some(d) = d else {
        return if known {
            item(id, "bad", None, Some(("hint", None)))
        } else {
            item(id, "unknown", None, None)
        };
    };
    let name = Some(d.name.clone());
    match d.transport {
        // 默认输出是虚拟声卡：会议声音进了虚拟声卡，用户自己听不到。
        Transport::Virtual if is_output => item(id, "bad", name, Some(("hint", None))),
        Transport::Bluetooth => item(id, "warn", name, Some(("hint", None))),
        _ => item(id, "ok", name, None),
    }
}

/// 纯判定：固定顺序的 11 项 + 总评。
pub fn evaluate(i: &Inputs, cfg: &Config) -> PreflightReport {
    let vm_name = (!i.vmic_name.is_empty()).then(|| i.vmic_name.clone());
    let virtual_mic = match &i.vmic {
        Some(VmicState::Present { .. }) => item("virtual_mic", "ok", vm_name.clone(), None),
        Some(VmicState::Missing) => item(
            "virtual_mic",
            "bad",
            vm_name.clone(),
            Some(("open_wizard", None)),
        ),
        Some(VmicState::Installing) => item(
            "virtual_mic",
            "warn",
            vm_name.clone(),
            Some(("open_wizard", None)),
        ),
        None => item("virtual_mic", "unknown", None, None),
    };
    let ai = if crate::composition::privacy_svc::ai_check(cfg).ok {
        item("ai", "ok", None, None)
    } else {
        item("ai", "bad", None, Some(("open_route", Some("settings/ai"))))
    };
    let models = match i.models_ok {
        Some(true) => item("models", "ok", None, None),
        Some(false) => item(
            "models",
            "bad",
            None,
            Some(("open_route", Some("settings/models"))),
        ),
        None => item("models", "unknown", None, None),
    };
    let network = match i.network {
        Some(n) if n.online => item("network", "ok", None, None),
        // 离线只影响云端翻译（C2/C3：会议音频本来就不上云）
        Some(_) => item("network", "warn", None, None),
        None => item("network", "unknown", None, None),
    };
    let hotkeys = if crate::meeting_ux::check_hotkey_config(cfg).is_empty() {
        item("hotkeys", "ok", None, None)
    } else {
        item(
            "hotkeys",
            "bad",
            None,
            Some(("open_route", Some("settings/hotkeys"))),
        )
    };
    let loopback = match i.loopback {
        None => item("loopback", "warn", None, Some(("run_loopback", None))),
        Some(Loop::Level(p)) if p >= WEAK_DBFS => item("loopback", "ok", None, None),
        // 通了但很弱：给黄，建议重测/查音量
        Some(Loop::Level(_)) => item("loopback", "warn", None, Some(("run_loopback", None))),
        Some(Loop::Silent) => item("loopback", "bad", None, Some(("run_loopback", None))),
        Some(Loop::NoDevice) => item("loopback", "bad", None, Some(("open_wizard", None))),
    };
    let meeting = item(
        "meeting_app",
        "info",
        vm_name.clone(),
        vm_name
            .as_deref()
            .map(|n| ("copy", Some(n)))
            .or(Some(("hint", None))),
    );
    let items = vec![
        perm_item("mic_perm", "microphone", i.mic),
        perm_item("system_audio_perm", "system_audio", i.system_audio),
        virtual_mic,
        device_item("input_device", &i.input, i.inventory_known, false),
        device_item("output_device", &i.output, i.inventory_known, true),
        ai,
        models,
        network,
        hotkeys,
        loopback,
        meeting,
    ];
    let overall = if items.iter().any(|x| x.level == "bad") {
        "bad"
    } else if items
        .iter()
        .any(|x| x.level == "warn" || x.level == "unknown")
    {
        "warn"
    } else {
        "ok"
    };
    PreflightReport {
        overall: overall.into(),
        items,
    }
}

static LAST_LOOPBACK: Mutex<Option<Loop>> = Mutex::new(None);

pub fn last_loopback() -> Option<Loop> {
    *LAST_LOOPBACK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_last_loopback(l: Loop) {
    *LAST_LOOPBACK.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
}

fn brief(inv: &DeviceInventory, id: &Option<ptt_platform::DeviceId>) -> Option<DeviceBrief> {
    let id = id.as_ref()?;
    let d: &AudioDevice = inv.devices.iter().find(|d| d.id == *id)?;
    Some(DeviceBrief {
        name: d.name.clone(),
        transport: d.transport,
    })
}

/// 从真实平台服务取输入（阻塞：CoreAudio/权限查询，调用方放 `spawn_blocking`）。
pub fn collect(
    p: &PlatformServices,
    system_audio_precheck: bool,
    inventory: Option<DeviceInventory>,
    models_ok: Option<bool>,
    loopback: Option<Loop>,
) -> Inputs {
    let perm = |k: PermKind| Some(p.perms.state(k));
    // `system_audio_precheck` = `caps.system_audio_perm_precheck`；平台没有系统音频预检能力时，不能读出“已授权”：如实 unknown。
    let system_audio = if system_audio_precheck {
        perm(PermKind::SystemAudio)
    } else {
        None
    };
    Inputs {
        mic: perm(PermKind::Microphone),
        system_audio,
        // 唯一判断来自 `vmic_guide`；这里只把四态映到既有展示三态（读失败 → 未知）。
        vmic: match p.vmic.guide_state() {
            ptt_platform::vmic_guide::VirtualMicState::Ready { device_id, .. } => {
                Some(VmicState::Present { device_id })
            }
            ptt_platform::vmic_guide::VirtualMicState::NotInstalled => Some(VmicState::Missing),
            ptt_platform::vmic_guide::VirtualMicState::DriverOnDiskNotVisible => {
                Some(VmicState::Installing)
            }
            ptt_platform::vmic_guide::VirtualMicState::ReadFailed => None,
        },
        vmic_name: p.vmic.display_name(),
        input: inventory.as_ref().and_then(|i| brief(i, &i.default_input)),
        output: inventory.as_ref().and_then(|i| brief(i, &i.default_output)),
        inventory_known: inventory.is_some(),
        network: p.power.network_path().ok(),
        models_ok,
        loopback,
    }
}

/// 回环自测。`audible` 时同一段测试音同时放到默认输出（用户自己听得到）。阻塞约 1.4 秒。
pub fn run_loopback(
    p: &PlatformServices,
    vmic_opener: &dyn VirtualMicOpener,
    headphone_opener: Option<&dyn VirtualMicOpener>,
) -> Loop {
    use ptt_capability::wizard_steps::LoopbackResult as R;
    // 先放耳机（尽力而为：打不开不影响回环结论）
    if let Some(h) = headphone_opener {
        if let Ok(w) = h.open() {
            let _ = w.push_pcm24k(&crate::ipc_wizard::tone_24k(600));
            let _ = w.flush();
        }
    }
    let r = match crate::ipc_wizard::run_loopback(&*p.vmic, &*p.mic, vmic_opener) {
        R::Level(db) => Loop::Level(db),
        R::Silent => Loop::Silent,
        R::NoDevice => Loop::NoDevice,
    };
    set_last_loopback(r);
    r
}

#[cfg(test)]
mod tests;
