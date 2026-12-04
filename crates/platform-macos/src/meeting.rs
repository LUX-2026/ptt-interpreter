//! 会议检测探针的 macOS 实现（U8 15c）：只读、最小信息。**真机未验证**，见 README.md「已知限制」。
//!
//! - 会议软件：对每个已知 bundle id 问 `NSRunningApplication.runningApplicationsWithBundleIdentifier`，
//!   **不枚举全部进程、不读窗口/标题**；
//! - 麦克风占用：默认输入设备的 `kAudioDevicePropertyDeviceIsRunningSomewhere`（含本进程，由调用方排除自占用）。
#![allow(unsafe_code)]

use crate::coreaudio::{get_prop, system_object};
use objc2_app_kit::NSRunningApplication;
use objc2_core_audio::{
    kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioHardwarePropertyDefaultInputDevice,
    kAudioObjectUnknown, AudioObjectID,
};
use objc2_foundation::NSString;
use ptt_platform::meeting::{MeetingApp, MeetingProbe, KNOWN_BUNDLES};

#[derive(Debug, Default)]
pub struct MacMeetingProbe;

impl MeetingProbe for MacMeetingProbe {
    fn running_meeting_apps(&self) -> Option<Vec<MeetingApp>> {
        let mut out: Vec<MeetingApp> = Vec::new();
        for (bundle, app) in KNOWN_BUNDLES {
            let ns = NSString::from_str(bundle);
            let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&ns);
            if !running.is_empty() && !out.contains(app) {
                out.push(*app);
            }
        }
        Some(out)
    }

    fn default_input_in_use(&self) -> Option<bool> {
        let mut dev: AudioObjectID = kAudioObjectUnknown;
        let st = unsafe {
            get_prop(
                system_object(),
                kAudioHardwarePropertyDefaultInputDevice,
                None,
                &mut dev,
            )
        };
        if st != 0 || dev == kAudioObjectUnknown {
            return None;
        }
        let mut running: u32 = 0;
        let st = unsafe {
            get_prop(
                dev,
                kAudioDevicePropertyDeviceIsRunningSomewhere,
                None,
                &mut running,
            )
        };
        (st == 0).then_some(running != 0)
    }
}
