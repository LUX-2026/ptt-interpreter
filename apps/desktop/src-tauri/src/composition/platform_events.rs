//! 平台事件接线（W7）：设备/电源/权限事件 → `DeviceCoalescer`/`DeviceManager`/`PowerCoordinator`/`HfpMonitor`（纯逻辑，
//! `ptt-platform`）→ core 事件与 IPC 事件。启动时对每个事件源**订阅一次**，之后只靠这里的循环消费。
//!
//! 事件流：
//! - 设备：`AudioOutput::events()` → 300ms 合并（`DeviceCoalescer`）→ 重读清单（`DeviceFeed::inventory`）→ `DeviceManager::on_batch`
//!   → `DeviceAction`：换麦/换输出/重建采集 → core `Event::DeviceChanged`（状态机重建设备并给“已切回默认设备”横幅）、
//!   暂停朗读队列 → 旁听朗读暂停、`Notice` → 错误事件；同时发 `device_changed` 事件；
//! - 采样率：`DeviceFeed::rates`（macOS `MacAudioOutput::rate_events`）→ `HfpMonitor::observe` → 降质 `E_DEVICE_DEGRADED`；
//! - 电源：`PowerService::events()` → `PowerCoordinator`（睡眠/唤醒恢复计时，超时报 `E_DEVICE_LOST`）+ core `SystemSleep/SystemWake`
//!   （两条链路的状态机自己决定暂停/恢复采集与取消在途）；热状态 → `ThermalChanged{level}`；网络 → `NetworkPath` + 翻译路由器；
//!   会话期间按 `power.prevent_idle_sleep` 持有防空闲睡眠断言（`IdleSleepGuard`）；
//! - 权限：`PermissionManager::events()` → core `PermChanged`（麦克风/系统音频）+ `perm_changed` 事件。
//!
//! 只含枚举与设备 id/错误码标签，不含音频与文本。**真机未验证**（见 README.md「已知限制」）。

use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Instant;

use ptt_core::state::{ListenSource, NetKind};
use ptt_core::types::PermKind as CorePerm;
use ptt_core::{Action, Chain, Config, ErrorCode, Event};
use ptt_platform::default_input::{
    resolve_saved, virtual_device, AutoDefaultInput, DefaultObserved, SavedDefaultInput,
    SavedDefaultInputStore,
};
use ptt_platform::device_events::{
    CoalesceConfig, DeviceAction, DeviceBatch, DeviceCoalescer, DeviceConfig, DeviceInventory,
    DeviceManager, HfpConfig, HfpMonitor,
};
use ptt_platform::notice::{Notice, NoticeReason};
use ptt_platform::power_logic::{
    DegradeStep, IdleSleepGuard, PowerAction, PowerCoordinator, ThermalChange, ThermalConfig,
    ThermalGovernor, WakeConfig, WakeState,
};
use ptt_platform::{
    AudioOutput, DefaultInputControl, DeviceEvent, DeviceId, NetworkKind, NetworkPath, PermEvent,
    PermKind, PermState, PermissionManager, PowerEvent, PowerService, ScreenLockState,
    ThermalState, UserIdleMonitor,
};
use tokio::sync::mpsc;

use super::pipeline::PipelineHandle;
use crate::quick::{
    DefaultInputOriginal, DefaultInputRestore, DefaultInputSnap, DefaultInputState,
};
use crate::speak::outputs::SelfMonitorStatus;
use crate::speak::vmic::{self_monitor_target, PreferredOutput};

/// 设备清单与采样率的来源（平台相关部分由 `platform::device_feed()` 提供，业务层不碰具体平台类型）。
pub struct DeviceFeed {
    /// 重读设备清单与系统默认设备；读不到返回 None。
    pub inventory: Arc<dyn Fn() -> Option<DeviceInventory> + Send + Sync>,
    /// 默认输入/输出设备的标称采样率变化（设备 id, Hz）；平台不提供时为 None。
    pub rates: Option<mpsc::UnboundedReceiver<(DeviceId, u32)>>,
}

/// 接线后的出口（生产里转给 `AppState`/Tauri，测试里记录）。
pub trait PumpSink: Send + Sync {
    /// 外部事件喂两条链路的状态机。
    fn core_event(&self, ev: Event);
    /// 用户可见错误（错误码 + 固定标签，不含文本）。
    fn error(&self, code: ErrorCode, tag: &'static str);
    /// `power_event` 事件（`kind`：sleep/wake/thermal/network；`value` 固定标签）。
    fn power_note(&self, kind: &'static str, value: &'static str);
    /// `perm_changed` 事件。
    fn perm_changed(&self, kind: &'static str, state: &'static str);
    /// 系统音频权限变了（#163）：转给听 actor 在后台重读证据。默认空实现。
    fn system_audio_perm_changed(&self, _granted: bool) {}
    /// `device_changed` 事件（设备 id 字符串）。
    fn device_changed(
        &self,
        added: Vec<String>,
        removed: Vec<String>,
        default_in: Option<String>,
        default_out: Option<String>,
    );
    /// 旁听朗读队列暂停/恢复（E_DEVICE_SAME 时暂停朗读，字幕不丢）。
    fn listen_tts_paused(&self, paused: bool);
    /// 独立暂停原因（LE-1：`device_unavailable`；BA-6：`output_volume_zero`）。与 `listen_tts_paused` 互不覆盖。
    /// 默认空实现。
    fn listen_tts_pause_reason(&self, _reason: &'static str, _on: bool) {}
    /// 网络路径（喂翻译路由器与快捷短语调度）。
    fn network(&self, p: &NetworkPath);
    /// 写会话 checkpoint（睡眠前，崩溃恢复判“休眠中断”的依据）。
    fn checkpoint(&self);
    /// 热降级阶梯变化（V2-13/N-018）：`degraded` 为新降的步骤，`restored` 为稳定 2 分钟后恢复的步骤。
    /// 执行方在 app 层（关克隆 → 发言固定音色；草稿识别/降 ASR 档暂无可降级的实现，只记日志）。默认空实现。
    fn thermal_steps(&self, _degraded: &[DegradeStep], _restored: &[DegradeStep]) {}
    /// 唤醒后设备恢复中/结束（N-280：状态胶囊 `waking`）。默认空实现。
    fn waking(&self, _on: bool) {}
    /// 系统/故障原因要求暂停旁听（N-301）：现行唯一来源 = 唤醒后设备恢复超时（`E_DEVICE_LOST`，`reason` 固定标签
    /// `wake_recovery_timeout`）。执行方把正在跑的旁听标为“系统暂停”（自测自动修复可恢复；用户暂停不受影响）。默认空实现。
    fn listen_fault_pause(&self, _reason: &'static str) {}
    /// 定时维护（随 `tick`，约 500ms）：翻译熔断冷却结束的标志复核（R-B5）。默认空实现。
    fn periodic(&self) {}
    /// 人不在场事实（GE-2，随 `tick` 约 500ms）：键鼠空闲秒数与屏幕锁定。
    /// `idle_seconds=None` 表示该平台读不到空闲；`locked=false` 表示未锁定或读不到锁屏。默认空实现。
    fn presence_tick(&self, _idle_seconds: Option<u64>, _locked: bool) {}
    /// 系统默认输入占用提醒的状态变了（票 133）：执行方刷新 `tray_state`。默认空实现。
    fn default_input_changed(&self) {}
    /// 系统休眠（GA-5 / GE-2）：与锁屏共用同一停记录处理。默认空实现。
    fn presence_sleep(&self) {}
    /// 系统唤醒（GA-5 / GE-2）：重查设备后给一次回执，不自动续录。默认空实现。
    fn presence_wake(&self) {}
}

const fn thermal_level(s: ThermalState) -> u8 {
    match s {
        ThermalState::Nominal | ThermalState::Fair => 0,
        ThermalState::Serious => 2,
        ThermalState::Critical => 3,
    }
}

const fn net_kind(k: NetworkKind) -> NetKind {
    match k {
        NetworkKind::Wifi => NetKind::Wifi,
        NetworkKind::Ethernet => NetKind::Ethernet,
        NetworkKind::Cellular => NetKind::Cellular,
        NetworkKind::Other => NetKind::Other,
    }
}

const fn perm_kind_str(k: PermKind) -> &'static str {
    match k {
        PermKind::Microphone => "microphone",
        PermKind::SystemAudio => "system_audio",
        PermKind::InputMonitoring => "input_monitoring",
        PermKind::Accessibility => "accessibility",
    }
}

/// spec/ipc.md `perm_changed.state`：granted/denied/unknown/silent。
const fn perm_state_str(s: PermState) -> &'static str {
    match s {
        PermState::Granted | PermState::NotApplicable => "granted",
        PermState::Denied | PermState::NeedsSystemSettings => "denied",
        PermState::NotDetermined => "unknown",
    }
}

const fn reason_tag(r: NoticeReason) -> &'static str {
    match r {
        NoticeReason::BluetoothHfp => "bluetooth_hfp",
        NoticeReason::RateChanged => "rate_changed",
        NoticeReason::Thermal => "thermal",
        NoticeReason::DeviceRemoved => "device_removed",
        NoticeReason::OriginalDeviceBack => "original_device_back",
        NoticeReason::OutputNotHeadphone => "output_not_headphone",
        NoticeReason::DriverMissing => "driver_missing",
        NoticeReason::DefaultOutputIsVirtual => "default_output_is_virtual",
        NoticeReason::WakeRecoveryTimeout => "wake_recovery_timeout",
        NoticeReason::Recovering => "recovering",
        NoticeReason::SuggestPlugIn => "suggest_plug_in",
        NoticeReason::PermissionRevoked => "permission_revoked",
        NoticeReason::SilentSource => "silent_source",
        NoticeReason::PermissionUnknown => "permission_unknown",
    }
}

/// `devices.*` 配置 → 设备策略。
pub fn device_config_of(cfg: &Config) -> DeviceConfig {
    let s = |k: &str| cfg.get_str(k).unwrap_or_default().to_string();
    DeviceConfig {
        mic_prefer_builtin: cfg.get_bool("devices.mic_prefer_builtin").unwrap_or(false),
        mic_uid: s("devices.mic_uid"),
        sys_out_uid: s("devices.sys_out_uid"),
        tts_out_uid: s("devices.tts_out_uid"),
        tts_out: s("devices.tts_out"),
        virtual_mic_uid: s("devices.virtual_mic_uid"),
        virtual_mic: s("devices.virtual_mic"),
    }
}

/// 朗读输出偏好：`devices.tts_out_uid` 优先，`devices.tts_out` 名称回落（都空 = 跟随系统默认）。
/// e2e 钩子 H7（`PTT_E2E_TTS_OUT`）优先于配置，让 M2 能把朗读录回来（仅 `e2e-hooks` 构建存在）。
pub fn preferred_tts_out(cfg: &Config) -> PreferredOutput {
    if let Some(name) = crate::e2e_hooks::tts_out_override() {
        return PreferredOutput {
            uid: String::new(),
            name,
        };
    }
    PreferredOutput {
        uid: cfg
            .get_str("devices.tts_out_uid")
            .unwrap_or_default()
            .to_string(),
        name: cfg
            .get_str("devices.tts_out")
            .unwrap_or_default()
            .to_string(),
    }
}

/// 自动切换系统默认输入的依赖（票 16）：平台读写口 + 原麦落盘口 + 占用探针（票 133）。
pub struct AutoDefaultDeps {
    pub port: Arc<dyn DefaultInputControl>,
    pub store: Arc<dyn SavedDefaultInputStore>,
    /// 判「默认输入正在被用」的会议探针（票 133；读不到 → `None`，按占用中处理，不弹横幅）。
    pub probe: Arc<dyn ptt_platform::meeting::MeetingProbe>,
}

