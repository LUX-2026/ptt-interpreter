//! 组合根（W7）：把旁听 actor、发言运行时、TTS 引擎链、翻译路由器、平台事件、事件出口接成一个整体。
//!
//! `lib.rs`（Tauri 进程）与集成测试（`tests/e2e_wiring.rs`）**共用这一条装配路径**——测试里只换最外层依赖
//! （mock 平台、fake 识别/VAD、本地 wiremock 翻译接口、记录用的事件出口），不换内部接线。
//!
//! 装配顺序（Services 是只读共享体，所以所有“晚于它才存在”的东西走槽位后绑定）：
//! 1. 旁听 actor（采集→VAD→识别→翻译→字幕）→ 链路句柄；
//! 2. TTS 装配（引擎降级链）、翻译路由器（按配置建全部后端）；
//! 3. 发言运行时（actor + 热键 + 通知泵 + 快捷短语预翻译）：虚拟麦出口 = `GatedOutput(PcmSink)`，演练标志取 `Services::rehearsal`；
//! 4. `FanOutPipeline[旁听, 发言, TTS 生命周期, 路由器生命周期, 平台生命周期]` 注入 `Services`，建 `AppState`；
//! 5. 绑定：旁听回灌/事件出口、发言事件、路由器事件、平台事件泵；旁听↔发言的 `PeerBus`；平台事件订阅一次。

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Instant;

use ptt_core::{Config, Direction, ErrorCode, Event};
use ptt_platform::power_logic::DegradeStep;
use ptt_platform::{NetworkPath, PlatformServices};
use ptt_translate::router::RouterEvent;
use tokio::task::JoinHandle;

use super::cloud::{
    CloudLeg, CloudLegSlot, CloudLifecycle, CloudPersistSink, CloudSlotBinder, CloudSpeakSink,
    CloudWiring,
};
use super::link::{LinkRuntime, LocalListenSink};
use super::llm::{LlmEvents, LlmHub, LlmLifecycle};
use super::mic_wiring::{MicPump, MicSink};
use super::pass_wiring::{MicArbiter, PassLifecycle, PassPoller};
use super::pipeline::{FanOutPipeline, PipelineHandle};
use super::platform_events::{DeviceFeed, PlatformLifecycle, PlatformPump, PumpSink};
use super::speak_wiring::{
    bind_peer, speak_cfg_of, AppSpeakEvents, LazyCutter, SpeakEventsSlot, SpeakPipeline,
};
use super::tts_wiring::{TtsHub, TtsLayout, TtsLifecycle};
use super::Services;
use crate::ipc::{AppState, Outbound};
use crate::ipc_events as ev;
use crate::listen::glue::{AppFeedback, AppSink, ApplySend, OutSend};
use crate::listen::ports::{
    AsrFactory, CloudAudioSlot, FeedbackSlot, ListenSink, ListenVoice, SinkSlot, SpeakerTagger,
    VadFactory,
};
use crate::listen::voice::EngineListenVoice;
use crate::listen::{ListenDeps, ListenPipeline};
use crate::quick_hotkeys::{SceneHotkeys, SceneHotkeysPipeline, SceneKey, SceneKeyHost};
use crate::speak::gate::EchoGate;
use crate::speak::outputs::{GatedOutput, OutputStats};
use crate::speak::passthrough::{
    IdleFloor, LevelMeter, LevelsPump, MeteredSink, PassController, PassEngine, PassState,
};
use crate::speak::ports::VirtualMicSink;
use crate::speak::quick_speak::QuickSpeak;
use crate::speak::runtime::{RuntimeDeps, SpeakRuntime};
use crate::speak::vmic::PcmSink;
use crate::speak::{Input, MonotonicClock};

/// `audio_levels` 轮询周期（略大于 125ms 的最小发送间隔，保证 ≤8Hz，同时推进 `mic_voiced` 下沿）。
const LEVELS_POLL_EVERY: std::time::Duration = std::time::Duration::from_millis(130);

/// 事件出口（生产 = Tauri 广播 + 托盘刷新；测试 = 收集）。
#[derive(Clone)]
pub struct Emit {
    pub applied: ApplySend,
    pub out: OutSend,
}

/// 外层可替换的引擎依赖。
pub struct Engines {
    /// 识别引擎工厂（旁听与发言共用；模型第一次用到时才加载）。
    pub asr: Arc<dyn AsrFactory>,
    pub vad: Arc<dyn VadFactory>,
    /// 草稿（流式）识别工厂（`None` = 无草稿通道）；是否启用见 [`tune_snapshot`]。
    pub draft: Option<Arc<dyn crate::listen::ports::DraftFactory>>,
    /// 运行时调参（识别线程数/草稿开关/发言识别预加载）：引擎工厂先于 `AppState` 构造，装配完成后由 `compose` 绑定。
    pub tune: Arc<crate::listen::draft::RuntimeTune>,
    pub tagger: Option<Arc<dyn SpeakerTagger>>,
    /// 旁听朗读后端覆盖（仅测试注入替身）；`None` = 生产默认 `listen::voice::EngineListenVoice`（T-0056）。
    pub listen_voice: Option<Arc<dyn ListenVoice>>,
    /// 虚拟麦写入端打开器（`platform::vmic_opener()`；测试换 fake）。
    pub vmic: Arc<dyn ptt_platform::VirtualMicOpener>,
    /// 自己耳机（`devices.tts_out` 指定设备；未指定 = 系统默认输出）写入端打开器（`platform::headphone_opener()`；测试换 fake）：
    /// 旁听朗读与演练耳机监听共用。
    pub headphone: Arc<dyn ptt_platform::VirtualMicOpener>,
    /// 朗读输出偏好（与 `headphone` 共享）：配置快照变更时由 `PlatformLifecycle::configure` 更新，写入端即时读取。
    pub headphone_pref: Arc<std::sync::RwLock<crate::speak::vmic::PreferredOutput>>,
    /// 云端腿连接器工厂（仅测试注入假传输；`None` = 生产 Gemini WebSocket，卡 04b）。
    pub cloud_connector: Option<super::cloud::ConnectorMaker>,
}

pub struct RootDeps<'a> {
    pub services: Services,
    pub platform: &'a PlatformServices,
    pub engines: Engines,
    pub device_feed: DeviceFeed,
    pub tts: TtsLayout,
    /// 本机硬件（芯片/内存/系统版本）：与配置一起决定是否启用克隆声（`clone_policy::decide`，X-01）。
    /// 生产传 `ipc_auto::hardware()` 的真实读数；集成测试可传 Apple/Intel、不同内存来覆盖各档。
    pub hardware: ptt_capability::HardwareInfo,
    pub emit: Emit,
    pub rt: tokio::runtime::Handle,
}

