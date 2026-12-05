//! `SelfTestEnv` 的真实实现：事实方法只读既有服务（权限/驱动/设备清单/电平计/直通状态/写端指标/模型/翻译）；
//! `probe_*` 是**零用户动作的主动探测**（N-990，spec/ipc/18-v2-checkup-items.md）：麦克风底噪、系统声音回环、虚拟麦回环，
//! 一律先过 [`RealEnv::probe_gate`]（全停/会话/发言非空闲/麦克风有声或已开/别的应用在用虚拟麦 → 不探测）。
//! 翻译联通走既有 `run_translate_test`（只发固定样例句，不含用户文本）。

use std::sync::Arc;

use ptt_platform::device_events::DeviceInventory;
use ptt_platform::{
    BoxFuture, PermKind, PermState, PermissionManager, VirtualMicProvider, VmicState,
};

use super::engine::{
    CloudSchemes, DriverFact, ListenFact, MicFact, ModelsFact, OutputFact, PermFact, SelfTestEnv,
    SetupFact, TranslateFact,
};
use super::fix::{DeviceFallbackFact, RepairOutcome, SelfTestFixer};
use super::probes::{self, CaptureProbe, MicProbe, SkipWhy, VmicProbe};
use super::{is_blackhole_name, OutputDeviceDto};
use crate::ipc::AppState;
use crate::quick::ListenHealth;
use crate::speak::passthrough::{LevelMeter, PassReason, PassState};
use crate::speak::vmic::VmicStats;

pub type InventoryFn = Arc<dyn Fn() -> Option<DeviceInventory> + Send + Sync>;

/// 主动探测要用的平台入口（spec/ipc/18）：生产由组合根从 `PlatformServices` 与 `Engines.vmic/headphone` 打开器填入（测试换替身）。
pub struct ProbeIo {
    pub mic: Arc<dyn ptt_platform::MicCapture>,
    pub capture: Arc<dyn ptt_platform::SystemAudioCapture>,
    /// 虚拟麦写入端（回环写自测音）。
    pub vmic_opener: Arc<dyn ptt_platform::VirtualMicOpener>,
    /// 默认输出写入端（系统声音回环放自测音）。
    pub out_opener: Arc<dyn ptt_platform::VirtualMicOpener>,
    /// 当前选定的麦克风（`None` = 系统默认）。
    pub mic_device: Arc<dyn Fn() -> Option<ptt_platform::DeviceId> + Send + Sync>,
}

pub struct RealEnv {
    pub state: AppState,
    pub perms: Arc<dyn PermissionManager>,
    pub vmic: Arc<dyn VirtualMicProvider>,
    pub inventory: InventoryFn,
    pub meter: Arc<LevelMeter>,
    /// 麦克风采集泵当前是否开着（只读；不为自测去开）。
    pub mic_on: Arc<dyn Fn() -> bool + Send + Sync>,
    /// 阶段③识别验证（G44/G45）。
    pub recognition: Arc<super::recognition::RecognitionProbe>,
    /// 自动修复执行方（V2-8c；`None` = 只检测不修复）。
    pub fixer: Option<Arc<dyn SelfTestFixer>>,
    /// 主动探测的平台入口；`None` = 不主动探测（旧口径/无平台装配）。
    pub probe_io: Option<Arc<ProbeIo>>,
}

impl RealEnv {
    /// 主动探测的共同闸门：有会话/发言非空闲/麦克风近期有声/麦克风流已开 → 不打扰。
    fn probe_gate(&self) -> Option<SkipWhy> {
        if self.state.stopped()
            || self.state.snapshot().session_id.is_some()
            || self.state.selftest_busy()
            || (self.mic_on)()
            || crate::meeting_detect::self_mic_busy()
        {
            return Some(SkipWhy::Busy);
        }
        None
    }
}

fn perm_fact(s: PermState) -> PermFact {
    match s {
        PermState::Granted | PermState::NotApplicable => PermFact::Granted,
        PermState::Denied | PermState::NeedsSystemSettings => PermFact::Denied,
        PermState::NotDetermined => PermFact::Unknown,
    }
}

/// 系统默认输出设备（G46 与自测阶段②共用）。读不到设备清单/没有默认输出 = `None`。
pub fn default_output(inv: Option<DeviceInventory>) -> Option<OutputDeviceDto> {
    let inv = inv?;
    let id = inv.default_output.as_ref()?;
    let d = inv.devices.iter().find(|d| d.id == *id)?;
    Some(OutputDeviceDto {
        name: d.name.clone(),
        id: d.id.0.clone(),
        is_blackhole: is_blackhole_name(&d.name),
        prev_name: None,
    })
}