/// 默认输入占用提醒的轮询节奏（票 133）：独立定时器，不复用 500ms 的 `tick`，也不走热键静音路径。
pub const AUTO_DEFAULT_POLL_MS: u64 = 2_500;

/// 默认输入占用提醒的轮询状态（票 133）：两次连续相同观测才发布，避免切换时闪横幅。
#[derive(Default)]
struct AutoDefaultWatch {
    pending: DefaultInputState,
    streak: u8,
    published: DefaultInputSnap,
}

impl AutoDefaultWatch {
    /// 记一次观测；返回需要对外发布的新状态（无变化 → `None`）。
    /// 恢复正常立即撤下（不必等两次）；出现或换态要连续两次。
    fn observe(
        &mut self,
        next: DefaultInputState,
        saved: Option<&SavedDefaultInput>,
        devices: &[ptt_platform::AudioDevice],
    ) -> Option<DefaultInputSnap> {
        if next == self.pending {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.pending = next;
            self.streak = 1;
        }
        let published = if next == DefaultInputState::Normal {
            DefaultInputSnap::default()
        } else if self.streak >= 2 {
            DefaultInputSnap {
                state: next,
                original: match saved {
                    Some(s) if resolve_saved(s, devices).is_some() => DefaultInputOriginal::Ready,
                    Some(_) => DefaultInputOriginal::Gone,
                    None => DefaultInputOriginal::Unknown,
                },
            }
        } else {
            self.published
        };
        (published != self.published).then(|| {
            self.published = published;
            published
        })
    }

    fn reset(&mut self) -> bool {
        let had = self.published != DefaultInputSnap::default();
        *self = Self::default();
        had
    }
}

struct AutoRuntime {
    port: Arc<dyn DefaultInputControl>,
    store: Arc<dyn SavedDefaultInputStore>,
    probe: Arc<dyn ptt_platform::meeting::MeetingProbe>,
    state: AutoDefaultInput,
    /// `devices.auto_default_input`。
    enabled: bool,
    /// 听源=system（发言方向可用）；room/both 下不进入。
    speak_available: bool,
    virtual_uid: String,
    virtual_name: String,
}

struct Inner {
    auto: Option<AutoRuntime>,
    /// 系统默认输入占用提醒（票 133）：独立 2.5s 轮询的状态与上次发布值。
    default_input: AutoDefaultWatch,
    coalescer: DeviceCoalescer,
    devices: DeviceManager,
    power: PowerCoordinator,
    /// 热状态分级降级 + 2 分钟稳定后恢复（`perf.adaptive`）。
    thermal: ThermalGovernor,
    hfp: HfpMonitor,
    idle: IdleSleepGuard,
    inventory: DeviceInventory,
    session_active: bool,
    prevent_idle: bool,
    /// 最近一次设备探测是否就绪（默认输入/输出都在）。
    devices_ready: bool,
    cfg_devices: DeviceConfig,
}

/// 平台事件泵。全部处理函数同步、可在测试里手动喂事件（`now` 毫秒由调用方注入）。
pub struct PlatformPump {
    inner: Mutex<Inner>,
    sink: Arc<dyn PumpSink>,
    power: Arc<dyn PowerService>,
    idle: Arc<dyn UserIdleMonitor>,
    screen_lock: Arc<dyn ScreenLockState>,
    inventory_fn: Arc<dyn Fn() -> Option<DeviceInventory> + Send + Sync>,
    start: Instant,
    /// 麦克风切换通知（`DeviceAction::SwitchMic` 的目标设备；`None` = 无可用麦）。采集泵订阅它来重建采集。
    mic_hook: std::sync::RwLock<Option<MicSwitchHook>>,
    /// 朗读输出偏好（与耳机写入端共享）；配置变更时更新，写入端下次校验/打开即读到。
    preferred_tts: Arc<RwLock<PreferredOutput>>,
    /// 自听监听的设备守卫（N-1166）：每次刷新设备清单/偏好后写“当前输出是否耳机类”。
    self_monitor: Arc<SelfMonitorStatus>,
}

/// 输出设备对原声直通的风险分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputRisk {
    /// 耳机类：安全。
    Headphone,
    /// 外放（非耳机类）：物理麦会拾到朗读与会议声音。
    Speaker,
    /// 虚拟/聚合设备（含 BlackHole）：直通声会自环。
    Virtual,
    /// 清单里找不到，无法判断。
    Unknown,
}

/// 单个设备的风险分类（纯函数，便于测试）。
pub fn output_risk_of(d: &ptt_platform::AudioDevice) -> OutputRisk {
    if crate::speak::vmic::headphone_reject_reason(d, None).is_some() {
        OutputRisk::Virtual
    } else if ptt_platform::device_events::is_headphone(d) {
        OutputRisk::Headphone
    } else {
        OutputRisk::Speaker
    }
}

/// `SwitchMic` 的订阅者（参数为新的麦克风设备）。
pub type MicSwitchHook = Arc<dyn Fn(Option<DeviceId>) + Send + Sync>;

fn ready(inv: &DeviceInventory) -> bool {
    inv.default_input.is_some() && inv.default_output.is_some()
}

impl PlatformPump {
    #[allow(clippy::too_many_arguments)] // 装配点参数逐个对应平台端口；新增自听状态（N-1166）再收一个槽位
    pub fn new(
        power: Arc<dyn PowerService>,
        idle: Arc<dyn UserIdleMonitor>,
        screen_lock: Arc<dyn ScreenLockState>,
        inventory_fn: Arc<dyn Fn() -> Option<DeviceInventory> + Send + Sync>,
        cfg: &Config,
        sink: Arc<dyn PumpSink>,
        preferred_tts: Arc<RwLock<PreferredOutput>>,
        self_monitor: Arc<SelfMonitorStatus>,
        auto: Option<AutoDefaultDeps>,
    ) -> Arc<Self> {
        let inv = inventory_fn().unwrap_or_default();
        let dcfg = device_config_of(cfg);
        *preferred_tts
            .write()
            .unwrap_or_else(PoisonError::into_inner) = preferred_tts_out(cfg);
        let auto = auto.map(|d| {
            let saved = d.store.load();
            AutoRuntime {
                port: d.port,
                store: d.store,
                probe: d.probe,
                state: AutoDefaultInput::from_saved(saved),
                enabled: false,
                speak_available: true,
                virtual_uid: String::new(),
                virtual_name: String::new(),
            }
        });
        let pump = Arc::new(Self {
            inner: Mutex::new(Inner {
                auto,
                default_input: AutoDefaultWatch::default(),
                coalescer: DeviceCoalescer::new(CoalesceConfig::default()),
                devices: DeviceManager::new(dcfg.clone(), inv.clone()),
                power: PowerCoordinator::new(WakeConfig::default()),
                thermal: ThermalGovernor::new(ThermalConfig {
                    adaptive: cfg.get_bool("perf.adaptive").unwrap_or(true),
                    ..ThermalConfig::default()
                }),
                hfp: HfpMonitor::new(HfpConfig::default()),
                idle: IdleSleepGuard::default(),
                devices_ready: ready(&inv),
                inventory: inv,
                session_active: false,
                prevent_idle: cfg.get_bool("power.prevent_idle_sleep").unwrap_or(true),
                cfg_devices: dcfg,
            }),
            sink,
            power,
            idle,
            screen_lock,
            inventory_fn,
            start: Instant::now(),
            mic_hook: std::sync::RwLock::new(None),
            preferred_tts,
            self_monitor,
        });
        pump.refresh_self_monitor();
        pump
    }

    /// 自听监听的设备守卫（N-1166）：实际播放目标（偏好优先、否则系统默认）不是耳机类就不许自听。
    /// 设备清单/偏好变化后调用；纯读快照，不碰设备。
    pub fn refresh_self_monitor(&self) {
        let allowed = self.self_monitor_guard().is_ok();
        self.self_monitor.set_allowed(allowed);
    }

    /// 现算一次守卫结果（`set_config` 打开自听前同步校验；不缓存，读的是当前快照）。
    pub fn self_monitor_guard(&self) -> Result<DeviceId, crate::speak::vmic::SelfMonitorBlock> {
        let (default_output, devices) = {
            let g = self.lock();
            (
                g.inventory.default_output.clone(),
                g.inventory.devices.clone(),
            )
        };
        let preferred = self
            .preferred_tts
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        self_monitor_target(default_output, &devices, Some(&preferred))
    }

    /// 提示音耳机守卫（N-367，票 71）：实际输出明确是外放才拦；读不到/虚拟输出不拦（宁可不提示）。
    pub fn cue_should_block(&self) -> bool {
        crate::speak::vmic::cue_must_mute(&self.self_monitor_guard())
    }

    /// 更新朗读输出偏好（`PlatformLifecycle::configure` 在每次配置快照时调用）。
    pub fn set_preferred_tts_out(&self, p: PreferredOutput) {
        *self
            .preferred_tts
            .write()
            .unwrap_or_else(PoisonError::into_inner) = p;
    }

    /// 启动（真实 sink 绑定后）/ 配置变更后补发朗读输出状态（LE-1）：
    /// 偏好已设但解析不到 → `SwitchTtsOut{to:None}`，让 `device_unavailable` 暂停原因与界面如实呈现；
    /// 当前能解析到 → 直接解除该原因（重选设备后恢复朗读）。任何情况下都不静默改道到系统默认。
    pub fn sync_tts_out_state(&self) {
        let action = self.lock().devices.tts_out_initial_action();
        if let Some(a) = action {
            self.apply_device_actions(vec![a]);
            return;
        }
        let available = self.lock().devices.current_tts_out().is_some();
        if available {
            self.sink
                .listen_tts_pause_reason("device_unavailable", false);
        }
    }

    /// 自动切换系统默认输入（票 16）：每次配置快照更新开关、听源与虚拟麦标识；
    /// 关掉开关或听源切到 room/both 时，若正在接管立即还原（不等到发言停止）。
    pub fn configure_auto_default(&self, cfg: &Config) {
        let enabled = cfg.get_bool("devices.auto_default_input").unwrap_or(false);
        let speak_available =
            !ListenSource::parse(cfg.get_str("link.listen.source")).blocks_speak();
        let virtual_uid = cfg
            .get_str("devices.virtual_mic_uid")
            .unwrap_or_default()
            .to_string();
        let virtual_name = cfg
            .get_str("devices.virtual_mic")
            .unwrap_or_default()
            .to_string();
        let mut exit = false;
        {
            let mut g = self.lock();
            if let Some(a) = &mut g.auto {
                a.enabled = enabled;
                a.speak_available = speak_available;
                a.virtual_uid = virtual_uid;
                a.virtual_name = virtual_name;
                exit = (!enabled || !speak_available) && a.state.is_engaged();
            }
        }
        if exit {
            self.auto_exit();
        }
        // 票 133：关掉开关或听源不再是 system 就撤下提醒；重新满足条件从干净状态开始。
        if !enabled || !speak_available {
            let changed = self.lock().default_input.reset();
            if changed {
                self.sink.default_input_changed();
            }
        }
    }

    /// 系统默认输入占用提醒的当前值（票 133；`tray_state` 读它，前端只渲染）。
    pub fn default_input_snap(&self) -> DefaultInputSnap {
        self.lock().default_input.published
    }

