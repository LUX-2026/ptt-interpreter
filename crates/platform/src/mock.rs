//! 内存 mock：全部 trait 有实现，可脚本化触发设备断开、权限撤销等事件。

use crate::output_apps::{AudibleApp, AudioAppFacts};
use crate::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::broadcast;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn chan<T: Clone>(cap: usize) -> broadcast::Sender<T> {
    broadcast::channel(cap).0
}

pub struct MockHandles {
    pub capture: Arc<MockCapture>,
    pub mic: Arc<MockMic>,
    /// 房间麦克风（旁听同室收音，票 A2）：与 `mic` 是两个独立实例，可分别断言谁被打开、用的是哪支设备。
    pub room_mic: Arc<MockMic>,
    pub output: Arc<MockOutput>,
    /// 系统默认输入读写（票 16）：记录每次写入，可脚本化失败。
    pub default_input: Arc<MockDefaultInput>,
    pub vmic: Arc<MockVmic>,
    pub hotkey: Arc<MockHotkey>,
    pub perms: Arc<MockPerms>,
    /// “系统音频录制”权限探测（#153）：可脚本化预检/tap，并单独设置“已见过非零信号”。
    pub system_audio_perm: Arc<MockPermProbe>,
    pub overlay: Arc<MockOverlay>,
    pub tray: Arc<MockTray>,
    pub secrets: Arc<MockSecrets>,
    pub autolaunch: Arc<MockAutoLaunch>,
    pub power: Arc<MockPower>,
    pub presence: Arc<MockPresence>,
    pub speech: Arc<MockSystemSpeech>,
    pub system_mt: Arc<MockSystemMt>,
    /// 剪贴板（票 15）：记录最近一次写入与次数，可脚本化失败/缺失表示。
    pub clipboard: Arc<MockClipboard>,
    /// 应用麦克风路由事实（v1 卡 05）：e2e 设定读数 / 读不到。
    pub mic_routing: Arc<StaticMicRoutes>,
    /// 正在出声的应用（v1 卡 06）：e2e 设定读数 / 读不到。
    pub output_apps: Arc<StaticAudibleApps>,
}

pub fn mock_caps() -> PlatformCaps {
    PlatformCaps {
        platform: PlatformId::Macos,
        can_exclude_self_audio: true,
        can_per_app_audio: true,
        needs_virtual_mic_driver: true,
        permissions_required: vec![
            PermKind::Microphone,
            PermKind::SystemAudio,
            PermKind::InputMonitoring,
        ],
        system_audio_perm_precheck: false,
        supports_nonactivating_overlay: true,
        overlay_hidden_from_capture: false,
        virtual_mic_in_use: false,
        tray_kind: TrayKind::MenuBar,
        modifier_labels: ModifierLabels {
            ctrl_alt: "⌃⌥".into(),
        },
        hotkey_rules: crate::hotkey_logic::macos_rules(),
        secret_store_name: "本地配置文件".into(),
    }
}

/// mock 的硬件事实：固定值，避免测试依赖本机机器。
pub struct MockSystemInfo;

impl SystemInfo for MockSystemInfo {
    fn facts(&self) -> SystemFacts {
        SystemFacts {
            cpu_arch: "aarch64".into(),
            physical_cores: 8,
            total_memory_bytes: 16 * 1024 * 1024 * 1024,
            os_version: Some("15.1.0".into()),
        }
    }
}

pub fn services() -> PlatformServices {
    build().0
}

pub fn build() -> (PlatformServices, MockHandles) {
    let perms = Arc::new(MockPerms::new());
    let h = MockHandles {
        capture: Arc::new(MockCapture::new(perms.clone())),
        mic: Arc::new(MockMic::new(perms.clone())),
        room_mic: Arc::new(MockMic::new(perms.clone())),
        output: Arc::new(MockOutput::new()),
        default_input: Arc::new(MockDefaultInput::new()),
        vmic: Arc::new(MockVmic::new()),
        hotkey: Arc::new(MockHotkey::new()),
        perms,
        system_audio_perm: Arc::new(MockPermProbe::default()),
        overlay: Arc::new(MockOverlay::default()),
        tray: Arc::new(MockTray::new()),
        secrets: Arc::new(MockSecrets::default()),
        autolaunch: Arc::new(MockAutoLaunch::default()),
        power: Arc::new(MockPower::new()),
        presence: Arc::new(MockPresence::new()),
        speech: Arc::new(MockSystemSpeech::new()),
        system_mt: Arc::new(MockSystemMt::default()),
        clipboard: Arc::new(MockClipboard::default()),
        mic_routing: Arc::new(StaticMicRoutes::default()),
        output_apps: Arc::new(StaticAudibleApps::default()),
    };
    let s = PlatformServices {
        capture: h.capture.clone(),
        mic: h.mic.clone(),
        room_mic: h.room_mic.clone(),
        output: h.output.clone(),
        default_input: h.default_input.clone(),
        vmic: h.vmic.clone(),
        hotkey: h.hotkey.clone(),
        perms: h.perms.clone(),
        system_audio_perm: h.system_audio_perm.clone(),
        overlay: h.overlay.clone(),
        tray: h.tray.clone(),
        secrets: h.secrets.clone(),
        autolaunch: h.autolaunch.clone(),
        dirs: Arc::new(MockDirs),
        power: h.power.clone(),
        idle: h.presence.clone(),
        screen_lock: h.presence.clone(),
        sys: Arc::new(MockSystemInfo),
        speech: h.speech.clone(),
        system_mt: h.system_mt.clone(),
        clipboard: h.clipboard.clone(),
        mic_routing: h.mic_routing.clone(),
        output_apps: h.output_apps.clone(),
        caps: mock_caps(),
    };
    (s, h)
}

/// 剪贴板 mock（票 15 / C5）：记录写入内容与次数；默认三个表示都成功，可脚本化失败或缺失。
pub struct MockClipboard {
    state: Mutex<ClipboardState>,
}