impl SelfTestEnv for RealEnv {
    fn perm_mic(&self) -> PermFact {
        perm_fact(self.perms.state(PermKind::Microphone))
    }

    fn perm_system_audio(&self) -> PermFact {
        perm_fact(self.perms.state(PermKind::SystemAudio))
    }
    fn perm_input_monitoring(&self) -> PermFact {
        perm_fact(self.perms.state(PermKind::InputMonitoring))
    }

    fn mic(&self) -> MicFact {
        if !(self.mic_on)() {
            return MicFact::NotOpen;
        }
        match self.meter.mic_fresh_dbfs() {
            None => MicFact::NotOpen,
            Some(db) if db <= -119.5 => MicFact::Silent,
            Some(db) => MicFact::Level(db),
        }
    }

    fn driver(&self) -> DriverFact {
        match self.vmic.detect() {
            Ok(VmicState::Present { .. }) => DriverFact::Present,
            Ok(VmicState::Missing) => DriverFact::Missing,
            Ok(VmicState::Installing) => DriverFact::NeedsRestart,
            Err(_) => DriverFact::Unknown,
        }
    }

    fn output_device(&self) -> Option<OutputFact> {
        default_output((self.inventory)()).map(|d| OutputFact {
            name: d.name,
            is_blackhole: d.is_blackhole,
        })
    }

    fn vmic_stats(&self) -> Option<VmicStats> {
        self.state.services().vmic_stats.get().map(|f| f())
    }

    fn listen(&self) -> ListenFact {
        let (running, paused) = self.state.selftest_listen();
        // 暂停来源：系统/故障造成 = `Some(false)`（自动修复可恢复）；用户自己点的（含清理期间的临时暂停）= `Some(true)`（D55 不自动恢复）。
        let by_user = !self.state.selftest_listen_paused_by_system();
        let capture_alive = match self.state.services().quick.health() {
            // `idle`：采集在跑，只是当前没有系统输出（没有输出流时 tap 本来就不来帧），不是故障。
            // `playback_paused`：GA-3 外放降级时播报期间主动暂停送帧，采集仍在跑，也不是故障。
            ListenHealth::Idle
            | ListenHealth::Ok
            | ListenHealth::TooQuiet
            | ListenHealth::PlaybackPaused => running.then_some(true),
            ListenHealth::PermLost | ListenHealth::CaptureFailed => Some(false),
            ListenHealth::SilentFrames | ListenHealth::AsrDown | ListenHealth::SharingHidden => {
                None
            }
        };
        ListenFact {
            running,
            paused_by_user: paused.then_some(by_user),
            capture_alive,
        }
    }

    fn models(&self) -> ModelsFact {
        let cfg = self.state.services().config.get();
        match crate::ipc_models::required_models_ok(
            &cfg,
            self.state.services().model_root(),
            self.state.services().model_roots.pack,
        ) {
            Some(true) => ModelsFact::Ready,
            Some(false) if self.state.services().models.any_active() => ModelsFact::Preparing,
            Some(false) => ModelsFact::Broken,
            None => ModelsFact::Unknown,
        }
    }

    fn missing_model_roles(&self) -> Vec<crate::ipc_models::ModelRoleDto> {
        let cfg = self.state.services().config.get();
        crate::ipc_models::required_model_roles_missing(
            &cfg,
            self.state.services().model_root(),
            self.state.services().model_roots.pack,
        )
        .unwrap_or_default()
    }

    fn models_job_active(&self) -> bool {
        self.state.services().models.any_active()
    }

    fn cloud_schemes(&self) -> CloudSchemes {
        let cfg = self.state.services().config.get();
        CloudSchemes {
            listen: cfg.get_str("link.listen.scheme") == Some("cloud"),
            speak: cfg.get_str("link.speak.scheme") == Some("cloud"),
        }
    }

    fn translate(&self) -> BoxFuture<TranslateFact> {
        let st = self.state.clone();
        Box::pin(async move {
            let svc = st.services();
            let cfg = svc.config.get();
            // 自检联通只测所选后端，不经系统翻译兜底（与试听同口径）。
            let probe = svc.translator.probe();
            let r =
                crate::ipc_wizard::run_translate_test(&*probe, &cfg, "Hello.", "selftest").await;
            if r.ok {
                return TranslateFact::Ok { ms: r.ms };
            }
            match r.error.as_ref().map(|e| e.code.as_str()) {
                Some("E_TR_UNCONFIGURED") => TranslateFact::Unset {
                    needed: cfg.speak_mode() != ptt_core::SpeakMode::Off,
                },
                Some("E_TR_AUTH") => TranslateFact::KeyInvalid,
                Some("E_TR_QUOTA") => TranslateFact::Quota,
                _ => TranslateFact::Down,
            }
        })
    }

