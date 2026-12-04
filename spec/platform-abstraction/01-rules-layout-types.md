# 平台抽象层规范（跨平台接口，v1 仅实现 macOS）·铁律、crate 布局、注入结构、通用类型

> 主题：铁律、crate 布局、注入结构、通用类型｜条数：4｜最后整理：2026-10-30

## 1. 铁律
1. `core / asr / tts / diar / translate / store / models / capability / audio` 等业务 crate 中**禁止**出现 `cfg(target_os)`、`cfg(target_vendor)` 及任何平台 API（CoreAudio、objc、windows-sys 等）。
2. 平台代码只允许存在于：`platform-macos`、`platform-windows`（占位：空实现 + `todo!()` 标注 + 返回 `Unsupported`）、`app` 里的平台工厂函数。
3. 业务 crate 只依赖 `platform` crate 里的 trait；用 `Arc<dyn Trait>` 经 `PlatformServices` 注入。
4. 平台差异一律通过 `capabilities()` 查询，不用"if macOS"判断。
5. 前端不判断平台（不读 navigator.platform），只读 IPC `platform_caps`。

## 2. crate 布局与 cfg 约定
```
crates/platform            # 仅 trait、错误类型、能力结构、mock（feature = "mock"）
crates/platform-macos      # 依赖 objc2 / coreaudio 等；整个 crate 只在 macOS 编译
crates/platform-windows    # 占位：lib.rs 全部返回 Unsupported
crates/app                 # 唯一允许 cfg(target_os) 的业务外位置：工厂函数
```
- `platform-macos` 在 `Cargo.toml` 用 `[target.'cfg(target_os = "macos")'.dependencies]`；`platform-windows` 同理。
- `app` 工厂：
```rust
pub fn build_services() -> PlatformServices {
    #[cfg(target_os = "macos")] { platform_macos::services() }
    #[cfg(target_os = "windows")] { platform_windows::services() }
}
```
- 测试使用 `platform::mock::services()`，全部 trait 有内存实现，可脚本化触发"设备断开""权限撤销"等事件。

## 3. 注入结构
```rust
pub struct PlatformServices {
    pub capture: Arc<dyn SystemAudioCapture>,
    pub mic: Arc<dyn MicCapture>,                  // W8：麦克风采集（发言链路音频源）
    pub room_mic: Arc<dyn MicCapture>,             // A2：房间麦（旁听同室收音源；独立实例，只以配置 UID 启动）
    pub output: Arc<dyn AudioOutput>,
    pub default_input: Arc<dyn DefaultInputControl>, // v1 卡 16：系统默认输入读写（自动切换用；开关关时不调用）
    pub vmic: Arc<dyn VirtualMicProvider>,
    pub hotkey: Arc<dyn HotkeyService>,
    pub perms: Arc<dyn PermissionManager>,
    pub overlay: Arc<dyn OverlayWindow>,
    pub tray: Arc<dyn TrayService>,
    pub secrets: Arc<dyn SecretStore>,
    pub autolaunch: Arc<dyn AutoLaunch>,
    pub dirs: Arc<dyn AppDirs>,
    pub power: Arc<dyn PowerService>,
    pub idle: Arc<dyn UserIdleMonitor>,              // GE-2：系统键鼠空闲秒数
    pub screen_lock: Arc<dyn ScreenLockState>,      // GE-2：会话是否锁屏
    pub sys: Arc<dyn SystemInfo>,                   // bl-13：本机硬件/系统事实（向导与档位判断）
    pub speech: Arc<dyn SystemSpeech>,               // 系统自带语音合成（固定音色降级链第二档）
    pub caps: PlatformCaps,
}
```

## 4. 通用类型
```rust
#[derive(thiserror::Error, Debug)]
pub enum PlatformError {
    #[error("unsupported on this platform")] Unsupported,
    #[error("permission denied: {0:?}")] PermissionDenied(PermKind),
    #[error("device not found: {0}")] DeviceNotFound(String),
    #[error("device lost")] DeviceLost,
    #[error("driver missing")] DriverMissing,
    #[error("os error: {0}")] Os(String),
}
pub type PResult<T> = Result<T, PlatformError>;

pub enum PermKind { Microphone, SystemAudio, InputMonitoring, Accessibility }
pub enum PermState { Granted, Denied, NotDetermined, NotApplicable, NeedsSystemSettings }

pub struct PlatformCaps {
    pub platform: PlatformId,                 // Macos | Windows | Linux（Linux 预留，见 ADR-0010）
    pub can_exclude_self_audio: bool,         // 系统音频捕获能否排除本进程
    pub needs_virtual_mic_driver: bool,
    pub permissions_required: Vec<PermKind>,
    pub system_audio_perm_precheck: bool,     // 是否能预先检测系统音频权限。【与代码不一致，待核实（P3-v2-12-5）】本文原写 macOS 为 false；crates/platform-macos/src/lib.rs 现置 true。依据未记录，以真机核实后定稿，未定前以代码为准
    pub supports_nonactivating_overlay: bool,
    pub overlay_hidden_from_capture: bool,    // 浮层能否对屏幕共享隐藏（macOS 15+ 为 false；Windows 候选 true，未核实）
    pub virtual_mic_in_use: bool,             // 能否检测虚拟麦被他进程占用
    pub tray_kind: TrayKind,                  // MenuBar | SystemTray
    pub modifier_labels: ModifierLabels,      // 例 ctrl_alt: "⌃⌥" | "Ctrl+Alt"
    pub hotkey_rules: HotkeyRules,            // bl-13：保留键 + 修饰键显示/朗读名 + 主键标签 + 是否拒绝仅 Option
    pub secret_store_name: String,            // "本地配置文件"（Key 存配置文件 0600，各平台一致）
}
```

`HotkeyRules` 是前端热键展示与实时校验的**唯一平台规则来源**（铁律 7：前端不再按 macOS 写死）：

```rust
pub struct HotkeyRules {
    pub reserved: Vec<ReservedHotkey>,        // (spec, why)：系统/会议软件保留键；空 = 未提供清单
    pub rejects_option_only: bool,            // macOS 15 起 RegisterEventHotKey 对仅 Option 返回 -9868
    pub glyphs: ModifierSet,                  // ⌃⌥⇧⌘；空串 = 该修饰键用 words 的名称
    pub words: ModifierSet,                   // Control/Option/Shift/Command（朗读与纯文字显示）
    pub key_labels: BTreeMap<String, String>, // 显示名覆盖：Enter→Return、Backspace→⌫
    pub spoken_keys: BTreeMap<String, String> // 朗读名覆盖：Esc→Escape、Up→Up Arrow
}
```