/// 装配产物。
pub struct Root {
    pub state: AppState,
    pub llm: Arc<LlmHub>,
    pub tts: Arc<TtsHub>,
    pub pump: Arc<PlatformPump>,
    /// 发言运行时；热键配置非法等原因启动失败时为 None（命令层返回 `unavailable:speak`，
    /// 旁听/直通/麦克风采集照常——C-03）。
    pub speak: Option<Arc<SpeakRuntime>>,
    /// 发言侧事件出口（app 层装配末尾注入「热键自动开运行」的写配置出口，票 10）。
    pub speak_events: Arc<AppSpeakEvents>,
    /// 提示音耳机守卫（N-367，票 71）：app 层装配末尾注入「输出不是耳机 → 关提示音 + Toast」的出口；
    /// 组合根无 `AppHandle`，与 `set_run_enable` 同一套迟注入。
    pub cue_block: Arc<Mutex<Option<crate::speak::cue::CueBlockHook>>>,
    /// 双同传方案端口的本地腿（ADR-0020 B0）：两个方向各一个；云端腿见 `cloud`。
    pub link: Arc<LinkRuntime>,
    /// 旁听方向云端腿槽（卡 04b / 票 10）：运行中按配置热重建；本地方案时槽为空。
    pub cloud: Arc<CloudLegSlot>,
    /// 发言方向云端腿槽（15b / 票 10）：独立反向会话；未启用/配置不合法时槽为空。
    pub cloud_speak: Arc<CloudLegSlot>,
    /// 麦克风采集泵（C-03 起与 `speak` 解耦：发言运行时缺失时仍然装配，供直通与自我识别使用）。
    pub mic: Option<Arc<MicPump>>,
    pub listen: Arc<ListenPipeline>,
    /// 虚拟麦出口的计数（演练门控/诊断；测试断言“演练中 0 次真实写入”）。
    pub output_stats: Arc<OutputStats>,
    /// 场景热键（`hotkeys.scene_next` 与 `scenes[].hotkey`，T-0048）。
    pub scene_keys: Arc<SceneHotkeys>,
    /// 原声直通控制器与引擎（U7）。
    pub passthrough: Arc<PassController>,
    /// 「我」的本地识别（记录开 + 不翻译时旁路识别用户自己的话，G07/D58⑤）。
    pub self_rec: Arc<super::self_rec::SelfRecognizer>,
    pass_engine: Arc<PassEngine>,
    idle_floor: Arc<IdleFloor>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

// ───────────── 槽位 ─────────────

#[derive(Default)]
struct PumpSinkSlot(RwLock<Option<Arc<dyn PumpSink>>>);

impl PumpSinkSlot {
    fn bind(&self, s: Arc<dyn PumpSink>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Some(s);
    }
    fn get(&self) -> Option<Arc<dyn PumpSink>> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl PumpSink for PumpSinkSlot {
    fn core_event(&self, e: Event) {
        if let Some(s) = self.get() {
            s.core_event(e);
        }
    }
    fn error(&self, code: ErrorCode, tag: &'static str) {
        if let Some(s) = self.get() {
            s.error(code, tag);
        }
    }
    fn power_note(&self, kind: &'static str, value: &'static str) {
        if let Some(s) = self.get() {
            s.power_note(kind, value);
        }
    }
    fn perm_changed(&self, kind: &'static str, state: &'static str) {
        if let Some(s) = self.get() {
            s.perm_changed(kind, state);
        }
    }
    fn system_audio_perm_changed(&self, granted: bool) {
        if let Some(s) = self.get() {
            s.system_audio_perm_changed(granted);
        }
    }
    fn device_changed(
        &self,
        added: Vec<String>,
        removed: Vec<String>,
        default_in: Option<String>,
        default_out: Option<String>,
    ) {
        if let Some(s) = self.get() {
            s.device_changed(added, removed, default_in, default_out);
        }
    }
    fn listen_tts_paused(&self, paused: bool) {
        if let Some(s) = self.get() {
            s.listen_tts_paused(paused);
        }
    }
    fn listen_tts_pause_reason(&self, reason: &'static str, on: bool) {
        if let Some(s) = self.get() {
            s.listen_tts_pause_reason(reason, on);
        }
    }
    fn network(&self, p: &NetworkPath) {
        if let Some(s) = self.get() {
            s.network(p);
        }
    }
    fn checkpoint(&self) {
        if let Some(s) = self.get() {
            s.checkpoint();
        }
    }
    fn thermal_steps(&self, degraded: &[DegradeStep], restored: &[DegradeStep]) {
        if let Some(s) = self.get() {
            s.thermal_steps(degraded, restored);
        }
    }
    fn listen_fault_pause(&self, reason: &'static str) {
        if let Some(s) = self.get() {
            s.listen_fault_pause(reason);
        }
    }
    fn waking(&self, on: bool) {
        if let Some(s) = self.get() {
            s.waking(on);
        }
    }
    fn periodic(&self) {
        if let Some(s) = self.get() {
            s.periodic();
        }
    }
    fn presence_tick(&self, idle_seconds: Option<u64>, locked: bool) {
        if let Some(s) = self.get() {
            s.presence_tick(idle_seconds, locked);
        }
    }
    fn presence_sleep(&self) {
        if let Some(s) = self.get() {
            s.presence_sleep();
        }
    }
    fn presence_wake(&self) {
        if let Some(s) = self.get() {
            s.presence_wake();
        }
    }
    fn default_input_changed(&self) {
        if let Some(s) = self.get() {
            s.default_input_changed();
        }
    }
}

// ───────────── 生产 glue ─────────────

/// 麦克风泵的出口：帧 → 发言 actor 的 `Input::MicFrame`（采集与否由 actor 自己分流：未采集只进前导环，N-050）；
/// 开麦失败 → 错误事件 + 取消当前句（别让界面一直“录音中”）。
struct SpeakMicSink {
    /// 发言运行时；热键配置非法等导致启动失败时为 None（C-03：此时麦克风泵/直通仍要活着）。
    rt: Option<Arc<SpeakRuntime>>,
    events: Arc<SpeakEventsSlot>,
    /// 同一错误 5 秒内只报一次。
    throttle: super::mic_wiring::ErrorThrottle,
    /// 原声直通：每一帧都先给它（不经 EchoGate、不进识别缓冲，spec/audio-pipeline §14.3/4）。
    pass: Arc<PassEngine>,
    /// 旁路本地识别（记录开 + 不翻译才启用，内部自行门控；直通之后才投递，不影响送出延迟）。
    self_rec: Arc<super::self_rec::SelfRecognizer>,
    ctrl: Arc<PassController>,
}

impl MicSink for SpeakMicSink {
    fn frame(&self, f: &ptt_platform::AudioFrame) {
        self.pass.on_frame(f);
        self.self_rec.on_frame(f);
        // 采集与否由 actor 自己判断：未采集时 `on_mic_frame` 只把帧留在有界前导环（N-050，首字不丢）；
        // 不能在这里按“actor 正在采集”丢帧，否则直通常开时按键前的帧到不了前导环。
        if let Some(rt) = &self.rt {
            rt.handle.send(Input::MicFrame {
                // 采集帧已是 `Arc<[f32]>`：只克隆引用，少一次整段复制（actor 每帧仍要 downmix）。
                samples: Arc::clone(&f.samples),
                sample_rate: f.sample_rate,
                channels: f.channels,
            });
        }
    }
    fn failed(&self, code: ErrorCode, tag: &'static str) {
        use crate::speak::events::SpeakEvents;
        // 开不了麦：直通关闭并给出原因（设备/权限变化或改直通设置后重试）；不影响按键发言的原有处理。
        if matches!(code, ErrorCode::PermMic | ErrorCode::NoInputDevice) {
            self.ctrl.set_mic_ok(false);
        }
        // 同一错误 5 秒内不重复弹（toggle/live 下开麦持续失败，每按一次键都会再失败）；取消当前句照常做。
        if self.throttle.allow(code, tag) {
            self.events.error(code, tag);
        }
        if let Some(rt) = &self.rt {
            rt.handle.send(Input::Cancel);
        }
    }
}

/// 同传箱麦克风是否已安装（票 16）：`Installing`（装完未重启）也算“还没好”，下次真要发送仍出安装卡。
fn virtual_mic_present(vmic: &dyn ptt_platform::VirtualMicProvider) -> bool {
    vmic.guide_state().is_ready()
}

/// 把探测结果灌进发言状态机（前置门的事实源，票 16）。只更新事实，不自动补发被拦下的句子。
fn push_virtual_mic_ready(
    handle: &crate::speak::SpeakHandle,
    vmic: &dyn ptt_platform::VirtualMicProvider,
) {
    handle.send(Input::External(Box::new(
        ptt_core::Event::VirtualMicReady {
            ready: virtual_mic_present(vmic),
        },
    )));
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// 平台事件泵的出口：转给两条链路的状态机、翻译路由器与 IPC。
struct AppPumpSink {
    state: AppState,
    emit: Emit,
    llm: Arc<LlmHub>,
    banner_probe: Arc<crate::quick_banner::SystemBannerProbe>,
}

/// 后台线程里重新探测缺项横幅（探测会读权限/设备/磁盘，不占事件泵与 UI 线程）。
fn refresh_banner_in_background(
    state: &AppState,
    probe: &Arc<crate::quick_banner::SystemBannerProbe>,
) {
    let (state, probe) = (state.clone(), Arc::clone(probe));
    std::thread::spawn(move || {
        probe.refresh(state.services());
    });
}

/// 权限/设备事件后：后台重算入口事实（pending/done、pack_notice），`done` 由 false→true 时补起旁听，
/// 再按最新事实刷新缺项横幅。探测/建管线都可能阻塞，统一放后台线程（与启动路径同一个 `refresh_entry_core`）。
/// `done=true` 只表示四项地基全通（采集闸的放行条件）；第 2 步授权后其余三项未通时 `done` 仍 false，不会起旁听。
fn refresh_entry_in_background(
    state: &AppState,
    emit: &Emit,
    probe: &Arc<crate::quick_banner::SystemBannerProbe>,
) {
    refresh_entry_in_background_with(state, emit, probe, true);
}

/// `allow_done_downgrade=false` 见 `crate::refresh_entry_core_with`：发言模式变化只补齐 `done`，不撤销。
fn refresh_entry_in_background_with(
    state: &AppState,
    emit: &Emit,
    probe: &Arc<crate::quick_banner::SystemBannerProbe>,
    allow_done_downgrade: bool,
) {
    let (state, emit, probe) = (state.clone(), emit.clone(), Arc::clone(probe));
    std::thread::spawn(move || {
        let pending_before = state.services().config.onboarding_pending();
        let done_up = crate::refresh_entry_core_with(state.services(), allow_done_downgrade);
        let pending_changed = state.services().config.onboarding_pending() != pending_before;
        let booted = done_up.then(|| state.listen_boot());
        // 先刷新横幅，`emit.applied` 构建的托盘快照才读到新横幅与新的 `onboarding.done`。
        probe.refresh(state.services());
        if let Some(applied) = booted {
            (emit.applied)(&applied);
        } else if pending_changed {
            // pending 变化会改变托盘角标；横幅没变时 `set_banner` 不会触发发布，这里补一次。
            (emit.applied)(&state.dispatch_none());
        }
    });
}

/// 有效发言模式变化后的统一收尾：先发 `speak_mode_state`，再按新配置重算入口状态与缺项横幅。
/// `off` 时麦克风不再是必需项（票 132 PERM-7）：不重算的话完成标记、缺项横幅与托盘角标会停在旧模式。
fn on_speak_mode_changed(
    state: &AppState,
    emit: &Emit,
    probe: &Arc<crate::quick_banner::SystemBannerProbe>,
    d: crate::ipc_events::SpeakModeStateData,
) {
    (emit.out)(&state.ui_out(ptt_core::Chain::Speak, |env| {
        ev::speak_mode_state_event(env, d)
    }));
    // 换模式不是环境变化：`done` 只补齐不撤销（见 `refresh_entry_core_with`）。
    refresh_entry_in_background_with(state, emit, probe, false);
}

impl AppPumpSink {
    fn out(&self, o: &crate::ipc::Outbound) {
        (self.emit.out)(o);
    }
    /// GD-2：有字幕窗 → 字幕窗；只听 → 系统通知；都没有 → 菜单栏留痕。
    fn receipt_lane(&self) -> crate::ipc::ReceiptLane {
        let overlay_visible = self
            .state
            .services()
            .quick
            .host()
            .is_some_and(|h| h.overlay_visible());
        let listening = self.state.tray_inputs().listen == crate::tray::ListenMode::On;
        crate::ipc::receipt_lane(overlay_visible, listening)
    }
    fn emit_presence(&self, applied: crate::ipc::Applied) {
        (self.emit.applied)(&applied);
    }
}

impl PumpSink for AppPumpSink {
    fn presence_tick(&self, idle_seconds: Option<u64>, locked: bool) {
        if let Some(a) = self.state.tick_presence_stop(
            crate::ipc::now_ms(),
            idle_seconds,
            locked,
            self.receipt_lane(),
        ) {
            self.emit_presence(a);
        }
    }
    fn presence_sleep(&self) {
        if let Some(a) = self
            .state
            .presence_sleep(crate::ipc::now_ms(), self.receipt_lane())
        {
            self.emit_presence(a);
        }
    }
    fn presence_wake(&self) {
        if let Some(a) = self.state.presence_wake(self.receipt_lane()) {
            if !a.events.is_empty() {
                self.emit_presence(a);
            }
        }
    }
    fn waking(&self, on: bool) {
        // 变化时 `QuickService` 自己通知聚合状态（→ `tray_state` 合并发布）。
        self.state.services().quick.set_waking(on);
    }
    fn listen_fault_pause(&self, reason: &'static str) {
        // 只暂停正在跑的旁听；用户已暂停/已关闭的不动（也不改成“系统暂停”，免得被自动修复误恢复）。
        if self.state.tray_inputs().listen != crate::tray::ListenMode::On {
            return;
        }
        if let Ok(a) = self.state.listen_pause_by_system() {
            tracing::warn!(target: "ptt::platform", reason, "listen paused by system fault");
            (self.emit.applied)(&a);
        }
    }
    fn core_event(&self, e: Event) {
        let a = self.state.broadcast_event(e);
        (self.emit.applied)(&a);
    }
    fn error(&self, code: ErrorCode, tag: &'static str) {
        self.out(&self.state.error_out(code, Some(tag)));
    }
    fn power_note(&self, kind: &'static str, value: &'static str) {
        self.out(
            &self
                .state
                .global_out(|env| ev::power_note_event(env, kind, value)),
        );
        // 系统唤醒（`value` 固定标签 "wake"；"recovering" 是恢复中提示，不触发）：等设备稳定后静默自测一次（G27）。
        if kind == "wake" && value == "wake" {
            if let Some(t) = self.state.services().auto_selftest.get() {
                t.post(crate::selftest::trigger::Source::Wake);
            }
        }
    }
    fn system_audio_perm_changed(&self, granted: bool) {
        // #163：听 actor 在后台重读证据；不重建采集。
        self.state
            .services()
            .pipeline
            .system_audio_perm_changed(granted);
    }
    fn perm_changed(&self, kind: &'static str, state: &'static str) {
        self.out(
            &self
                .state
                .global_out(|env| ev::perm_changed_event(env, kind, state)),
        );
        if let Some(p) = self.state.services().passthrough.get() {
            p.rearm();
        }
        refresh_entry_in_background(&self.state, &self.emit, &self.banner_probe);
    }
    fn device_changed(
        &self,
        added: Vec<String>,
        removed: Vec<String>,
        default_in: Option<String>,
        default_out: Option<String>,
    ) {
        self.out(&self.state.global_out(|env| {
            ev::device_changed_event(env, added, removed, default_in, default_out)
        }));
        // 设备变化（去抖 3 秒）→ 静默自测一次（G27）。
        if let Some(t) = self.state.services().auto_selftest.get() {
            t.post(crate::selftest::trigger::Source::Device);
        }
        // 装好/拔掉虚拟麦克风会增删设备：顺带复查缺项横幅，并让原声直通重试（之前的 no_vmic/no_mic 可能已修好）。
        if let Some(p) = self.state.services().passthrough.get() {
            p.rearm();
        }
        // 票 16：装好/拔掉虚拟麦后同步前置门事实；装好但未重启时 `Installing` 仍按“没好”处理。
        if let Some(rt) = self.state.services().speak.get() {
            push_virtual_mic_ready(&rt.handle, self.banner_probe.vmic.as_ref());
        }
        refresh_entry_in_background(&self.state, &self.emit, &self.banner_probe);
    }
    fn listen_tts_paused(&self, paused: bool) {
        self.state.listen_tts_paused(paused);
    }
    fn listen_tts_pause_reason(&self, reason: &'static str, on: bool) {
        self.state.listen_tts_pause_reason(reason, on);
    }
    fn network(&self, p: &NetworkPath) {
        self.llm.on_network_path(p);
    }
    fn checkpoint(&self) {
        self.state.tick_heartbeat(now_unix_ms());
    }
    fn periodic(&self) {
        self.llm.poll_breaker();
    }
    /// 票 133：默认输入占用提醒变化 → 刷新 `tray_state`（HUD 行与一次性横幅都读它）。
    fn default_input_changed(&self) {
        self.state.services().quick.notify_changed();
    }
    /// 热降级执行方（V2-13）：草稿识别与 ASR 档位目前没有可降级的实现
    /// （无流式草稿识别、ASR 单模型），只记日志，见后续评估。
    fn thermal_steps(&self, degraded: &[DegradeStep], restored: &[DegradeStep]) {
        tracing::info!(target: "ptt::app", count = degraded.len(), "thermal degrade steps applied");
        tracing::info!(target: "ptt::app", count = restored.len(), "thermal degrade steps restored");
    }
}

/// 翻译路由器的出口：`BackendSwitched`/`BudgetExceeded` 喂两条链路的状态机，用量变化发 `usage_update`（5 秒节流）。
struct AppLlmEvents {
    state: AppState,
    emit: Emit,
    last_usage: Mutex<Option<Instant>>,
}

impl AppLlmEvents {
    fn usage(&self) {
        (self.emit.out)(&self.state.usage_update_event());
    }
}

impl LlmEvents for AppLlmEvents {
    fn router_event(&self, e: RouterEvent) {
        match e {
            RouterEvent::BackendSwitched { task, from, to, .. } => {
                let a = self.state.broadcast_event(Event::BackendSwitched {
                    task: task.as_str().to_string(),
                    from,
                    to,
                });
                (self.emit.applied)(&a);
            }
            // N-027：熔断打开/恢复回灌状态机（`breaker_open` 指示 + 前端 `llm_status`），此前生产环境从未发送。
            RouterEvent::BreakerChanged { open } => {
                let a = self.state.broadcast_event(Event::BreakerChanged { open });
                (self.emit.applied)(&a);
            }
            RouterEvent::BudgetWarn { .. } => self.usage(),
            RouterEvent::BudgetExceeded { scope } => {
                use ptt_core::state::BudgetScope as S;
                use ptt_translate::budget::Scope;
                let a = self.state.broadcast_event(Event::BudgetExceeded {
                    scope: match scope {
                        Scope::Daily => S::Daily,
                        Scope::Monthly => S::Monthly,
                    },
                });
                (self.emit.applied)(&a);
                self.usage();
            }
        }
    }

    fn usage_changed(&self) {
        let mut last = self
            .last_usage
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(5)) {
            return;
        }
        *last = Some(Instant::now());
        drop(last);
        self.usage();
    }
}

/// 场景热键的宿主：按键触发 → `AppState` 的场景操作；注册失败 → `E_HOTKEY_CONFLICT` 全局错误事件。
struct AppSceneKeys {
    state: AppState,
    emit: Emit,
}

impl SceneKeyHost for AppSceneKeys {
    fn trigger(&self, key: SceneKey) {
        // 会中四键（W-01）与菜单/工具条同走 `quick_run`（行为、撤销、最近使用一致），并把白话反馈发给前端。
        let by_id = |id: &str| {
            let r = self.state.quick_run(id, None);
            if let Some(t) = r.result.toast.clone() {
                (self.emit.out)(&Outbound::QuickToast(t));
            }
            Ok(r)
        };
        if key == SceneKey::SpeakMode {
            // 发言模式三态循环 不翻译→A→B→不翻译（U7b；V2 G01）：写配置后白话提示当前模式；事件 `speak_mode_state` 由配置变化触发。
            match self.state.speak_mode_toggle() {
                Ok((d, applied)) => {
                    let key = match d.mode.as_str() {
                        "auto" => "quick.toast.speak_mode_auto",
                        "off" => "quick.toast.speak_mode_off",
                        _ => "quick.toast.speak_mode_hold",
                    };
                    let text = crate::tray::text(key);
                    if let Some(t) = crate::quick::QuickResult::ok_toast(text, None).toast {
                        (self.emit.out)(&Outbound::QuickToast(t));
                    }
                    (self.emit.applied)(&applied);
                }
                Err(_) => tracing::warn!(target: "ptt::app", "speak mode hotkey failed"),
            }
            return;
        }
        let run = match key {
            SceneKey::SpeakMode => return,
            SceneKey::Next => self.state.scene_next(),
            SceneKey::Scene(id) => Ok(self.state.quick_run(&format!("scene.{id}"), None)),
            SceneKey::ToggleOverlay => by_id("cmd.overlay.toggle"),
            SceneKey::PauseListen => by_id("cmd.listen.pause_toggle"),
            SceneKey::UnlockOverlay => by_id("cmd.overlay.unlock"),
            SceneKey::ReadLatest => by_id("cmd.read_latest"),
            SceneKey::FocusOverlay => by_id("cmd.overlay.focus"),
            SceneKey::Mute => by_id("cmd.speak.mute_toggle"),
        };
        match run {
            Ok(r) => (self.emit.applied)(&r.applied),
            Err(e) => {
                let _ = e;
                tracing::warn!(target: "ptt::app", "scene hotkey failed");
            }
        }
    }