    fn muted(&self) -> bool {
        self.state
            .services()
            .passthrough
            .get()
            .is_some_and(|c| matches!(c.state(), PassState::Paused(PassReason::Muted)))
    }

    fn stopped(&self) -> bool {
        self.state.stopped()
    }

    fn bench_cached(&self) -> bool {
        self.state
            .services()
            .bench
            .cached()
            .is_some_and(|r| r.measured_at_ms.is_some())
    }

    fn recognition(&self) -> BoxFuture<super::recognition::RecogFact> {
        let p = Arc::clone(&self.recognition);
        Box::pin(async move { p.run().await })
    }

    fn fixer(&self) -> Option<Arc<dyn SelfTestFixer>> {
        self.fixer.clone()
    }

    /// 活动中（02 §4.3b）：麦克风近 2 秒有声（`voiced_recent`）、或发言链路不在空闲（在途发言/识别/翻译/朗读）。
    fn busy(&self) -> bool {
        self.state.selftest_busy()
    }

    fn capture_signal(&self) -> Option<crate::listen::signal::CaptureSignal> {
        Some(crate::listen::signal::get())
    }

    fn perm_system_audio_verified(&self) -> BoxFuture<PermFact> {
        let perms = Arc::clone(&self.perms);
        Box::pin(async move {
            // 真实探测（最长约 2.5 秒，阻塞）：放阻塞线程池；失败时退回只读状态。
            tauri::async_runtime::spawn_blocking(move || {
                perm_fact(perms.verify(PermKind::SystemAudio))
            })
            .await
            .unwrap_or(PermFact::Unknown)
        })
    }

    fn probe_mic(&self) -> BoxFuture<Option<MicProbe>> {
        let Some(io) = self.probe_io.clone() else {
            return Box::pin(async { None });
        };
        if let Some(w) = self.probe_gate() {
            return Box::pin(async move { Some(MicProbe::Skipped(w)) });
        }
        Box::pin(async move {
            tauri::async_runtime::spawn_blocking(move || {
                let dev = (io.mic_device)();
                probes::run_mic_probe(
                    &*io.mic,
                    dev,
                    probes::MIC_WINDOW,
                    &std::sync::atomic::AtomicBool::new(false),
                )
            })
            .await
            .ok()
        })
    }

    fn probe_capture(&self) -> BoxFuture<Option<CaptureProbe>> {
        let Some(io) = self.probe_io.clone() else {
            return Box::pin(async { None });
        };
        if let Some(w) = self.probe_gate() {
            return Box::pin(async move { Some(CaptureProbe::Skipped(w)) });
        }
        // 默认输出是虚拟声卡：自测音会进虚拟麦，不放。
        if self.output_device().is_some_and(|o| o.is_blackhole) {
            return Box::pin(async { Some(CaptureProbe::Skipped(SkipWhy::OutputIsVirtual)) });
        }
        Box::pin(async move {
            tauri::async_runtime::spawn_blocking(move || {
                probes::run_capture_probe(
                    &*io.capture,
                    &*io.out_opener,
                    &std::sync::atomic::AtomicBool::new(false),
                )
            })
            .await
            .ok()
        })
    }

    fn probe_vmic(&self) -> BoxFuture<Option<VmicProbe>> {
        let Some(io) = self.probe_io.clone() else {
            return Box::pin(async { None });
        };
        if let Some(w) = self.probe_gate() {
            return Box::pin(async move { Some(VmicProbe::Skipped(w)) });
        }
        // 回环要打开虚拟设备的输入端（麦克风权限）：没授权不去触发授权弹窗，也不把“没权限”误判成“送出通道不通”。
        if self.perm_mic() != PermFact::Granted {
            return Box::pin(async { Some(VmicProbe::Skipped(SkipWhy::PermPending)) });
        }
        let vmic = Arc::clone(&self.vmic);
        Box::pin(async move {
            tauri::async_runtime::spawn_blocking(move || {
                // 别的应用（如会议软件）正在读虚拟麦：绝不往里写测试音。
                if vmic.virtual_mic_in_use().unwrap_or(false) {
                    return VmicProbe::Skipped(SkipWhy::InUse);
                }
                use ptt_capability::wizard_steps::LoopbackResult as R;
                match crate::ipc_wizard::run_loopback(&*vmic, &*io.mic, &*io.vmic_opener) {
                    R::Level(db) => VmicProbe::Level(db),
                    R::Silent => VmicProbe::Silent,
                    R::NoDevice => VmicProbe::NoDevice,
                }
            })
            .await
            .ok()
        })
    }

