//! 麦克风路由事实（v1 卡 05，A5）：只读列出「应用 → 此刻打开的输入设备」。
//!
//! 纯逻辑（`merge`）与平台无关，macOS 的 CoreAudio 进程对象探针只负责收集 `ProcessReader` /
//! `RunningApp` 并调用这里。规则（参考 Cicada 的行为，跨语言重实现，不抄代码）：
//! - helper 进程按 bundle id 前缀归并到正在运行的宿主应用（WebKit 归 Safari）；
//! - 本应用自身与 Apple 自带 UI 进程（Safari / FaceTime 除外）不列出；
//! - 已知会议软件在运行但没开输入时列 `Idle`，其它应用只在读输入时列出；
//! - 同一应用开了多支麦只给一行：同传箱麦克风优先，否则给一支可命名的设备；设备名读不到 → `Unknown`；
//! - 排序：其它麦 → 同传箱麦克风 → 读不到 → 空闲，组内按名称。
//!
//! 这不是读会议软件的设置，也不代表对方听得见；调用方不得据此显示「已接通」。

use std::collections::{HashMap, HashSet};

use crate::meeting::classify_bundle;
use crate::types::PResult;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppMicState {
    /// 该应用打开了同传箱麦克风输入端。
    Virtual,
    /// 打开了其它输入设备（可显示名）。
    Other { device: String },
    /// 已知会议软件在运行，但当前没打开输入。
    Idle,
    /// 读到该应用在用输入，但设备名读不到。
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMicRoute {
    pub bundle_id: String,
    pub app_name: String,
    pub state: AppMicState,
}

/// 一条 CoreAudio 进程对象读数。`inputs=None` = 正在读输入，但设备列表读不到。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessReader {
    pub bundle_id: String,
    pub inputs: Option<Vec<u32>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningApp {
    pub bundle_id: String,
    pub name: String,
}

/// 平台能力：只读路由事实。系统级读不到返回 `Err`；`Ok(vec![])` = 读到了且没有应用在用。
/// blocking（CoreAudio / NSWorkspace 查询）；调用方经 `spawn_blocking` 使用，平台层不轮询。
pub trait MicRoutingFacts: Send + Sync {
    fn app_mic_routes(&self) -> PResult<Vec<AppMicRoute>>;
}

fn is_system_ui(app: &str) -> bool {
    app.starts_with("com.apple.") && app != "com.apple.Safari" && app != "com.apple.FaceTime"
}

/// helper / 子进程 → 正在运行的宿主应用。WebKit 的采集在共享 GPU 进程里，实际归 Safari。
pub(crate) fn owner_of<'a>(bundle_id: &str, running: &'a HashMap<&str, &str>) -> Option<&'a str> {
    if bundle_id.starts_with("com.apple.WebKit") {
        return running.get_key_value("com.apple.Safari").map(|(k, _)| *k);
    }
    let mut parts: Vec<&str> = bundle_id.split('.').collect();
    while !parts.is_empty() {
        let id = parts.join(".");
        if let Some((k, _)) = running.get_key_value(id.as_str()) {
            return Some(*k);
        }
        parts.pop();
    }
    None
}

fn rank(state: &AppMicState) -> u8 {
    match state {
        AppMicState::Other { .. } => 0,
        AppMicState::Virtual => 1,
        AppMicState::Unknown => 2,
        AppMicState::Idle => 3,
    }
}