struct ClipboardState {
    last: Option<RichClipboard>,
    writes: usize,
    formats: ClipboardFormats,
    fail: bool,
}

impl Default for MockClipboard {
    fn default() -> Self {
        Self {
            state: Mutex::new(ClipboardState {
                last: None,
                writes: 0,
                formats: ClipboardFormats {
                    html: true,
                    rtfd: true,
                    text: true,
                },
                fail: false,
            }),
        }
    }
}

impl MockClipboard {
    /// 最近一次写入的表示（None = 还没写过）。
    pub fn last_write(&self) -> Option<RichClipboard> {
        lock(&self.state).last.clone()
    }
    /// 写入次数（含失败）。
    pub fn writes(&self) -> usize {
        lock(&self.state).writes
    }
    /// 指定后续写入按位报告的表示（模拟 RTFD 生成失败等）。
    pub fn set_formats(&self, formats: ClipboardFormats) {
        lock(&self.state).formats = formats;
    }
    /// 让后续写入整体失败（平台错误，模拟剪贴板不可用）。
    pub fn set_fail(&self, fail: bool) {
        lock(&self.state).fail = fail;
    }
}

impl Clipboard for MockClipboard {
    fn write_rich(&self, payload: &RichClipboard) -> PResult<ClipboardFormats> {
        let mut s = lock(&self.state);
        s.writes += 1;
        s.last = Some(payload.clone());
        if s.fail {
            return Err(PlatformError::Os("clipboard_write_failed".into()));
        }
        Ok(s.formats)
    }
}

pub struct MockCapture {
    frames: broadcast::Sender<AudioFrame>,
    events: broadcast::Sender<CaptureEvent>,
    state: Mutex<CaptureState>,
    perms: Arc<MockPerms>,
}
#[derive(Default)]
struct CaptureState {
    next_id: u64,
    active: Option<u64>,
    revoked: bool,
    device_lost: bool,
    exclude_supported: bool,
    /// 最近一次 `start` 的完整参数（e2e 真实装配断言用：按应用过滤与排除自身）。
    last_opts: Option<CaptureOpts>,
    /// `start` 次数（e2e 断言“同一选择不重建”）。
    starts: usize,
    /// AC-01 声道探测（默认 C=N=2、探测成功）。
    tap_caps: TapCaps,
}
impl MockCapture {
    fn new(perms: Arc<MockPerms>) -> Self {
        Self {
            perms,
            frames: chan(FRAME_CHANNEL_CAP),
            events: chan(EVENT_CHANNEL_CAP),
            state: Mutex::new(CaptureState {
                exclude_supported: true,
                tap_caps: TapCaps::Probed {
                    tap_channels: 2,
                    mic_channels: 2,
                },
                ..Default::default()
            }),
        }
    }
    pub fn push_frame(&self, f: AudioFrame) {
        let _ = self.frames.send(f);
    }
    pub fn emit(&self, e: CaptureEvent) {
        let _ = self.events.send(e);
    }
    pub fn is_active(&self) -> bool {
        lock(&self.state).active.is_some()
    }
    /// 最近一次 `start` 的完整参数（None = 还没开过；按应用过滤与排除自身的装配断言用）。
    pub fn last_opts(&self) -> Option<CaptureOpts> {
        lock(&self.state).last_opts.clone()
    }
    /// `start` 被调用的次数（按应用过滤的“同一集合不重建”断言用）。
    pub fn start_count(&self) -> usize {
        lock(&self.state).starts
    }
    pub fn set_exclude_supported(&self, on: bool) {
        lock(&self.state).exclude_supported = on;
    }
    /// 预置 AC-01 的声道探测结果（`ProbeFailed` = 读不到），并按真实平台的行为发一次
    /// `CaptureEvent::TapCaps`（探测完成，成功与失败都发）。
    pub fn set_tap_caps(&self, caps: TapCaps) {
        lock(&self.state).tap_caps = caps.clone();
        self.emit(CaptureEvent::TapCaps(caps));
    }
    pub fn revoke_permission(&self) {
        let mut s = lock(&self.state);
        s.revoked = true;
        s.active = None;
        drop(s);
        self.emit(CaptureEvent::PermissionLost);
    }
    pub fn grant_permission(&self) {
        lock(&self.state).revoked = false;
    }
    pub fn disconnect_device(&self) {
        let mut s = lock(&self.state);
        s.active = None;
        s.device_lost = true;
        drop(s);
        self.emit(CaptureEvent::DeviceChanged);
    }
    pub fn reconnect_device(&self) {
        lock(&self.state).device_lost = false;
    }
}
impl SystemAudioCapture for MockCapture {
    fn capabilities(&self) -> CaptureCaps {
        CaptureCaps {
            exclude_self: lock(&self.state).exclude_supported,
            per_app: true,
            sample_rates: vec![48_000],
        }
    }
    fn tap_caps(&self) -> TapCaps {
        lock(&self.state).tap_caps.clone()
    }
    fn start(&self, opts: CaptureOpts) -> PResult<CaptureHandle> {
        let mut s = lock(&self.state);
        if s.revoked || self.perms.state(PermKind::SystemAudio) == PermState::Denied {
            s.active = None;
            drop(s);
            self.emit(CaptureEvent::PermissionLost);
            return Err(PlatformError::PermissionDenied(PermKind::SystemAudio));
        }
        if s.device_lost {
            return Err(PlatformError::DeviceLost);
        }
        s.next_id += 1;
        let id = s.next_id;
        s.active = Some(id);
        s.last_opts = Some(opts.clone());
        s.starts += 1;
        Ok(CaptureHandle {
            id,
            effective_exclude_self: opts.exclude_self && s.exclude_supported,
        })
    }
    fn stop(&self, h: CaptureHandle) -> PResult<()> {
        let mut s = lock(&self.state);
        if s.active == Some(h.id) {
            s.active = None;
            Ok(())
        } else {
            Err(PlatformError::Os("invalid handle".into()))
        }
    }
    fn frames(&self) -> broadcast::Receiver<AudioFrame> {
        self.frames.subscribe()
    }
    fn events(&self) -> broadcast::Receiver<CaptureEvent> {
        self.events.subscribe()
    }
}

