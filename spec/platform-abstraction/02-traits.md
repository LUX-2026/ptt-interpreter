# 平台抽象层规范（跨平台接口，v1 仅实现 macOS）·Trait 签名草案与文档对应

> 主题：Trait 签名草案与文档对应｜条数：1｜最后整理：2026-10-30

## 5. Trait 签名草案
线程模型约定：所有 trait 为 `Send + Sync`；回调通过 `tokio::sync::mpsc`/`broadcast` 通道投递到 core，不在 OS 回调线程执行业务逻辑；实时音频回调线程只做 `ringbuf` 写入，禁止分配与加锁。
**广播通道与丢弃策略（统一规则）**：音频帧用 `tokio::sync::broadcast`（容量 64 帧≈1.3s@20ms/帧）；订阅者落后时 `RecvError::Lagged(n)` → 记丢帧计数 `dropped_frames`（诊断页显示，>0 并持续增长时发 `perf_warning{kind:"cpu"}`），**不阻塞生产者，不重放**；订阅者必须在 Lagged 后继续接收（不得退出循环）。热键/权限/设备事件通道容量 32，事件不可丢：落后时合并为"状态快照"事件（订阅者随后调用 `state()` 读最新）。
**同步方法的异步使用**：trait 中标注为同步（`fn install` / `fn synth` / `fn state` 等）的方法可能阻塞（系统调用、提权、加载模型）；`core` 一律通过 `tokio::task::spawn_blocking` 调用，禁止在 async 任务或音频线程直接调用；耗时>100ms 的方法在 trait 文档注明 `/// blocking`。
**AudioFrame**（跨 crate 公共类型，定义在 `platform`，`core::ports` 复用）：`pub struct AudioFrame { pub samples: Arc<[f32]>, pub sample_rate: u32, pub channels: u16, pub ts_mono_ns: u64, pub source: FrameSource }`，`FrameSource = SystemMix | Mic | Playback`；规范化（重采样到 16k mono）由 `audio` crate 完成，平台层只交付原生格式；**唯一例外是 `MicCapture`**（W8）：麦克风帧在平台内已降混并重采样为 `MIC_FRAME_RATE`=16000Hz 单声道 f32（`source=Mic`），避免每次按键都把设备原生高码率帧搬过通道。

