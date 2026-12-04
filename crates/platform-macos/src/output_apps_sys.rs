//! 正在出声的应用的 macOS 实现（v1 卡 06）：CoreAudio 进程对象 + NSWorkspace。
//!
//! 读取进程对象**不需要额外权限、不弹提示**（与卡 05 同一数据源）。归并在
//! `ptt_platform::output_apps::merge`（纯函数、跨平台单测）；本文件只收集事实。
//! 真机项见 README.md「已知限制」。
#![allow(unsafe_code)]

use crate::coreaudio::{get_prop, object_list, string_prop, system_object};
use objc2_app_kit::NSWorkspace;
use objc2_core_audio::{
    kAudioHardwarePropertyProcessObjectList, kAudioProcessPropertyIsRunningOutput,
};
use objc2_foundation::NSBundle;
use ptt_platform::mic_routes::RunningApp;
use ptt_platform::output_apps::{merge, AudibleApp, AudioAppFacts, OutputReader};
use ptt_platform::{PResult, PlatformError};

pub struct MacAudibleApps;

impl MacAudibleApps {
    pub fn new() -> Self {
        Self
    }

    fn readers(&self) -> PResult<Vec<OutputReader>> {
        let objects = object_list(system_object(), kAudioHardwarePropertyProcessObjectList)
            .ok_or_else(|| PlatformError::Os("read process object list failed".into()))?;
        let mut out = Vec::new();
        for obj in objects {
            let Some(bundle_id) = string_prop(obj, objc2_core_audio::kAudioProcessPropertyBundleID)
            else {
                continue;
            };
            if bundle_id.is_empty() {
                continue;
            }
            let mut running: u32 = 0;
            let st = unsafe {
                get_prop(
                    obj,
                    kAudioProcessPropertyIsRunningOutput,
                    None,
                    &mut running,
                )
            };
            out.push(OutputReader {
                bundle_id,
                running_output: st == 0 && running != 0,
            });
        }
        Ok(out)
    }

    fn running_apps() -> Vec<RunningApp> {
        NSWorkspace::sharedWorkspace()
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

impl Default for MacAudibleApps {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioAppFacts for MacAudibleApps {
    fn audible_apps(&self) -> PResult<Vec<AudibleApp>> {
        let readers = self.readers()?;
        let running = Self::running_apps();
        let own_bundle = NSBundle::mainBundle()
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        Ok(merge(&readers, &running, &own_bundle))
    }
}

#[cfg(test)]
mod tests {
    use crate::services;

    /// 真机：不弹权限框、不 panic，且不把本应用自己列出来。真实会议软件读数见 README.md「已知限制」。
    #[test]
    #[ignore = "真机：需要真实进程（见 README.md「已知限制」）"]
    fn real_probe_lists_output_apps_without_permission_prompt() {
        let s = services();
        let rows = s.output_apps.audible_apps().expect("read process objects");
        assert!(rows
            .iter()
            .all(|r| !r.name.is_empty() && !r.bundle_id.is_empty()));
        assert!(rows
            .iter()
            .all(|r| r.bundle_id != "com.local.tongchuanxiang"));
    }
}