/// 麦克风采集 mock：权限取自 `MockPerms`（Microphone 为 Denied 时 `start` 返回 `PermissionDenied`），
/// 记录开关次数与最近一次的设备，可脚本化下一次 `start` 失败，`push_frame` 模拟设备出帧（仅在采集开着时送达）。
pub struct MockMic {
    frames: broadcast::Sender<AudioFrame>,
    events: broadcast::Sender<CaptureEvent>,
    state: Mutex<MicState>,
    perms: Arc<MockPerms>,
}
#[derive(Default)]
struct MicState {
    next_id: u64,
    active: Option<u64>,
    starts: usize,
    stops: usize,
    devices: Vec<Option<DeviceId>>,
    fail_next: Option<PlatformError>,
    /// 最近一次 `start` 请求的 AEC 模式（AC-02 验收：开关值确实到达平台）。
    aec: bool,
    /// 接收到的参考帧数（24kHz 单声道，按 `push_reference` 调用计）。
    reference_frames: u64,
    /// 最近一段参考信号（已按假实现转换到 16k），供 `push_samples` 混入。
    reference_16k: Vec<f32>,
}

/// 假 AEC 对注入参考信号的固定衰减（AC-02）：不模拟真实 DSP，只证明接线与衰减量。
pub const MOCK_AEC_ATTEN_DB: f32 = -12.0;
impl MockMic {
    fn new(perms: Arc<MockPerms>) -> Self {
        Self {
            perms,
            frames: chan(FRAME_CHANNEL_CAP),
            events: chan(EVENT_CHANNEL_CAP),
            state: Mutex::new(MicState::default()),
        }
    }
    /// 模拟设备出帧；采集未开时丢弃（与真实设备一致：没开就没有帧）。返回是否送达。
    pub fn push_frame(&self, f: AudioFrame) -> bool {
        let s = lock(&self.state);
        if s.active.is_none() {
            return false;
        }
        // 假 AEC：把注入的参考信号当作已混进麦克风帧的回声，按固定衰减留下残差。
        // 不模拟真实 DSP；只证明参考到达、开关到达与衰减量（AC-02 的 AC2-a）。
        if s.aec && f.source == FrameSource::Mic && !s.reference_16k.is_empty() {
            let gain = 10.0_f32.powf(MOCK_AEC_ATTEN_DB / 20.0);
            let refs = s.reference_16k.clone();
            let mut out = Vec::with_capacity(f.samples.len());
            for (i, v) in f.samples.iter().enumerate() {
                let r = refs.get(i).copied().unwrap_or(0.0);
                out.push(v - (1.0 - gain) * r);
            }
            drop(s);
            let _ = self.frames.send(AudioFrame {
                samples: out.into(),
                ..f
            });
            return true;
        }
        drop(s);
        let _ = self.frames.send(f);
        true
    }
    /// 便捷：送一块 16k 单声道样本。
    pub fn push_samples(&self, samples: Vec<f32>) -> bool {
        self.push_frame(AudioFrame {
            samples: samples.into(),
            sample_rate: MIC_FRAME_RATE,
            channels: 1,
            ts_mono_ns: 0,
            source: FrameSource::Mic,
        })
    }
    pub fn emit(&self, e: CaptureEvent) {
        let _ = self.events.send(e);
    }
    pub fn is_active(&self) -> bool {
        lock(&self.state).active.is_some()
    }
    pub fn start_count(&self) -> usize {
        lock(&self.state).starts
    }
    pub fn stop_count(&self) -> usize {
        lock(&self.state).stops
    }
    /// 每次成功 `start` 请求的设备（`None` = 系统默认）。
    pub fn devices(&self) -> Vec<Option<DeviceId>> {
        lock(&self.state).devices.clone()
    }
    /// 让下一次 `start` 失败一次。
    pub fn fail_next_start(&self, e: PlatformError) {
        lock(&self.state).fail_next = Some(e);
    }
    /// 最近一次 `start` 请求的 AEC 模式（AC2-a：开关值到达平台）。
    pub fn aec_mode(&self) -> bool {
        lock(&self.state).aec
    }
    /// 已接收的参考帧数（AC2-a：假采集确实收到参考信号）。
    pub fn reference_frames(&self) -> u64 {
        lock(&self.state).reference_frames
    }
}

impl MicCapture for MockMic {
    fn start(&self, opts: MicOpts) -> PResult<CaptureHandle> {
        if self.perms.state(PermKind::Microphone) == PermState::Denied {
            self.emit(CaptureEvent::PermissionLost);
            return Err(PlatformError::PermissionDenied(PermKind::Microphone));
        }
        let mut s = lock(&self.state);
        if let Some(e) = s.fail_next.take() {
            return Err(e);
        }
        if s.active.is_some() {
            return Err(PlatformError::Os("mic already started".into()));
        }
        s.next_id += 1;
        let id = s.next_id;
        s.active = Some(id);
        s.starts += 1;
        s.aec = opts.aec;
        s.reference_frames = 0;
        s.reference_16k.clear();
        s.devices.push(opts.device);
        Ok(CaptureHandle {
            id,
            effective_exclude_self: false,
        })
    }
    /// 参考信号是播放端实际格式 24kHz 单声道 f32；假实现按 **3 进 2 出**（24k→16k）降到 16k：
    /// 一帧 20ms 参考（480 样本）正好覆盖一帧 20ms 麦克风（320 样本），整帧都有回声可减。
    /// 测试替身，不参与生产重采样；生产 24k→16k 用 platform-macos 的 `PcmResampler`。
    fn push_reference(&self, samples: &[f32]) {
        let mut s = lock(&self.state);
        if s.active.is_none() || !s.aec {
            return;
        }
        s.reference_frames += 1;
        s.reference_16k.clear();
        s.reference_16k.reserve(samples.len() * 2 / 3);
        for c in samples.as_chunks::<3>().0 {
            s.reference_16k.push((c[0] + c[1]) / 2.0);
            s.reference_16k.push((c[1] + c[2]) / 2.0);
        }
    }
    fn stop(&self, h: CaptureHandle) -> PResult<()> {
        let mut s = lock(&self.state);
        if s.active == Some(h.id) {
            s.active = None;
            s.stops += 1;
            Ok(())
        } else {
            Err(PlatformError::Os("invalid handle".into()))
        }
    }
    fn frames(&self) -> broadcast::Receiver<AudioFrame> {
        self.frames.subscribe()
    }
    fn events(&self) -> broadcast::Receiver<CaptureEvent> {
        self.events.subscribe()
    }
}

