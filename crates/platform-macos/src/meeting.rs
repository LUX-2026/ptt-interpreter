//! 会议检测探针的 macOS 实现（U8 15c）：只读、最小信息。**真机未验证**，见 README.md「已知限制」。
//!
//! - 会议软件：对每个已知 bundle id 问 `NSRunningApplication.runningApplicationsWithBundleIdentifier`，
//!   **不枚举全部进程、不读窗口/标题**；
//! - 麦克风占用：设备级 `kAudioDevicePropertyDeviceIsRunningSomewhere` 只用来判「有没有流」，
//!   真正的占用者是进程级的 `kAudioProcessPropertyIsRunningInput`（排除本进程 PID）——
//!   设备级属性会把本应用自己的输出流（虚拟麦回环）也算进去，单看它会永远误报「被占用」。
#![allow(unsafe_code)]

use crate::coreaudio::{get_prop, object_list, system_object};
use objc2_app_kit::NSRunningApplication;
use objc2_core_audio::{
    kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyProcessObjectList, kAudioObjectUnknown,
    kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyPID, AudioObjectID,
};
use objc2_foundation::NSString;
use ptt_platform::meeting::{MeetingApp, MeetingProbe, KNOWN_BUNDLES};

#[derive(Debug, Default)]
pub struct MacMeetingProbe;

/// 由「设备级是否有流」与「进程对象里是否有别的进程在读输入」判定默认输入是否被别人占用。
///
/// 设备级为 `Some(false)` → 没人在用；否则以进程级为准（`None` = 读不到，按占用中处理）。
/// 关键反例：设备级为真、进程级为假（只有本进程自己的输出流）→ `Some(false)`（没被别人占）。
pub(crate) fn in_use_decision(
    device_running: Option<bool>,
    other_input_reader: Option<bool>,
) -> Option<bool> {
    match (device_running, other_input_reader) {
        (Some(false), _) => Some(false),
        (_, Some(other)) => Some(other),
        _ => None,
    }
}

fn default_input_running() -> Option<bool> {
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

/// 是否有**别的进程**正在读输入（排除本进程：本应用自己的输出流/回环不算“被占用”）。
/// 进程对象列表或任一进程的输入属性读不到 → `None`（不猜；调用方按占用中处理）。
fn other_process_reads_input() -> Option<bool> {
    let objects = object_list(system_object(), kAudioHardwarePropertyProcessObjectList)?;
    let own_pid = std::process::id() as i32;
    let mut any = false;
    for obj in objects {
        let mut running: u32 = 0;
        let st = unsafe { get_prop(obj, kAudioProcessPropertyIsRunningInput, None, &mut running) };
        if st != 0 {
            return None;
        }
        if running == 0 {
            continue;
        }
        let mut pid: i32 = 0;
        let st = unsafe { get_prop(obj, kAudioProcessPropertyPID, None, &mut pid) };
        if st != 0 {
            return None;
        }
        if pid != own_pid {
            any = true;
        }
    }
    Some(any)
}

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
        in_use_decision(default_input_running(), other_process_reads_input())
    }
}

#[cfg(test)]
mod tests {
    use super::in_use_decision;

    /// 反例（旧实现会误判）：设备级 `DeviceIsRunningSomewhere` 为真（本进程输出流/虚拟麦回环），
    /// 进程级 `IsRunningInput` 没有其他消费者 → 必须判「没被别人占用」（Stuck，不误报 Taken over）。
    #[test]
    fn own_output_stream_alone_is_not_an_occupation() {
        assert_eq!(in_use_decision(Some(true), Some(false)), Some(false));
    }

    /// 别的进程真在读输入 → 占用中。
    #[test]
    fn another_process_reading_input_is_an_occupation() {
        assert_eq!(in_use_decision(Some(true), Some(true)), Some(true));
    }

    /// 设备没流 → 直接未占用；进程级读不到不改变结论。
    #[test]
    fn idle_device_is_never_occupied() {
        assert_eq!(in_use_decision(Some(false), Some(true)), Some(false));
        assert_eq!(in_use_decision(Some(false), None), Some(false));
    }

    /// 读不到进程级事实 → `None`（调用方按占用中处理，不误报 Stuck）。
    #[test]
    fn unreadable_process_list_is_unknown() {
        assert_eq!(in_use_decision(Some(true), None), None);
        assert_eq!(in_use_decision(None, Some(true)), Some(true));
    }
}