    /// 票 133 的一次轮询（独立 2.5s 定时器调用；开关关着或听源不是 `system` 时一次都不读系统默认输入）。
    ///
    /// 节流只由定时器负责，这里每次调用都真的观测一次：定时器延迟后连发两 tick 时，
    /// 也能在两次观测内完成发布，不会被第二层时间门槛吞掉。
    /// 默认输入 == 我们的虚拟麦 → 用会议探针分「占用中（Taken over，只给 HUD 行）」与
    /// 「没在用（Stuck，一次性横幅）」。读不到占用状态按占用中处理：宁可只给安静 HUD 行，不误弹横幅。
    pub fn poll_auto_default(&self) {
        let (port, probe, uid, name, devices, saved) = {
            let mut g = self.lock();
            let Some(a) = &g.auto else { return };
            if !a.enabled || !a.speak_available {
                let changed = g.default_input.reset();
                drop(g);
                if changed {
                    self.sink.default_input_changed();
                }
                return;
            }
            let Some(a) = g.auto.as_ref() else { return };
            (
                Arc::clone(&a.port),
                Arc::clone(&a.probe),
                a.virtual_uid.clone(),
                a.virtual_name.clone(),
                g.inventory.devices.clone(),
                a.state.saved().cloned(),
            )
        };
        let next = match virtual_device(&devices, &uid, &name) {
            Some(vid) => {
                let on_virtual = port
                    .default_input()
                    .ok()
                    .flatten()
                    .is_some_and(|cur| cur == vid);
                if on_virtual {
                    match probe.default_input_in_use() {
                        // 只有明确「没在用」才算 Stuck；读不到占用状态按占用中处理。
                        Some(false) => DefaultInputState::Stuck,
                        Some(true) | None => DefaultInputState::TakenOver,
                    }
                } else {
                    DefaultInputState::Normal
                }
            }
            None => DefaultInputState::Normal,
        };
        let published = {
            let mut g = self.lock();
            g.default_input.observe(next, saved.as_ref(), &devices)
        };
        if published.is_some() {
            self.sink.default_input_changed();
        }
    }

    /// 票 133「恢复原输入」：与启动恢复同一条路（按记住的原麦 UID 优先、名称回落写回）。
    /// 原麦不在清单里/没有记录 → 不猜别的设备；写回失败 → 保留记录与接管状态，下次启动/下一批设备继续尝试。
    /// **先写设备、成功后才结束接管**：先清状态再写会在失败时把默认输入仍指向虚拟麦的事实藏起来，
    /// 后续设备批次就会把虚拟麦当成逻辑默认输入。
    pub fn restore_default_input(&self) -> DefaultInputRestore {
        let (port, store, saved, devices) = {
            let g = self.lock();
            let Some(a) = &g.auto else {
                return DefaultInputRestore::Unavailable;
            };
            let saved = a.state.saved().cloned();
            (
                Arc::clone(&a.port),
                Arc::clone(&a.store),
                saved,
                g.inventory.devices.clone(),
            )
        };
        let Some(saved) = saved else {
            return DefaultInputRestore::OriginalGone;
        };
        let Some(target) = resolve_saved(&saved, &devices) else {
            tracing::warn!(target: "ptt::app", "auto default input restore: saved mic not found");
            // 原麦不见了：系统默认输入很可能仍是虚拟麦，接管状态必须原样保留——
            // 丢掉 engaged 会让后续设备批次把虚拟麦当成逻辑默认输入传给 DeviceManager。
            // 记录也保留，等原麦插回或下次启动再试。
            store.save(Some(&saved));
            return DefaultInputRestore::OriginalGone;
        };
        match port.set_default_input(&target) {
            Ok(()) => {
                if let Some(a) = &mut self.lock().auto {
                    a.state.take_for_restore();
                }
                store.save(None);
                let changed = self.lock().default_input.reset();
                if changed {
                    self.sink.default_input_changed();
                }
                DefaultInputRestore::Restored
            }
            Err(e) => {
                tracing::warn!(target: "ptt::app", err = %e, "auto default input restore failed");
                // 状态与记录保持接管中：系统默认输入仍是虚拟麦，设备批次必须继续按占用处理。
                store.save(Some(&saved));
                DefaultInputRestore::Failed
            }
        }
    }

    /// 崩溃恢复（启动、真实 sink 绑定后调用）：落盘记录还在、系统默认输入仍是虚拟麦 → 还原。
    /// 默认输入已不是虚拟麦 → 只清记录；原麦找不到 → `E_AUTO_DEFAULT_RESTORE`，记录保留待下次启动。
    pub fn recover_auto_default(&self) {
        let (port, store, saved, inv) = {
            let g = self.lock();
            let Some(a) = &g.auto else { return };
            (
                Arc::clone(&a.port),
                Arc::clone(&a.store),
                a.state.saved().cloned(),
                g.inventory.clone(),
            )
        };
        let Some(saved) = saved else { return };
        let Some(vid) = virtual_device(
            &inv.devices,
            &self.auto_virtual_uid(),
            &self.auto_virtual_name(),
        ) else {
            // 虚拟麦当前不在清单里：默认输入不可能还是它，记录作废。
            self.clear_auto_saved();
            store.save(None);
            return;
        };
        let current = port
            .default_input()
            .ok()
            .flatten()
            .or(inv.default_input.clone());
        if current.as_ref() == Some(&vid) {
            self.restore_auto_saved(saved, &inv, &port, &store, true);
        } else {
            self.clear_auto_saved();
            store.save(None);
        }
    }

    /// 应用退出（`Root::shutdown`）：正在接管 → 还原。
    pub fn restore_auto_default_on_exit(&self) {
        self.auto_exit();
    }

    fn auto_virtual_uid(&self) -> String {
        self.lock()
            .auto
            .as_ref()
            .map(|a| a.virtual_uid.clone())
            .unwrap_or_default()
    }
    fn auto_virtual_name(&self) -> String {
        self.lock()
            .auto
            .as_ref()
            .map(|a| a.virtual_name.clone())
            .unwrap_or_default()
    }

    fn clear_auto_saved(&self) {
        if let Some(a) = &mut self.lock().auto {
            a.state.clear_saved();
        }
    }

    fn keep_auto_saved(&self, saved: SavedDefaultInput) {
        if let Some(a) = &mut self.lock().auto {
            a.state.keep_saved(saved);
        }
    }

    /// 发言开始：满足条件时先落盘原麦、再切系统默认输入；失败则撤销接管（不留下假状态）。
    fn auto_enter(&self) {
        let (enabled, available, engaged, inv, uid, name, port, store) = {
            let g = self.lock();
            let Some(a) = &g.auto else { return };
            (
                a.enabled,
                a.speak_available,
                a.state.is_engaged(),
                g.inventory.clone(),
                a.virtual_uid.clone(),
                a.virtual_name.clone(),
                Arc::clone(&a.port),
                Arc::clone(&a.store),
            )
        };
        if !enabled || !available || engaged {
            return;
        }
        let Some(vid) = virtual_device(&inv.devices, &uid, &name) else {
            return;
        };
        let current_id = port
            .default_input()
            .ok()
            .flatten()
            .or_else(|| inv.default_input.clone());
        let Some(cur) = current_id
            .as_ref()
            .and_then(|id| inv.devices.iter().find(|d| d.id == *id))
        else {
            return;
        };
        let saved = {
            let mut g = self.lock();
            let Some(a) = &mut g.auto else { return };
            a.state.engage(Some(cur), &vid)
        };
        let Some(saved) = saved else { return };
        store.save(Some(&saved));
        if let Err(e) = port.set_default_input(&vid) {
            tracing::warn!(target: "ptt::app", err = %e, "auto default input switch failed");
            if let Some(a) = &mut self.lock().auto {
                a.state.abort_engage();
            }
            store.save(None);
        }
    }

    /// 发言停止 / 听源切换 / 关闭开关 / 应用退出：还原原麦。
    fn auto_exit(&self) {
        let (port, store, saved, inv) = {
            let mut g = self.lock();
            let Some(a) = &mut g.auto else { return };
            let saved = a.state.disengage();
            (
                Arc::clone(&a.port),
                Arc::clone(&a.store),
                saved,
                g.inventory.clone(),
            )
        };
        let Some(saved) = saved else { return };
        // 运行期四出口（发言停止/听源切换/关开关/应用退出）还原失败不打扰用户：
        // 不猜、不发错误，只保留记录供下次启动重试（state-machine 01「系统默认输入跟随」）。
        self.restore_auto_saved(saved, &inv, &port, &store, false);
    }

    /// `report_failure`：仅崩溃恢复（启动）为 true，失败时发一次 `E_AUTO_DEFAULT_RESTORE`；
    /// 运行期退出为 false，失败只保留记录（是否上报与本函数的记录保留/清除逻辑无关）。
    fn restore_auto_saved(
        &self,
        saved: SavedDefaultInput,
        inv: &DeviceInventory,
        port: &Arc<dyn DefaultInputControl>,
        store: &Arc<dyn SavedDefaultInputStore>,
        report_failure: bool,
    ) {
        let Some(target) = resolve_saved(&saved, &inv.devices) else {
            tracing::warn!(target: "ptt::app", "auto default input restore: saved mic not found");
            self.keep_auto_saved(saved.clone());
            store.save(Some(&saved));
            if report_failure {
                self.sink.error(ErrorCode::AutoDefaultRestore, "gone");
            }
            return;
        };
        match port.set_default_input(&target) {
            Ok(()) => {
                self.clear_auto_saved();
                store.save(None);
            }
            Err(e) => {
                tracing::warn!(target: "ptt::app", err = %e, "auto default input restore failed");
                self.keep_auto_saved(saved.clone());
                store.save(Some(&saved));
                if report_failure {
                    self.sink.error(ErrorCode::AutoDefaultRestore, "set_failed");
                }
            }
        }
    }

    /// 接管期间设备清单读数调整（票 16）：系统默认被本应用切到虚拟麦时，设备策略看到的默认输入仍是原麦，
    /// 避免本应用把发言采集切到虚拟麦回采；用户手动改默认则放弃接管、原样透传。
    fn auto_adjust_inventory(&self, mut inv: DeviceInventory) -> DeviceInventory {
        let mut clear = false;
        let mut store: Option<Arc<dyn SavedDefaultInputStore>> = None;
        {
            let mut g = self.lock();
            let Some(a) = &mut g.auto else { return inv };
            let Some(vid) = virtual_device(&inv.devices, &a.virtual_uid, &a.virtual_name) else {
                return inv;
            };
            let current = inv
                .default_input
                .as_ref()
                .and_then(|id| inv.devices.iter().find(|d| d.id == *id));
            let mut logical: Option<SavedDefaultInput> = None;
            let observed = a.state.observe(current, &vid);
            match observed {
                DefaultObserved::StillOwned => logical = a.state.saved().cloned(),
                DefaultObserved::Abandoned => {
                    clear = true;
                    store = Some(Arc::clone(&a.store));
                }
                DefaultObserved::NotEngaged => {
                    // 上次还原失败留下的记录：默认输入已经离开虚拟麦 → 用户/系统已另选，记录作废。
                    if a.state.saved().is_some() && inv.default_input.as_ref() != Some(&vid) {
                        a.state.clear_saved();
                        clear = true;
                        store = Some(Arc::clone(&a.store));
                    }
                }
            }
            if let Some(saved) = logical {
                inv.default_input = resolve_saved(&saved, &inv.devices).or_else(|| {
                    // 回落只认 DeviceManager 当前的麦，且绝不能是虚拟麦：接管期间它只是系统默认
                    // 输入的现状，不是用户选的麦克风。
                    g.devices
                        .current_mic()
                        .filter(|id| {
                            **id != vid && inv.devices.iter().any(|d| d.id == **id && d.is_input)
                        })
                        .cloned()
                });
            }
        }
        if clear {
            if let Some(s) = store {
                s.save(None);
            }
        }
        inv
    }