pub struct MockOutput {
    devices: Mutex<Vec<AudioDevice>>,
    events: broadcast::Sender<DeviceEvent>,
}
impl MockOutput {
    fn new() -> Self {
        let dev = |id: &str, name: &str, t| AudioDevice {
            id: DeviceId(id.into()),
            uid: format!("uid-{id}"),
            name: name.into(),
            is_input: false,
            is_output: true,
            transport: t,
        };
        Self {
            devices: Mutex::new(vec![
                dev("builtin", "Built-in Output", Transport::BuiltIn),
                dev("vmic", "Virtual Mic", Transport::Virtual),
            ]),
            events: chan(EVENT_CHANNEL_CAP),
        }
    }
    pub fn add_device(&self, d: AudioDevice) {
        let id = d.id.clone();
        lock(&self.devices).push(d);
        let _ = self.events.send(DeviceEvent::Added(id));
    }
    pub fn remove_device(&self, id: &DeviceId) {
        lock(&self.devices).retain(|d| &d.id != id);
        let _ = self.events.send(DeviceEvent::Removed(id.clone()));
    }
    pub fn set_default(&self, id: &DeviceId) {
        let _ = self.events.send(DeviceEvent::DefaultChanged(id.clone()));
    }
}
impl AudioOutput for MockOutput {
    fn list_devices(&self) -> PResult<Vec<AudioDevice>> {
        Ok(lock(&self.devices).clone())
    }
    fn open(&self, dev: &DeviceId, fmt: OutFormat) -> PResult<OutputStream> {
        if !lock(&self.devices).iter().any(|d| &d.id == dev) {
            return Err(PlatformError::DeviceNotFound(dev.0.clone()));
        }
        Ok(OutputStream {
            device: dev.clone(),
            format: fmt,
            played_samples: Arc::new(AtomicU64::new(0)),
        })
    }
    fn events(&self) -> broadcast::Receiver<DeviceEvent> {
        self.events.subscribe()
    }
}

/// 系统默认输入读写（票 16）：内存当前值 + 写入流水；`fail_next` 让下一次写入报错（还原失败路径）。
pub struct MockDefaultInput {
    current: Mutex<Option<DeviceId>>,
    sets: Mutex<Vec<DeviceId>>,
    fail_next: AtomicBool,
    /// 读+写总次数（票 16：开关关闭时断言“完全不读写系统默认输入”）。
    ops: AtomicUsize,
}

impl MockDefaultInput {
    fn new() -> Self {
        Self {
            current: Mutex::new(None),
            sets: Mutex::new(Vec::new()),
            fail_next: AtomicBool::new(false),
            ops: AtomicUsize::new(0),
        }
    }
    /// 当前值（测试播种/断言）。
    pub fn current(&self) -> Option<DeviceId> {
        lock(&self.current).clone()
    }
    /// 模拟系统里的默认输入（含用户手动改动）。
    pub fn set_current(&self, id: Option<DeviceId>) {
        *lock(&self.current) = id;
    }
    /// 本应用写入过的设备（按顺序）。
    pub fn sets(&self) -> Vec<DeviceId> {
        lock(&self.sets).clone()
    }
    pub fn fail_next(&self, on: bool) {
        self.fail_next.store(on, Ordering::SeqCst);
    }
    /// 读+写总次数（开关关闭时须保持不变）。
    pub fn ops(&self) -> usize {
        self.ops.load(Ordering::SeqCst)
    }
}

impl DefaultInputControl for MockDefaultInput {
    fn default_input(&self) -> PResult<Option<DeviceId>> {
        self.ops.fetch_add(1, Ordering::SeqCst);
        Ok(lock(&self.current).clone())
    }
    fn set_default_input(&self, id: &DeviceId) -> PResult<()> {
        self.ops.fetch_add(1, Ordering::SeqCst);
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(PlatformError::Os("mock default-input write failed".into()));
        }
        lock(&self.sets).push(id.clone());
        *lock(&self.current) = Some(id.clone());
        Ok(())
    }
}

pub struct MockVmic {
    state: Mutex<VmicState>,
    in_use: Mutex<bool>,
}
impl MockVmic {
    fn new() -> Self {
        Self {
            state: Mutex::new(VmicState::Missing),
            in_use: Mutex::new(false),
        }
    }
    pub fn set_state(&self, s: VmicState) {
        *lock(&self.state) = s;
    }
    pub fn set_in_use(&self, on: bool) {
        *lock(&self.in_use) = on;
    }
}
impl VirtualMicProvider for MockVmic {
    fn detect(&self) -> PResult<VmicState> {
        Ok(lock(&self.state).clone())
    }
    fn install_guide(&self) -> InstallGuide {
        InstallGuide {
            steps: vec![
                "下载安装包".into(),
                "运行安装器".into(),
                "重启音频服务".into(),
            ],
            needs_admin: true,
        }
    }
    fn install(&self, progress: ProgressTx) -> PResult<()> {
        *lock(&self.state) = VmicState::Installing;
        for p in [0.0, 0.5, 1.0] {
            let _ = progress.try_send(p);
        }
        *lock(&self.state) = VmicState::Present {
            device_id: DeviceId("vmic".into()),
        };
        Ok(())
    }
    fn device(&self) -> Option<DeviceId> {
        match &*lock(&self.state) {
            VmicState::Present { device_id } => Some(device_id.clone()),
            _ => None,
        }
    }
    fn display_name(&self) -> String {
        "Virtual Mic".into()
    }
    fn virtual_mic_in_use(&self) -> PResult<bool> {
        Ok(*lock(&self.in_use))
    }
}