    fn failed(&self, name: &str) {
        (self.emit.out)(
            &self
                .state
                .error_out(ErrorCode::HotkeyConflict, Some(&format!("hotkey:{name}"))),
        );
    }
}

/// 调参快照（spec/audio-pipeline/01 §2a/§2b/§2c/§2d；纯读，开始旁听时与创建识别引擎、预加载时各取一次）：
/// - 旁听识别线程：当前档位（手动覆盖优先；有可用基准缓存取实测，否则硬件预计）为 A → 初始 4，其余 2；
/// - 发言识别线程：非 C 档且内存 ≥12GB → `clamp(核数/2,2,4)`，其余（C 档、8GB 机器、档位未知）2（保守）；
/// - TTS 线程：`clamp(核数,2,8)`；
/// - `perf.threads=auto` 且物理核 ≥8 时按「推理总预算与让位」收缩（TTS → 4、ASR → 各 2，`thread_plan`）；
///   `perf.threads` 为整数时两个 ASR 角色都取它，预算不参与；
/// - 固定语种：发言取 `lang.mine`、旁听取 `lang.peer`（按句判语种/对方多语言 → auto）；
/// - 草稿通道：`listen.draft_asr` 为 `on`/`off` 直接取；`auto` 看 `capability_report.perf_defaults.draft_asr`（识别相关实测）
///   且 `perf.draft_asr≠false`；
/// - 发言识别预加载：A/B 档（省内存模式下改为按下发言键时预加载，见 `asr_hub`）；
/// - 省内存模式：`perf.asr_share` `on`/`off` 直接取，`auto` = C 档。
pub fn tune_snapshot(
    svc: &Services,
    hw: &ptt_capability::HardwareInfo,
) -> crate::listen::draft::Tune {
    let cfg = svc.config.get();
    let rules = ptt_capability::TierRules::from_config(&cfg);
    let now = u64::try_from(crate::ipc::now_ms()).unwrap_or(0);
    let rec = svc.bench.cached();
    let rep = crate::ipc_auto::build_capability_report_cached(
        hw,
        &rules,
        cfg.get_str("perf.tier_override"),
        rec.as_ref(),
        now,
    );
    let tier = rep.tier.as_deref();
    let auto_draft = rep.perf_defaults.is_some_and(|p| p.draft_asr)
        && cfg.get_bool("perf.draft_asr").unwrap_or(true);
    tune_of(&cfg, tier, hw.cores, hw.ram_gb(), auto_draft)
}

/// [`tune_snapshot`] 的纯函数部分（档位/硬件/配置 → 调参），便于单测每条取值规则。
pub fn tune_of(
    cfg: &ptt_core::Config,
    tier: Option<&str>,
    cores: u32,
    ram_gb: f64,
    auto_draft: bool,
) -> crate::listen::draft::Tune {
    let draft_enabled = match cfg.get_str("listen.draft_asr") {
        Some("on") => true,
        Some("off") => false,
        _ => auto_draft,
    };
    let punctuation = cfg.get_bool("listen.punctuation").unwrap_or(true);
    let (listen_threads, speak_threads, tts_threads) =
        thread_plan(cfg, tier, cores, ram_gb, draft_enabled, punctuation);
    let share = match cfg.get_str("perf.asr_share") {
        Some("on") => true,
        Some("off") => false,
        _ => tier == Some("C"),
    };
    // 语种：按句判语种 → 两边 auto；旁听另需“对方常用语言”为空（多语言会议不能固定）。
    let per_sentence = cfg.get_bool("lang.per_sentence").unwrap_or(false);
    let peer_multi = cfg
        .get("lang.peer_common")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let fixed = |path: &str| {
        cfg.get_str(path)
            .and_then(ptt_asr::sense_voice_lang)
            .filter(|_| !per_sentence)
    };
    // 发言增量识别：on/off 直接取；auto = A/B 档且未开省内存共享（共享识别器时后台识别会和旁听排队，收益被抵消）。
    let incremental_asr = match cfg.get_str("speak.incremental_asr") {
        Some("on") => true,
        Some("off") => false,
        _ => matches!(tier, Some("A" | "B")) && !share,
    };
    crate::listen::draft::Tune {
        incremental_asr,
        punctuation,
        use_itn: cfg.get_bool("listen.use_itn").unwrap_or(true),
        asr_threads: listen_threads,
        speak_asr_threads: speak_threads,
        tts_threads,
        listen_lang: fixed("lang.peer").filter(|_| !peer_multi),
        speak_lang: fixed("lang.mine"),
        draft_enabled,
        preload_speak_asr: matches!(tier, Some("A" | "B")) && !share,
        asr_share: share,
        idle_unload_min: cfg
            .get_i64("perf.idle_unload_min")
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(10),
    }
}

/// 一次算完全部推理线程数（旁听 / 发言 / TTS），是线程预算的唯一实现点
/// （spec/audio-pipeline/01b §2b「推理总预算与让位」）。
///
/// 初始分配同档位规则；`perf.threads=auto` 且物理核 ≥ 8 时按两档让位，总额 ≤ 物理核即停：
/// 1. TTS → 4（下限，不再更低；RTF 依据见下）；
/// 2. 旁听/发言 ASR → 各 2。
///
/// 草稿与标点可能各占 1 个推理线程，计入总额但从不参与让位、也不被关闭；显式整数完全不参与预算。
///
/// TTS 线程依据（Kokoro int8 离线实测 RTF）：2 线程 0.97、4 线程 0.75、8 线程 0.60–0.64、
/// 12 线程 0.72（>8 回退）；2 线程已实录分块欠载断音，所以 4 是下限。初始按物理核数取
/// `clamp(核数,2,8)`，避免在超线程上超订，4 核弱机自然落在 4。
fn thread_plan(
    cfg: &ptt_core::Config,
    tier: Option<&str>,
    cores: u32,
    ram_gb: f64,
    draft_enabled: bool,
    punctuation: bool,
) -> (i32, i32, i32) {
    let tts_initial = i32::try_from(cores.clamp(2, 8)).unwrap_or(2);
    let forced = cfg
        .get("perf.threads")
        .and_then(serde_json::Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .map(ptt_asr::cap_threads);
    // 用户显式给整数 = 两个 ASR 角色都取它，TTS 保持硬件初始值，预算不参与。
    if let Some(n) = forced {
        return (n, n, tts_initial);
    }
    let mut listen = if tier == Some("A") { 4 } else { 2 };
    let mut speak = if tier == Some("C") || tier.is_none() || ram_gb < 12.0 {
        2
    } else {
        i32::try_from(cores / 2).unwrap_or(2).clamp(2, 4)
    };
    let mut tts = tts_initial;
    // 4 核及以下不触发是恒等变换：TTS 已在下限 4，旁听/发言已是 2，没有可让的额度。
    if cores >= 8 {
        let fixed = i32::from(draft_enabled) + i32::from(punctuation);
        let cores = i32::try_from(cores).unwrap_or(i32::MAX);
        let total = |tts: i32, listen: i32, speak: i32| tts + listen + speak + fixed;
        if total(tts, listen, speak) > cores {
            tts = tts.min(4);
            if total(tts, listen, speak) > cores {
                listen = listen.min(2);
                speak = speak.min(2);
            }
        }
    }
    (listen, speak, tts)
}

// ───────────── 装配 ─────────────

/// 票 10：给每条（含热重建的）云腿挂字幕与状态出口。`AppState` 建好后由 `compose` 注入一次，
/// 之后换腿自动绑定；旧腿出口由驱动任务收尾时解除。
struct CloudBindings {
    state: AppState,
    send: OutSend,
    listen_sink: Arc<dyn ListenSink>,
}

impl CloudSlotBinder for CloudBindings {
    fn bind(&self, direction: Direction, leg: Arc<CloudLeg>) {
        let (state, send) = (self.state.clone(), Arc::clone(&self.send));
        match direction {
            Direction::Listen => {
                // 云腿字幕走同一 AppSink（端口事件带 `scheme/origin/stable_len`），记录由装饰器落库。
                let persist: Arc<dyn ListenSink> = Arc::new(CloudPersistSink::new(
                    Arc::clone(&self.listen_sink),
                    Arc::clone(&leg),
                ));
                leg.bind_out(state, send, persist);
            }
            Direction::Speak => {
                // 15b：发言云腿字幕走 `speak` 链（不冒充旁听），记录按 `ChainKind::Speak` 落库。
                let speak_sink: Arc<dyn ListenSink> = Arc::new(CloudSpeakSink {
                    state: state.clone(),
                    send: Arc::clone(&send),
                });
                let persist: Arc<dyn ListenSink> =
                    Arc::new(CloudPersistSink::new(speak_sink, leg.clone()));
                leg.bind_out(state, send, persist);
            }
        }
    }

    fn publish(&self, direction: Direction, event: ptt_core::interpreter::InterpreterEvent) {
        let chain = match direction {
            Direction::Listen => ptt_core::Chain::Listen,
            Direction::Speak => ptt_core::Chain::Speak,
        };
        let out = match event {
            ptt_core::interpreter::InterpreterEvent::LinkState(s) => self
                .state
                .ui_out(chain, |env| ev::link_state_event(env, &s)),
            ptt_core::interpreter::InterpreterEvent::Degraded(d) => {
                self.state.ui_out(chain, |env| ev::degraded_event(env, &d))
            }
            ptt_core::interpreter::InterpreterEvent::LinkRecovered(r) => self
                .state
                .ui_out(chain, |env| ev::link_recovered_event(env, &r)),
            _ => return,
        };
        (self.send)(&out);
    }
}

/// 装配全部服务并返回 [`Root`]。必须在能访问 tokio 运行时的线程调用（内部 `rt.enter()`）。
pub fn compose(deps: RootDeps<'_>) -> Root {
    let RootDeps {
        services,
        platform,
        engines,
        device_feed,
        tts,
        hardware,
        emit,
        rt,
    } = deps;
    let _enter = rt.enter();
    // 离线回放（票 #135）：装配真实识别/VAD 工厂与当前翻译路由。每次回放新建独立引擎，
    // 不和实时链路共用实例；识别/翻译仍走既有实现，不新增解码依赖。
    let replay_hub = Arc::new(crate::replay::ReplayHub::new(
        Arc::clone(&engines.asr),
        Arc::clone(&engines.vad),
        Arc::clone(&services.translator) as Arc<dyn ptt_translate::Translator>,
        engines.tagger.clone(),
        rt.clone(),
    ));
    let _ = services.replay.set(replay_hub);
    // 启动档位探测（A/B/C 档位判定）：写 `device.detected_tier`，只作展示/诊断；
    // 用户手动档位 `perf.tier_override` 优先级更高。
    super::tier_probe::record_startup_tier(&services.config, &hardware);
    let cfg = services.config.get();
    // 旁听采集与云译音播放共用的单调时钟：回声门控冷却按它计，两边必须同源（否则冷却窗口错位）。
    let listen_clock: Arc<dyn ptt_translate::Clock> = Arc::new(MonotonicClock::new());
    // 虚拟麦**唯一写入者**：译音出口与原声直通共用同一个 `PcmSink`（互斥由直通状态保证，见 speak::passthrough）。
    // 电平计（V2 G09/G49）包在唯一写入端外：直通原声与译音都经它，`out_dbfs` = 实际送进会议的电平。
    // 卡 15b：发言方向的云端译音也写这同一个 sink（在云端腿装配前建好，只传 `Arc` 克隆，不新建第二个）。
    let pass_t0 = Instant::now();
    let pass_now: Arc<dyn Fn() -> u64 + Send + Sync> =
        Arc::new(move || u64::try_from(pass_t0.elapsed().as_millis()).unwrap_or(u64::MAX));
    let level_meter = LevelMeter::new(Arc::clone(&pass_now));
    let pcm_sink = Arc::new(PcmSink::new(Arc::clone(&engines.vmic)));
    // AC-02：虚拟麦实际写入（含直通原声）就是房间麦的 AEC 参考；抽头在电平计外，覆盖所有写入。
    let vmic_sink: Arc<dyn VirtualMicSink> = crate::speak::aec_ref::tap(
        Arc::new(MeteredSink::new(
            Arc::clone(&pcm_sink) as Arc<dyn VirtualMicSink>,
            Arc::clone(&level_meter),
        )),
        &platform.room_mic,
    );
    // 云端腿（ADR-0020 卡 04b / 15b / 票 10）：两个方向各一个可热替换的腿槽；都本地时槽为空，
    // 运行中切云端按需建腿。`CloudLifecycle` 在每个配置快照里按 `link.*` 指纹热重建。
    // 试讲状态先取出来：云端发言译音与本地译音必须走同一个门控出口（票 79，P1-4）。
    let rehearsal: Arc<dyn crate::speak::outputs::RehearsalState> =
        Arc::new(Arc::clone(&services.rehearsal));
    let cloud = CloudWiring::build(
        &cfg,
        // 术语表真值在会话库（票 23）：每次建腿时读该方向的启用词条，快照进 provider 配置。
        Arc::clone(&services.store),
        engines.cloud_connector.clone(),
        {
            let hp = Arc::clone(&engines.headphone);
            move || Arc::new(PcmSink::new(Arc::clone(&hp))) as Arc<dyn VirtualMicSink>
        },
        // P1-4：云端发言译音走与本地译音同一个 `GatedOutput`——试讲时只进自己耳机、不写虚拟麦。
        {
            let hp = Arc::clone(&engines.headphone);
            let vmic = Arc::clone(&vmic_sink);
            let reh = Arc::clone(&rehearsal);
            let room_mic = Arc::clone(&platform.room_mic);
            move || {
                Arc::new(
                    GatedOutput::new(
                        Arc::clone(&vmic) as Arc<dyn VirtualMicSink>,
                        Arc::clone(&reh),
                    )
                    .with_monitor(crate::speak::aec_ref::tap(
                        Arc::new(PcmSink::new(Arc::clone(&hp)).with_label("cloud-speak")),
                        &room_mic,
                    )),
                ) as Arc<dyn VirtualMicSink>
            }
        },
        Arc::clone(&services.echo_gate),
        Arc::clone(&listen_clock),
        &rt,
    );
    // 全局热键暂停门（波 4b-E）：包住平台热键服务；发言/场景/设置预检/[测试] 都经它注册，录入热键时一处暂停。
    let hotkey_gate = crate::quick_hotkeys::GatedHotkeys::new(Arc::clone(&platform.hotkey));
    let hotkey: Arc<dyn ptt_platform::HotkeyService> = hotkey_gate.clone();
    // 缺项横幅（权限/模型/虚拟麦）的探测器：启动后一次 + 权限/设备变化时刷新（T-0049 评审）。
    let banner_probe = Arc::new(crate::quick_banner::SystemBannerProbe {
        perms: Arc::clone(&platform.perms),
        vmic: Arc::clone(&platform.vmic),
        model_roots: services.model_roots.clone(),
    });
    let speak_slot = Arc::new(SpeakEventsSlot::default());
    let sink_slot = Arc::new(SinkSlot::default());
    let cloud_slot = Arc::new(CloudAudioSlot::default());
    // 旁听 actor 经槽读当前云腿：热重建换腿后自动指向新腿（无需重绑）。
    cloud_slot.bind(Arc::clone(&cloud.listen) as Arc<dyn crate::listen::ports::CloudAudioSink>);
    let fb_slot = Arc::new(FeedbackSlot::default());
    let pump_slot = Arc::new(PumpSinkSlot::default());

    // 0) TTS 装配（旁听朗读与发言链路共用同一条引擎降级链：Kokoro → 系统朗读）
    // 线程数与 ASR 同源：装配时取一次 `tune_snapshot`，`TtsLayout` 不再携带线程数，
    // 装配调用方无法另填一个值（spec/audio-pipeline/01b §2b）。
    let tts_threads = tune_snapshot(&services, &hardware).tts_threads;
    let tts_hub = TtsHub::build(
        tts,
        tts_threads,
        Arc::clone(&platform.speech),
        &cfg,
        speak_slot.clone(),
    );
    // 旁听朗读：测试可经 `Engines::listen_voice` 注入替身；生产 = 固定音色降级链 → 自己耳机（系统默认输出，不进虚拟麦）。
    // 旁听朗读恒不经虚拟麦，所以演练（只约束发往会议的出口）不会把它误静音（见 listen::voice 模块文档）。
    let listen_voice: Arc<dyn ListenVoice> = engines.listen_voice.clone().unwrap_or_else(|| {
        Arc::new(
            EngineListenVoice::new(
                tts_hub.synth(),
                crate::speak::aec_ref::tap(
                    Arc::new(PcmSink::new(Arc::clone(&engines.headphone))),
                    &platform.room_mic,
                ),
                Arc::clone(&rehearsal),
            )
            .with_notice({
                let slot = pump_slot.clone();
                Arc::new(move |code, tag| slot.error(code, tag))
            })
            // X-06：自环风险（采集排除不了本进程声音）时，朗读出声期间系统声音路径进回声门控。
            // 时钟必须与旁听采集门控（`listen_clock`）同源，否则冷却窗口按不同零点比较会错位。
            .with_gate(Arc::clone(&services.echo_gate), Arc::clone(&listen_clock)),
        )
    });

    // 识别器枢纽：旁听/发言怎么持有识别引擎（默认各一个；C 档省内存模式共用一个 + 空闲卸载，spec/audio-pipeline/01 §2d）。
    let asr_hub = super::asr_hub::AsrHub::new(Arc::clone(&engines.asr), Arc::clone(&engines.tune));
    // 方案解释器（本地腿；云端腿由卡 04 装配）。先建好：旁听落库的逐句标注要在 actor 启动前注入。
    let link = LinkRuntime::new();
    // AC-02：房间麦 AEC 只在“实际输出不是耳机类”时启用。解析与播放目标同一口径：
    // `devices.tts_out_uid → devices.tts_out → 系统默认输出`（`PreferredOutput::find`）。
    let aec_eligible: Arc<dyn Fn() -> bool + Send + Sync> = {
        let inventory = Arc::clone(&device_feed.inventory);
        let pref = Arc::clone(&engines.headphone_pref);
        Arc::new(move || {
            let Some(inv) = inventory() else {
                // 读不到设备清单：无法确认是耳机，按“没有耳机”处理（AEC 开着更安全）。
                return true;
            };
            let p = pref.read().unwrap_or_else(PoisonError::into_inner).clone();
            let dev = p.find(&inv.devices).or_else(|| {
                inv.default_output
                    .as_ref()
                    .and_then(|id| inv.devices.iter().find(|d| d.id == *id))
            });
            dev.is_none_or(|d| !ptt_platform::device_events::is_headphone(d))
        })
    };
    // 1) 旁听 actor
    let listen = ListenPipeline::spawn(
        ListenDeps {
            capture: Arc::clone(&platform.capture),
            room_mic: Arc::clone(&platform.room_mic),
            aec_eligible,
            perms: Arc::clone(&platform.perms),
            system_audio_perm: Arc::clone(&platform.system_audio_perm),
            gate: Arc::clone(&services.echo_gate),
            asr: asr_hub.listen_factory(),
            vad: Arc::clone(&engines.vad),
            draft: engines.draft.clone(),
            translator: services.translator.clone(),
            store: Arc::clone(&services.store),
            sink: sink_slot.clone(),
            cloud: Arc::clone(&cloud_slot),
            terms: Arc::clone(&services.terms),
            feedback: Arc::clone(&fb_slot),
            peer: Arc::clone(&services.peer),
            tagger: engines.tagger.clone(),
            voice: Some(listen_voice),
            clock: Arc::clone(&listen_clock),
            tick: crate::listen::DEFAULT_TICK,
            spill_dir: services.data_dir.as_ref().map(|d| d.join("asr_spill")),
            scheme: Arc::new(super::link::LinkSchemeSource::new(
                Arc::clone(&link.listen),
                Arc::clone(&cloud.listen),
            )),
        },
        &rt,
    );

    // 2) 翻译路由器（先建好：发言运行时启动即会用翻译句柄；TTS 装配已在旁听 actor 之前建好，旁听朗读要用它的合成端口）
    let llm = LlmHub::new(
        services.translator.clone(),
        Arc::clone(&services.store),
        Arc::clone(&services.session_marker),
        Arc::new(MonotonicClock::new()),
        Arc::clone(&platform.system_mt),
    );
    llm.rebuild(&cfg);

    // 3) 发言运行时
    let clock = Arc::new(MonotonicClock::new());
    // 演练中发言译音只发到自己耳机试听（监听口 = 默认输出），不进虚拟麦；非演练时监听口恒不写。
    let pass_ctrl = PassController::new(Arc::clone(&pass_now));
    // 票 79 / P1-2：云端发言采集或云端译音未播完时，直通必须让路（与本地相位同一效果）。
    pass_ctrl.bind_cloud_busy(Arc::clone(&cloud.speak_busy));
    let pass_engine = PassEngine::new(Arc::clone(&pass_ctrl), Arc::clone(&vmic_sink));
    pass_engine.set_levels(Arc::clone(&level_meter));
    let output = Arc::new(
        GatedOutput::new(
            Arc::clone(&vmic_sink) as Arc<dyn VirtualMicSink>,
            Arc::clone(&rehearsal),
        )
        .with_monitor(crate::speak::aec_ref::tap(
            Arc::new(PcmSink::new(Arc::clone(&engines.headphone)).with_label("monitor")),
            &platform.room_mic,
        ))
        // 自听（`speak.self_monitor`，N-1166）：只在设备守卫放行（实际输出是耳机类）时写监听口。
        .with_self_monitor(
            Arc::clone(&services.self_monitor) as Arc<dyn crate::speak::outputs::SelfMonitorState>
        ),
    );
    let output_stats = output.stats();
    // `rehearsal_set(true)` 要清虚拟麦缓冲：把出声点登记到 Services（只设一次）。
    let _ = services.output.set(output.clone());
    // `tts_replay` 的旁听侧：发言缓存没有该句时转旁听链路补读（T-0056）。
    let _ = services.listen_replay.set(listen.clone());
    // 发言识别引擎（枢纽槽）；“我”的本地识别共用它（已按句切好，不裁静音）；发言 actor 用的是前面再包一层“裁首尾静音/补零”（§2c）。
    let speak_asr: Arc<Mutex<dyn ptt_asr::AsrEngine + Send>> =
        Arc::new(Mutex::new(asr_hub.speak_engine()));
    let speak_asr_prepped: Arc<Mutex<dyn ptt_asr::AsrEngine + Send>> =
        Arc::new(Mutex::new(super::asr_prep::PrepAsr::new(
            Arc::clone(&speak_asr),
            Arc::clone(&engines.vad),
            crate::speak::vad_config_of(&cfg),
        )));
    // 「我」的本地识别：与发言共用同一识别引擎（off 模式下发言不会同时识别），切句器独立一份。
    let self_rec = {
        let (vad, vcfg) = (Arc::clone(&engines.vad), crate::speak::vad_config_of(&cfg));
        super::self_rec::SelfRecognizer::new(
            Box::new(move || Box::new(LazyCutter::new(vad, vcfg))),
            Arc::clone(&speak_asr),
            Arc::clone(&services.store),
            Arc::clone(&services.session_marker),
            Arc::new(now_unix_ms),
        )
    };
    self_rec.configure(&cfg);
    let quick = Arc::new(QuickSpeak::new(services.translator.clone(), clock.clone()));
    let started = SpeakRuntime::start(RuntimeDeps {
        speak: crate::speak::SpeakDeps {
            asr: speak_asr_prepped,
            translator: services.translator.clone(),
            tts: tts_hub.synth(),
            sink: output,
            // 试听只写本机耳机（N-1121），与虚拟麦出口分开。
            preview: crate::speak::aec_ref::tap(
                Arc::new(PcmSink::new(Arc::clone(&engines.headphone)).with_label("preview")),
                &platform.room_mic,
            ),
            clock: clock.clone(),
            gate: Arc::clone(&services.echo_gate),
            cutter: Some(Box::new(LazyCutter::new(
                Arc::clone(&engines.vad),
                crate::speak::vad_config_of(&cfg),
            ))),
            // 15b：发言方向云端腿槽（`link.speak.scheme=cloud` 时由生命周期按需建腿/热重建）。
            // actor 只在本腿当前方案为 cloud 时把麦克风 16k 直接喂它，不走本地 ASR/翻译/TTS。
            cloud: Some(Arc::clone(&cloud.speak) as Arc<dyn ptt_core::interpreter::Interpreter>),
            // 票 79：同一个 `SpeakGate` 也装在云腿播放线程上；actor 用它放行/丢弃暂存译音与置「发言忙」。
            // 闸对象跨热重建复用（换腿不换闸），actor 手里的引用始终有效。
            cloud_gate: Some(Arc::clone(&cloud.speak_gate) as Arc<dyn crate::speak::CloudVoiceGate>),
        },
        cfg: speak_cfg_of(&cfg),
        config: cfg.clone(),
        hotkey: Arc::clone(&hotkey),
        quick,
        events: speak_slot.clone(),
        clock,
    });
    let speak: Option<Arc<SpeakRuntime>> = match started {
        Ok(r) => Some(Arc::new(r)),
        Err(_) => {
            tracing::warn!(target: "ptt::app", "speak runtime not started (hotkey config invalid)");
            None
        }
    };
    // 票 79：把发言云腿的定稿桥给 actor（确认面板/放弃/落库都由 actor 统一处理）。
    // 订阅的是**腿槽**不是某条腿：热切换换腿后事件流不断，来源标注按当次腿实时读取。
    // 用独立线程阻塞收事件；连接关闭即退出，不加锁、不进异步运行时。
    if let Some(rt) = speak.as_ref() {
        let handle = Arc::clone(&rt.handle);
        let slot = Arc::clone(&cloud.speak);
        let rx = ptt_core::interpreter::Interpreter::subscribe(slot.as_ref());
        let _ = std::thread::Builder::new()
            .name("ptt-cloud-speak-final".into())
            .spawn(move || {
                while let Ok(ev) = rx.recv() {
                    if let ptt_core::interpreter::InterpreterEvent::SubtitleFinal(e) = ev {
                        if e.direction == ptt_core::interpreter::Direction::Speak {
                            let (provider, mode) = slot.cloud_profile();
                            handle.send(crate::speak::Input::CloudFinal {
                                utt_id: e.utt_id,
                                src: e.raw.as_str().to_owned(),
                                dst: e.translated.as_ref().map(|t| t.as_str().to_owned()),
                                source: ptt_core::interpreter::SpeakSource {
                                    scheme: ptt_core::interpreter::Scheme::Cloud,
                                    provider: Some(provider),
                                    mode: Some(mode),
                                },
                            });
                        }
                    }
                }
            });
    }

    // 4) 平台事件泵
    let pump = PlatformPump::new(
        Arc::clone(&platform.power),
        Arc::clone(&platform.idle),
        Arc::clone(&platform.screen_lock),
        Arc::clone(&device_feed.inventory),
        &cfg,
        pump_slot.clone(),
        Arc::clone(&engines.headphone_pref),
        Arc::clone(&services.self_monitor),
        // 票 16：自动切换系统默认输入的原麦记录落 `state.json`（与 ui/quick_mru 共锁）。
        Some(super::platform_events::AutoDefaultDeps {
            port: Arc::clone(&platform.default_input),
            store: Arc::new(super::ui_state_svc::SavedDefaultInputFile::new(
                services.data_dir.as_ref().map(|d| d.join("state.json")),
            )),
            // 票 133：默认输入被虚拟麦占用时，用会议探针区分「通话中（安静 HUD 行）」与「没在用（一次性横幅）」。
            probe: crate::platform::meeting_probe(),
        }),
    );
    // 初始开关/听源立即生效（不等第一次配置快照）。
    pump.configure_auto_default(&cfg);
    // `set_config` 的自听设备守卫要读泵里的最新设备清单（N-1166）：只设一次。
    let _ = services.pump.set(Arc::clone(&pump));

    // 4b) 麦克风采集泵：发言 actor 的 StartCapture/StopCapture（Notice::Capture）驱动开关，帧喂回 Input::MicFrame。
    // C-03：不以 `speak` 存在为前提——发言运行时起不来时，原声直通与「我」的本地识别仍要能用。
    let actor_on = Arc::new(AtomicBool::new(false));
    let mic_pump = {
        let sink = Arc::new(SpeakMicSink {
            rt: speak.clone(),
            events: speak_slot.clone(),
            throttle: super::mic_wiring::ErrorThrottle::default(),
            pass: Arc::clone(&pass_engine),
            self_rec: Arc::clone(&self_rec),
            ctrl: Arc::clone(&pass_ctrl),
        });
        let p = Arc::clone(&pump);
        let mp = MicPump::new(
            Arc::clone(&platform.mic),
            Arc::clone(&platform.perms),
            Arc::new(move || p.current_mic()),
            sink,
            rt.clone(),
        );
        let m = Arc::clone(&mp);
        pump.on_mic_switch(Arc::new(move |dev| m.switch_device(dev)));
        mp
    };

    // 4c) 麦克风仲裁（actor 采集 ∪ 直通）与直通的会话/配置接线
    let arbiter = MicArbiter::new(
        Arc::clone(&mic_pump),
        Arc::clone(&pass_ctrl),
        Arc::clone(&actor_on),
        Arc::clone(&self_rec),
    );
    let pass_life = PassLifecycle::new(
        Arc::clone(&pass_ctrl),
        speak.is_some(),
        services.config.notes().read_only.is_some(),
    );
    pass_life.configure(&cfg);
    // G52 空闲底噪写线程：直通生效且没有真实样本时向**内层**写入端（绕过电平计）补底噪；G53 写端指标读取。
    // 必须在 `pass_life.configure(&cfg)` 之后起线程：否则配置生效前控制器还是默认 Auto，会先写一块底噪（直通关闭时也会写）。
    let idle_floor = IdleFloor::spawn(
        Arc::clone(&pass_ctrl),
        Arc::clone(&level_meter),
        Arc::clone(&pcm_sink) as Arc<dyn VirtualMicSink>,
        cfg.get_f64("audio.gate_floor_dbfs").unwrap_or(-80.0) as f32,
        Arc::clone(&pass_now),
    );
    {
        let (pcm, floor) = (Arc::clone(&pcm_sink), Arc::clone(&idle_floor));
        let _ = services
            .vmic_stats
            .set(Arc::new(move || pcm.vmic_stats(floor.running())));
    }
    if let Some(s) = &speak {
        // 按发言键：入队前同步静音直通（不等 actor 状态机往返）。
        let c = Arc::clone(&pass_ctrl);
        s.handle.set_press_hook(Arc::new(move || c.key_pressed()));
    }

    // 5) 链路句柄与 Services
    // 票 D2（P1-4）：会话边界 → 性能快照。`perf.asr_share` / `perf.idle_unload_min` 在开始会议时冻结，
    // 会中改设置不换识别槽（主窗口 §4.8「下一场会议生效」）。
    let mut handles: Vec<Arc<dyn PipelineHandle>> = vec![
        Arc::clone(&asr_hub) as Arc<dyn PipelineHandle>,
        listen.clone(),
    ];
    let mut speak_pipeline: Option<Arc<SpeakPipeline>> = None;
    // 票 10：两个方向始终挂生命周期（空槽也挂），运行中切云端才可能按需建腿。
    handles.push(
        Arc::new(CloudLifecycle::new(Arc::clone(&cloud), Direction::Listen))
            as Arc<dyn PipelineHandle>,
    );
    // 15b：发言方向独立会话。`CloudLifecycle` 按 `link.speak.scheme` + 告知独立启停，
    // 停止旁听不影响它，反之亦然。
    handles.push(
        Arc::new(CloudLifecycle::new(Arc::clone(&cloud), Direction::Speak))
            as Arc<dyn PipelineHandle>,
    );
    handles.push(pass_life);
    handles.push(Arc::clone(&self_rec) as Arc<dyn PipelineHandle>);
    let mode_life = super::mode_wiring::SpeakModeLifecycle::new(&cfg);
    handles.push(Arc::clone(&mode_life) as Arc<dyn PipelineHandle>);
    handles.push(Arc::clone(&mic_pump) as Arc<dyn PipelineHandle>);
    if let Some(s) = &speak {
        let sp = Arc::new(SpeakPipeline::new(
            Arc::clone(s),
            Arc::clone(&services.echo_gate),
            Arc::clone(&engines.tune),
            Arc::clone(&services.self_monitor),
        ));
        speak_pipeline = Some(Arc::clone(&sp));
        // 首次推送配置：快捷短语加载与预翻译、门控冷却、`today` 等（之后每次分发都会比对再推）。
        sp.configure(&cfg);
        handles.push(sp);
        bind_peer(&services.peer, s);
        let _ = services.speak.set(Arc::clone(s));
        // 票 16：把启动时的同传箱麦克风探测结果灌进状态机（首次发送的前置门据此判定）。
        push_virtual_mic_ready(&s.handle, platform.vmic.as_ref());
    }
    // 场景热键：先注册（失败缓冲，绑定宿主后补发），之后每次配置快照里热更新。
    let scene_keys = SceneHotkeys::new(Arc::clone(&hotkey));
    scene_keys.reload(&cfg);
    handles.push(Arc::new(SceneHotkeysPipeline(Arc::clone(&scene_keys))));
    handles.push(Arc::new(TtsLifecycle(Arc::clone(&tts_hub))));
    handles.push(Arc::new(LlmLifecycle(Arc::clone(&llm))));
    // 纪要：会议进行中周期生成并落库（T-0058）；不保存的场次不生成。
    let minutes_hub = super::minutes_svc::MinutesHub::new(
        Arc::clone(&services.store),
        Arc::clone(&llm),
        &cfg,
        Arc::clone(&services.terms),
    );
    handles.push(Arc::new(super::minutes_svc::MinutesLifecycle(Arc::clone(
        &minutes_hub,
    ))));
    let _ = services.minutes.set(Arc::clone(&minutes_hub));
    handles.push(Arc::new(PlatformLifecycle::new(Arc::clone(&pump))));
    let _ = services.passthrough.set(Arc::clone(&pass_ctrl));
    let _ = services.llm.set(Arc::clone(&llm));
    let _ = services.tts.set(Arc::clone(&tts_hub));
    let _ = services.hotkey.set(Arc::clone(&hotkey));
    let _ = services.hotkey_gate.set(Arc::clone(&hotkey_gate));
    let _ = services.perms.set(Arc::clone(&platform.perms));
    // 票 16：发言前置门在切换“一直说”前判一次同传箱麦克风。
    let _ = services.vmic.set(Arc::clone(&platform.vmic));
    let _ = services.system_mt.set(Arc::clone(&platform.system_mt));
    let services = services.with_pipeline(Arc::new(FanOutPipeline::new(handles)));
    let state = AppState::with_services(services);
    // 同网络看字幕（ADR-0022，票 08）：页面事件流的唯一装配点。所有字幕事件——旁听 actor、
    // 发言 actor、云端腿——都经 `emit.out` 这一个出口；在这里包一层，把 `subtitle_final` /
    // `subtitle_patch` 的**同一份数据**交给本地页面推送（红线 12：第二渲染端，不是第二条链路）。
    // 包装之后建立的绑定（AppSink/AppSpeakEvents/Cloud*Sink…）都使用这个出口。
    let emit = {
        let orig = Arc::clone(&emit.out);
        let tap_state = state.clone();
        Emit {
            applied: Arc::clone(&emit.applied),
            out: Arc::new(move |ev: &Outbound| {
                crate::ipc_lan_captions::note_event(&tap_state, ev);
                orig(ev);
            }),
        }
    };
    // 运行时调参：绑定读“配置 + 基准缓存 + 硬件”的闭包（识别线程数、草稿开关）；A/B 档后台预加载发言识别（不阻塞启动）。
    {
        let st = state.clone();
        engines
            .tune
            .bind(Arc::new(move || tune_snapshot(st.services(), &hardware)));
        // 增量识别的 `auto` 取值依赖档位：调参绑定后重推一次发言配置。
        if let Some(sp) = &speak_pipeline {
            sp.retune();
        }
        if engines.tune.get().preload_speak_asr {
            let hub = Arc::clone(&asr_hub);
            rt.spawn_blocking(move || hub.warm_speak());
        }
        // 省内存模式的空闲卸载：每 30s 查一次（非省内存模式 `sweep` 什么都不做）。
        let hub = Arc::clone(&asr_hub);
        rt.spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
            loop {
                tick.tick().await;
                let h = Arc::clone(&hub);
                let _ =
                    tokio::task::spawn_blocking(move || h.sweep(std::time::Instant::now())).await;
            }
        });
    }

