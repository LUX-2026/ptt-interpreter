//! v1 平台实现（CoreAudio tap、全局热键、电源、权限预检、系统朗读等）。唯一允许使用 macOS API 的 crate。
//!
//! 每个服务都拆成“可 mock 的纯逻辑（泛型于系统调用面）+ 仅 macOS 的系统实现（`*_sys.rs`）”：
//! 纯逻辑在任何平台都能单测，系统实现只保证编译并以 `#[ignore]` 真机测试验收（见 README.md「已知限制」）。
//!
//! `services()` 现已接入 capture / output(枚举+事件) / vmic / hotkey / perms / power / speech；
//! overlay / tray / secrets / autolaunch / dirs 由 app 层（Tauri）承担，此处仍为 Unsupported 占位。

#[cfg(target_os = "macos")]
mod aec;
/// 非 macOS：同形占位，`start` 恒 `AecUnavailable`（VPIO 不存在）。
#[cfg(not(target_os = "macos"))]
#[path = "aec_stub.rs"]
mod aec;
mod capture;
mod devices;
mod driver_admin;
mod hotkey;
mod logic;
mod mic;
mod perm_probe;
mod perms;
mod power;
#[cfg(target_os = "macos")]
mod presence;
pub(crate) mod resample;
mod ring;
mod speech;
mod vmic;
mod vmic_logic;
pub mod window;

#[cfg(target_os = "macos")]
mod clipboard_sys;
#[cfg(target_os = "macos")]
mod coreaudio;
#[cfg(target_os = "macos")]
mod coreaudio_mic;
#[cfg(target_os = "macos")]
mod coreaudio_vmic;
#[cfg(target_os = "macos")]
mod devices_sys;
#[cfg(target_os = "macos")]
mod meeting;
#[cfg(target_os = "macos")]
mod mic_routes_sys;
#[cfg(target_os = "macos")]
mod output_apps_sys;
#[cfg(target_os = "macos")]
mod perms_sys;
#[cfg(target_os = "macos")]
mod power_sys;
#[cfg(target_os = "macos")]
mod process_sys;
#[cfg(target_os = "macos")]
mod speech_sys;
#[cfg(target_os = "macos")]
mod system_mt;
#[cfg(target_os = "macos")]
mod system_sys;
#[cfg(target_os = "macos")]
pub use meeting::MacMeetingProbe;
#[cfg(target_os = "macos")]
pub use mic_routes_sys::MacMicRouting;
#[cfg(target_os = "macos")]
pub use output_apps_sys::MacAudibleApps;
#[cfg(target_os = "macos")]
pub use process_sys::process_phys_footprint;

use ptt_platform::unsupported::{empty_caps, unsupported_services};
use ptt_platform::{PermKind, PlatformId, PlatformServices};

pub const PLATFORM: PlatformId = PlatformId::Macos;

pub use capture::{Capture, OpenedTap, SupervisorConfig, TapBackend};
#[cfg(target_os = "macos")]
pub use clipboard_sys::{ClipboardReadBack, MacClipboard};
#[cfg(target_os = "macos")]
pub use coreaudio_vmic::{MacDeviceTable, VmicOutput};
pub use devices::{diff_snapshots, DeviceSys, MacAudioOutput, RateChange, Snapshot};
#[cfg(target_os = "macos")]
pub use devices_sys::NativeDeviceSys;
pub use driver_admin::{
    classify_admin_error, install_script, restart_script, AdminRun, AdminRunner, MacDriverAdmin,
    NativeAdminRunner,
};
pub use hotkey::{
    code_from_key, native_hotkey_service, to_hotkey, HotkeyDriver, MacHotkeyService,
    NativeHotkeyService,
};
pub use logic::{Chunker, Decision, Recovery, Trigger, ZeroDetector, ZeroVerdict};
pub use mic::{DeviceSlot, MacMic, MicConverter, MicPermFn};
pub use perm_probe::{MacSystemAudioPermProbe, TccRawSource};
pub use perms::{diff_perm_states, settings_url, MacPermissionManager, PermSys};
pub use power::{network_from_flags, thermal_from_raw, MacPowerService, PowerSys};
#[cfg(target_os = "macos")]
pub use presence::MacPresence;
pub use speech::{map_rate, pick_voice, MacSystemSpeech, RawChunk, SpeechBackend};
pub use vmic::{DeviceTable, MacVirtualMic, VmicWriter};
pub use vmic_logic::{check_output_format, diff_events, install_guide_for, StreamFmt};

#[cfg(target_os = "macos")]
pub use power::NativePowerService;

#[cfg(target_os = "macos")]
pub type MacSystemAudioCapture = Capture<coreaudio::MacTapBackend>;
#[cfg(target_os = "macos")]
pub type MacMicCapture = MacMic<coreaudio_mic::MacMicBackend>;
#[cfg(target_os = "macos")]
pub type NativeAudioOutput = MacAudioOutput<devices_sys::NativeDeviceSys>;
#[cfg(target_os = "macos")]
pub type NativeVirtualMic = MacVirtualMic<MacDeviceTable>;
#[cfg(target_os = "macos")]
pub type NativePermissionManager = MacPermissionManager<
    perms_sys::NativePermSys,
    MacSystemAudioPermProbe<coreaudio::MacTapBackend>,