pub struct MockHotkey {
    registered: Mutex<HashMap<HotkeyId, KeyCombo>>,
    /// 当前按住的热键（T-06：模拟平台查询当前按下集合）。
    pressed_set: Mutex<std::collections::HashSet<HotkeyId>>,
    events: broadcast::Sender<HotkeyEvent>,
    /// (已调用 register 次数, 令第 N 次调用失败的 N，1 起算)。
    fail_nth: Mutex<(usize, Option<usize>)>,
}
impl MockHotkey {
    fn new() -> Self {
        Self {
            registered: Mutex::new(HashMap::new()),
            pressed_set: Mutex::new(std::collections::HashSet::new()),
            events: chan(EVENT_CHANNEL_CAP),
            fail_nth: Mutex::new((0, None)),
        }
    }
    /// 令此后第 `n` 次 register 调用（1 起算，计数从本调用起重置）返回错误。
    pub fn fail_nth_register(&self, n: usize) {
        *lock(&self.fail_nth) = (0, Some(n));
    }
    pub fn press(&self, id: HotkeyId, ts: u64) -> bool {
        let ok = lock(&self.registered).contains_key(&id);
        if ok {
            lock(&self.pressed_set).insert(id);
            let _ = self.events.send(HotkeyEvent::Pressed(id, ts));
        }
        ok
    }
    pub fn release(&self, id: HotkeyId, ts: u64) -> bool {
        let ok = lock(&self.registered).contains_key(&id);
        if ok {
            lock(&self.pressed_set).remove(&id);
            let _ = self.events.send(HotkeyEvent::Released(id, ts));
        }
        ok
    }
    /// 测试：物理键已经松开，但 `Released` 事件丢失（只更新按住集合，不发事件）。
    /// `HotkeyService::pressed()` 会如实报告“已松开”，供运行时补回收尾（票 06）。
    pub fn release_without_event(&self, id: HotkeyId) {
        lock(&self.pressed_set).remove(&id);
    }
    pub fn registered(&self) -> usize {
        lock(&self.registered).len()
    }
    /// 该 id 当前注册的键位（未注册 = None）；测试断言改键/回滚用。
    pub fn combo(&self, id: HotkeyId) -> Option<KeyCombo> {
        lock(&self.registered).get(&id).cloned()
    }
}
impl HotkeyService for MockHotkey {
    fn register(&self, id: HotkeyId, combo: KeyCombo) -> PResult<()> {
        {
            let mut f = lock(&self.fail_nth);
            f.0 += 1;
            if f.1 == Some(f.0) {
                return Err(PlatformError::Os("injected register failure".into()));
            }
        }
        if self.is_reserved(&combo) {
            return Err(PlatformError::Os("reserved combo".into()));
        }
        let mut r = lock(&self.registered);
        if r.contains_key(&id) {
            return Err(PlatformError::Os("id already registered".into()));
        }
        if r.values().any(|c| c == &combo) {
            return Err(PlatformError::Os("combo already registered".into()));
        }
        r.insert(id, combo);
        Ok(())
    }
    fn unregister(&self, id: HotkeyId) -> PResult<()> {
        lock(&self.registered).remove(&id);
        Ok(())
    }
    fn events(&self) -> broadcast::Receiver<HotkeyEvent> {
        self.events.subscribe()
    }
    fn is_reserved(&self, combo: &KeyCombo) -> bool {
        combo.cmd && matches!(combo.key.as_str(), "q" | "space" | "tab")
    }
    fn pressed(&self) -> Option<Vec<HotkeyId>> {
        Some(lock(&self.pressed_set).iter().copied().collect())
    }
    fn backend(&self) -> HotkeyBackend {
        HotkeyBackend::Native
    }
    /// mock 模拟 macOS（`is_reserved` 同理）：⌃⌥ 记法。
    fn format_hotkey_display(&self, combo: &KeyCombo) -> String {
        crate::hotkey_logic::format_hotkey_mac(combo)
    }
}