    fn setup(&self) -> Option<SetupFact> {
        let cfg = self.state.services().config.get();
        let v = cfg.as_value();
        let done = cfg.get_bool("onboarding.done").unwrap_or(false);
        let mode_step = v
            .pointer("/onboarding/done_steps")
            .and_then(|x| x.as_array())
            .is_some_and(|a| a.iter().any(|s| s.as_str() == Some("mode")));
        Some(SetupFact {
            translate_set: crate::composition::privacy_svc::ai_check(&cfg).ok,
            translate_needed: cfg.speak_mode() != ptt_core::SpeakMode::Off,
            lang_pair_ok: cfg.get_str("lang.peer") != cfg.get_str("lang.mine"),
            hotkey_conflicts: crate::meeting_ux::check_hotkey_config(&cfg).len(),
            speak_mode_chosen: done || mode_step,
        })
    }
}

/// `selftest.last` 存取：生产 = `state.json`（经 `UiStateService`，与 `ui`/`quick_mru` 共用文件锁）；
/// 另存一份内存副本（没有数据目录/写盘失败时本次运行内仍能读到）。
pub struct StateLastStore {
    state: AppState,
    /// `None` = 还没从文件读过；`Some(x)` = 已读过/已存过（`tray_state` 高频读取，不每次读盘）。
    mem: std::sync::Mutex<Option<Option<super::SelfTestResult>>>,
}

impl StateLastStore {
    pub fn new(state: AppState) -> Self {
        Self {
            state,
            mem: std::sync::Mutex::new(None),
        }
    }
}

impl super::service::LastStore for StateLastStore {
    fn save(&self, r: &super::SelfTestResult) {
        *self.mem.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some(r.clone()));
        if let Ok(v) = serde_json::to_value(r) {
            self.state.services().ui_state.write_selftest_last(&v);
        }
    }

    fn load(&self) -> Option<super::SelfTestResult> {
        let mut g = self.mem.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = g.as_ref() {
            return cached.clone();
        }
        let loaded = self
            .state
            .services()
            .ui_state
            .read_selftest_last()
            .and_then(|v| serde_json::from_value(v).ok());
        *g = Some(loaded.clone());
        loaded
    }
}

/// 真实的自动修复执行方（V2-8c）：只做四项修复各自需要的事，**不切麦克风、不改系统输出、不改 BlackHole 采样率、不改系统设置、不强开性能功能**。
pub struct RealFixer {
    pub state: AppState,
    /// 把状态机产出的 `Applied` 广播出去（生产 = Tauri 广播 + 托盘刷新）。
    pub apply: crate::listen::glue::ApplySend,
    /// 模型下载进度出口（`download_progress` 事件）。
    pub notify: crate::composition::models_svc::Notify,
    pub pump: Arc<crate::composition::platform_events::PlatformPump>,
    /// `net_retry` 每次重试前的等待（毫秒）。
    pub net_backoff_ms: u64,
}

impl SelfTestFixer for RealFixer {
    fn listen_resume(&self) -> bool {
        // 双保险：只恢复系统/故障造成的暂停；用户自己点的暂停（D55）绝不自动恢复。
        if !self.state.selftest_listen_paused_by_system() {
            return false;
        }
        match self.state.listen_resume() {
            Ok(applied) => {
                (self.apply)(&applied);
                true
            }
            Err(_) => false,
        }
    }

    fn models_repair(&self) -> BoxFuture<RepairOutcome> {
        let (st, notify) = (self.state.clone(), Arc::clone(&self.notify));
        Box::pin(async move { crate::ipc_models::repair_required_models(&st, notify).await })
    }

    fn translate_route_reset(&self) {
        let _ = self
            .state
            .services()
            .llm
            .get()
            .and_then(|hub| hub.switch_to_primary());
    }

    fn net_backoff_ms(&self) -> u64 {
        self.net_backoff_ms
    }

    fn device_fallback(&self) -> Option<DeviceFallbackFact> {
        self.pump.mic_fallback().map(|f| DeviceFallbackFact {
            now_using: f.now_using,
            original: f.original,
            original_back: f.original_back,
        })
    }

    fn device_revert(&self) -> bool {
        self.pump.revert_mic()
    }
}