>;
#[cfg(target_os = "macos")]
pub type NativeSystemSpeech = MacSystemSpeech<speech_sys::NativeSpeechBackend>;

#[cfg(target_os = "macos")]
pub fn system_audio_capture() -> MacSystemAudioCapture {
    Capture::new(coreaudio::MacTapBackend::new(), SupervisorConfig::default()).with_per_app(true)
}

/// 麦克风采集：权限状态取自给定的 `PermissionManager`（`Denied` 时不开设备并返回 `PermissionDenied(Microphone)`）。
/// 不按键不开麦：`start` 才打开输入设备，`stop` 即关。
#[cfg(target_os = "macos")]
pub fn mic_capture(perms: std::sync::Arc<dyn ptt_platform::PermissionManager>) -> MacMicCapture {
    let slot: DeviceSlot = std::sync::Arc::new(std::sync::Mutex::new(None));
    MacMic::new(
        coreaudio_mic::MacMicBackend::new(slot.clone()),
        slot,
        std::sync::Arc::new(move || perms.state(PermKind::Microphone)),
        SupervisorConfig::default(),
    )
}

/// 系统音频录制权限探测：优先私有 `TCCAccessPreflight`（只读不弹窗），符号缺失时回退为尝试创建 tap。
#[cfg(target_os = "macos")]
pub fn system_audio_perm_probe() -> MacSystemAudioPermProbe<coreaudio::MacTapBackend> {
    MacSystemAudioPermProbe::native(coreaudio::MacTapBackend::new())
}

#[cfg(target_os = "macos")]
fn shared<T: Send + Sync + 'static>(
    cell: &'static std::sync::OnceLock<std::sync::Arc<T>>,
    make: impl FnOnce() -> T,
) -> std::sync::Arc<T> {
    cell.get_or_init(|| std::sync::Arc::new(make())).clone()
}

/// 进程级共享实例：app 层既可经 `services()` 用 trait，也可取具体类型（如 `inventory()`/`rate_events()`）。
#[cfg(target_os = "macos")]
pub fn native_audio_output() -> std::sync::Arc<NativeAudioOutput> {
    static C: std::sync::OnceLock<std::sync::Arc<NativeAudioOutput>> = std::sync::OnceLock::new();
    shared(&C, || {
        MacAudioOutput::new(devices_sys::NativeDeviceSys::new())
    })
}
#[cfg(target_os = "macos")]
pub fn native_virtual_mic() -> std::sync::Arc<NativeVirtualMic> {
    static C: std::sync::OnceLock<std::sync::Arc<NativeVirtualMic>> = std::sync::OnceLock::new();
    shared(&C, || MacVirtualMic::new(MacDeviceTable))
}
#[cfg(target_os = "macos")]
pub fn native_presence() -> std::sync::Arc<MacPresence> {
    static C: std::sync::OnceLock<std::sync::Arc<MacPresence>> = std::sync::OnceLock::new();
    shared(&C, MacPresence::new)
}
#[cfg(target_os = "macos")]
pub fn native_power_service() -> std::sync::Arc<NativePowerService> {
    static C: std::sync::OnceLock<std::sync::Arc<NativePowerService>> = std::sync::OnceLock::new();
    shared(&C, NativePowerService::new)
}
#[cfg(target_os = "macos")]
pub fn native_permission_manager() -> std::sync::Arc<NativePermissionManager> {
    static C: std::sync::OnceLock<std::sync::Arc<NativePermissionManager>> =
        std::sync::OnceLock::new();
    shared(&C, || {
        MacPermissionManager::new(perms_sys::NativePermSys, system_audio_perm_probe())
    })
}
#[cfg(target_os = "macos")]
pub fn native_system_speech() -> std::sync::Arc<NativeSystemSpeech> {
    static C: std::sync::OnceLock<std::sync::Arc<NativeSystemSpeech>> = std::sync::OnceLock::new();
    shared(&C, || MacSystemSpeech::new(speech_sys::NativeSpeechBackend))
}

/// 系统通用剪贴板（票 15 / C5）：多格式写入。指名片构造器只给测试/诊断用。
#[cfg(target_os = "macos")]
pub fn native_clipboard() -> std::sync::Arc<MacClipboard> {
    static C: std::sync::OnceLock<std::sync::Arc<MacClipboard>> = std::sync::OnceLock::new();
    shared(&C, MacClipboard::general)
}