    // 6) 绑定（AppState 已存在）
    fb_slot.bind(Arc::new(AppFeedback {
        state: state.clone(),
        send: Arc::clone(&emit.applied),
    }));
    let app_sink: Arc<dyn ListenSink> = Arc::new(AppSink {
        state: state.clone(),
        send: Arc::clone(&emit.out),
    });
    sink_slot.bind(Arc::new(LocalListenSink::new(
        Arc::clone(&app_sink),
        Arc::clone(&link.listen),
    )));
    // 票 10：云腿出口钩子注入一次；已有腿立即补绑，之后每次热重建的新腿由钩子自动绑定。
    // 字幕仍走同一 AppSink / speak 链；记录由 `CloudPersistSink` 按句落库并带方案（票 17 / 卡 04b / 15b）。
    let cloud_bindings = Arc::new(CloudBindings {
        state: state.clone(),
        send: Arc::clone(&emit.out),
        listen_sink: Arc::clone(&app_sink),
    });
    cloud
        .listen
        .bind_with(Arc::clone(&cloud_bindings) as Arc<dyn CloudSlotBinder>);
    cloud.speak.bind_with(cloud_bindings);
    // 「重试云端」（票 06）/ 发言降级行的「重试」：命令层经槽取**当前**腿。
    let _ = state.services().cloud.set(Arc::clone(&cloud.listen));
    let _ = state.services().cloud_speak.set(Arc::clone(&cloud.speak));
    // 字幕窗因共享屏幕被隐藏/恢复 → 旁听健康的 `sharing_hidden` 输入（T-0050A；检测来源待后续评估）。
    {
        let l = Arc::clone(&listen);
        state
            .services()
            .quick
            .set_sharing_sink(Arc::new(move |hidden| l.set_sharing_hidden(hidden)));
    }
    let speak_events = Arc::new(AppSpeakEvents::new(
        state.clone(),
        Arc::clone(&emit.out),
        Arc::clone(&emit.applied),
    ));
    speak_events.set_link(Arc::clone(&link.speak));
    {
        let p = Arc::clone(&pump);
        speak_events.on_phase(Arc::new(move |prev, now| {
            use ptt_core::Phase::{Capturing, Locked};
            let rec = |p| matches!(p, Capturing | Locked);
            p.note_speak_phase(rec(prev), rec(now));
        }));
    }
    {
        // 按下发言键（进入按住录音）时后台预加载发言识别：省内存模式下它可能已被空闲卸载（§2d）；已加载则瞬间返回。
        let (hub, rt2) = (Arc::clone(&asr_hub), rt.clone());
        speak_events.on_phase(Arc::new(move |prev, now| {
            use ptt_core::Phase::{Capturing, Locked};
            if matches!(now, Capturing | Locked) && !matches!(prev, Capturing | Locked) {
                let h = Arc::clone(&hub);
                rt2.spawn_blocking(move || h.warm_speak());
            }
        }));
    }
    {
        let c = Arc::clone(&pass_ctrl);
        speak_events.on_phase(Arc::new(move |_prev, now| c.set_phase(now)));
    }
    // 提示音耳机守卫（N-367，票 71）：组合根没有 `AppHandle`，守卫的具体动作（关配置 + Toast）
    // 由 app 层在装配末尾注入；这里只留槽位并把读取闭包交给 `CuePlayer`。
    let cue_block: Arc<Mutex<Option<crate::speak::cue::CueBlockHook>>> = Arc::new(Mutex::new(None));
    {
        // 按键提示音（`speak.cue_sound`，N-381）：只写自己耳机（独立 `PcmSink`），绝不进虚拟麦。
        let st = state.clone();
        let slot = Arc::clone(&cue_block);
        let cue = crate::speak::cue::CuePlayer::new(
            crate::speak::aec_ref::tap(
                Arc::new(PcmSink::new(Arc::clone(&engines.headphone)).with_label("cue")),
                &platform.room_mic,
            ),
            Arc::new(move || st.services().config.get()),
        )
        .with_block(Arc::new(move || {
            let hook = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
            hook.is_some_and(|f| f())
        }));
        speak_events.on_phase(Arc::new(move |prev, now| cue.on_phase(prev, now)));
    }
    {
        // 「我」识别让位于发言：发言非 Idle 时不抢识别引擎。
        let s = Arc::clone(&self_rec);
        speak_events.on_phase(Arc::new(move |_prev, now| {
            s.set_speak_busy(now != ptt_core::Phase::Idle);
        }));
    }
    {
        let c = Arc::clone(&pass_ctrl);
        speak_events.on_mute(Arc::new(move |muted| c.set_speak_muted(muted)));
    }
    {
        // 输出锁定（一键全停）镜像：宣告锁定/解除时同步直通（解除 = 用户手动恢复，N-140）。
        let c = Arc::clone(&pass_ctrl);
        speak_events.on_output_lock(Arc::new(move |locked| c.set_panic_locked(locked)));
    }
    {
        // G08：下一次说话键等“非 app 命令”路径导致的解锁（发言 actor 自行解除）也要一次还原 `prev`，并提示「已从全停恢复」。
        // 命令路径（`panic_resume`）已同步取走快照，这里取到 `None` 不重复。
        let (st, apply, out) = (
            state.clone(),
            Arc::clone(&emit.applied),
            Arc::clone(&emit.out),
        );
        speak_events.on_output_lock(Arc::new(move |locked| {
            if locked {
                return;
            }
            if let Some((_, a)) = st.stop_restore() {
                apply(&a);
                out(&Outbound::QuickToast(crate::quick::toast_for(
                    "stop_resumed",
                    None,
                )));
            }
        }));
    }
    {
        let a = Arc::clone(&arbiter);
        speak_events.on_capture(Arc::new(move |on| a.set_actor(on)));
    }
    // 直通状态变化：发 `passthrough_state`（chain=speak）、让麦克风仲裁对账、进入直通时预热虚拟麦写入端（FT-81）。
    {
        let (st, out) = (state.clone(), Arc::clone(&emit.out));
        let (arb, eng) = (Arc::clone(&arbiter), Arc::clone(&pass_engine));
        let prev = Mutex::new(PassState::Off(None));
        pass_ctrl.bind_notify(Arc::new(move |now| {
            out(&st.ui_out(ptt_core::Chain::Speak, |env| {
                ev::passthrough_state_event(env, now)
            }));
            arb.refresh();
            let was = std::mem::replace(
                &mut *prev.lock().unwrap_or_else(PoisonError::into_inner),
                now,
            );
            if now == PassState::Passing && was != PassState::Passing {
                eng.warm();
            }
        }));
    }
    // N-121 已裁定：直通不需要会话，应用一运行就是常开——启动即预热虚拟麦写入端（打不开则状态直接变 Off(no_vmic) 并有日志）。
    pass_engine.warm();
    // G49 `mic_voiced` 边沿（不依赖订阅）+ G09 `audio_levels`（只在有窗口 `levels_watch` 时发，≤8Hz）。
    let _ = state.services().levels.set(Arc::clone(&level_meter));
    {
        let (st, out) = (state.clone(), Arc::clone(&emit.out));
        level_meter.bind_voiced(Arc::new(move |voiced| {
            out(&st.ui_out(ptt_core::Chain::Speak, |env| {
                ev::mic_voiced_event(env, voiced, now_unix_ms())
            }));
        }));
    }
    // 自测服务（V2-8a-1，G22）：事实来源只读既有服务；事件经 `emit.out`；结果存 `state.json selftest.last`。
    {
        use crate::selftest::real_env::{RealEnv, StateLastStore};
        use crate::selftest::service::{SelfTestService, SelftestEvent};
        let mic_on: Arc<dyn Fn() -> bool + Send + Sync> = {
            let m = Arc::clone(&mic_pump);
            Arc::new(move || m.is_on())
        };
        let env = Arc::new(RealEnv {
            state: state.clone(),
            perms: Arc::clone(&platform.perms),
            vmic: Arc::clone(&platform.vmic),
            inventory: Arc::clone(&device_feed.inventory),
            meter: Arc::clone(&level_meter),
            mic_on,
            // 阶段③识别验证（G44/G45）：TTS 现场合成（缓存到应用数据 `selftest-cache/`）+ 用识别引擎工厂另起一次性引擎注入，
            // 不经采集链路、不出声、不写虚拟麦。
            recognition: Arc::new(crate::selftest::recognition::RecognitionProbe::new(
                crate::selftest::recognition::TtsProbe::new(
                    tts_hub.synth(),
                    state
                        .services()
                        .data_dir
                        .as_ref()
                        .map(|d| d.join("selftest-cache")),
                ),
                Arc::new(crate::selftest::recognition::FactoryInjector {
                    factory: Arc::clone(&engines.asr),
                }),
            )),
            // 主动探测（spec/ipc/18）：麦克风底噪 / 系统声音回环 / 虚拟麦回环；平台访问只经 platform trait 与打开器。
            probe_io: Some(Arc::new(crate::selftest::real_env::ProbeIo {
                mic: Arc::clone(&platform.mic),
                capture: Arc::clone(&platform.capture),
                vmic_opener: Arc::clone(&engines.vmic),
                out_opener: Arc::clone(&engines.headphone),
                mic_device: {
                    let p = Arc::clone(&pump);
                    Arc::new(move || p.current_mic())
                },
            })),
            // 自动修复（V2-8c）：只四项（listen_resume/models_repair/net_retry/device_fallback_notice），见 `selftest/fix.rs`。
            fixer: Some(Arc::new(crate::selftest::real_env::RealFixer {
                state: state.clone(),
                apply: Arc::clone(&emit.applied),
                notify: {
                    let (st, out) = (state.clone(), Arc::clone(&emit.out));
                    Arc::new(
                        move |id: &str, j: &crate::composition::models_svc::JobSnap| {
                            out(&st.global_out(|env| {
                                ev::download_progress_event(
                                    env,
                                    ev::DownloadProgressData {
                                        model: id.to_string(),
                                        file: j.file.clone(),
                                        done_bytes: j.done,
                                        total_bytes: j.total,
                                        mirror: j.mirror.clone(),
                                        state: j.phase.as_str().to_string(),
                                    },
                                )
                            }));
                            // 自测 `models_repair` 同样要刷新 TTS 装配（与设置页下载同一出口）。
                            if j.phase == crate::composition::models_svc::Phase::Done {
                                crate::composition::tts_wiring::on_model_downloaded(&st, id);
                            }
                        },
                    )
                },
                pump: Arc::clone(&pump),
                net_backoff_ms: 1_000,
            })),
        });
        // 自动触发调度（G27）：事件源（设备变化/唤醒/全停恢复/错误/旁听健康/会议软件）经它上报；窗口全关时也能跑。
        let auto = crate::selftest::trigger::AutoTrigger::new(
            Arc::new(crate::selftest::trigger::AppHost {
                state: state.clone(),
            }),
            crate::selftest::trigger::Timing::default(),
            rt.clone(),
        );
        let _ = state.services().auto_selftest.set(Arc::clone(&auto));
        {
            // 从全停恢复：输出锁解除一次测一次（trigger=resume）；全停时不会走到这里（闸门拒绝）。
            let auto = Arc::clone(&auto);
            speak_events.on_output_lock(Arc::new(move |locked| {
                if !locked {
                    auto.post(crate::selftest::trigger::Source::Resume);
                }
            }));
        }
        {
            // "没字幕"类旁听健康变化（无声源/太安静/识别引擎不可用）：同因 10 分钟 ≤ 1 次。
            let auto = Arc::clone(&auto);
            state.services().quick.set_health_hook(Arc::new(move |h| {
                if let Some(c) = crate::selftest::trigger::health_cause(h) {
                    auto.post(crate::selftest::trigger::Source::Error(c.to_string()));
                }
            }));
        }
        let (st, out) = (state.clone(), Arc::clone(&emit.out));
        let auto_done = Arc::clone(&auto);
        let sink: crate::selftest::service::SelftestSink = Arc::new(move |ev| match ev {
            SelftestEvent::Progress(d) => out(&st.ui_out(ptt_core::Chain::Speak, |env| {
                ev::selftest_progress_event(env, d)
            })),
            SelftestEvent::Fix(d) => {
                out(&st.ui_out(ptt_core::Chain::Speak, |env| ev::selftest_fix_event(env, d)))
            }
            SelftestEvent::Done(d) => {
                auto_done.on_done(&d);
                out(&st.ui_out(ptt_core::Chain::Speak, |env| {
                    ev::selftest_done_event(env, d)
                }));
                // `TrayState.selftest`（菜单角标/首页问题卡）读 `selftest.last`：结果已先存盘，通知托盘重算。
                st.services().quick.notify_changed();
            }
        });
        let svc = SelfTestService::new(
            env,
            crate::selftest::engine::Thresholds::default(),
            sink,
            Arc::new(StateLastStore::new(state.clone())),
            rt.clone(),
            now_unix_ms,
        );
        let _ = state.services().selftest.set(svc);
    }
    let levels_task = {
        let (st, out, ctrl) = (state.clone(), Arc::clone(&emit.out), Arc::clone(&pass_ctrl));
        let pump = LevelsPump::new(Arc::clone(&level_meter));
        rt.spawn(async move {
            let mut tick = tokio::time::interval(LEVELS_POLL_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                if let Some(f) = pump.poll(ctrl.state()) {
                    out(&st.ui_out(ptt_core::Chain::Speak, |env| ev::audio_levels_event(env, f)));
                }
            }
        })
    };
    // N-1050 `sys_stats`（spec/ipc/01，1Hz，chain=global）：**只在 e2e 钩子开启时**采集/发送，
    // 普通运行不付这份 CPU（任务根本不启动）。e2e 性能快照据此切回 `source=sys_stats`。
    if crate::perf_stats::stats_wanted() {
        let (st, out) = (state.clone(), Arc::clone(&emit.out));
        let stats_src = Arc::clone(&listen);
        rt.spawn(async move {
            let mut sampler = crate::perf_stats::SysStatsSampler::new();
            let mut tick = tokio::time::interval(crate::perf_stats::TICK_INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let mut d = sampler.sample();
                // 旁听识别/草稿计数（ORD-4/ORD-5）：只在 e2e 钩子下随 `sys_stats` 外发。
                let s = stats_src.stats();
                d.asr_live_depth = s.asr_live_depth;
                d.asr_drop_total = s.asr_drop_total;
                d.draft_drop_total = s.draft_drop_total;
                out(&st.global_out(|env| ev::sys_stats_event(env, d)));
            }
        });
    }
    {
        let (st, out_emit, probe) = (state.clone(), emit.clone(), Arc::clone(&banner_probe));
        mode_life.bind(Arc::new(move |d| {
            on_speak_mode_changed(&st, &out_emit, &probe, d);
        }));
    }
    speak_slot.bind(Arc::clone(&speak_events) as Arc<dyn crate::speak::events::SpeakEvents>);
    llm.events().bind(Arc::new(AppLlmEvents {
        state: state.clone(),
        emit: emit.clone(),
        last_usage: Mutex::new(None),
    }));
    pump_slot.bind(Arc::new(AppPumpSink {
        state: state.clone(),
        emit: emit.clone(),
        llm: Arc::clone(&llm),
        banner_probe: Arc::clone(&banner_probe),
    }));
    // 槽位绑定后再补发一次朗读输出状态：启动时偏好设备不在 → LE-1 暂停原因与界面如实出现
    // （绑定时 sink 还不可达，不能在 `PlatformPump::new` 里做）（票 80，WD-3/LE-1）。
    pump.sync_tts_out_state();
    // 票 16：崩溃恢复——上次退出没还原（默认输入仍指向虚拟麦）时在这里还原，错误经 sink 到达界面。
    pump.recover_auto_default();
    refresh_banner_in_background(&state, &banner_probe);
    {
        let out = Arc::clone(&emit.out);
        minutes_hub.on_notice(Arc::new(move |key| {
            out(&Outbound::QuickToast(crate::quick::toast_for(key, None)));
        }));
        // H9：纪要条数变化 → `minutes_count` 事件（字幕窗手柄条纪要徽章 `+N` 的数据源）。
        let out = Arc::clone(&emit.out);
        let st = state.clone();
        minutes_hub.on_count(Arc::new(move |sid, n| {
            out(&st.global_out(|env| crate::ipc_events::minutes_count_event(env, sid, n)));
        }));
    }

