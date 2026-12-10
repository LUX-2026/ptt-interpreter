//! 全部返回 `Unsupported` 的实现，供尚未补全的平台 crate 占位。

use crate::*;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::broadcast;

fn closed<T: Clone>() -> broadcast::Receiver<T> {
    broadcast::channel(1).1
}

pub fn empty_caps(platform: PlatformId) -> PlatformCaps {
    PlatformCaps {
        platform,
        can_exclude_self_audio: false,
        can_per_app_audio: false,
        needs_virtual_mic_driver: false,
        permissions_required: Vec::new(),
        system_audio_perm_precheck: false,
        supports_nonactivating_overlay: false,
        overlay_hidden_from_capture: false,
        virtual_mic_in_use: false,
        tray_kind: TrayKind::SystemTray,
        modifier_labels: ModifierLabels {
            ctrl_alt: "Ctrl+Alt".into(),
        },
        hotkey_rules: HotkeyRules::generic(),
        secret_store_name: String::new(),
    }
}

pub fn unsupported_services(caps: PlatformCaps) -> PlatformServices {
    let u = Arc::new(Unsupported);
    PlatformServices {
        capture: u.clone(),
        mic: u.clone(),
        room_mic: u.clone(),
        output: u.clone(),
        default_input: u.clone(),
        vmic: u.clone(),
        hotkey: u.clone(),
        perms: u.clone(),
        system_audio_perm: u.clone(),
        overlay: u.clone(),
        tray: u.clone(),
        secrets: u.clone(),
        autolaunch: u.clone(),
        dirs: u.clone(),
        power: u.clone(),
        idle: u.clone(),
        screen_lock: u.clone(),
        sys: u.clone(),
        speech: u.clone(),
        system_mt: u.clone(),
        clipboard: u.clone(),
        mic_routing: u.clone(),
        output_apps: u,
        caps,
    }
}

pub struct Unsupported;

impl SystemAudioCapture for Unsupported {
    fn capabilities(&self) -> CaptureCaps {
        CaptureCaps::default()
    }
    fn start(&self, _: CaptureOpts) -> PResult<CaptureHandle> {
        Err(PlatformError::Unsupported)
    }
    fn stop(&self, _: CaptureHandle) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn frames(&self) -> broadcast::Receiver<AudioFrame> {
        closed()
    }
    fn events(&self) -> broadcast::Receiver<CaptureEvent> {
        closed()
    }
}
impl MicCapture for Unsupported {
    fn start(&self, _: MicOpts) -> PResult<CaptureHandle> {
        Err(PlatformError::Unsupported)
    }
    fn stop(&self, _: CaptureHandle) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn frames(&self) -> broadcast::Receiver<AudioFrame> {
        closed()
    }
    fn events(&self) -> broadcast::Receiver<CaptureEvent> {
        closed()
    }
}
impl AudioOutput for Unsupported {
    fn list_devices(&self) -> PResult<Vec<AudioDevice>> {
        Err(PlatformError::Unsupported)
    }
    fn open(&self, _: &DeviceId, _: OutFormat) -> PResult<OutputStream> {
        Err(PlatformError::Unsupported)
    }
    fn events(&self) -> broadcast::Receiver<DeviceEvent> {
        closed()
    }
}
impl DefaultInputControl for Unsupported {
    fn default_input(&self) -> PResult<Option<DeviceId>> {
        Err(PlatformError::Unsupported)
    }
    fn set_default_input(&self, _: &DeviceId) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
}
impl VirtualMicProvider for Unsupported {
    fn detect(&self) -> PResult<VmicState> {
        Err(PlatformError::Unsupported)
    }
    fn install_guide(&self) -> InstallGuide {
        InstallGuide {
            steps: Vec::new(),
            needs_admin: false,
        }
    }
    fn install(&self, _: ProgressTx) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn device(&self) -> Option<DeviceId> {
        None
    }
    fn display_name(&self) -> String {
        String::new()
    }
    fn virtual_mic_in_use(&self) -> PResult<bool> {
        Err(PlatformError::Unsupported)
    }
}
impl DriverAdmin for Unsupported {
    fn install_pkg(&self, _: &std::path::Path, _: &str) -> AdminOutcome {
        AdminOutcome::Failed
    }
    fn restart_audio_service(&self) -> AdminOutcome {
        AdminOutcome::Failed
    }
}
impl HotkeyService for Unsupported {
    fn register(&self, _: HotkeyId, _: KeyCombo) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn unregister(&self, _: HotkeyId) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn events(&self) -> broadcast::Receiver<HotkeyEvent> {
        closed()
    }
    fn is_reserved(&self, _: &KeyCombo) -> bool {
        false
    }
    fn backend(&self) -> HotkeyBackend {
        HotkeyBackend::Unavailable
    }
}
impl PermissionManager for Unsupported {
    fn state(&self, _: PermKind) -> PermState {
        PermState::NotApplicable
    }
    fn request(&self, _: PermKind) -> PResult<PermState> {
        Err(PlatformError::Unsupported)
    }
    fn open_settings(&self, _: PermKind) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn events(&self) -> broadcast::Receiver<PermEvent> {
        closed()
    }
}

