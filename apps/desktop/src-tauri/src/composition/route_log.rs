//! 虚拟麦通路快照（N-210）：把“选了哪个输入/输出设备、BlackHole 是否在、有没有回灌风险”算成一个纯值，
//! 变化时落一行日志（只含设备名/传输类型/状态，不含任何识别或翻译文本）；诊断包导出的日志自然带上它。

use ptt_platform::device_events::{DeviceConfig, DeviceInventory};
use ptt_platform::{AudioDevice, DeviceId, Transport};

/// 通路快照。设备名为空串 = 没有/清单里找不到。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteInfo {
    /// 采集所用麦克风（设备管理选定；`None` 时回落系统默认输入）。
    pub mic: String,
    pub mic_transport: &'static str,
    /// 系统默认输出（旁听朗读/自己耳机监听的落点，`tts_out_uid` 为空时）。
    pub output: String,
    pub output_transport: &'static str,
    /// 清单里是否有 BlackHole（会议软件的“麦克风”应选它）。
    pub blackhole_found: bool,
    /// 系统默认输出被设成了虚拟声卡（BlackHole/聚合）：会议声音会回灌进虚拟麦并造成回声，旁听也听不到。
    pub output_is_virtual: bool,
    /// 采集所用麦克风就是 BlackHole：自己的麦克风没被使用。
    pub input_is_blackhole: bool,
}

pub const fn transport_str(t: Transport) -> &'static str {
    match t {
        Transport::BuiltIn => "builtin",
        Transport::Usb => "usb",
        Transport::Bluetooth => "bluetooth",
        Transport::Virtual => "virtual",
        Transport::Aggregate => "aggregate",
        _ => "other",
    }
}

pub fn is_blackhole(d: &AudioDevice) -> bool {
    d.name.to_lowercase().contains("blackhole")
}

/// 纯函数：由设备清单 + 选定麦克风算出快照。
pub fn route_of(
    inv: &DeviceInventory,
    cfg: &DeviceConfig,
    selected_mic: Option<&DeviceId>,
) -> RouteInfo {
    let find = |id: Option<&DeviceId>| id.and_then(|i| inv.devices.iter().find(|d| d.id == *i));
    let mic = find(selected_mic.or(inv.default_input.as_ref()));
    let out = if cfg.tts_out_uid.is_empty() {
        find(inv.default_output.as_ref())
    } else {
        inv.devices
            .iter()
            .find(|d| d.is_output && d.uid == cfg.tts_out_uid)
    };
    RouteInfo {
        mic: mic.map(|d| d.name.clone()).unwrap_or_default(),
        mic_transport: mic.map_or("none", |d| transport_str(d.transport)),
        output: out.map(|d| d.name.clone()).unwrap_or_default(),
        output_transport: out.map_or("none", |d| transport_str(d.transport)),
        blackhole_found: inv
            .devices
            .iter()
            .any(|d| is_blackhole(d) && d.transport == Transport::Virtual),
        output_is_virtual: out
            .is_some_and(|d| crate::speak::vmic::headphone_reject_reason(d, None).is_some()),
        input_is_blackhole: mic.is_some_and(is_blackhole),
    }
}

/// 落日志（调用方只在快照变化时调）。
pub fn log_route(r: &RouteInfo) {
    tracing::info!(
        target: "ptt::app",
        device = r.mic.as_str(),
        transport = r.mic_transport,
        "route: mic selected"
    );
    tracing::info!(
        target: "ptt::app",
        device = r.output.as_str(),
        transport = r.output_transport,
        "route: monitor output (system default)"
    );
    if !r.blackhole_found {
        tracing::warn!(target: "ptt::app", "route: BlackHole 2ch not found in device list");
    }
    if r.output_is_virtual {
        tracing::warn!(target: "ptt::app", device = r.output.as_str(), "route: system output is a virtual device (feedback risk, monitor refused)");
    }
    if r.input_is_blackhole {
        tracing::warn!(target: "ptt::app", "route: selected mic is BlackHole itself");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn d(id: &str, name: &str, input: bool, t: Transport) -> AudioDevice {
        AudioDevice {
            id: DeviceId(id.into()),
            uid: format!("uid-{id}"),
            name: name.into(),
            is_input: input,
            is_output: !input,
            transport: t,
        }
    }

    fn inv(devs: Vec<AudioDevice>, din: &str, dout: &str) -> DeviceInventory {
        DeviceInventory {
            devices: devs,
            default_input: Some(DeviceId(din.into())),
            default_output: Some(DeviceId(dout.into())),
        }
    }

    fn cfg() -> DeviceConfig {
        DeviceConfig::default()
    }

    fn bt() -> Vec<AudioDevice> {
        vec![
            d("1", "EDIFIER W820NB", true, Transport::Bluetooth),
            d("2", "EDIFIER W820NB", false, Transport::Bluetooth),
            d("3", "MacBook Pro Microphone", true, Transport::BuiltIn),
        ]
    }

    #[test]
    fn bluetooth_headset_without_blackhole() {
        let r = route_of(&inv(bt(), "1", "2"), &cfg(), None);
        assert_eq!(r.mic, "EDIFIER W820NB");
        assert_eq!(r.mic_transport, "bluetooth");
        assert_eq!(r.output_transport, "bluetooth");
        assert!(!r.blackhole_found && !r.output_is_virtual && !r.input_is_blackhole);
    }

    #[test]
    fn blackhole_present_and_selected_mic_overrides_default() {
        let mut v = bt();
        v.push(d("9", "BlackHole 2ch", false, Transport::Virtual));
        let sel = DeviceId("3".into());
        let r = route_of(&inv(v, "1", "2"), &cfg(), Some(&sel));
        assert!(r.blackhole_found);
        assert_eq!(r.mic, "MacBook Pro Microphone");
    }

    #[test]
    fn default_output_blackhole_is_flagged_as_feedback_risk() {
        let mut v = bt();
        v.push(d("9", "BlackHole 2ch", false, Transport::Virtual));
        let r = route_of(&inv(v, "1", "9"), &cfg(), None);
        assert!(r.output_is_virtual, "系统输出=BlackHole 必须告警");
        assert_eq!(r.output, "BlackHole 2ch");
    }

    #[test]
    fn explicit_tts_out_uid_unknown_is_empty_not_faked() {
        let c = DeviceConfig {
            tts_out_uid: "uid-3x".into(),
            ..cfg()
        };
        let r = route_of(&inv(bt(), "1", "2"), &c, None);
        assert_eq!(r.output, "");
        assert_eq!(r.output_transport, "none");
    }

    #[test]
    fn route_log_runs_without_panicking() {
        let r = route_of(&inv(bt(), "1", "2"), &cfg(), None);
        log_route(&r);
    }
}