    /// 设备管理当前选定的麦克风（`None` = 用系统默认输入）。开采集时取它。
    pub fn current_mic(&self) -> Option<DeviceId> {
        self.lock().devices.current_mic().cloned()
    }

    /// 当前虚拟麦通路快照（N-210：日志与诊断用）。
    pub fn route_info(&self) -> super::route_log::RouteInfo {
        let g = self.lock();
        super::route_log::route_of(&g.inventory, &g.cfg_devices, g.devices.current_mic())
    }

    /// 所选（固定）麦克风被拔掉、应用已回落到别的设备（或原设备回来了但没自动改回）；只读（V2-8c `device_fallback_notice`）。
    pub fn mic_fallback(&self) -> Option<ptt_platform::device_events::MicFallback> {
        self.lock().devices.mic_fallback()
    }

    /// [改回]：把麦克风切回所选（固定）设备。**只在用户点按钮时调用，自测从不自动调。** 返回是否发生了切换。
    pub fn revert_mic(&self) -> bool {
        let acts = self.lock().devices.reselect_mic();
        let changed = !acts.is_empty();
        self.apply_device_actions(acts);
        changed
    }

    /// 订阅麦克风切换（拔耳机/换默认设备/闪断重建）：采集中收到时按新设备重建采集。
    pub fn on_mic_switch(&self, h: MicSwitchHook) {
        *self
            .mic_hook
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(h);
    }

    pub fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // ───────────── 设备 ─────────────

    pub fn on_device_event(&self, now: u64, ev: DeviceEvent) {
        self.lock().coalescer.push(now, ev);
    }

    /// 默认输入/输出设备采样率变化（`HfpMonitor`：蓝牙设备降到 ≤24k 判 HFP 降质）。
    pub fn on_rate(&self, now: u64, id: &DeviceId, hz: u32) {
        let t = {
            let mut g = self.lock();
            let transport = g
                .inventory
                .devices
                .iter()
                .find(|d| d.id == *id)
                .map(|d| d.transport);
            transport.and_then(|tr| g.hfp.observe(now, tr, hz))
        };
        if let Some(n) = t.and_then(|t| t.notice()) {
            self.emit_notice(n);
        }
    }

    fn emit_notice(&self, n: Notice) {
        if let Some(code) = n.code.and_then(ErrorCode::parse) {
            self.sink.error(code, reason_tag(n.reason));
        }
        // 唤醒后设备一直没恢复：采集反复失败只会空转，改为“系统暂停旁听”，等设备回来由自测自动修复恢复（N-301）。
        if n.reason == NoticeReason::WakeRecoveryTimeout {
            self.sink.listen_fault_pause(reason_tag(n.reason));
        }
    }

    fn apply_device_actions(&self, actions: Vec<DeviceAction>) {
        let mut changed = false;
        // LE-1：输出设备不可用（`SwitchTtsOut { to: None }`）→ 暂停朗读并给「重新检测」；
        // 设备恢复/用户重选为 Some → 解除该原因。只作事实上报，不自动切默认设备。
        let mut tts_out_available: Option<bool> = None;
        let hook = self
            .mic_hook
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for a in actions {
            match a {
                DeviceAction::SwitchMic { to, .. } => {
                    changed = true;
                    if let Some(h) = &hook {
                        h(to);
                    }
                }
                DeviceAction::SwitchTtsOut { to, .. } => {
                    tts_out_available = Some(to.is_some());
                    changed = true;
                }
                DeviceAction::RebuildCapture => changed = true,
                // H7（e2e 专用）：测试显式把朗读送到虚拟设备录回，此时“非耳机输出”暂停不适用；
                // 否则普通构建照旧暂停（见 spec/ipc/18-e2e-hooks.md H7）。
                DeviceAction::PauseSpeakQueue => {
                    if crate::e2e_hooks::tts_out_override().is_none() {
                        self.sink.listen_tts_paused(true);
                    }
                }
                DeviceAction::Notice(n) => self.emit_notice(n),
            }
        }
        // 一批里无论几个动作只通知状态机一次（状态机据此重建设备并给“已切回默认设备”横幅）。
        if changed {
            self.sink.core_event(Event::DeviceChanged);
        }
        if let Some(available) = tts_out_available {
            self.sink
                .listen_tts_pause_reason("device_unavailable", !available);
        }
    }

    // ───────────── 电源 ─────────────

    pub fn on_power_event(&self, now: u64, ev: PowerEvent) {
        match ev {
            PowerEvent::Sleep => {
                let acts = self.lock().power.on_event(now, ev);
                self.apply_power_actions(&acts);
                // GE-2：记录中休眠先停记录（与锁屏同一处理），再走设备中断族。
                self.sink.presence_sleep();
                self.sink.power_note("sleep", "sleep");
                self.sink.core_event(Event::SystemSleep);
            }
            PowerEvent::Wake => {
                let acts = self.lock().power.on_event(now, ev);
                self.apply_power_actions(&acts);
                self.sink.power_note("wake", "wake");
                self.sink.core_event(Event::SystemWake);
                // GE-2：醒来重查设备（`SystemWake` 已触发）并给一次回执；不自动续录。
                self.sink.presence_wake();
            }
            PowerEvent::ThermalChanged(s) => {
                self.sink.core_event(Event::ThermalChanged {
                    level: thermal_level(s),
                });
                let change = self.lock().thermal.on_state(now, s);
                self.apply_thermal(change);
                self.sink.power_note(
                    "thermal",
                    match s {
                        ThermalState::Nominal => "nominal",
                        ThermalState::Fair => "fair",
                        ThermalState::Serious => "serious",
                        ThermalState::Critical => "critical",
                    },
                );
            }
            PowerEvent::NetworkChanged(p) => self.on_network(&p),
            // 通道溢出合并出的快照：重读当前网络状态与热状态。
            PowerEvent::Snapshot => {
                if let Ok(p) = self.power.network_path() {
                    self.on_network(&p);
                }
                if let Ok(t) = self.power.thermal_state() {
                    self.sink.core_event(Event::ThermalChanged {
                        level: thermal_level(t),
                    });
                    let change = self.lock().thermal.on_state(now, t);
                    self.apply_thermal(change);
                }
            }
        }
    }

    fn on_network(&self, p: &NetworkPath) {
        self.sink.core_event(Event::NetworkPath {
            online: p.online,
            kind: net_kind(p.kind),
        });
        self.sink.network(p);
    }

    fn apply_power_actions(&self, acts: &[PowerAction]) {
        for a in acts {
            match a {
                PowerAction::WriteCheckpoint => self.sink.checkpoint(),
                PowerAction::ShowRecovering => {
                    self.sink.waking(true);
                    self.sink.power_note("wake", "recovering");
                }
                PowerAction::Notice(n) => self.emit_notice(*n),
                PowerAction::ReprobeNetwork => {
                    if let Ok(p) = self.power.network_path() {
                        self.on_network(&p);
                    }
                }
                // 暂停/关闸门/取消在途/重建由两条链路的状态机经 `SystemSleep/SystemWake/DeviceChanged` 自己决定；
                // `ProbeDevices` 在 `tick` 里直接重读清单；其余（后台任务暂停/横幅清除）当前无对应消费者
                // （P3-v2-12-PA：这 8 个 no-op 臂是已知降级项——纪要线程/重试定时器睡眠期间的失败暂不豁免熔断计数，
                // 登记为后续评估；真机睡眠恢复表现见 README.md「已知限制」）。
                PowerAction::ClearBanner => self.sink.waking(false),
                PowerAction::PauseCapture
                | PowerAction::CancelInflightSpeak
                | PowerAction::CloseOutputGate
                | PowerAction::PauseBackgroundTasks
                | PowerAction::ProbeDevices
                | PowerAction::RebuildPipeline
                | PowerAction::ResumeBackgroundTasks => {}
            }
        }
    }

    // ───────────── 权限 ─────────────

    pub fn on_perm_event(&self, ev: PermEvent) {
        match ev {
            PermEvent::Changed(kind, st) => {
                self.sink
                    .perm_changed(perm_kind_str(kind), perm_state_str(st));
                let core = match kind {
                    PermKind::Microphone => Some(CorePerm::Mic),
                    PermKind::SystemAudio => Some(CorePerm::SysAudio),
                    // 输入监控/辅助功能影响热键，不属于采集权限：只发事件。
                    PermKind::InputMonitoring | PermKind::Accessibility => None,
                };
                if let Some(kind) = core {
                    let granted = matches!(st, PermState::Granted | PermState::NotApplicable);
                    self.sink.core_event(Event::PermChanged { kind, granted });
                    // #163：授权方向也要有触发点——听 actor 只凭平台事件拿不到「从 denied 变成
                    // granted」，必须经这里在后台重读一次证据（快照与来源腿据此翻回系统腿）。
                    if kind == CorePerm::SysAudio {
                        self.sink.system_audio_perm_changed(granted);
                    }
                }
            }
            PermEvent::Snapshot => {}
        }
    }

    // ───────────── 定时 ─────────────

    /// 定时推进（约 500ms）：设备事件合并窗口、唤醒恢复计时、HFP 降质/恢复滞回。
    pub fn tick(&self, now: u64) {
        // 1) 设备批
        let batch = self.lock().coalescer.poll(now);
        if let Some(b) = batch {
            self.handle_batch(&b);
        }
        // 2) 唤醒恢复：恢复中先重读一次设备清单再判“设备是否就绪”（睡眠前的旧快照不能当作就绪）
        let recovering = matches!(self.lock().power.state(), WakeState::Recovering { .. });
        if recovering {
            if let Some(inv) = (self.inventory_fn)() {
                // 票 16：接管期间同样按逻辑值（原麦）看待系统默认输入。
                let inv = self.auto_adjust_inventory(inv);
                let mut g = self.lock();
                g.devices_ready = ready(&inv);
                g.inventory = inv;
            }
            self.refresh_self_monitor();
        }
        let acts = {
            let mut g = self.lock();
            let ready_now = g.devices_ready;
            g.power.tick(now, ready_now)
        };
        self.apply_power_actions(&acts);
        // 2b) 热降级恢复计时（回落后稳定 recover_hold_ms 才恢复功能）
        let change = self.lock().thermal.tick(now);
        self.apply_thermal(change);
        self.sink.periodic();
        // 2c) 人不在场事实（GE-2）：键鼠空闲 + 锁屏；两个都读不到的平台上跳过。
        let idle = self.idle.idle_seconds().ok();
        let locked = self.screen_lock.locked().ok();
        if idle.is_some() || locked.is_some() {
            self.sink.presence_tick(idle, locked.unwrap_or(false));
        }
        // 3) HFP 滞回（无新采样率观测时用上次观测推进计时）
        let t = self.lock().hfp.tick(now);
        if let Some(n) = t.and_then(|t| t.notice()) {
            self.emit_notice(n);
        }
    }

    fn apply_thermal(&self, change: Option<ThermalChange>) {
        let Some(c) = change else { return };
        self.sink.thermal_steps(&c.degraded, &c.restored);
        if let Some(n) = c.notice {
            self.emit_notice(n);
        }
    }