    scene_keys.bind(Arc::new(AppSceneKeys {
        state: state.clone(),
        emit: emit.clone(),
    }));

    // 7) 事件订阅（只一次）与后台任务
    let mut tasks = pump.spawn(&platform.output, &platform.perms, device_feed.rates);
    tasks.push(levels_task);
    tasks.push(scene_keys.spawn());
    {
        let poller = Arc::new(PassPoller {
            ctrl: Arc::clone(&pass_ctrl),
            engine: Arc::clone(&pass_engine),
            arbiter: Arc::clone(&arbiter),
            pump: Arc::clone(&pump),
            gate: Arc::clone(&state.services().echo_gate),
            rehearsal: Arc::clone(&state.services().rehearsal),
            last_route: Mutex::new(None),
        });
        tasks.push(poller.spawn(&rt));
    }
    if let Some(s) = &speak {
        tasks.push(s.phrases.watch_power(platform.power.events()));
    }
    // C-03：发言运行时起不来（热键配置非法等）时，命令层之外还要主动推一条可见错误，
    // 否则用户只看到“按键没反应”，原声直通/麦克风链路却还活着，难以自查。
    if speak.is_none() {
        (emit.out)(&crate::ipc::unavailable_out(
            &state,
            "speak",
            crate::ipc::SPEAK_UNAVAILABLE_MSG,
        ));
    }
    if let Some((code, tag)) = tts_hub.startup_notice() {
        (emit.out)(&state.error_out(code, Some(tag)));
    }
    // 同网络看字幕（ADR-0022，票 07）：enabled=true 时随运行恢复；启动失败如实上报（不阻断启动）。
    // 默认 false = 不绑任何端口。状态事件在前端未就绪时以 `lan_captions_status` 兜底（spec/ipc/20）。
    let lan_captions_boot = state.lan_captions_apply();
    for ev in &lan_captions_boot.events {
        (emit.out)(ev);
    }