```rust
pub trait SystemAudioCapture: Send + Sync {
    fn capabilities(&self) -> CaptureCaps;                         // exclude_self, per_app, sample_rates
    fn start(&self, opts: CaptureOpts) -> PResult<CaptureHandle>;  // opts.exclude_self + opts.apps（bundle id；空=全部除自己）；返回 handle.effective_exclude_self: bool
    fn stop(&self, h: CaptureHandle) -> PResult<()>;
    fn frames(&self) -> broadcast::Receiver<AudioFrame>;           // f32 interleaved, 带 sample_rate/channels/ts
    fn events(&self) -> broadcast::Receiver<CaptureEvent>;         // DeviceChanged, Silence, PermissionLost, Idle, Snapshot(故障放弃)
}
// 按应用采集（v1 卡 06，A6）：`CaptureOpts.apps` 是 bundle id 列表；空 = 全部应用（本应用自身始终排除），
// 非空 = 只采集这些应用（含其 helper/子进程；命中规则 = 完全相等或 `{id}.` 前缀）。`apps` 非空但当前解析不到
// 任何进程对象时，**不得回退全局采集**：保持“只采集所选应用”的空 tap（无帧 → Idle）。
// `CaptureCaps.per_app` 表示平台是否支持按应用过滤；前端经 `PlatformCaps.can_per_app_audio` 读取，不自己判断平台。
// 麦克风采集（W8）：按住说话期间才 start、松开即 stop（隐私：不按键不开麦），同一时刻一路。
// 同室收音（A2，ADR-0023）复用本 trait：`PlatformServices.room_mic` 是**另一个独立实例**（不是 `mic`），
// 只在听源 room/both 期间以 `MicOpts{device: Some(uid)}` 启动（uid = `link.listen.room_mic`，绝不传 None —— 那是系统默认输入，
// 票 80 禁止回落）；与发言麦的互斥由 app 层状态机唯一判定（`StepCfg::room_mic_block`）。两实例各自开设备，避免
// 「发言直通还占着麦」时房间腿被 `mic already started` 直接顶掉；同一支物理麦由 CoreAudio 允许多个 IOProc。
pub trait MicCapture: Send + Sync {
    fn start(&self, opts: MicOpts) -> PResult<CaptureHandle>;  // blocking；MicOpts{device:Option<DeviceId>}，None=系统默认输入；首次开设备由系统弹权限框（只能用户点）
    fn stop(&self, h: CaptureHandle) -> PResult<()>;           // blocking；关设备
    fn frames(&self) -> broadcast::Receiver<AudioFrame>;       // 16k 单声道 f32，source=Mic
    fn events(&self) -> broadcast::Receiver<CaptureEvent>;     // PermissionLost(疑似，持续全零)/Silence/DeviceChanged/Snapshot(退避用尽)
}
// 错误约定：权限被拒（state=Denied/NeedsSystemSettings）→ start 返回 PermissionDenied(Microphone) 且发 PermissionLost，**不开设备**（被拒时系统给全零，会被误判成静音）；
// NotDetermined 放行；开着却持续全零只是“疑似”，app 层回读 PermissionManager::state(Microphone) 二次确认后才报 E_PERM_MIC（T-0035：无声≠未授权）。
// 设备切换由 app 层 DeviceManager 决策（DeviceAction::SwitchMic → 停开采集），后端不自行监听默认输入变化。
pub trait AudioOutput: Send + Sync {
    fn list_devices(&self) -> PResult<Vec<AudioDevice>>;
    fn open(&self, dev: &DeviceId, fmt: OutFormat) -> PResult<OutputStream>;  // 写入 ringbuf，返回已播放位置
    fn events(&self) -> broadcast::Receiver<DeviceEvent>;                      // Added/Removed/DefaultChanged
}
// 系统默认输入读写（v1 卡 16，A7）：只在用户打开 `devices.auto_default_input` 且听源=system 时由 app 层调用；
// 开关关闭时**一次都不读写**。平台层不保存任何“原麦”——记录在 app 层 `state.json auto_default_input`，
// 绝不把虚拟麦记成原麦；`set_default_input` 失败按 OS 错误如实返回，app 层据此保留记录；仅启动恢复失败时给 `E_AUTO_DEFAULT_RESTORE`。
pub trait DefaultInputControl: Send + Sync {
    fn default_input(&self) -> PResult<Option<DeviceId>>;          // None = 系统没有默认输入
    fn set_default_input(&self, id: &DeviceId) -> PResult<()>;     // blocking；写系统默认输入
}
pub trait VirtualMicProvider: Send + Sync {
    fn detect(&self) -> PResult<VmicState>;           // Present{device_id} | Missing | Installing
    fn install_guide(&self) -> InstallGuide;          // 步骤数据，供向导渲染；是否需管理员权限
    fn install(&self, progress: ProgressTx) -> PResult<()>;
    fn device(&self) -> Option<DeviceId>;
    fn display_name(&self) -> String;
}
// 发言链路的真实出口（W3，T-0010）：与 VirtualMicProvider（装机/探测）分开，只管“把一句话的 PCM 送进虚拟麦”。
pub trait VirtualMicWriter: Send + Sync {
    fn push_pcm24k(&self, pcm: &[i16]) -> usize;   // 追加 24kHz 单声道 s16，平台侧重采样到设备格式；返回因缓冲满丢弃的样本数
    fn flush(&self) -> usize;                       // 一句写完后冲刷重采样器尾巴
    fn check_alive(&self) -> PResult<()>;           // 设备流是否仍可用（采样率变化/设备被拔 → Err，上层丢弃并重开）
}
pub trait VirtualMicOpener: Send + Sync {
    fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>>;   // blocking；未装驱动 DriverMissing、设备丢失 DeviceLost；写入端 drop 即关闭设备流
}
pub trait HotkeyService: Send + Sync {
    fn register(&self, id: HotkeyId, combo: KeyCombo) -> PResult<()>;   // KeyCombo 用逻辑修饰键 Ctrl/Alt/Shift/Cmd
    fn unregister(&self, id: HotkeyId) -> PResult<()>;
    fn events(&self) -> broadcast::Receiver<HotkeyEvent>;               // Pressed/Released(id, ts)
    fn is_reserved(&self, combo: &KeyCombo) -> bool;                    // 系统保留键检测
    fn backend(&self) -> HotkeyBackend;                                 // 目前仅 Native（global-hotkey）；不使用 rdev/CGEventTap，松开丢失靠超时兜底
    fn format_hotkey_display(&self, combo: &KeyCombo) -> String { /* 默认规范写法 Ctrl+Alt+K；macOS 覆写为 ⌃⌥K */ }  // 面向用户的显示串；app 层一律经此取，不直接调某平台的格式化函数（T-0051）
    fn pressed(&self) -> Option<Vec<HotkeyId>> { None }                // 当前“按住中”的热键集合（T-06）；None = 后端不支持查询
}
// 事件通道积压丢事件时的重同步（T-06）：hold 键是状态型，app 用 `pressed()` 补发一次按下/松开，
// 免得“松开”丢了、麦克风一直录到按住上限。代价与边界：
// - 只有 hold 键能重同步；toggle/live 是边沿型（按一下翻转），丢一条后补发会重复翻转，故不补，仍由按住上限兜底。
// - 后端不支持查询必须返回 `None`，不能返回空集合——否则“查不到”会被当成“没按住”而提前收句。
// - 事件通道仍有界（`EVENT_CHANNEL_CAP=32`），不做阻塞/扩容：重同步把“丢事件”从功能故障降级为一次补发，
//   平台回调线程因此绝不会被消费者卡住（实时性优先）。
// 规格解析（纯函数，`ptt_platform::hotkey_logic::parse_hotkey`）：拒绝“仅 Option（或 Option+Shift）”的组合（SpecError::OptionOnly，
// 稳定标签 `option_only`）——macOS 15 起 RegisterEventHotKey 对其返回 -9868，注册必失败；须再带 Control 或 Command。
// 前端录入镜像（`lib/hotkeys` 的同名校验与文案 `settings.hotkeys.invalid.option_only`）待 T-0051B；用户配置里已有的仅 Option 旧键升级后会报 Invalid，见 `README.md` 的「已知限制」小节。
pub trait PermissionManager: Send + Sync {
    fn state(&self, k: PermKind) -> PermState;
    fn request(&self, k: PermKind) -> PResult<PermState>;
    fn open_settings(&self, k: PermKind) -> PResult<()>;
    fn events(&self) -> broadcast::Receiver<PermEvent>;                 // Changed(kind, state)
}
pub trait OverlayWindow: Send + Sync {
    fn create(&self, style: OverlayStyle) -> PResult<()>;               // Overlay | Bar | Plain
    fn set_style(&self, s: OverlayStyle) -> PResult<()>;
    fn set_visible(&self, on: bool) -> PResult<()>;
    fn probe_fullscreen(&self) -> PResult<ProbeResult>;                 // 全屏覆盖自检；失败由 core 走降级链
}
pub trait TrayService: Send + Sync {
    fn set_state(&self, s: TrayState) -> PResult<()>;                   // 图标状态
    fn set_menu(&self, m: MenuModel) -> PResult<()>;
    fn events(&self) -> broadcast::Receiver<TrayEvent>;
}
// 快捷操作体系（T-0049）扩展：MenuModel{items:Vec<MenuItem>}，MenuItem{id:String, label:String, enabled:bool,
// kind: Item | Check{checked:bool} | Submenu{children:Vec<MenuItem>} | Separator}；id 允许动态（scene.<id>）。
// 原 (String,String) 扁平项迁移为 kind=Item/Separator（分隔线 id "-"→Separator，状态行 enabled=false）。
// mock 与 Unsupported 同步；macOS 由 app 层 TauriTray 用 tauri 原生 CheckMenuItem/Submenu 构建，业务 crate 不含平台代码。
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> PResult<Option<String>>;
    fn set(&self, key: &str, val: &str) -> PResult<()>;
    fn delete(&self, key: &str) -> PResult<()>;
}
pub trait AutoLaunch: Send + Sync {
    fn is_enabled(&self) -> PResult<bool>;
    fn set_enabled(&self, on: bool) -> PResult<()>;
}
pub trait AppDirs: Send + Sync {
    fn data_dir(&self) -> PathBuf;      // 配置/会话库/模型
    fn cache_dir(&self) -> PathBuf;
    fn log_dir(&self) -> PathBuf;
    fn voices_dir(&self) -> PathBuf;
}
// 麦克风路由事实（v1 卡 05，A5）：只读列出「应用 → 此刻打开的输入设备」，供设备状态页显示
// 「{应用} 正在用 {设备}」。不是读会议软件设置，也不代表对方听得见；不得据此显示「已接通」。
// 刷新由 app 层在打开设备页 / `device_changed` 时触发，平台层不轮询、不监听。
pub trait MicRoutingFacts: Send + Sync {
    /// blocking；系统级读不到（进程对象列表/设备名不可用）→ `Err(Unsupported)`，界面整块写「读不到」；
    /// `Ok(vec![])` = 读到了，但此刻没有应用在用麦克风。
    fn app_mic_routes(&self) -> PResult<Vec<AppMicRoute>>;
}
```