impl crate::perm_probe::SystemAudioPermProbe for Unsupported {
    fn preflight(&self) -> crate::perm_probe::TccPreflight {
        // 没有该概念的平台：读不到 → Unavailable，映射层落 unknown。
        crate::perm_probe::TccPreflight::Unavailable
    }
    fn try_create_tap(&self) -> PResult<crate::perm_probe::TapProbe> {
        Err(PlatformError::Unsupported)
    }
}
impl OverlayWindow for Unsupported {
    fn create(&self, _: OverlayStyle) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn set_style(&self, _: OverlayStyle) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn set_visible(&self, _: bool) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn probe_fullscreen(&self) -> PResult<ProbeResult> {
        Err(PlatformError::Unsupported)
    }
}
impl TrayService for Unsupported {
    fn set_state(&self, _: TrayState) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn set_menu(&self, _: MenuModel) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn events(&self) -> broadcast::Receiver<TrayEvent> {
        closed()
    }
}
impl SecretStore for Unsupported {
    fn get(&self, _: &str) -> PResult<Option<String>> {
        Err(PlatformError::Unsupported)
    }
    fn set(&self, _: &str, _: &str) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn delete(&self, _: &str) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
}
impl AutoLaunch for Unsupported {
    fn is_enabled(&self) -> PResult<bool> {
        Err(PlatformError::Unsupported)
    }
    fn set_enabled(&self, _: bool) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
}
impl AppDirs for Unsupported {
    fn data_dir(&self) -> PathBuf {
        PathBuf::new()
    }
    fn cache_dir(&self) -> PathBuf {
        PathBuf::new()
    }
    fn log_dir(&self) -> PathBuf {
        PathBuf::new()
    }
    fn voices_dir(&self) -> PathBuf {
        PathBuf::new()
    }
}
impl SystemSpeech for Unsupported {
    fn list_voices(&self) -> PResult<Vec<SystemVoice>> {
        Err(PlatformError::Unsupported)
    }
    fn synthesize(&self, _: &str, _: Option<&str>, _: &str, _: f32) -> PResult<TtsChunk> {
        Err(PlatformError::Unsupported)
    }
}
impl UserIdleMonitor for Unsupported {
    fn idle_seconds(&self) -> PResult<u64> {
        Err(PlatformError::Unsupported)
    }
}
impl ScreenLockState for Unsupported {
    fn locked(&self) -> PResult<bool> {
        Err(PlatformError::Unsupported)
    }
}
impl SystemInfo for Unsupported {
    fn facts(&self) -> SystemFacts {
        // 架构是编译期常量，任何平台都可靠；其余读不到按保守值（核心 1、内存 0、无版本串）。
        SystemFacts {
            cpu_arch: std::env::consts::ARCH.to_string(),
            physical_cores: 1,
            total_memory_bytes: 0,
            os_version: None,
        }
    }
}
impl PowerService for Unsupported {
    fn events(&self) -> broadcast::Receiver<PowerEvent> {
        closed()
    }
    fn prevent_idle_sleep(&self) -> PResult<Box<dyn PowerAssertion>> {
        Err(PlatformError::Unsupported)
    }
    fn thermal_state(&self) -> PResult<ThermalState> {
        Err(PlatformError::Unsupported)
    }
    fn network_path(&self) -> PResult<NetworkPath> {
        Err(PlatformError::Unsupported)
    }
}

impl SystemMt for Unsupported {
    fn status(&self, _: String, _: String) -> BoxFuture<PResult<crate::SystemMtStatus>> {
        Box::pin(async { Err(PlatformError::Unsupported) })
    }
    fn prepare(&self, _: String, _: String) -> BoxFuture<PResult<crate::SystemMtPrepareOutcome>> {
        Box::pin(async { Err(PlatformError::Unsupported) })
    }
    fn translate(&self, _: u64, _: String, _: String, _: String) -> BoxFuture<PResult<String>> {
        Box::pin(async { Err(PlatformError::Unsupported) })
    }
}

impl Clipboard for Unsupported {
    fn write_rich(&self, _: &RichClipboard) -> PResult<ClipboardFormats> {
        Err(PlatformError::Unsupported)
    }
}

impl MicRoutingFacts for Unsupported {
    fn app_mic_routes(&self) -> PResult<Vec<AppMicRoute>> {
        Err(PlatformError::Unsupported)
    }
}
impl crate::output_apps::AudioAppFacts for Unsupported {
    fn audible_apps(&self) -> PResult<Vec<crate::output_apps::AudibleApp>> {
        Err(PlatformError::Unsupported)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_unsupported() {
        let s = unsupported_services(empty_caps(PlatformId::Windows));
        assert_eq!(
            s.capture.start(CaptureOpts::default()).unwrap_err(),
            PlatformError::Unsupported
        );
        assert_eq!(s.secrets.get("k").unwrap_err(), PlatformError::Unsupported);
        assert_eq!(
            s.perms.state(PermKind::Microphone),
            PermState::NotApplicable
        );
        assert!(matches!(
            s.power.thermal_state(),
            Err(PlatformError::Unsupported)
        ));
        assert_eq!(
            s.clipboard
                .write_rich(&RichClipboard {
                    html: String::new(),
                    text: String::new(),
                })
                .unwrap_err(),
            PlatformError::Unsupported
        );
        assert_eq!(s.caps.platform, PlatformId::Windows);
    }

    #[test]
    fn unsupported_passes_contract_for_every_platform_id() {
        for id in [PlatformId::Macos, PlatformId::Windows, PlatformId::Linux] {
            let s = unsupported_services(empty_caps(id));
            assert_eq!(s.caps.platform, id);
            let v = crate::contract::check_services(&s);
            assert!(v.is_empty(), "{id:?}: {v:?}");
        }
    }

    #[test]
    fn platform_id_linux_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&PlatformId::Linux).unwrap(),
            "\"linux\""
        );
    }

    #[tokio::test]
    async fn event_channels_are_closed() {
        let s = unsupported_services(empty_caps(PlatformId::Macos));
        assert_eq!(recv_event(&mut s.hotkey.events()).await, Recv::Closed);
    }
}
