//! 应用麦克风路由事实的 macOS 实现（v1 卡 05）：CoreAudio 进程对象 + NSWorkspace。
//!
//! 读取进程对象**不需要任何系统权限、不弹提示**（research note 2026-11-03 实测）。归并逻辑在
//! `ptt_platform::mic_routes::merge`（纯函数、跨平台单测）；本文件只收集事实，不判断业务。
//! 真机项见 README.md「已知限制」。
#![allow(unsafe_code)]

use crate::coreaudio::{addr, get_prop, system_object};
use objc2_app_kit::NSWorkspace;
use objc2_core_audio::*;
use objc2_core_foundation::{CFRetained, CFString};
use objc2_foundation::NSBundle;
use ptt_platform::mic_routes::{merge, AppMicRoute, MicRoutingFacts, ProcessReader, RunningApp};
use ptt_platform::{PResult, PlatformError, VirtualMicProvider};
use std::ffi::c_void;
use std::ptr::{null, null_mut, NonNull};
use std::sync::Arc;

pub struct MacMicRouting {
    vmic: Arc<dyn VirtualMicProvider>,
}

impl MacMicRouting {
    pub fn new(vmic: Arc<dyn VirtualMicProvider>) -> Self {
        Self { vmic }
    }

    /// 同传箱麦克风的设备 id：优先用 VirtualMicProvider 的答案，再按对外名兜底（用户改过名时 id 仍有效）。
    fn virtual_device_ids(&self) -> Vec<u32> {
        let mut ids = Vec::new();
        if let Some(id) = self.vmic.device().and_then(|d| d.0.parse::<u32>().ok()) {
            ids.push(id);
        }
        let display = self.vmic.display_name();
        if !display.is_empty() {
            if let Some(devs) = device_array(system_object(), kAudioHardwarePropertyDevices) {
                for dev in devs {
                    if device_name(dev).as_deref() == Some(display.as_str()) && !ids.contains(&dev)
                    {
                        ids.push(dev);
                    }
                }
            }
        }
        ids
    }

    fn readers(&self) -> PResult<Vec<ProcessReader>> {
        let objects = device_array(system_object(), kAudioHardwarePropertyProcessObjectList)
            .ok_or_else(|| PlatformError::Os("read process object list failed".into()))?;
        let own_pid = std::process::id() as i32;
        let mut out = Vec::new();
        for obj in objects {
            let mut running: u32 = 0;
            if unsafe { get_prop(obj, kAudioProcessPropertyIsRunningInput, None, &mut running) }
                != 0
                || running == 0
            {
                continue;
            }
            if pid_of(obj) == Some(own_pid) {
                continue;
            }
            let Some(bundle_id) = string_prop(obj, kAudioProcessPropertyBundleID) else {
                continue;
            };
            if bundle_id.is_empty() {
                continue;
            }
            out.push(ProcessReader {
                bundle_id,
                inputs: device_array_scope(obj, kAudioProcessPropertyDevices, input_scope()),
            });
        }
        Ok(out)
    }

    fn running_apps(&self) -> Vec<RunningApp> {
        let workspace = NSWorkspace::sharedWorkspace();
        workspace
            .runningApplications()
            .iter()
            .filter_map(|app| {
                let bundle_id = app.bundleIdentifier()?.to_string();
                let name = app
                    .localizedName()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| bundle_id.clone());
                Some(RunningApp { bundle_id, name })
            })
            .collect()
    }
}

impl MicRoutingFacts for MacMicRouting {
    fn app_mic_routes(&self) -> PResult<Vec<AppMicRoute>> {
        let readers = self.readers()?;
        let running = self.running_apps();
        let own_bundle = NSBundle::mainBundle()
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let virtuals = self.virtual_device_ids();
        Ok(merge(
            &readers,
            &running,
            &virtuals,
            &|id| device_name(id),
            &own_bundle,
        ))
    }
}

fn input_scope() -> u32 {
    kAudioObjectPropertyScopeInput
}

fn pid_of(obj: AudioObjectID) -> Option<i32> {
    let mut pid: i32 = 0;
    let st = unsafe { get_prop(obj, kAudioProcessPropertyPID, None, &mut pid) };
    (st == 0).then_some(pid)
}

fn string_prop(obj: AudioObjectID, selector: u32) -> Option<String> {
    let mut s: *mut CFString = null_mut();
    let st = unsafe { get_prop(obj, selector, None, &mut s) };
    if st != 0 {
        return None;
    }
    let nn = NonNull::new(s)?;
    Some(unsafe { CFRetained::from_raw(nn) }.to_string())
}

fn device_name(dev: AudioObjectID) -> Option<String> {
    string_prop(dev, kAudioObjectPropertyName)
}

fn device_array(obj: AudioObjectID, selector: u32) -> Option<Vec<AudioObjectID>> {
    device_array_scope(obj, selector, kAudioObjectPropertyScopeGlobal)
}

fn device_array_scope(obj: AudioObjectID, selector: u32, scope: u32) -> Option<Vec<AudioObjectID>> {
    let mut a = addr(selector);
    a.mScope = scope;
    let mut size = 0u32;
    let st = unsafe {
        AudioObjectGetPropertyDataSize(obj, NonNull::from(&a), 0, null(), NonNull::from(&mut size))
    };
    if st != 0 {
        return None;
    }
    if size == 0 {
        return Some(Vec::new());
    }
    let mut ids = vec![0 as AudioObjectID; size as usize / std::mem::size_of::<AudioObjectID>()];
    let ptr = NonNull::new(ids.as_mut_ptr() as *mut c_void)?;
    let st = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(&a),
            0,
            null(),
            NonNull::from(&mut size),
            ptr,
        )
    };
    if st != 0 {
        return None;
    }
    ids.truncate(size as usize / std::mem::size_of::<AudioObjectID>());
    Some(ids)
}

#[cfg(test)]
mod tests {
    use crate::services;

    /// 真机：不弹权限框、不 panic，且不把本应用自己列出来。真实会议软件读数见 README.md「已知限制」。
    #[test]
    #[ignore = "真机：需要真实进程/设备（见 README.md「已知限制」）"]
    fn real_probe_reads_process_objects_without_permission_prompt() {
        let s = services();
        let rows = s
            .mic_routing
            .app_mic_routes()
            .expect("read process objects");
        assert!(rows.iter().all(|r| !r.app_name.is_empty()));
        assert!(rows
            .iter()
            .all(|r| r.bundle_id != "com.local.tongchuanxiang"));
    }
}