    fn handle_batch(&self, b: &DeviceBatch) {
        // 票 16：接管期间把“系统默认输入”按逻辑值（原麦）喂给设备策略，避免回采虚拟麦；
        // 用户手动改了默认则在这里放弃接管（原样透传）。
        let inv = self.auto_adjust_inventory((self.inventory_fn)().unwrap_or_default());
        let actions = {
            let mut g = self.lock();
            g.devices_ready = ready(&inv);
            g.inventory = inv.clone();
            g.devices.on_batch(b, inv.clone())
        };
        self.refresh_self_monitor();
        let id = |d: &DeviceId| d.0.clone();
        self.sink.device_changed(
            b.added.iter().map(id).collect(),
            b.removed.iter().map(id).collect(),
            inv.default_input.as_ref().map(id),
            inv.default_output.as_ref().map(id),
        );
        self.apply_device_actions(actions);
    }

    // ───────────── 发言键（PTT 期间不切麦） ─────────────

    /// 发言链路相位变化：开始录音时冻结麦克风切换，结束后补做被推迟的切换。
    pub fn note_speak_phase(&self, prev_recording: bool, now_recording: bool) {
        if prev_recording == now_recording {
            return;
        }
        if now_recording {
            self.lock().devices.ptt_started();
            // 票 16：开始发言 → 自动切换系统默认输入（开关开 + 听源=system 时）。
            self.auto_enter();
        } else {
            let acts = self.lock().devices.ptt_ended();
            self.apply_device_actions(acts);
            // 票 16：发言停止 → 还原原麦。
            self.auto_exit();
        }
    }

    /// 旁听朗读输出（`devices.tts_out_uid` 优先、`devices.tts_out` 名称回落，空 = 系统默认输出）的外放/自环风险
    /// （原声直通用，spec/audio-pipeline §14.4）。解析与真实播放目标共用 [`PreferredOutput::find`]（N-055：不再只看 UID，
    /// 也不再单看系统默认输出）；设备清单里查不到 = `Unknown`（无法判断时不凭空暂停直通）。
    pub fn output_risk(&self) -> OutputRisk {
        let g = self.lock();
        let inv = &g.inventory;
        let preferred = self
            .preferred_tts
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let dev = preferred.find(&inv.devices).or_else(|| {
            inv.default_output
                .as_ref()
                .and_then(|id| inv.devices.iter().find(|d| d.id == *id))
        });
        match dev {
            None => OutputRisk::Unknown,
            Some(d) => output_risk_of(d),
        }
    }

    // ───────────── 会话生命周期 ─────────────

    fn sync_session(&self, active: bool) {
        let mut g = self.lock();
        g.session_active = active;
        g.power.set_session_active(active);
        let prevent = g.prevent_idle;
        if g.idle.sync(&*self.power, active, prevent).is_err() {
            tracing::warn!(target: "ptt::app", "idle sleep assertion unavailable");
        }
    }

    /// 防空闲睡眠断言当前是否持有（测试/诊断用）。
    pub fn idle_assertion_held(&self) -> bool {
        self.lock().idle.is_held()
    }

    // ───────────── 订阅循环 ─────────────