/// 纯归并：进程读数 + 运行应用 + 同传箱设备 id + 设备名读取器 → 页面事实行。
pub fn merge(
    readers: &[ProcessReader],
    running: &[RunningApp],
    virtual_device_ids: &[u32],
    device_name: &dyn Fn(u32) -> Option<String>,
    own_bundle_id: &str,
) -> Vec<AppMicRoute> {
    let names: HashMap<&str, &str> = running
        .iter()
        .map(|a| (a.bundle_id.as_str(), a.name.as_str()))
        .collect();
    let virtuals: HashSet<u32> = virtual_device_ids.iter().copied().collect();
    // bundle id → (显示名, 已知设备 id)
    let mut by_app: HashMap<String, (String, Vec<u32>)> = HashMap::new();
    for r in readers {
        if r.bundle_id.is_empty() {
            continue;
        }
        if matches!(&r.inputs, Some(v) if v.is_empty()) {
            continue;
        }
        let Some(owner) = owner_of(&r.bundle_id, &names) else {
            continue;
        };
        if owner == own_bundle_id || is_system_ui(owner) {
            continue;
        }
        let name = names.get(owner).copied().unwrap_or(owner).to_string();
        let entry = by_app
            .entry(owner.to_string())
            .or_insert_with(|| (name, Vec::new()));
        if let Some(ids) = &r.inputs {
            entry.1.extend(ids.iter().copied());
        }
    }

    let mut out: Vec<AppMicRoute> = Vec::new();
    for (bundle_id, (app_name, ids)) in &by_app {
        let mut ids = ids.clone();
        ids.sort_unstable();
        ids.dedup();
        let state = if ids.iter().any(|id| virtuals.contains(id)) {
            AppMicState::Virtual
        } else {
            let mut device_names: Vec<String> =
                ids.iter().filter_map(|id| device_name(*id)).collect();
            device_names.sort();
            device_names.dedup();
            match device_names.first() {
                Some(device) => AppMicState::Other {
                    device: device.clone(),
                },
                // 有 id 但一个名字都读不到，或设备列表本身读不到：如实报「读不到」。
                None => AppMicState::Unknown,
            }
        };
        out.push(AppMicRoute {
            bundle_id: bundle_id.clone(),
            app_name: app_name.clone(),
            state,
        });
    }

    // 已知会议软件：在运行、但没在读输入 → 空闲行。
    for app in running {
        if classify_bundle(&app.bundle_id).is_none() || by_app.contains_key(&app.bundle_id) {
            continue;
        }
        out.push(AppMicRoute {
            bundle_id: app.bundle_id.clone(),
            app_name: app.name.clone(),
            state: AppMicState::Idle,
        });
    }

    out.sort_by(|a, b| {
        (rank(&a.state), a.app_name.to_lowercase(), &a.bundle_id).cmp(&(
            rank(&b.state),
            b.app_name.to_lowercase(),
            &b.bundle_id,
        ))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(bundle: &str, inputs: Option<&[u32]>) -> ProcessReader {
        ProcessReader {
            bundle_id: bundle.to_string(),
            inputs: inputs.map(|v| v.to_vec()),
        }
    }
    fn app(bundle: &str, name: &str) -> RunningApp {
        RunningApp {
            bundle_id: bundle.to_string(),
            name: name.to_string(),
        }
    }
    fn name_of(id: u32) -> Option<String> {
        match id {
            1 => Some("内置麦克风".into()),
            2 => Some("USB 麦克风".into()),
            9 => Some("BlackHole 2ch".into()),
            _ => None,
        }
    }
    fn merge_simple(
        readers: &[ProcessReader],
        running: &[RunningApp],
        virtuals: &[u32],
    ) -> Vec<AppMicRoute> {
        merge(
            readers,
            running,
            virtuals,
            &name_of,
            "com.local.tongchuanxiang",
        )
    }

    #[test]
    fn helper_process_merges_into_host_app() {
        let out = merge_simple(
            &[r("com.google.Chrome.helper", Some(&[1]))],
            &[app("com.google.Chrome", "Google Chrome")],
            &[9],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].app_name, "Google Chrome");
        assert_eq!(
            out[0].state,
            AppMicState::Other {
                device: "内置麦克风".into()
            }
        );
    }

    #[test]
    fn webkit_merges_into_safari_only_when_running() {
        let running = [app("com.apple.Safari", "Safari")];
        let out = merge_simple(&[r("com.apple.WebKit.GPU", Some(&[1]))], &running, &[9]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].app_name, "Safari");
        let out = merge_simple(&[r("com.apple.WebKit.GPU", Some(&[1]))], &[], &[9]);
        assert!(out.is_empty());
    }

    #[test]
    fn own_app_and_apple_system_ui_are_hidden() {
        let running = [
            app("com.local.tongchuanxiang", "同传箱"),
            app("com.apple.VoiceMemos", "语音备忘录"),
            app("com.apple.FaceTime", "FaceTime"),
        ];
        let out = merge_simple(
            &[
                r("com.local.tongchuanxiang", Some(&[1])),
                r("com.apple.VoiceMemos", Some(&[1])),
                r("com.apple.FaceTime", Some(&[1])),
            ],
            &running,
            &[9],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].app_name, "FaceTime");
    }

    #[test]
    fn virtual_device_wins_over_other_inputs() {
        let out = merge_simple(
            &[r("us.zoom.xos", Some(&[1, 9]))],
            &[app("us.zoom.xos", "Zoom")],
            &[9],
        );
        assert_eq!(out[0].state, AppMicState::Virtual);
    }

    #[test]
    fn multiple_readers_merge_and_pick_one_nameable_device() {
        let out = merge_simple(
            &[
                r("com.microsoft.teams2", Some(&[2])),
                r("com.microsoft.teams2.helper", Some(&[1])),
            ],
            &[app("com.microsoft.teams2", "Microsoft Teams")],
            &[9],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].state,
            AppMicState::Other {
                device: "USB 麦克风".into()
            },
            "多个可命名设备按名称取第一个"
        );
    }

    #[test]
    fn unreadable_devices_are_unknown_not_idle() {
        let out = merge_simple(
            &[r("us.zoom.xos", None)],
            &[app("us.zoom.xos", "Zoom")],
            &[9],
        );
        assert_eq!(out[0].state, AppMicState::Unknown);
        let out = merge_simple(
            &[r("us.zoom.xos", Some(&[7]))],
            &[app("us.zoom.xos", "Zoom")],
            &[9],
        );
        assert_eq!(out[0].state, AppMicState::Unknown);
    }

    #[test]
    fn idle_only_for_known_meeting_apps() {
        let running = [
            app("us.zoom.xos", "Zoom"),
            app("com.apple.Safari", "Safari"),
            app("com.example.notes", "Notes"),
        ];
        let out = merge_simple(&[], &running, &[9]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].app_name, "Zoom");
        assert_eq!(out[0].state, AppMicState::Idle);
    }

    #[test]
    fn sorted_other_virtual_unknown_idle() {
        let running = [
            app("us.zoom.xos", "Zoom"),
            app("com.microsoft.teams2", "Microsoft Teams"),
            app("com.google.Chrome", "Google Chrome"),
            app("com.electron.lark", "飞书"),
        ];
        let out = merge_simple(
            &[
                r("us.zoom.xos", Some(&[9])),
                r("com.microsoft.teams2", None),
                r("com.google.Chrome", Some(&[1])),
            ],
            &running,
            &[9],
        );
        let kinds: Vec<&AppMicState> = out.iter().map(|r| &r.state).collect();
        assert!(matches!(kinds[0], AppMicState::Other { .. }));
        assert!(matches!(kinds[1], AppMicState::Virtual));
        assert!(matches!(kinds[2], AppMicState::Unknown));
        assert!(matches!(kinds[3], AppMicState::Idle));
        assert_eq!(out[3].app_name, "飞书");
    }

    #[test]
    fn empty_means_no_apps_reading() {
        assert!(merge_simple(&[], &[], &[9]).is_empty());
        assert!(merge_simple(&[r("com.example.notes", Some(&[1]))], &[], &[9]).is_empty());
    }
}