pub fn services() -> PlatformServices {
    let mut s = unsupported_services(empty_caps(PLATFORM));
    s.caps.tray_kind = ptt_platform::TrayKind::MenuBar;
    s.caps.modifier_labels.ctrl_alt = "⌃⌥".into();
    s.caps.hotkey_rules = ptt_platform::hotkey_logic::macos_rules();
    #[cfg(target_os = "macos")]
    {
        use std::sync::Arc;
        s.capture = Arc::new(system_audio_capture());
        s.output = native_audio_output();
        // 票 16：同一个 CoreAudio 后端兼作系统默认输入读写（不新增设备实例）。
        s.default_input = native_audio_output();
        s.vmic = native_virtual_mic();
        s.hotkey = native_hotkey_service();
        s.perms = native_permission_manager();
        // #153：旁听 actor 自己读权限探测（与 `perms` 的 `state_of` 分开，避免历史信号把拒绝升级）。
        s.system_audio_perm = Arc::new(system_audio_perm_probe());
        s.mic = Arc::new(mic_capture(s.perms.clone()));
        // 同室收音的房间麦（ADR-0023 / 票 A2）：独立实例，避免与发言麦抢同一句柄（互斥由 app 层状态机保证）。
        s.room_mic = Arc::new(mic_capture(s.perms.clone()));
        s.power = native_power_service();
        let presence = native_presence();
        s.idle = presence.clone();
        s.screen_lock = presence;
        s.sys = Arc::new(system_sys::MacSystemInfo);
        s.speech = native_system_speech();
        s.system_mt = system_mt::native_system_mt();
        s.clipboard = native_clipboard();
        s.mic_routing = Arc::new(MacMicRouting::new(native_virtual_mic()));
        s.output_apps = Arc::new(MacAudibleApps::new());
        s.caps.can_exclude_self_audio = true;
        s.caps.can_per_app_audio = true;
        s.caps.needs_virtual_mic_driver = true;
        s.caps.virtual_mic_in_use = true;
        s.caps.system_audio_perm_precheck = true;
        // U8 15a：`window` 模块已实现层级/跨 Space/全屏可见（非激活由 Tauri focusable(false) 承担）。
        s.caps.supports_nonactivating_overlay = true;
        s.caps.permissions_required = vec![
            PermKind::Microphone,
            PermKind::SystemAudio,
            PermKind::InputMonitoring,
        ];
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::PlatformError;

    #[test]
    fn services_report_platform_and_exclude_self_capability() {
        let s = services();
        assert_eq!(s.caps.platform, PlatformId::Macos);
        assert!(s.capture.capabilities().exclude_self);
        // bl-13：热键规则随能力表下发；硬件事实经 SystemInfo 提供。
        assert!(s.caps.hotkey_rules.rejects_option_only);
        assert!(!s.caps.hotkey_rules.reserved.is_empty());
        let facts = s.sys.facts();
        assert!(facts.physical_cores >= 1);
    }

    #[test]
    fn services_pass_platform_contract() {
        let v = ptt_platform::contract::check_services(&services());
        assert!(v.is_empty(), "{v:?}");
    }

    /// 真机：真实麦克风。需要用户已在系统设置里授予本进程（终端/IDE）麦克风权限；
    /// 首次运行系统会弹授权框，**只能用户手点，本测试不会也不得自动点击**。
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "真机：需要真实麦克风与用户已授予的麦克风权限（见 README.md「已知限制」）"]
    fn real_mic_delivers_16k_mono_frames_then_releases() {
        use ptt_platform::{FrameSource, MicOpts, MIC_FRAME_RATE};
        let s = services();
        let mut rx = s.mic.frames();
        // 权限被拒时报 PermissionDenied：请在 系统设置 > 隐私与安全性 > 麦克风 授权（用户手点）后重试。
        let h = s.mic.start(MicOpts::default()).expect("open mic");
        std::thread::sleep(std::time::Duration::from_millis(1_000));
        let mut n = 0usize;
        while let Ok(f) = rx.try_recv() {
            assert_eq!((f.sample_rate, f.channels), (MIC_FRAME_RATE, 1));
            assert_eq!(f.source, FrameSource::Mic);
            n += f.samples.len();
        }
        s.mic.stop(h).expect("stop mic");
        // 1 秒内应有约 16000 个样本（允许启动延迟）
        assert!(n > 8_000, "收到样本数过少：{n}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn wired_services_are_not_unsupported() {
        let s = services();
        // 构造 services() 不得触碰系统（监听/Carbon 均为懒启动）；这里只调用只读的纯查询。
        assert_eq!(s.hotkey.backend(), ptt_platform::HotkeyBackend::Native);
        assert!(s
            .hotkey
            .is_reserved(&ptt_platform::hotkey_logic::parse_hotkey("Cmd+Space").unwrap()));
        assert_eq!(s.vmic.display_name(), "BlackHole 2ch");
        assert_ne!(
            s.perms.state(PermKind::Accessibility),
            ptt_platform::PermState::NotApplicable
        );
        assert!(!matches!(
            s.speech.synthesize("", None, "en-US", 1.0),
            Err(PlatformError::Unsupported)
        ));
    }
}