    Root {
        state,
        llm,
        tts: tts_hub,
        pump,
        speak,
        speak_events: Arc::clone(&speak_events),
        cue_block,
        link,
        cloud: cloud.listen.clone(),
        cloud_speak: cloud.speak.clone(),
        mic: Some(mic_pump),
        listen,
        output_stats,
        scene_keys,
        passthrough: pass_ctrl,
        self_rec,
        pass_engine,
        idle_floor,
        tasks: Mutex::new(tasks),
    }
}

impl Root {
    /// 应用退出：停发言运行时（注销热键）、停 TTS 引擎、停后台任务。幂等。
    pub fn shutdown(&self) {
        // 票 16：退出前把系统默认输入还原成原麦（正在接管时才动作）。
        self.pump.restore_auto_default_on_exit();
        // 同网络看字幕（ADR-0022，票 07）：退出即停监听、释放端口。
        self.state.services().lan_captions.stop();
        if let Some(m) = &self.mic {
            m.shutdown();
        }
        self.idle_floor.shutdown();
        self.pass_engine.shutdown();
        self.self_rec.shutdown();
        if let Some(s) = &self.speak {
            s.shutdown();
        }
        self.scene_keys.unregister_all();
        // `quick_mru` 防抖写入的收尾。
        self.state.services().quick.flush();
        self.tts.shutdown();
        for t in self
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
        {
            t.abort();
        }
    }

