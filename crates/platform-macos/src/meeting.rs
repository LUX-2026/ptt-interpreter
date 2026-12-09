//! 会议检测探针的 macOS 实现（U8 15c）：只读、最小信息。**真机未验证**，见 README.md「已知限制」。
//!
//! - 会议软件：对每个已知 bundle id 问 `NSRunningApplication.runningApplicationsWithBundleIdentifier`，
//!   **不枚举全部进程、不读窗口/标题**；
//! - 麦克风占用：设备级 `kAudioDevicePropertyDeviceIsRunningSomewhere` 只用来判「有没有流」，
//!   真正的占用者是进程级的 `kAudioProcessPropertyIsRunningInput` 加上该进程的输入设备列表
//!   （只有正在读**当前默认输入设备**的其它进程才算占用；排除本进程 PID）——
//!   设备级属性会把本应用自己的输出流（虚拟麦回环）也算进去，单看它会永远误报「被占用」；
//!   进程级 `IsRunningInput` 只说明有输入流、不指明设备，单看它会把「别人在读另一只麦」也误判成占用。
#![allow(unsafe_code)]

use crate::coreaudio::{get_prop, object_list, object_list_scope, system_object};
use objc2_app_kit::NSRunningApplication;
use objc2_core_audio::{
    kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyScopeInput, kAudioObjectUnknown,
    kAudioProcessPropertyDevices, kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyPID,
    AudioObjectID,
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

fn default_input_device() -> Option<AudioObjectID> {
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
    Some(dev)
}

fn device_running(dev: AudioObjectID) -> Option<bool> {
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

/// 单个进程是否正在读**当前默认输入设备**。
///
/// `IsRunningInput` 只说明进程有输入流、不指明设备：别的进程在采另一只麦时不能算占用默认输入。
/// 设备列表读不到 → `None`（不知道它读的是哪只，调用方按占用中处理，不猜）。
pub(crate) fn reader_targets_default(
    running_input: bool,
    devices: Option<&[AudioObjectID]>,
    default_device: AudioObjectID,
) -> Option<bool> {
    if !running_input {
        return Some(false);
    }
    let devices = devices?;
    Some(devices.contains(&default_device))
}

/// 是否有**别的进程**正在读当前默认输入（排除本进程：本应用自己的输出流/回环不算“被占用”）。
/// 进程对象列表、任一进程的输入属性或输入设备列表读不到 → `None`（不猜；调用方按占用中处理）。
fn other_process_reads_default_input(default_device: AudioObjectID) -> Option<bool> {
    let objects = object_list(system_object(), kAudioHardwarePropertyProcessObjectList)?;
    let own_pid = std::process::id() as i32;
    let mut any = false;
    for obj in objects {
        let mut running: u32 = 0;
        let st = unsafe { get_prop(obj, kAudioProcessPropertyIsRunningInput, None, &mut running) };
        if st != 0 {
            return None;
        }
        let mut pid: i32 = 0;
        let st = unsafe { get_prop(obj, kAudioProcessPropertyPID, None, &mut pid) };
        if st != 0 {
            return None;
        }
        if pid == own_pid {
            continue;
        }
        let devices = if running != 0 {
            Some(object_list_scope(
                obj,
                kAudioProcessPropertyDevices,
                kAudioObjectPropertyScopeInput,
            )?)
        } else {
            None
        };
        if reader_targets_default(running != 0, devices.as_deref(), default_device)? {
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
        let dev = default_input_device()?;
        if !device_running(dev)? {
            return Some(false);
        }
        in_use_decision(Some(true), other_process_reads_default_input(dev))
    }
}

#[cfg(test)]
mod tests {
    use super::{in_use_decision, reader_targets_default};
    use objc2_core_audio::AudioObjectID;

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

    /// 反例（上一版实现会误判）：别的进程有输入流，但读的是**另一只麦**，不是当前默认输入 →
    /// 默认输入没被别人占（Stuck，不误报 Taken over）。`IsRunningInput` 只说明有输入流、不指明设备。
    #[test]
    fn reader_on_another_input_device_is_not_an_occupation() {
        let default_dev: AudioObjectID = 7;
        assert_eq!(
            reader_targets_default(true, Some(&[3]), default_dev),
            Some(false)
        );
        assert_eq!(
            reader_targets_default(true, Some(&[3, 7]), default_dev),
            Some(true),
            "同一进程也在读默认输入 → 占用"
        );
        assert_eq!(
            reader_targets_default(true, None, default_dev),
            None,
            "读不到设备列表 → 不知道在读哪只，按占用中处理"
        );
        assert_eq!(
            reader_targets_default(false, Some(&[default_dev]), default_dev),
            Some(false),
            "没有输入流不算占用"
        );
    }

    /// 读不到进程级事实 → `None`（调用方按占用中处理，不误报 Stuck）。
    #[test]
    fn unreadable_process_list_is_unknown() {
        assert_eq!(in_use_decision(Some(true), None), None);
        assert_eq!(in_use_decision(None, Some(true)), Some(true));
    }
}