    /// 启动时订阅一次全部事件源并起消费任务（返回任务句柄，退出时 abort）。必须在 tokio 运行时内调用。
    pub fn spawn(
        self: &Arc<Self>,
        output: &Arc<dyn AudioOutput>,
        perms: &Arc<dyn PermissionManager>,
        feed_rates: Option<mpsc::UnboundedReceiver<(DeviceId, u32)>>,
    ) -> Vec<tokio::task::JoinHandle<()>> {
        // 先订阅（同步），再 spawn：避免 spawn 之前发生的事件丢失。
        let mut dev_rx = output.events();
        let mut power_rx = self.power.events();
        let mut perm_rx = perms.events();
        let mut tasks = Vec::new();

        let me = Arc::clone(self);
        tasks.push(tokio::spawn(async move {
            loop {
                match dev_rx.recv().await {
                    Ok(ev) => me.on_device_event(me.now_ms(), ev),
                    // 积压丢了一些：合成一个快照事件，让上层重读清单。
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        me.on_device_event(me.now_ms(), DeviceEvent::Snapshot);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
        let me = Arc::clone(self);
        tasks.push(tokio::spawn(async move {
            loop {
                match power_rx.recv().await {
                    Ok(ev) => me.on_power_event(me.now_ms(), ev),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        me.on_power_event(me.now_ms(), PowerEvent::Snapshot);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
        let me = Arc::clone(self);
        let perms = Arc::clone(perms);
        tasks.push(tokio::spawn(async move {
            loop {
                match perm_rx.recv().await {
                    Ok(ev) => me.on_perm_event(ev),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // P3-v2-12-6：积压丢了事件 → 逐项重读当前权限并补发 `Changed`（以前 Snapshot 分支什么也不做）。
                        for k in [
                            PermKind::Microphone,
                            PermKind::SystemAudio,
                            PermKind::InputMonitoring,
                            PermKind::Accessibility,
                        ] {
                            me.on_perm_event(PermEvent::Changed(k, perms.state(k)));
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
        if let Some(mut rates) = feed_rates {
            let me = Arc::clone(self);
            tasks.push(tokio::spawn(async move {
                while let Some((id, hz)) = rates.recv().await {
                    me.on_rate(me.now_ms(), &id, hz);
                }
            }));
        }
        let me = Arc::clone(self);
        tasks.push(tokio::spawn(async move {
            let mut iv = tokio::time::interval(std::time::Duration::from_millis(500));
            loop {
                iv.tick().await;
                me.tick(me.now_ms());
            }
        }));
        // 票 133：默认输入占用提醒用独立 2.5s 定时器（不挂在 500ms 的 `tick` 上，也不走热键静音路径）。
        let me = Arc::clone(self);
        tasks.push(tokio::spawn(async move {
            let mut iv =
                tokio::time::interval(std::time::Duration::from_millis(AUTO_DEFAULT_POLL_MS));
            loop {
                iv.tick().await;
                me.poll_auto_default();
            }
        }));
        // 启动时把当前网络状态喂一次（路由器初始在线状态；之后靠事件）。
        if let Ok(p) = self.power.network_path() {
            self.on_network(&p);
        }
        tasks
    }
}

/// `PipelineHandle` 视图：会话起止驱动防空闲睡眠断言与唤醒恢复计时；配置快照更新 `devices.*`。
pub struct PlatformLifecycle(pub Arc<PlatformPump>, std::sync::atomic::AtomicBool);

impl PlatformLifecycle {
    pub fn new(p: Arc<PlatformPump>) -> Self {
        Self(p, std::sync::atomic::AtomicBool::new(false))
    }
    fn live(&self) -> bool {
        self.1.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl PipelineHandle for PlatformLifecycle {
    fn run_actions(&self, _chain: Chain, _actions: &[Action]) {}
    fn panic_stop(&self) {}
    // 常开后（`live_started`）防睡眠只跟“活动中”（`activity_changed`）；未 boot 的旧路径仍由会话起止驱动。
    fn live_started(&self) {
        self.1.store(true, std::sync::atomic::Ordering::Release);
    }
    fn activity_changed(&self, active: bool) {
        self.0.sync_session(active);
    }
    fn session_started(&self, _session_id: u64) {
        if !self.live() {
            self.0.sync_session(true);
        }
    }
    fn session_ended(&self, _session_id: u64) {
        if !self.live() {
            self.0.sync_session(false);
        }
    }
    fn configure(&self, cfg: &Config) {
        let dcfg = device_config_of(cfg);
        let prevent = cfg.get_bool("power.prevent_idle_sleep").unwrap_or(true);
        // 虚拟麦目标（uid 优先、名称兜底）：探测与写入端跟随配置，不再写死 BlackHole。
        crate::platform::set_virtual_mic_target(ptt_platform::vmic_guide::VirtualMicTarget {
            uid: dcfg.virtual_mic_uid.clone(),
            name: dcfg.virtual_mic.clone(),
        });
        // 朗读输出偏好随时生效：耳机写入端每次校验/打开都读同一个共享值（设置里换设备无需重启）。
        self.0.set_preferred_tts_out(preferred_tts_out(cfg));
        // 票 16：自动切换系统默认输入（开关/听源/虚拟麦标识）；关掉或切 room|both 时立即还原。
        self.0.configure_auto_default(cfg);
        self.0.refresh_self_monitor();
        let mut g = self.0.lock();
        let active = g.session_active;
        g.prevent_idle = prevent;
        g.thermal
            .set_adaptive(cfg.get_bool("perf.adaptive").unwrap_or(true));
        // 配置关闭/开启防空闲睡眠即时生效（会话进行中）。
        if g.idle.sync(&*self.0.power, active, prevent).is_err() {
            tracing::warn!(target: "ptt::app", "idle sleep assertion unavailable");
        }
        // `devices.*` 变了：重建设备策略（保持最近一次清单）。
        let (rebuilt, mic_switch) = if dcfg_changed(&g.cfg_devices, &dcfg) {
            let from = g.devices.current_mic().cloned();
            g.devices = DeviceManager::new(dcfg.clone(), g.inventory.clone());
            g.cfg_devices = dcfg;
            let to = g.devices.current_mic().cloned();
            (true, (from != to).then_some((from, to)))
        } else {
            (false, None)
        };
        drop(g);
        if let Some((from, to)) = mic_switch {
            // 释放锁后再发动作（hook 可能回读状态）；先确认这一轮重建仍是当前选择，
            // 并发设备事件已经把麦克风换到别处时，以那次动作为准，避免乱序覆盖。
            if self.0.lock().devices.current_mic().cloned() == to {
                self.0.apply_device_actions(vec![DeviceAction::SwitchMic {
                    from,
                    to,
                    keep_recorded: false,
                }]);
            }
        }
        // 偏好变了：立即补发一次朗读输出状态（LE-1），不等到下一批设备事件。
        if rebuilt {
            self.0.sync_tts_out_state();
        }
    }
}

fn dcfg_changed(a: &DeviceConfig, b: &DeviceConfig) -> bool {
    a.mic_prefer_builtin != b.mic_prefer_builtin
        || a.mic_uid != b.mic_uid
        || a.sys_out_uid != b.sys_out_uid
        || a.tts_out_uid != b.tts_out_uid
        || a.tts_out != b.tts_out
        || a.virtual_mic_uid != b.virtual_mic_uid
        || a.virtual_mic != b.virtual_mic
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::meeting::StaticMeetingProbe;
    use ptt_platform::mock;
    use ptt_platform::{AudioDevice, Transport};
    use std::sync::atomic::Ordering;

    #[derive(Default)]
    struct Rec {
        events: Mutex<Vec<Event>>,
        errors: Mutex<Vec<(ErrorCode, &'static str)>>,
        notes: Mutex<Vec<(&'static str, &'static str)>>,
        perms: Mutex<Vec<(&'static str, &'static str)>>,
        perm_evidence: Mutex<Vec<bool>>,
        devs: Mutex<Vec<(Vec<String>, Vec<String>)>>,
        paused: Mutex<Vec<bool>>,
        pause_reasons: Mutex<Vec<(&'static str, bool)>>,
        nets: Mutex<Vec<NetworkPath>>,
        checkpoints: Mutex<u32>,
        thermal: Mutex<Vec<(Vec<DegradeStep>, Vec<DegradeStep>)>>,
        fault_pauses: Mutex<Vec<&'static str>>,
        presence: Mutex<Vec<(Option<u64>, bool)>>,
        sleeps: Mutex<u32>,
        wakes: Mutex<u32>,
        default_input: Mutex<u32>,
    }

    impl PumpSink for Rec {
        fn presence_tick(&self, idle: Option<u64>, locked: bool) {
            self.presence.lock().unwrap().push((idle, locked));
        }
        fn presence_sleep(&self) {
            *self.sleeps.lock().unwrap() += 1;
        }
        fn presence_wake(&self) {
            *self.wakes.lock().unwrap() += 1;
        }
        fn listen_fault_pause(&self, reason: &'static str) {
            self.fault_pauses.lock().unwrap().push(reason);
        }
        fn thermal_steps(&self, d: &[DegradeStep], r: &[DegradeStep]) {
            self.thermal.lock().unwrap().push((d.to_vec(), r.to_vec()));
        }
        fn core_event(&self, ev: Event) {
            self.events.lock().unwrap().push(ev);
        }
        fn error(&self, code: ErrorCode, tag: &'static str) {
            self.errors.lock().unwrap().push((code, tag));
        }
        fn power_note(&self, kind: &'static str, value: &'static str) {
            self.notes.lock().unwrap().push((kind, value));
        }
        fn perm_changed(&self, kind: &'static str, state: &'static str) {
            self.perms.lock().unwrap().push((kind, state));
        }
        fn system_audio_perm_changed(&self, granted: bool) {
            self.perm_evidence.lock().unwrap().push(granted);
        }
        fn device_changed(
            &self,
            added: Vec<String>,
            removed: Vec<String>,
            _: Option<String>,
            _: Option<String>,
        ) {
            self.devs.lock().unwrap().push((added, removed));
        }
        fn listen_tts_paused(&self, p: bool) {
            self.paused.lock().unwrap().push(p);
        }
        fn listen_tts_pause_reason(&self, reason: &'static str, on: bool) {
            self.pause_reasons.lock().unwrap().push((reason, on));
        }
        fn network(&self, p: &NetworkPath) {
            self.nets.lock().unwrap().push(*p);
        }
        fn checkpoint(&self) {
            *self.checkpoints.lock().unwrap() += 1;
        }
        fn default_input_changed(&self) {
            *self.default_input.lock().unwrap() += 1;
        }
    }

    fn dev(id: &str, input: bool, t: Transport) -> AudioDevice {
        AudioDevice {
            id: DeviceId(id.into()),
            uid: id.into(),
            name: id.into(),
            is_input: input,
            is_output: !input,
            transport: t,
        }
    }

    type Shared = Arc<Mutex<DeviceInventory>>;

    fn rig(devs: Vec<AudioDevice>) -> (Arc<PlatformPump>, Arc<Rec>, Shared, mock::MockHandles) {
        let (svc, h) = mock::build();
        let inv: Shared = Arc::new(Mutex::new(DeviceInventory {
            default_input: devs.iter().find(|d| d.is_input).map(|d| d.id.clone()),
            default_output: devs.iter().find(|d| d.is_output).map(|d| d.id.clone()),
            devices: devs,
        }));
        let rec = Arc::new(Rec::default());
        let i2 = Arc::clone(&inv);
        let pump = PlatformPump::new(
            svc.power.clone(),
            svc.idle.clone(),
            svc.screen_lock.clone(),
            Arc::new(move || Some(i2.lock().unwrap().clone())),
            &Config::default(),
            rec.clone(),
            Arc::new(RwLock::new(PreferredOutput::default())),
            Arc::new(crate::speak::outputs::SelfMonitorStatus::new(false)),
            None,
        );
        (pump, rec, inv, h)
    }

    fn builtin() -> Vec<AudioDevice> {
        vec![
            dev("mic", true, Transport::BuiltIn),
            dev("spk", false, Transport::BuiltIn),
        ]
    }

    #[test]
    fn output_risk_resolves_preferred_uid_then_name_then_default() {
        let (p, _rec, _inv, _h) = rig(vec![
            dev("mic", true, Transport::BuiltIn),
            dev("speakers", false, Transport::BuiltIn),
            dev("usb-audio", false, Transport::Usb),
        ]);
        assert_eq!(
            p.output_risk(),
            OutputRisk::Speaker,
            "两个键都空 → 系统默认输出"
        );
        // N-055：风险判定与真实播放目标同一套解析（UID 优先、名称回落），不再只看 UID。
        p.set_preferred_tts_out(PreferredOutput {
            uid: "missing".into(),
            name: "usb-audio".into(),
        });
        assert_eq!(p.output_risk(), OutputRisk::Headphone, "UID 失效按名称回落");
        p.set_preferred_tts_out(PreferredOutput {
            uid: "usb-audio".into(),
            name: String::new(),
        });
        assert_eq!(p.output_risk(), OutputRisk::Headphone, "UID 命中");
    }

    /// 票 80（WD-3/LE-1）：偏好朗读设备不在时**不回落系统默认**、暂停朗读并给 `device_unavailable`；
    /// 设备插回后解除。用户可见结果 = 暂停原因事件，不是内部解析值。
    #[test]
    fn missing_preferred_tts_out_pauses_speak_and_recovers_without_switching_to_default() {
        let (p, rec, inv, _h) = rig(builtin());
        let cfg = Config::from_value(serde_json::json!({
            "devices": { "tts_out_uid": "hp", "tts_out": "Unplugged Headset" }
        }))
        .expect("config");
        // 配置变更 → 重建设备策略并立即补发（生产里等价于绑定时那一刻的 sync）。
        PlatformLifecycle::new(Arc::clone(&p)).configure(&cfg);
        assert_eq!(
            rec.pause_reasons.lock().unwrap().as_slice(),
            &[("device_unavailable", true)],
            "偏好设备不可用：必须暂停朗读并给「重新检测」出口"
        );
        assert!(
            rec.paused.lock().unwrap().is_empty(),
            "不得走「非耳机」暂停，也不得静默切系统默认"
        );
        // 设备插回：解除暂停原因（不涉及系统默认输出）。
        inv.lock()
            .unwrap()
            .devices
            .push(dev("hp", false, Transport::Usb));
        p.on_device_event(0, DeviceEvent::Added(DeviceId("hp".into())));
        p.tick(400);
        assert_eq!(
            rec.pause_reasons.lock().unwrap().as_slice(),
            &[("device_unavailable", true), ("device_unavailable", false)],
            "设备回来后恢复朗读"
        );
        assert!(rec.paused.lock().unwrap().is_empty());
    }

    #[test]
    fn device_hotplug_is_coalesced_then_reaches_the_state_machine_once() {
        let (p, rec, inv, _h) = rig(builtin());
        // 插入一支 USB 麦并成为默认输入：3 个事件合成一批
        {
            let mut i = inv.lock().unwrap();
            i.devices.push(dev("usb", true, Transport::Usb));
            i.default_input = Some(DeviceId("usb".into()));
        }
        p.on_device_event(0, DeviceEvent::Added(DeviceId("usb".into())));
        p.on_device_event(10, DeviceEvent::DefaultChanged(DeviceId("usb".into())));
        p.on_device_event(20, DeviceEvent::Added(DeviceId("usb".into())));
        p.tick(100);
        assert!(rec.events.lock().unwrap().is_empty(), "300ms 内不吐批");
        p.tick(400);
        assert_eq!(
            rec.events.lock().unwrap().as_slice(),
            &[Event::DeviceChanged],
            "默认麦克风换了 → 状态机收到一次 DeviceChanged"
        );
        assert_eq!(rec.devs.lock().unwrap().len(), 1);
    }

    #[test]
    fn mic_switch_hook_gets_new_device_and_current_mic_follows_default() {
        let (p, _rec, inv, _h) = rig(builtin());
        assert_eq!(p.current_mic(), Some(DeviceId("mic".into())));
        let seen: Arc<Mutex<Vec<Option<DeviceId>>>> = Arc::new(Mutex::new(Vec::new()));
        let s2 = Arc::clone(&seen);
        p.on_mic_switch(Arc::new(move |d| s2.lock().unwrap().push(d)));
        {
            let mut i = inv.lock().unwrap();
            i.devices.push(dev("usb", true, Transport::Usb));
            i.default_input = Some(DeviceId("usb".into()));
        }
        p.on_device_event(0, DeviceEvent::DefaultChanged(DeviceId("usb".into())));
        p.tick(400);
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &[Some(DeviceId("usb".into()))]
        );
        assert_eq!(p.current_mic(), Some(DeviceId("usb".into())));
        // PTT 录音中拔掉当前麦：立即回落到内置并通知（采集泵据此重建）
        p.note_speak_phase(false, true);
        {
            let mut i = inv.lock().unwrap();
            i.devices.retain(|d| d.id.0 != "usb");
            i.default_input = Some(DeviceId("mic".into()));
        }
        p.on_device_event(500, DeviceEvent::Removed(DeviceId("usb".into())));
        p.tick(900);
        assert_eq!(
            seen.lock().unwrap().last(),
            Some(&Some(DeviceId("mic".into())))
        );
    }

    #[test]
    fn rate_drop_on_bluetooth_input_reports_degraded_after_hold_time() {
        let mut d = builtin();
        d.push(dev("bt", true, Transport::Bluetooth));
        let (p, rec, _inv, _h) = rig(d);
        p.on_rate(0, &DeviceId("bt".into()), 16_000);
        p.tick(100);
        assert!(rec.errors.lock().unwrap().is_empty(), "未满 500ms 不报");
        p.on_rate(600, &DeviceId("bt".into()), 16_000);
        assert_eq!(
            rec.errors.lock().unwrap().as_slice(),
            &[(ErrorCode::DeviceDegraded, "bluetooth_hfp")]
        );
        // 未知设备不报
        p.on_rate(0, &DeviceId("ghost".into()), 8_000);
    }

    #[test]
    fn sleep_wake_feed_state_machines_and_checkpoint_only_with_active_session() {
        let (p, rec, _inv, _h) = rig(builtin());
        let life = PlatformLifecycle::new(Arc::clone(&p));
        // 无会话：只转状态机事件，不写 checkpoint
        p.on_power_event(0, PowerEvent::Sleep);
        p.on_power_event(10, PowerEvent::Wake);
        assert_eq!(
            rec.events.lock().unwrap().as_slice(),
            &[Event::SystemSleep, Event::SystemWake]
        );
        assert_eq!(*rec.checkpoints.lock().unwrap(), 0);
        // 有会话：睡眠前写 checkpoint，唤醒后提示“正在恢复”，设备就绪后恢复计时结束
        life.session_started(1);
        p.on_power_event(100_000, PowerEvent::Sleep);
        assert_eq!(*rec.checkpoints.lock().unwrap(), 1);
        p.on_power_event(101_000, PowerEvent::Wake);
        assert!(rec.notes.lock().unwrap().contains(&("wake", "recovering")));
        p.tick(101_000 + 2_000);
        p.tick(101_000 + 2_500);
        assert!(rec.errors.lock().unwrap().is_empty(), "设备就绪，不报超时");
    }

    #[test]
    fn wake_recovery_timeout_reports_device_lost() {
        let (p, rec, inv, _h) = rig(builtin());
        PlatformLifecycle::new(Arc::clone(&p)).session_started(1);
        inv.lock().unwrap().default_input = None; // 设备迟迟不回来
        p.on_power_event(0, PowerEvent::Sleep);
        p.on_power_event(1_000, PowerEvent::Wake);
        for t in (3_000..=40_000).step_by(500) {
            p.tick(t);
        }
        assert!(rec
            .errors
            .lock()
            .unwrap()
            .contains(&(ErrorCode::DeviceLost, "wake_recovery_timeout")));
        // N-301：同一信号也要求“系统暂停旁听”（只一次，不随 tick 重复）
        assert_eq!(
            rec.fault_pauses.lock().unwrap().as_slice(),
            &["wake_recovery_timeout"]
        );
    }

    #[test]
    fn system_audio_perm_events_reach_the_listen_pipeline() {
        let (p, rec, _inv, _h) = rig(builtin());
        p.on_perm_event(PermEvent::Changed(PermKind::SystemAudio, PermState::Denied));
        p.on_perm_event(PermEvent::Changed(
            PermKind::SystemAudio,
            PermState::Granted,
        ));
        // 麦克风/辅助功能不属于系统音频证据：不得触发听 actor 重读。
        p.on_perm_event(PermEvent::Changed(PermKind::Microphone, PermState::Granted));
        p.on_perm_event(PermEvent::Changed(
            PermKind::Accessibility,
            PermState::Denied,
        ));
        assert_eq!(
            rec.perm_evidence.lock().unwrap().as_slice(),
            &[false, true],
            "只有系统音频权限变化转给听 actor，方向随事件"
        );
    }

    #[test]
    fn thermal_network_and_perm_events_map_to_core_events() {
        let (p, rec, _inv, _h) = rig(builtin());
        p.on_power_event(0, PowerEvent::ThermalChanged(ThermalState::Serious));
        p.on_power_event(
            1,
            PowerEvent::NetworkChanged(NetworkPath {
                online: false,
                kind: NetworkKind::Wifi,
            }),
        );
        p.on_perm_event(PermEvent::Changed(PermKind::Microphone, PermState::Denied));
        p.on_perm_event(PermEvent::Changed(
            PermKind::Accessibility,
            PermState::Granted,
        ));
        let ev = rec.events.lock().unwrap().clone();
        assert_eq!(
            ev,
            vec![
                Event::ThermalChanged { level: 2 },
                Event::NetworkPath {
                    online: false,
                    kind: NetKind::Wifi
                },
                Event::PermChanged {
                    kind: CorePerm::Mic,
                    granted: false
                },
            ],
            "辅助功能权限只发 perm_changed 事件，不进采集状态机"
        );
        assert_eq!(rec.nets.lock().unwrap().len(), 1);
        assert_eq!(
            rec.perms.lock().unwrap().as_slice(),
            &[("microphone", "denied"), ("accessibility", "granted")]
        );
    }

    /// V2-13：热降级由 governor 驱动（升档立即降，回落后稳定 120s 才恢复）并交给执行方。
    #[test]
    fn thermal_governor_degrades_immediately_and_restores_after_120s() {
        let (p, rec, _inv, _h) = rig(builtin());
        p.on_power_event(0, PowerEvent::ThermalChanged(ThermalState::Serious));
        p.on_power_event(1_000, PowerEvent::ThermalChanged(ThermalState::Nominal));
        p.tick(60_000);
        assert_eq!(rec.thermal.lock().unwrap().len(), 1, "未满 120s 不恢复");
        p.tick(121_001);
        let t = rec.thermal.lock().unwrap().clone();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].0, vec![DegradeStep::DraftOff]);
        assert_eq!(t[1].1, vec![DegradeStep::DraftOff]);
        assert_eq!(
            rec.errors.lock().unwrap().as_slice(),
            &[(ErrorCode::DeviceDegraded, "thermal")],
            "只在降级时提示一次"
        );
    }

    #[test]
    fn idle_sleep_assertion_follows_session_and_config() {
        let (p, _rec, _inv, h) = rig(builtin());
        let life = PlatformLifecycle::new(Arc::clone(&p));
        assert!(!p.idle_assertion_held());
        life.session_started(1);
        assert!(p.idle_assertion_held());
        assert_eq!(h.power.active_assertions(), 1);
        // 会话中关掉配置 → 立即释放
        let mut v = Config::default().as_value().clone();
        v["power"]["prevent_idle_sleep"] = serde_json::json!(false);
        life.configure(&Config::from_value(v).unwrap());
        assert!(!p.idle_assertion_held());
        life.session_ended(1);
        assert_eq!(h.power.active_assertions(), 0);
    }

    #[test]
    fn presence_facts_are_polled_on_tick_and_sleep_wake_are_forwarded() {
        let (p, rec, _inv, h) = rig(builtin());
        h.presence.set_idle_seconds(15 * 60);
        h.presence.set_locked(false);
        p.tick(0);
        let seen = rec.presence.lock().unwrap().clone();
        assert_eq!(seen.last(), Some(&(Some(15 * 60), false)), "心跳读键鼠空闲");
        h.presence.set_locked(true);
        p.tick(500);
        assert_eq!(
            rec.presence.lock().unwrap().last(),
            Some(&(Some(15 * 60), true)),
            "锁屏事实必须进业务层"
        );
        p.on_power_event(1_000, PowerEvent::Sleep);
        p.on_power_event(2_000, PowerEvent::Wake);
        assert_eq!(*rec.sleeps.lock().unwrap(), 1, "休眠与锁屏共用停记录入口");
        assert_eq!(*rec.wakes.lock().unwrap(), 1, "醒来给一次回执入口");
    }

    #[tokio::test]
    async fn spawn_subscribes_once_and_consumes_mock_platform_events() {
        let (svc, h) = mock::build();
        let rec = Arc::new(Rec::default());
        let pump = PlatformPump::new(
            svc.power.clone(),
            svc.idle.clone(),
            svc.screen_lock.clone(),
            Arc::new(|| Some(DeviceInventory::default())),
            &Config::default(),
            rec.clone(),
            Arc::new(RwLock::new(PreferredOutput::default())),
            Arc::new(crate::speak::outputs::SelfMonitorStatus::new(false)),
            None,
        );
        let tasks = pump.spawn(&svc.output, &svc.perms, None);
        h.power.sleep();
        h.power.set_network(NetworkPath {
            online: false,
            kind: NetworkKind::Wifi,
        });
        h.perms.revoke(PermKind::Microphone);
        for _ in 0..200 {
            if rec.events.lock().unwrap().len() >= 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let ev = rec.events.lock().unwrap().clone();
        assert!(ev.contains(&Event::SystemSleep), "{ev:?}");
        assert!(ev
            .iter()
            .any(|e| matches!(e, Event::NetworkPath { online: false, .. })));
        assert!(ev
            .iter()
            .any(|e| matches!(e, Event::PermChanged { granted: false, .. })));
        for t in tasks {
            t.abort();
        }
    }

    // ───────────── 票 133：默认输入被虚拟麦占用提醒 ─────────────

    struct TestStore(Mutex<Option<SavedDefaultInput>>);

    impl SavedDefaultInputStore for TestStore {
        fn load(&self) -> Option<SavedDefaultInput> {
            self.0.lock().unwrap().clone()
        }
        fn save(&self, saved: Option<&SavedDefaultInput>) {
            *self.0.lock().unwrap() = saved.cloned();
        }
    }

    type AutoRig = (
        Arc<PlatformPump>,
        Arc<Rec>,
        Arc<mock::MockDefaultInput>,
        Arc<StaticMeetingProbe>,
        Arc<TestStore>,
    );

    fn auto_cfg(enabled: bool) -> Config {
        auto_cfg_source(enabled, "system")
    }

    fn auto_cfg_source(enabled: bool, source: &str) -> Config {
        Config::from_value(serde_json::json!({
            "devices": {
                "auto_default_input": enabled,
                "virtual_mic_uid": "vmic",
                "virtual_mic": "同传箱麦克风"
            },
            "link": { "listen": { "source": source } }
        }))
        .expect("config")
    }

    fn saved_mic() -> SavedDefaultInput {
        SavedDefaultInput {
            uid: "mic".into(),
            name: "mic".into(),
        }
    }

    fn auto_rig(enabled: bool, saved: Option<SavedDefaultInput>) -> AutoRig {
        let (rig, _inv) = auto_rig_with_inventory(enabled, saved);
        rig
    }

    /// 同 [`auto_rig`]，额外给出可改写的设备清单句柄（模拟接管期间设备被拔）。
    fn auto_rig_with_inventory(
        enabled: bool,
        saved: Option<SavedDefaultInput>,
    ) -> (AutoRig, Shared) {
        let (svc, h) = mock::build();
        let devs = vec![
            dev("mic", true, Transport::BuiltIn),
            dev("vmic", true, Transport::Virtual),
            dev("spk", false, Transport::BuiltIn),
        ];
        let inv: Shared = Arc::new(Mutex::new(DeviceInventory {
            default_input: Some(DeviceId("mic".into())),
            default_output: Some(DeviceId("spk".into())),
            devices: devs,
        }));
        let rec = Arc::new(Rec::default());
        let probe = Arc::new(StaticMeetingProbe::default());
        let store = Arc::new(TestStore(Mutex::new(saved)));
        let i2 = Arc::clone(&inv);
        let pump = PlatformPump::new(
            svc.power.clone(),
            svc.idle.clone(),
            svc.screen_lock.clone(),
            Arc::new(move || Some(i2.lock().unwrap().clone())),
            &Config::default(),
            rec.clone(),
            Arc::new(RwLock::new(PreferredOutput::default())),
            Arc::new(crate::speak::outputs::SelfMonitorStatus::new(false)),
            Some(AutoDefaultDeps {
                port: h.default_input.clone(),
                store: store.clone(),
                probe: probe.clone(),
            }),
        );
        pump.configure_auto_default(&auto_cfg(enabled));
        ((pump, rec, h.default_input.clone(), probe, store), inv)
    }

    /// MIC-1：开关关着时一次都不读系统默认输入，也不判占用。
    #[test]
    fn mic1_flag_off_never_reads_or_watches_the_default_input() {
        let (p, rec, port, probe, _store) = auto_rig(false, Some(saved_mic()));
        port.set_current(Some(DeviceId("vmic".into())));
        probe.set(None, Some(false));
        for _ in 0..3 {
            p.poll_auto_default();
        }
        assert_eq!(port.ops(), 0, "关闭开关时不得读写系统默认输入");
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0, "也不判占用");
        assert_eq!(p.default_input_snap(), DefaultInputSnap::default());
        assert_eq!(
            *rec.default_input.lock().unwrap(),
            0,
            "没有提醒就不通知托盘"
        );
    }

    /// 票 133：听源不是 system（room/both）时，轮询一次都不读系统默认输入。
    #[test]
    fn mic1_listen_source_room_never_reads_or_watches_the_default_input() {
        let (p, rec, port, probe, _store) = auto_rig(true, Some(saved_mic()));
        port.set_current(Some(DeviceId("vmic".into())));
        probe.set(None, Some(false));
        p.configure_auto_default(&auto_cfg_source(true, "room"));
        for _ in 0..3 {
            p.poll_auto_default();
        }
        assert_eq!(port.ops(), 0, "听源不是 system 时不得读系统默认输入");
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0, "也不判占用");
        assert_eq!(p.default_input_snap(), DefaultInputSnap::default());
        assert_eq!(*rec.default_input.lock().unwrap(), 0);
    }

    /// MIC-2 / MIC-6：两次连续轮询才成立；通话中只报 Taken over，停采集后报 Stuck；
    /// 「恢复原输入」按记住的原麦还原并立即撤下提醒。
    #[test]
    fn mic2_two_consecutive_polls_gate_the_notice_and_restore_puts_it_back() {
        let (p, rec, port, probe, store) = auto_rig(true, Some(saved_mic()));
        port.set_current(Some(DeviceId("vmic".into())));
        probe.set(None, Some(true));
        p.poll_auto_default();
        assert_eq!(
            p.default_input_snap().state,
            DefaultInputState::Normal,
            "一次观测不提示（切换不闪横幅）"
        );
        p.poll_auto_default();
        assert_eq!(
            p.default_input_snap(),
            DefaultInputSnap {
                state: DefaultInputState::TakenOver,
                original: DefaultInputOriginal::Ready
            },
            "MIC-2：开关开、默认输入=虚拟麦 → 约 2.5 秒内出现，占用中只报 Taken over"
        );
        assert_eq!(
            *rec.default_input.lock().unwrap(),
            1,
            "状态变化才通知托盘刷新"
        );

        // 停止采集 → Stuck 同样要两次观测。
        probe.set(None, Some(false));
        p.poll_auto_default();
        assert_eq!(
            p.default_input_snap().state,
            DefaultInputState::TakenOver,
            "换态也要连续两次"
        );
        p.poll_auto_default();
        assert_eq!(p.default_input_snap().state, DefaultInputState::Stuck);

        // 一键恢复：走启动恢复同一套「按记录还原」。
        assert_eq!(p.restore_default_input(), DefaultInputRestore::Restored);
        assert_eq!(port.current(), Some(DeviceId("mic".into())));
        assert_eq!(port.sets(), vec![DeviceId("mic".into())]);
        assert!(store.load().is_none(), "还原成功后清记录");
        assert_eq!(
            p.default_input_snap(),
            DefaultInputSnap::default(),
            "还原后横幅与 HUD 行立即消失"
        );
    }

    /// 票 133：恢复写回失败必须保留接管状态与记录；后续设备批次仍把虚拟麦映射回原麦，只有成功才清占用。
    #[test]
    fn mic_restore_failure_keeps_occupation_for_later_device_batches() {
        let (p, _rec, port, _probe, store) = auto_rig(true, None);
        port.set_current(Some(DeviceId("mic".into())));
        p.auto_enter();
        assert_eq!(
            port.current(),
            Some(DeviceId("vmic".into())),
            "发言开始切到虚拟麦"
        );
        assert_eq!(store.load(), Some(saved_mic()));

        // 写回失败：默认输入仍是虚拟麦、记录还在、仍处于接管中。
        port.fail_next(true);
        assert_eq!(p.restore_default_input(), DefaultInputRestore::Failed);
        assert_eq!(port.current(), Some(DeviceId("vmic".into())));
        assert_eq!(store.load(), Some(saved_mic()), "失败保留记录");
        assert!(
            p.lock().auto.as_ref().is_some_and(|a| a.state.is_engaged()),
            "失败后仍算接管中，设备批次才按占用处理"
        );

        // 后续设备批次：系统默认输入读数还是虚拟麦，业务看到的必须是原麦。
        let inv = p.auto_adjust_inventory(DeviceInventory {
            default_input: Some(DeviceId("vmic".into())),
            default_output: Some(DeviceId("spk".into())),
            devices: vec![
                dev("mic", true, Transport::BuiltIn),
                dev("vmic", true, Transport::Virtual),
                dev("spk", false, Transport::BuiltIn),
            ],
        });
        assert_eq!(
            inv.default_input,
            Some(DeviceId("mic".into())),
            "不得把虚拟麦选成默认输入"
        );
        assert_eq!(store.load(), Some(saved_mic()), "记录只在成功时清");

        // 成功路径：写回原麦后才结束接管并清记录。
        assert_eq!(p.restore_default_input(), DefaultInputRestore::Restored);
        assert_eq!(port.current(), Some(DeviceId("mic".into())));
        assert!(store.load().is_none(), "成功后清记录");
        assert!(
            p.lock()
                .auto
                .as_ref()
                .is_some_and(|a| !a.state.is_engaged()),
            "成功后才结束接管"
        );
    }

    /// 接管期间原麦被拔：恢复失败也必须保留接管（engaged），否则后续设备批次会把虚拟麦
    /// 当成逻辑默认输入传给 `DeviceManager`。
    #[test]
    fn original_mic_unplugged_during_takeover_keeps_occupation() {
        let ((p, _rec, port, _probe, store), inv) = auto_rig_with_inventory(true, None);
        port.set_current(Some(DeviceId("mic".into())));
        p.auto_enter();
        assert_eq!(
            port.current(),
            Some(DeviceId("vmic".into())),
            "发言开始切到虚拟麦"
        );
        assert_eq!(store.load(), Some(saved_mic()));

        // 原麦被拔：清单里不再有它，系统默认输入仍是虚拟麦。
        {
            let mut i = inv.lock().unwrap();
            i.devices.retain(|d| d.id != DeviceId("mic".into()));
            i.default_input = Some(DeviceId("vmic".into()));
        }
        p.handle_batch(&DeviceBatch {
            added: Vec::new(),
            removed: vec![DeviceId("mic".into())],
            reappeared: Vec::new(),
            default_changed: None,
            snapshot: true,
        });

        assert_eq!(p.restore_default_input(), DefaultInputRestore::OriginalGone);
        assert!(
            p.lock().auto.as_ref().is_some_and(|a| a.state.is_engaged()),
            "原麦缺失也要保持接管，设备批次才继续按占用处理"
        );
        assert_eq!(store.load(), Some(saved_mic()), "记录保留，插回后可恢复");

        let adjusted = p.auto_adjust_inventory(DeviceInventory {
            default_input: Some(DeviceId("vmic".into())),
            default_output: Some(DeviceId("spk".into())),
            devices: vec![
                dev("mic2", true, Transport::BuiltIn),
                dev("vmic", true, Transport::Virtual),
                dev("spk", false, Transport::BuiltIn),
            ],
        });
        assert_ne!(
            adjusted.default_input,
            Some(DeviceId("vmic".into())),
            "不得把虚拟麦选成默认输入"
        );
    }

    /// MIC-2 防闪：一次观测后立刻切回，永远不会出现提醒。
    #[test]
    fn mic2_a_brief_switch_never_shows() {
        let (p, _rec, port, probe, _store) = auto_rig(true, Some(saved_mic()));
        port.set_current(Some(DeviceId("vmic".into())));
        probe.set(None, Some(false));
        p.poll_auto_default();
        port.set_current(Some(DeviceId("mic".into())));
        p.poll_auto_default();
        assert_eq!(p.default_input_snap(), DefaultInputSnap::default());
    }

    /// 恢复正常立即撤下，不等第二次观测——问题已消失还挂着提示是更坏的错。
    #[test]
    fn mic2_returning_to_the_original_mic_withdraws_at_once() {
        let (p, _rec, port, probe, _store) = auto_rig(true, Some(saved_mic()));
        port.set_current(Some(DeviceId("vmic".into())));
        probe.set(None, Some(true));
        p.poll_auto_default();
        p.poll_auto_default();
        assert_eq!(p.default_input_snap().state, DefaultInputState::TakenOver);
        port.set_current(Some(DeviceId("mic".into())));
        p.poll_auto_default();
        assert_eq!(
            p.default_input_snap(),
            DefaultInputSnap::default(),
            "一次观测到恢复正常就撤下"
        );
    }

    /// MIC-3：启动恢复已经把原麦放回去了 → 没有任何提醒。
    #[test]
    fn mic3_startup_recovery_leaves_no_notice() {
        let (p, rec, port, _probe, _store) = auto_rig(true, Some(saved_mic()));
        port.set_current(Some(DeviceId("vmic".into())));
        p.recover_auto_default();
        assert_eq!(
            port.current(),
            Some(DeviceId("mic".into())),
            "启动恢复按记录还原原麦"
        );
        p.poll_auto_default();
        p.poll_auto_default();
        assert_eq!(
            p.default_input_snap(),
            DefaultInputSnap::default(),
            "恢复后不再有提醒"
        );
        assert_eq!(*rec.default_input.lock().unwrap(), 0);
    }

    /// MIC-4：原麦已拔出 → 提醒仍成立，但 facts 说明只能去系统声音设置；恢复不猜别的设备，记录保留。
    #[test]
    fn mic4_original_gone_keeps_the_record_and_never_guesses() {
        let gone = SavedDefaultInput {
            uid: "gone".into(),
            name: "拔掉的麦克风".into(),
        };
        let (p, _rec, port, probe, store) = auto_rig(true, Some(gone.clone()));
        port.set_current(Some(DeviceId("vmic".into())));
        probe.set(None, Some(false));
        p.poll_auto_default();
        p.poll_auto_default();
        let snap = p.default_input_snap();
        assert_eq!(snap.state, DefaultInputState::Stuck);
        assert_eq!(
            snap.original,
            DefaultInputOriginal::Gone,
            "原麦不在清单里：文案改说去系统声音设置"
        );
        assert_eq!(p.restore_default_input(), DefaultInputRestore::OriginalGone);
        assert!(port.sets().is_empty(), "找不到原麦就不猜别的设备");
        assert_eq!(store.load(), Some(gone), "记录保留，插回来还能用");
    }

    /// MIC-4：从未记下原麦（用户自己把默认输入设成虚拟麦）→ 同样只能去系统声音设置。
    #[test]
    fn mic4_without_a_record_the_hud_says_the_original_is_unknown() {
        let (p, _rec, port, probe, _store) = auto_rig(true, None);
        port.set_current(Some(DeviceId("vmic".into())));
        probe.set(None, Some(false));
        p.poll_auto_default();
        p.poll_auto_default();
        assert_eq!(p.default_input_snap().state, DefaultInputState::Stuck);
        assert_eq!(
            p.default_input_snap().original,
            DefaultInputOriginal::Unknown,
            "从未记下原麦：文案说去系统声音设置重选"
        );
        assert_eq!(p.restore_default_input(), DefaultInputRestore::OriginalGone);
        assert!(port.sets().is_empty());
    }

    /// 读不到占用状态（`None`）按「占用中」处理：宁可只给安静 HUD 行，不误弹横幅。
    #[test]
    fn mic8_unreadable_in_use_falls_back_to_the_quiet_state() {
        let (p, _rec, port, probe, _store) = auto_rig(true, Some(saved_mic()));
        port.set_current(Some(DeviceId("vmic".into())));
        probe.set(None, None);
        p.poll_auto_default();
        p.poll_auto_default();
        assert_eq!(
            p.default_input_snap().state,
            DefaultInputState::TakenOver,
            "读不到占用 → 不判 Stuck（不弹横幅）"
        );
    }

    #[test]
    fn config_mic_uid_change_triggers_mic_switch_hook() {
        let (p, _rec, _inv, _h) = rig(vec![
            dev("mic-a", true, Transport::BuiltIn),
            dev("mic-b", true, Transport::BuiltIn),
            dev("out", false, Transport::BuiltIn),
        ]);
        let switched: Arc<Mutex<Vec<Option<DeviceId>>>> = Arc::default();
        let s2 = Arc::clone(&switched);
        p.on_mic_switch(Arc::new(move |d| s2.lock().unwrap().push(d)));

        let mut v = Config::default().as_value().clone();
        v["devices"]["mic_uid"] = serde_json::json!("mic-b");
        PlatformLifecycle::new(Arc::clone(&p)).configure(&Config::from_value(v).unwrap());

        assert_eq!(
            &*switched.lock().unwrap(),
            &[Some(DeviceId("mic-b".into()))],
            "changing devices.mic_uid in config must switch active mic capture"
        );
    }
}