    /// 当前配置快照（便捷）。
    pub fn config(&self) -> Config {
        self.state.services().config.get()
    }

    /// 回声门控（旁听与发言共用的同一实例）。
    pub fn gate(&self) -> Arc<EchoGate> {
        Arc::clone(&self.state.services().echo_gate)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod assembly_tests {
    use super::*;
    use crate::ipc::{AppState, ReceiptLane};
    use crate::speak::vmic::PreferredOutput;
    use ptt_platform::device_events::DeviceInventory;
    use ptt_platform::mock;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    /// 生产槽位的下游探针：`presence_tick` 直接调 GE-2 的真实停记录逻辑（`AppState`）。
    #[derive(Default)]
    struct ProbeSink {
        state: AppState,
        presence: AtomicU32,
        periodic: AtomicU32,
        stopped: AtomicBool,
        perm_evidence: AtomicU32,
    }

    impl PumpSink for ProbeSink {
        fn presence_tick(&self, idle_seconds: Option<u64>, locked: bool) {
            self.presence.fetch_add(1, Ordering::SeqCst);
            if self
                .state
                .tick_presence_stop(
                    crate::ipc::now_ms(),
                    idle_seconds,
                    locked,
                    ReceiptLane::Subtitle,
                )
                .is_some()
            {
                self.stopped.store(true, Ordering::SeqCst);
            }
        }
        fn periodic(&self) {
            self.periodic.fetch_add(1, Ordering::SeqCst);
        }
        // 其余 required 回调与本断言无关。
        fn core_event(&self, _: Event) {}
        fn error(&self, _: ErrorCode, _: &'static str) {}
        fn power_note(&self, _: &'static str, _: &'static str) {}
        fn perm_changed(&self, _: &'static str, _: &'static str) {}
        fn system_audio_perm_changed(&self, _granted: bool) {
            self.perm_evidence.fetch_add(1, Ordering::SeqCst);
        }
        fn device_changed(
            &self,
            _: Vec<String>,
            _: Vec<String>,
            _: Option<String>,
            _: Option<String>,
        ) {
        }
        fn listen_tts_paused(&self, _: bool) {}
        fn network(&self, _: &NetworkPath) {}
        fn checkpoint(&self) {}
    }

    /// PERM-7：有效发言模式从 hold 切到 off 后，入口判定必须按新配置重算 —— 麦克风不再是缺项。
    /// 回归基线：旧实现只在权限/设备事件后刷新；切模式后 pending 仍带着 microphone。
    #[test]
    fn speak_mode_off_refresh_drops_microphone_from_entry_pending() {
        use crate::quick_banner::SystemBannerProbe;
        use ptt_platform::{PermKind, PermState, PermissionManager, VirtualMicProvider};

        let (platform, handles) = mock::build();
        handles
            .perms
            .set_state(PermKind::Microphone, PermState::Denied);
        handles
            .perms
            .set_state(PermKind::SystemAudio, PermState::Granted);
        let svc = crate::composition::Services::in_memory();
        let perms: Arc<dyn PermissionManager> = platform.perms.clone();
        let vmic: Arc<dyn VirtualMicProvider> = platform.vmic.clone();
        svc.perms.set(perms.clone()).ok();
        svc.vmic.set(vmic.clone()).ok();
        svc.config
            .set_patch(
                &serde_json::json!({"speak": {"mode": "hold"}, "onboarding": {"guided": true}}),
            )
            .unwrap();
        let state = AppState::with_services(svc);
        crate::refresh_entry_core(state.services());
        assert!(
            state
                .services()
                .config
                .onboarding_pending()
                .iter()
                .any(|p| p == "microphone"),
            "hold 且麦克风被拒：麦克风是缺项"
        );

        state
            .services()
            .config
            .set_patch(&serde_json::json!({"speak": {"mode": "off"}}))
            .unwrap();
        let emitted = Arc::new(AtomicU32::new(0));
        let count = Arc::clone(&emitted);
        let emit = Emit {
            applied: Arc::new(|_| {}),
            out: Arc::new(move |_| {
                count.fetch_add(1, Ordering::SeqCst);
            }),
        };
        let probe = Arc::new(SystemBannerProbe {
            perms,
            vmic,
            model_roots: state.services().model_roots.clone(),
        });
        on_speak_mode_changed(
            &state,
            &emit,
            &probe,
            crate::ipc_events::SpeakModeStateData {
                mode: "off".into(),
                auto_confirm_s: 0.0,
            },
        );
        for _ in 0..200 {
            if !state
                .services()
                .config
                .onboarding_pending()
                .iter()
                .any(|p| p == "microphone")
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            !state
                .services()
                .config
                .onboarding_pending()
                .iter()
                .any(|p| p == "microphone"),
            "off 后麦克风不再算缺项，实际 {:?}",
            state.services().config.onboarding_pending()
        );
        assert!(emitted.load(Ordering::SeqCst) > 0, "模式事件照常发出");
    }

    /// N-1103 回归：生产装配用 `PumpSinkSlot`（不是 Rec sink 直连）。`presence_tick` 必须穿过槽位
    /// 到达 GE-2 的停记录逻辑，`periodic` 同样不能被 trait 默认空实现吞掉。
    #[test]
    fn production_pump_sink_slot_forwards_presence_to_ge2_stop() {
        let (svc, h) = mock::build();
        let state = AppState::new();
        state
            .services()
            .config
            .set_patch(&serde_json::json!({"record": {"idle_stop_min": 1}}))
            .unwrap();
        state.session_start().unwrap();
        assert!(state.record_state().on, "前置：正在记录");

        let probe = Arc::new(ProbeSink {
            state: state.clone(),
            ..ProbeSink::default()
        });
        let slot = Arc::new(PumpSinkSlot::default());
        slot.bind(probe.clone());
        let pump = PlatformPump::new(
            svc.power.clone(),
            svc.idle.clone(),
            svc.screen_lock.clone(),
            Arc::new(|| Some(DeviceInventory::default())),
            &Config::default(),
            slot,
            Arc::new(RwLock::new(PreferredOutput::default())),
            Arc::new(crate::speak::outputs::SelfMonitorStatus::new(false)),
            None,
        );
        h.presence.set_idle_seconds(60);
        h.presence.set_locked(false);
        pump.tick(0);

        assert_eq!(
            probe.presence.load(Ordering::SeqCst),
            1,
            "presence_tick 必须穿过生产槽位"
        );
        assert_eq!(
            probe.periodic.load(Ordering::SeqCst),
            1,
            "periodic 必须穿过生产槽位"
        );
        assert!(
            probe.stopped.load(Ordering::SeqCst),
            "presence 必须到达 GE-2 停记录逻辑"
        );
        // #163：系统音频权限事件同样要穿过生产槽位（默认空实现会把它吞掉）。
        pump.on_perm_event(ptt_platform::PermEvent::Changed(
            ptt_platform::PermKind::SystemAudio,
            ptt_platform::PermState::Granted,
        ));
        assert_eq!(
            probe.perm_evidence.load(Ordering::SeqCst),
            1,
            "system_audio_perm_changed 必须穿过生产槽位"
        );
        assert!(!state.record_state().on, "键鼠空闲达阈值应自动停记录");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tune_tests {
    use super::*;
    use ptt_capability::{Chip, HardwareInfo, OsVersion};

    fn hw(chip: Chip, gb: u64) -> HardwareInfo {
        HardwareInfo {
            chip,
            cores: 8,
            ram_bytes: gb << 30,
            os: OsVersion::MIN_SUPPORTED,
        }
    }

    fn snap(patch: serde_json::Value, h: &HardwareInfo) -> crate::listen::draft::Tune {
        let svc = Services::in_memory();
        svc.config.set_patch(&patch).unwrap();
        tune_snapshot(&svc, h)
    }

    /// TPB-4：8 核 A 档经两档让位后旁听 2、TTS 4；B 档 2 线程 + 预加载；C 档 2 线程、不预加载（保持懒加载）。
    #[test]
    fn threads_and_preload_follow_the_tier() {
        let none = serde_json::json!({});
        let a = snap(none.clone(), &hw(Chip::AppleSilicon, 32));
        assert_eq!((a.asr_threads, a.preload_speak_asr), (2, true));
        assert_eq!(a.tts_threads, 4, "TPB-4：8 核 A 档 TTS 让到 4");
        let b = snap(none.clone(), &hw(Chip::AppleSilicon, 8));
        assert_eq!((b.asr_threads, b.preload_speak_asr), (2, true));
        let c = snap(none.clone(), &hw(Chip::Intel, 32));
        assert_eq!((c.asr_threads, c.preload_speak_asr), (2, false));
        // 手动覆盖档位优先
        let o = snap(
            serde_json::json!({"perf": {"tier_override": "C"}}),
            &hw(Chip::AppleSilicon, 32),
        );
        assert_eq!((o.asr_threads, o.preload_speak_asr), (2, false));
    }

    /// 草稿开关：on/off 直接取；auto 按识别档位（A/B 开、C 关）且 `perf.draft_asr=false` 可关。
    #[test]
    fn draft_switch_on_off_auto() {
        let a = hw(Chip::AppleSilicon, 32);
        let c = hw(Chip::Intel, 32);
        let d = |listen: &str, h: &HardwareInfo| {
            snap(serde_json::json!({"listen": {"draft_asr": listen}}), h).draft_enabled
        };
        assert!(d("on", &c), "on 强制开（即使 C 档）");
        assert!(!d("off", &a), "off 强制关");
        assert!(d("auto", &a));
        assert!(!d("auto", &c), "C 档 auto 关");
        let perf_off = snap(
            serde_json::json!({"listen": {"draft_asr": "auto"}, "perf": {"draft_asr": false}}),
            &a,
        );
        assert!(!perf_off.draft_enabled);
    }

    fn cfgv(patch: serde_json::Value) -> ptt_core::Config {
        let svc = Services::in_memory();
        svc.config.set_patch(&patch).unwrap();
        svc.config.get()
    }

    /// 发言识别线程：非 C 档且内存 ≥12GB → clamp(核数/2,2,4)；C 档、8GB 机器、档位未知 → 2；`perf.threads` 整数两边都取它。
    #[test]
    fn speak_threads_follow_cores_tier_and_ram() {
        let c = cfgv(serde_json::json!({}));
        let t = |tier, cores, gb| tune_of(&c, tier, cores, gb, false).speak_asr_threads;
        assert_eq!(t(Some("A"), 14, 24.0), 4, "14 核只让第一档即停");
        assert_eq!(t(Some("A"), 8, 16.0), 2, "8 核 A 档被预算让到 2");
        assert_eq!(t(Some("B"), 4, 16.0), 2, "4 核 → 2");
        assert_eq!(t(Some("B"), 8, 8.0), 2, "8GB 保守");
        assert_eq!(t(Some("C"), 16, 32.0), 2, "C 档保守");
        assert_eq!(t(None, 16, 32.0), 2, "档位未知保守");
        let forced = cfgv(serde_json::json!({"perf": {"threads": 3}}));
        let f = tune_of(&forced, Some("C"), 4, 8.0, false);
        assert_eq!((f.asr_threads, f.speak_asr_threads), (3, 3));
        let big = cfgv(serde_json::json!({"perf": {"threads": 12}}));
        assert_eq!(tune_of(&big, None, 4, 8.0, false).asr_threads, 4, "截到 4");
    }

    /// 固定语种：发言取 lang.mine、旁听取 lang.peer；按句判语种或对方多语言 → auto；不支持的语言 → auto。
    #[test]
    fn fixed_language_follows_settings() {
        let z = |p| tune_of(&cfgv(p), Some("A"), 8, 16.0, false);
        let d = z(serde_json::json!({}));
        assert_eq!((d.speak_lang, d.listen_lang), (Some("zh"), Some("en")));
        let ps = z(serde_json::json!({"lang": {"per_sentence": true}}));
        assert_eq!((ps.speak_lang, ps.listen_lang), (None, None));
        let multi = z(serde_json::json!({"lang": {"peer_common": ["en", "ja"]}}));
        assert_eq!((multi.speak_lang, multi.listen_lang), (Some("zh"), None));
        let other = z(serde_json::json!({"lang": {"mine": "fr", "peer": "auto"}}));
        assert_eq!((other.speak_lang, other.listen_lang), (None, None));
    }

    /// 省内存模式：`perf.asr_share` on/off 直接取，auto=C 档；开启时不做启动预加载（改按键预加载）；卸载分钟取 `perf.idle_unload_min`。
    #[test]
    fn asr_share_follows_tier_and_override() {
        let t = |p: serde_json::Value, tier| tune_of(&cfgv(p), tier, 8, 16.0, false);
        let n = serde_json::json!({});
        assert!(t(n.clone(), Some("C")).asr_share);
        assert!(!t(n.clone(), Some("A")).asr_share && !t(n.clone(), Some("B")).asr_share);
        assert!(t(serde_json::json!({"perf": {"asr_share": "on"}}), Some("A")).asr_share);
        assert!(!t(serde_json::json!({"perf": {"asr_share": "off"}}), Some("C")).asr_share);
        let on_b = t(serde_json::json!({"perf": {"asr_share": "on"}}), Some("B"));
        assert!(!on_b.preload_speak_asr, "共享时不启动预加载");
        assert_eq!(t(n, Some("C")).idle_unload_min, 10);
        let z = t(
            serde_json::json!({"perf": {"idle_unload_min": 0}}),
            Some("C"),
        );
        assert_eq!(z.idle_unload_min, 0);
    }

    /// TPB-1：TTS 线程进入 `Tune`，唯一来源是 `tune_snapshot`（`compose` 装配时把它交给 `TtsHub`）。
    #[test]
    fn tts_threads_are_exposed_in_the_tune_snapshot() {
        let t = snap(serde_json::json!({}), &hw(Chip::AppleSilicon, 32));
        assert_eq!(t.tts_threads, 4);
    }

    /// TPB-2：4 核及以下不触发预算，各线程数与改动前一致（恒等变换）。
    #[test]
    fn thread_budget_is_identity_at_four_cores_or_fewer() {
        let cfg = cfgv(serde_json::json!({}));
        let a = tune_of(&cfg, Some("A"), 4, 16.0, true);
        assert_eq!(
            (a.asr_threads, a.speak_asr_threads, a.tts_threads),
            (4, 2, 4),
            "4 核 A 档：旁听 4 / 发言 2 / TTS 4"
        );
        assert!(a.draft_enabled && a.punctuation, "草稿与标点保持原值");
        let b = tune_of(&cfg, Some("B"), 4, 16.0, true);
        assert_eq!(
            (b.asr_threads, b.speak_asr_threads, b.tts_threads),
            (2, 2, 4)
        );
    }

    /// TPB-3：两档让位后即停——TTS 先到 4、ASR 再各到 2；草稿与标点不参与、不被关闭。
    #[test]
    fn thread_budget_yields_in_two_steps_then_stops() {
        let cfg = cfgv(serde_json::json!({}));
        let a = tune_of(&cfg, Some("A"), 8, 32.0, true);
        assert_eq!(
            (a.asr_threads, a.speak_asr_threads, a.tts_threads),
            (2, 2, 4),
            "8 核 A 档两档让位后：旁听 2 / 发言 2 / TTS 4"
        );
        assert!(a.draft_enabled, "草稿不参与让位");
        assert!(a.punctuation, "标点不参与让位");
        // 13 核仍要第二档；14 核只让第一档即停（让位后总额 14 ≤ 核数）。
        let c13 = tune_of(&cfg, Some("A"), 13, 32.0, true);
        assert_eq!(
            (c13.asr_threads, c13.speak_asr_threads, c13.tts_threads),
            (2, 2, 4)
        );
        let c14 = tune_of(&cfg, Some("A"), 14, 32.0, true);
        assert_eq!(
            (c14.asr_threads, c14.speak_asr_threads, c14.tts_threads),
            (4, 4, 4)
        );
        // 标点显式关闭时不会被预算重新打开。
        let no_punct = tune_of(
            &cfgv(serde_json::json!({"listen": {"punctuation": false}})),
            Some("A"),
            8,
            32.0,
            true,
        );
        assert!(!no_punct.punctuation);
        assert_eq!((no_punct.asr_threads, no_punct.tts_threads), (2, 4));
    }

    /// TPB-5：16 核 A 档只让第一档即停：TTS 4，旁听/发言 4。
    #[test]
    fn sixteen_core_a_stops_after_the_first_yield() {
        let a = tune_of(&cfgv(serde_json::json!({})), Some("A"), 16, 32.0, true);
        assert_eq!(
            (a.asr_threads, a.speak_asr_threads, a.tts_threads),
            (4, 4, 4),
            "16 核 A 档：TTS 让到 4，ASR 保持 4"
        );
        assert!(a.draft_enabled && a.punctuation);
    }

    /// TPB-6：C 档草稿 0 来自档位（不是预算关的）；显式 `perf.threads=3` 不参与预算。
    #[test]
    fn c_tier_draft_is_from_the_tier_and_explicit_threads_skip_the_budget() {
        let c = tune_of(&cfgv(serde_json::json!({})), Some("C"), 8, 32.0, false);
        assert!(!c.draft_enabled, "C 档 auto 草稿关是档位所致");
        assert_eq!(
            (c.asr_threads, c.speak_asr_threads, c.tts_threads),
            (2, 2, 4)
        );
        // 显式 on 在 8 核 C 档仍然生效：预算不关草稿。
        let c_on = tune_of(
            &cfgv(serde_json::json!({"listen": {"draft_asr": "on"}})),
            Some("C"),
            8,
            32.0,
            false,
        );
        assert!(c_on.draft_enabled, "预算不关草稿");
        let forced = tune_of(
            &cfgv(serde_json::json!({"perf": {"threads": 3}})),
            Some("C"),
            4,
            8.0,
            false,
        );
        assert_eq!(
            (
                forced.asr_threads,
                forced.speak_asr_threads,
                forced.tts_threads
            ),
            (3, 3, 4),
            "显式整数：两个 ASR 角色 3，TTS 4，预算不参与"
        );
    }
}