pub struct MockPerms {
    states: Mutex<HashMap<PermKind, PermState>>,
    request_result: Mutex<PermState>,
    settings_opened: Mutex<Vec<PermKind>>,
    sound_settings_opened: std::sync::atomic::AtomicUsize,
    sound_input_settings_opened: std::sync::atomic::AtomicUsize,
    events: broadcast::Sender<PermEvent>,
}
impl MockPerms {
    fn new() -> Self {
        let mut m = HashMap::new();
        for k in [
            PermKind::Microphone,
            PermKind::SystemAudio,
            PermKind::InputMonitoring,
        ] {
            m.insert(k, PermState::NotDetermined);
        }
        m.insert(PermKind::Accessibility, PermState::NotApplicable);
        Self {
            states: Mutex::new(m),
            request_result: Mutex::new(PermState::Granted),
            settings_opened: Mutex::new(Vec::new()),
            sound_settings_opened: std::sync::atomic::AtomicUsize::new(0),
            sound_input_settings_opened: std::sync::atomic::AtomicUsize::new(0),
            events: chan(EVENT_CHANNEL_CAP),
        }
    }
    pub fn set_state(&self, k: PermKind, s: PermState) {
        lock(&self.states).insert(k, s);
        let _ = self.events.send(PermEvent::Changed(k, s));
    }
    pub fn revoke(&self, k: PermKind) {
        self.set_state(k, PermState::Denied);
    }
    pub fn set_request_result(&self, s: PermState) {
        *lock(&self.request_result) = s;
    }
    /// `open_sound_output_settings` 被调用的次数（N-290）。
    pub fn sound_settings_opened(&self) -> usize {
        self.sound_settings_opened
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    /// `open_sound_input_settings` 被调用的次数。
    pub fn sound_input_settings_opened(&self) -> usize {
        self.sound_input_settings_opened
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn settings_opened(&self) -> Vec<PermKind> {
        lock(&self.settings_opened).clone()
    }
}
impl PermissionManager for MockPerms {
    fn state(&self, k: PermKind) -> PermState {
        lock(&self.states)
            .get(&k)
            .copied()
            .unwrap_or(PermState::NotApplicable)
    }
    fn request(&self, k: PermKind) -> PResult<PermState> {
        let cur = self.state(k);
        if cur != PermState::NotDetermined {
            return Ok(cur);
        }
        let next = *lock(&self.request_result);
        self.set_state(k, next);
        Ok(next)
    }
    fn open_settings(&self, k: PermKind) -> PResult<()> {
        lock(&self.settings_opened).push(k);
        Ok(())
    }
    fn open_sound_output_settings(&self) -> PResult<()> {
        self.sound_settings_opened
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    fn open_sound_input_settings(&self) -> PResult<()> {
        self.sound_input_settings_opened
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    fn events(&self) -> broadcast::Receiver<PermEvent> {
        self.events.subscribe()
    }
}

/// 系统音频权限探测 mock：可脚本化预检结果与创建 tap 的结果，并记录调用次数。
pub struct MockPermProbe {
    preflight: Mutex<TccPreflight>,
    tap_result: Mutex<PResult<TapProbe>>,
    tap_calls: AtomicUsize,
    live_signal_seen: AtomicBool,
    /// 让 `preflight` 先睡一段时间：给「失权瞬间」这种中间帧用例留出观察窗口。
    preflight_delay: Mutex<Option<std::time::Duration>>,
}
impl Default for MockPermProbe {
    fn default() -> Self {
        Self {
            preflight: Mutex::new(TccPreflight::NotDetermined),
            tap_result: Mutex::new(Ok(TapProbe::Verified)),
            tap_calls: AtomicUsize::new(0),
            live_signal_seen: AtomicBool::new(false),
            preflight_delay: Mutex::new(None),
        }
    }
}
impl MockPermProbe {
    pub fn set_preflight(&self, p: TccPreflight) {
        *lock(&self.preflight) = p;
    }
    pub fn set_tap_result(&self, r: PResult<TapProbe>) {
        *lock(&self.tap_result) = r;
    }
    pub fn tap_calls(&self) -> usize {
        self.tap_calls.load(Ordering::SeqCst)
    }
    /// 让之后的 `preflight` 先睡 `delay`（`None` = 不睡）。只给测试制造中间帧用。
    pub fn set_preflight_delay(&self, delay: Option<std::time::Duration>) {
        *lock(&self.preflight_delay) = delay;
    }
    /// 模拟“已见过系统声音非零样本”（#153 映射表的行 5）。
    pub fn set_live_signal_seen(&self, seen: bool) {
        self.live_signal_seen.store(seen, Ordering::SeqCst);
    }
}
impl SystemAudioPermProbe for MockPermProbe {
    fn preflight(&self) -> TccPreflight {
        if let Some(delay) = *lock(&self.preflight_delay) {
            std::thread::sleep(delay);
        }
        *lock(&self.preflight)
    }
    fn try_create_tap(&self) -> PResult<TapProbe> {
        self.tap_calls.fetch_add(1, Ordering::SeqCst);
        lock(&self.tap_result).clone()
    }
    fn live_signal_seen(&self) -> bool {
        self.live_signal_seen.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverlaySnapshot {
    pub created: bool,
    pub style: Option<OverlayStyle>,
    pub visible: bool,
}
#[derive(Default)]
pub struct MockOverlay {
    state: Mutex<OverlaySnapshot>,
    probe_fails: Mutex<bool>,
}
impl MockOverlay {
    pub fn snapshot(&self) -> OverlaySnapshot {
        lock(&self.state).clone()
    }
    pub fn set_probe_fails(&self, on: bool) {
        *lock(&self.probe_fails) = on;
    }
    fn with_created<R>(&self, f: impl FnOnce(&mut OverlaySnapshot) -> R) -> PResult<R> {
        let mut s = lock(&self.state);
        if !s.created {
            return Err(PlatformError::Os("overlay not created".into()));
        }
        Ok(f(&mut s))
    }
}
impl OverlayWindow for MockOverlay {
    fn create(&self, style: OverlayStyle) -> PResult<()> {
        let mut s = lock(&self.state);
        s.created = true;
        s.style = Some(style);
        Ok(())
    }
    fn set_style(&self, st: OverlayStyle) -> PResult<()> {
        self.with_created(|s| s.style = Some(st))
    }
    fn set_visible(&self, on: bool) -> PResult<()> {
        self.with_created(|s| s.visible = on)
    }
    fn probe_fullscreen(&self) -> PResult<ProbeResult> {
        self.with_created(|_| ())?;
        Ok(ProbeResult {
            covers_fullscreen: !*lock(&self.probe_fails),
        })
    }
}

pub struct MockTray {
    state: Mutex<Option<TrayState>>,
    menu: Mutex<MenuModel>,
    events: broadcast::Sender<TrayEvent>,
}
impl MockTray {
    fn new() -> Self {
        Self {
            state: Mutex::new(None),
            menu: Mutex::new(MenuModel::default()),
            events: chan(EVENT_CHANNEL_CAP),
        }
    }
    pub fn current_state(&self) -> Option<TrayState> {
        *lock(&self.state)
    }
    pub fn current_menu(&self) -> MenuModel {
        lock(&self.menu).clone()
    }
    pub fn click(&self, item: &str) {
        let _ = self.events.send(TrayEvent::MenuItem(item.into()));
    }
}
impl TrayService for MockTray {
    fn set_state(&self, s: TrayState) -> PResult<()> {
        *lock(&self.state) = Some(s);
        Ok(())
    }
    fn set_menu(&self, m: MenuModel) -> PResult<()> {
        *lock(&self.menu) = m;
        Ok(())
    }
    fn events(&self) -> broadcast::Receiver<TrayEvent> {
        self.events.subscribe()
    }
}

#[derive(Default)]
pub struct MockSecrets(Mutex<HashMap<String, String>>);
impl SecretStore for MockSecrets {
    fn get(&self, key: &str) -> PResult<Option<String>> {
        Ok(lock(&self.0).get(key).cloned())
    }
    fn set(&self, key: &str, val: &str) -> PResult<()> {
        lock(&self.0).insert(key.into(), val.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> PResult<()> {
        lock(&self.0).remove(key);
        Ok(())
    }
}

#[derive(Default)]
pub struct MockAutoLaunch(Mutex<bool>);
impl AutoLaunch for MockAutoLaunch {
    fn is_enabled(&self) -> PResult<bool> {
        Ok(*lock(&self.0))
    }
    fn set_enabled(&self, on: bool) -> PResult<()> {
        *lock(&self.0) = on;
        Ok(())
    }
}

pub struct MockDirs;
impl MockDirs {
    fn root() -> PathBuf {
        std::env::temp_dir().join("ptt-mock")
    }
}
impl AppDirs for MockDirs {
    fn data_dir(&self) -> PathBuf {
        Self::root().join("data")
    }
    fn cache_dir(&self) -> PathBuf {
        Self::root().join("cache")
    }
    fn log_dir(&self) -> PathBuf {
        Self::root().join("log")
    }
    fn voices_dir(&self) -> PathBuf {
        Self::root().join("voices")
    }
}

pub struct MockPower {
    events: broadcast::Sender<PowerEvent>,
    thermal: Mutex<ThermalState>,
    network: Mutex<NetworkPath>,
    assertions: Arc<AtomicUsize>,
}
struct MockAssertion(Arc<AtomicUsize>);
impl PowerAssertion for MockAssertion {}
impl Drop for MockAssertion {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
impl MockPower {
    fn new() -> Self {
        Self {
            events: chan(EVENT_CHANNEL_CAP),
            thermal: Mutex::new(ThermalState::Nominal),
            network: Mutex::new(NetworkPath {
                online: true,
                kind: NetworkKind::Wifi,
            }),
            assertions: Arc::new(AtomicUsize::new(0)),
        }
    }
    pub fn sleep(&self) {
        let _ = self.events.send(PowerEvent::Sleep);
    }
    pub fn wake(&self) {
        let _ = self.events.send(PowerEvent::Wake);
    }
    pub fn set_thermal(&self, t: ThermalState) {
        *lock(&self.thermal) = t;
        let _ = self.events.send(PowerEvent::ThermalChanged(t));
    }
    pub fn set_network(&self, n: NetworkPath) {
        *lock(&self.network) = n;
        let _ = self.events.send(PowerEvent::NetworkChanged(n));
    }
    pub fn active_assertions(&self) -> usize {
        self.assertions.load(Ordering::SeqCst)
    }
}
impl PowerService for MockPower {
    fn events(&self) -> broadcast::Receiver<PowerEvent> {
        self.events.subscribe()
    }
    fn prevent_idle_sleep(&self) -> PResult<Box<dyn PowerAssertion>> {
        self.assertions.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MockAssertion(self.assertions.clone())))
    }
    fn thermal_state(&self) -> PResult<ThermalState> {
        Ok(*lock(&self.thermal))
    }
    fn network_path(&self) -> PResult<NetworkPath> {
        Ok(*lock(&self.network))
    }
}

/// 键鼠空闲 + 锁屏事实的脚本化实现（GE-2）。
pub struct MockPresence {
    idle_seconds: AtomicU64,
    locked: AtomicBool,
}
impl MockPresence {
    fn new() -> Self {
        Self {
            idle_seconds: AtomicU64::new(0),
            locked: AtomicBool::new(false),
        }
    }
    pub fn set_idle_seconds(&self, secs: u64) {
        self.idle_seconds.store(secs, Ordering::SeqCst);
    }
    pub fn set_locked(&self, locked: bool) {
        self.locked.store(locked, Ordering::SeqCst);
    }
}
impl UserIdleMonitor for MockPresence {
    fn idle_seconds(&self) -> PResult<u64> {
        Ok(self.idle_seconds.load(Ordering::SeqCst))
    }
}
impl ScreenLockState for MockPresence {
    fn locked(&self) -> PResult<bool> {
        Ok(self.locked.load(Ordering::SeqCst))
    }
}

/// 系统语音 mock（T-0024）：每个字符合成 `ms_per_char` 毫秒的静音，可脚本化失败；记录调用次数。
/// 同时挂在 `MockHandles.speech` 与 `PlatformServices.speech` 上。
pub struct MockSystemSpeech {
    voices: Mutex<Vec<SystemVoice>>,
    fail: Mutex<Option<PlatformError>>,
    calls: AtomicUsize,
    sample_rate: u32,
    ms_per_char: u32,
}
impl MockSystemSpeech {
    /// 默认带 `zh-CN`、`en-US` 两个音色，22.05kHz，每字 50ms。
    pub fn new() -> Self {
        Self {
            voices: Mutex::new(vec![
                SystemVoice {
                    id: "mock.zh".into(),
                    name: "Mock 中文".into(),
                    lang: "zh-CN".into(),
                },
                SystemVoice {
                    id: "mock.en".into(),
                    name: "Mock English".into(),
                    lang: "en-US".into(),
                },
            ]),
            fail: Mutex::new(None),
            calls: AtomicUsize::new(0),
            sample_rate: 22_050,
            ms_per_char: 50,
        }
    }
    pub fn set_voices(&self, v: Vec<SystemVoice>) {
        *lock(&self.voices) = v;
    }
    /// 之后的每次 `synthesize` 都返回该错误；`None` 恢复正常。
    pub fn set_failure(&self, e: Option<PlatformError>) {
        *lock(&self.fail) = e;
    }
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}
impl Default for MockSystemSpeech {
    fn default() -> Self {
        Self::new()
    }
}
impl SystemSpeech for MockSystemSpeech {
    fn list_voices(&self) -> PResult<Vec<SystemVoice>> {
        Ok(lock(&self.voices).clone())
    }
    fn synthesize(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: &str,
        _rate: f32,
    ) -> PResult<TtsChunk> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(e) = lock(&self.fail).clone() {
            return Err(e);
        }
        let main = lang.split('-').next().unwrap_or(lang);
        let ok = lock(&self.voices).iter().any(|v| match voice {
            Some(id) => v.id == id,
            None => v.lang.split('-').next().unwrap_or("") == main,
        });
        if !ok {
            return Err(PlatformError::Unsupported);
        }
        let n = text.chars().count() * (self.sample_rate / 1000 * self.ms_per_char) as usize;
        Ok(TtsChunk {
            samples: vec![0.0; n],
            sample_rate: self.sample_rate,
            is_last: true,
        })
    }
}

/// 系统翻译的确定性 mock：默认 `installed` + 回显；测试可改三态与失败。
#[derive(Default)]
pub struct MockSystemMt {
    state: Mutex<Option<SystemMtState>>,
    prepare: Mutex<Option<SystemMtPrepareOutcome>>,
    fail: Mutex<Option<PlatformError>>,
    calls: std::sync::atomic::AtomicU32,
}

impl MockSystemMt {
    pub fn set_state(&self, s: SystemMtState) {
        *lock(&self.state) = Some(s);
    }
    pub fn set_prepare(&self, o: SystemMtPrepareOutcome) {
        *lock(&self.prepare) = Some(o);
    }
    pub fn set_fail(&self, e: PlatformError) {
        *lock(&self.fail) = Some(e);
    }
    pub fn calls(&self) -> u32 {
        self.calls.load(Ordering::SeqCst)
    }
}

impl SystemMt for MockSystemMt {
    fn status(&self, src: String, dst: String) -> BoxFuture<PResult<SystemMtStatus>> {
        let state = lock(&self.state)
            .as_ref()
            .copied()
            .unwrap_or(SystemMtState::Installed);
        let fail = lock(&self.fail).clone();
        Box::pin(async move {
            if let Some(e) = fail {
                return Err(e);
            }
            Ok(SystemMtStatus { state, src, dst })
        })
    }
    fn prepare(&self, src: String, dst: String) -> BoxFuture<PResult<SystemMtPrepareOutcome>> {
        let out = lock(&self.prepare)
            .as_ref()
            .copied()
            .unwrap_or(SystemMtPrepareOutcome::Installed);
        let state = if out == SystemMtPrepareOutcome::Installed {
            SystemMtState::Installed
        } else {
            lock(&self.state)
                .as_ref()
                .copied()
                .unwrap_or(SystemMtState::Supported)
        };
        if out == SystemMtPrepareOutcome::Installed {
            *lock(&self.state) = Some(state);
        }
        let fail = lock(&self.fail).clone();
        Box::pin(async move {
            let _ = (src, dst);
            if let Some(e) = fail {
                return Err(e);
            }
            let _ = state;
            Ok(out)
        })
    }
    fn translate(&self, _: u64, text: String, _: String, _: String) -> BoxFuture<PResult<String>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let fail = lock(&self.fail).clone();
        Box::pin(async move {
            if let Some(e) = fail {
                return Err(e);
            }
            Ok(format!("[sys] {text}"))
        })
    }
}

/// 麦克风路由事实的确定性 mock：默认 `Ok(vec![])`；测试可设定读数或设为读不到。
pub struct StaticMicRoutes {
    /// `None` = 系统级读不到（`Err(Unsupported)`）。
    state: Mutex<Option<Vec<AppMicRoute>>>,
    calls: AtomicU32,
}

impl Default for StaticMicRoutes {
    fn default() -> Self {
        Self {
            state: Mutex::new(Some(Vec::new())),
            calls: AtomicU32::new(0),
        }
    }
}

impl StaticMicRoutes {
    pub fn set(&self, routes: Option<Vec<AppMicRoute>>) {
        *lock(&self.state) = routes;
    }
    pub fn calls(&self) -> u32 {
        self.calls.load(Ordering::SeqCst)
    }
}

impl MicRoutingFacts for StaticMicRoutes {
    fn app_mic_routes(&self) -> PResult<Vec<AppMicRoute>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        lock(&self.state).clone().ok_or(PlatformError::Unsupported)
    }
}

/// 正在出声的应用 mock（v1 卡 06）：`None` = 系统级读不到；默认「读到了、没有应用在出声」。
pub struct StaticAudibleApps {
    state: Mutex<Option<Vec<AudibleApp>>>,
    calls: AtomicU32,
}

impl Default for StaticAudibleApps {
    fn default() -> Self {
        Self {
            state: Mutex::new(Some(Vec::new())),
            calls: AtomicU32::new(0),
        }
    }
}

impl StaticAudibleApps {
    pub fn set(&self, apps: Option<Vec<AudibleApp>>) {
        *lock(&self.state) = apps;
    }
    pub fn calls(&self) -> u32 {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AudioAppFacts for StaticAudibleApps {
    fn audible_apps(&self) -> PResult<Vec<AudibleApp>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        lock(&self.state).clone().ok_or(PlatformError::Unsupported)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests;
