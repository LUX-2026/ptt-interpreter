use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;

pub const FRAME_CHANNEL_CAP: usize = 64;
pub const EVENT_CHANNEL_CAP: usize = 32;

#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum PlatformError {
    #[error("unsupported on this platform")]
    Unsupported,
    #[error("permission denied: {0:?}")]
    PermissionDenied(PermKind),
    #[error("device not found: {0}")]
    DeviceNotFound(String),
    #[error("device lost")]
    DeviceLost,
    #[error("driver missing")]
    DriverMissing,
    /// 驱动/设备已安装但系统尚未加载（如 BlackHole 在盘上、CoreAudio 未枚举到）。
    /// 与 [`PlatformError::DriverMissing`] 分开：用户看到的是「已安装未加载」，不是「未安装」。
    #[error("device installed but not ready")]
    DeviceNotReady,
    #[error("os error: {0}")]
    Os(String),
    /// 房间麦回声消除无法启用（VPIO 初始化/启动失败，AC-02）。**不是**设备故障：
    /// 调用方据此发一次 `aec_degraded`，由用户关开关或下次启动恢复，不在运行期静默退回普通采集。
    #[error("room-mic AEC unavailable")]
    AecUnavailable,
    /// 系统翻译语言包未安装（框架支持但未下载）。
    #[error("system mt language pack not installed")]
    SystemMtPack,
    /// 系统翻译不支持该语言对或系统版本不足。
    #[error("system mt unsupported")]
    SystemMtUnsupported,
    /// 系统翻译 helper 不可用（缺失/崩溃/超时）；载荷为脱敏原因代号。
    #[error("system mt helper unavailable: {0}")]
    SystemMtUnavailable(String),
}
pub type PResult<T> = Result<T, PlatformError>;
pub type BoxStream<T> = Pin<Box<dyn futures_core::Stream<Item = T> + Send>>;
pub type BoxFuture<T> = Pin<Box<dyn std::future::Future<Output = T> + Send>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermKind {
    Microphone,
    SystemAudio,
    InputMonitoring,
    Accessibility,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermState {
    Granted,
    Denied,
    NotDetermined,
    NotApplicable,
    NeedsSystemSettings,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformId {
    Macos,
    Windows,
    Linux,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayKind {
    MenuBar,
    SystemTray,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayStyle {
    Overlay,
    Bar,
    Plain,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyBackend {
    /// 唯一后端：global-hotkey（Carbon RegisterEventHotKey / 各平台原生）。不使用 rdev/CGEventTap（adopted R-09/R-13）。
    Native,
    /// 占位实现（`unsupported`）：没有任何热键后端，`register` 恒返回 Unsupported。不得冒充 Native（P3-v2-12-1）。
    Unavailable,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    BuiltIn,
    Usb,
    Bluetooth,
    Virtual,
    Aggregate,
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameSource {
    SystemMix,
    Mic,
    Playback,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalState {
    Nominal,
    Fair,
    Serious,
    Critical,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkKind {
    Wifi,
    Ethernet,
    Cellular,
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkPath {
    pub online: bool,
    pub kind: NetworkKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId(pub String);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeyId(pub u32);
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCombo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
    pub key: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: DeviceId,
    pub uid: String,
    pub name: String,
    /// 这台设备有输入流。
    pub is_input: bool,
    /// 这台设备有输出流（**不是** `!is_input`）：BlackHole、蓝牙耳机、USB 声卡等双工设备两者都为 true。
    pub is_output: bool,
    pub transport: Transport,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModifierLabels {
    pub ctrl_alt: String,
}

#[derive(Debug, Clone)]
pub struct AudioFrame {
    pub samples: Arc<[f32]>,
    pub sample_rate: u32,
    pub channels: u16,
    pub ts_mono_ns: u64,
    pub source: FrameSource,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureCaps {
    pub exclude_self: bool,
    pub per_app: bool,
    pub sample_rates: Vec<u32>,
}
/// 系统声音 tap 的声道探测结果（AC-01，三态）。
///
/// `Probed` 的 `tap_channels` = tap 自报的 `mChannelsPerFrame`（C），`mic_channels` = 默认输出设备
/// 输入域的声道数（N）。`Unprobed` = 还没探测过（冷启动 / 设备变更后旧结论作废），设置页显示
/// 「检测中」并触发一次轻量探测；`ProbeFailed` = 探测过但读不到 C 或 N，设置页隐藏裁剪开关并说明
/// 「当前设备不支持检测」。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TapCaps {
    #[default]
    Unprobed,
    ProbeFailed,
    Probed {
        tap_channels: u16,
        mic_channels: u16,
    },
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureOpts {
    /// 在 tap 源头排除本进程输出（GA-3）。为真时 `CaptureHandle.effective_exclude_self` 也应为真。
    pub exclude_self: bool,
    /// 只采集这些应用（bundle id；票 A6）。空 = 全部应用（本应用自身仍排除）。
    /// 非空但当前没有匹配的进程对象时，平台**不得**回退全局采集：保持空 tap（无帧 → Idle）。
    pub apps: Vec<String>,
    /// 裁掉 tap 输出里混进的麦克风声道（`link.listen.trim_output_mic_channels`，AC-01）。
    /// 仅在探测到 `C > N` 时生效；纯配置开关，不是能力位。
    pub trim_output_mic_channels: bool,
}
/// 麦克风采集帧的统一格式：16kHz 单声道 f32（`MicCapture::frames` 保证，平台内部已做降混与重采样）。
pub const MIC_FRAME_RATE: u32 = 16_000;

/// 打开麦克风的参数。`device=None` 用系统默认输入设备；`Some` 为 `DeviceManager` 选定的那支麦。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MicOpts {
    pub device: Option<DeviceId>,
    /// 房间麦回声消除（`link.listen.aec`，AC-02）：只对房间腿生效；调用方已按输出是否耳机类做过判断。
    /// 平台无法启用（VPIO 起不来）时返回 [`PlatformError::AecUnavailable`]，**不得**静默退回普通采集。
    pub aec: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureHandle {
    pub id: u64,
    pub effective_exclude_self: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureEvent {
    DeviceChanged,
    Silence,
    PermissionLost,
    /// 系统声音来源长时间没有帧（当前没有输出流）：正常空闲，不是故障，上层不得据此重建/退避。
    Idle,
    /// 重建/打开失败且退避用尽：转慢轮询（`SLOW_RETRY`）自动重试，**采集未终止**。
    /// 订阅者应显示“采集暂时失败，正在自动重试”，不得据此停采集；恢复时发 [`CaptureEvent::Recovered`]。
    Snapshot,
    /// 降级慢轮询重新打开成功：采集已恢复（订阅者清除“正在自动重试”提示）。
    Recovered,
    /// 一次声道探测已完成（每次打开 tap 后发一次，成功与失败都发）：设置页据此刷新裁剪开关。
    /// 失败时载荷是 `ProbeFailed`（保持“当前设备不支持检测”），不是“未知/加载中”。
    TapCaps(TapCaps),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceEvent {
    Added(DeviceId),
    Removed(DeviceId),
    DefaultChanged(DeviceId),
    Snapshot,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutFormat {
    pub sample_rate: u32,
    pub channels: u16,
}
/// 虚拟麦写入端的健康统计（V2 G53）：仅数值，不含音频。计数累计且只增。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WriterStats {
    /// 设备渲染回调累计次数。
    pub callbacks: u64,
    /// 回调时环里样本不足一整帧（补零）的累计次数。
    pub underruns: u64,
    /// 距最近一次回调的毫秒；从未回调 = `None`。
    pub cb_age_ms: Option<u64>,
    /// 设备采样率。
    pub rate_hz: u32,
    pub channels: u16,
}
#[derive(Debug)]
pub struct OutputStream {
    pub device: DeviceId,
    pub format: OutFormat,
    pub played_samples: Arc<std::sync::atomic::AtomicU64>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmicState {
    Present { device_id: DeviceId },
    Missing,
    Installing,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallGuide {
    pub steps: Vec<String>,
    pub needs_admin: bool,
}
pub type ProgressTx = tokio::sync::mpsc::Sender<f32>;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyEvent {
    Pressed(HotkeyId, u64),
    Released(HotkeyId, u64),
    Snapshot,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermEvent {
    Changed(PermKind, PermState),
    Snapshot,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeResult {
    pub covers_fullscreen: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Listening,
    Recording,
    Playing,
    Error,
    Degraded,
}
/// 菜单项种类（JSON 为内联标签：`{"kind":"check","checked":true}`，样例 `tests/fixtures/quick/menu_model.*.json`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MenuKind {
    /// 普通可点项（`enabled=false` 即不可点的说明行，如状态行）。
    Item,
    Check {
        checked: bool,
    },
    Submenu {
        children: Vec<MenuItem>,
    },
    /// 分隔线：id 约定为 `"-"`。
    Separator,
}

/// 菜单项。id 允许动态（如 `scene.<id>`）；同一菜单内可点项 id 须唯一，分隔线除外。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    #[serde(flatten)]
    pub kind: MenuKind,
}

/// 分隔线的 id。
pub const MENU_SEPARATOR_ID: &str = "-";

impl MenuItem {
    pub fn item(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            enabled: true,
            kind: MenuKind::Item,
        }
    }
    /// 不可点的说明行。
    pub fn info(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            enabled: false,
            ..Self::item(id, label)
        }
    }
    pub fn check(id: impl Into<String>, label: impl Into<String>, checked: bool) -> Self {
        Self {
            kind: MenuKind::Check { checked },
            ..Self::item(id, label)
        }
    }
    pub fn submenu(
        id: impl Into<String>,
        label: impl Into<String>,
        children: Vec<MenuItem>,
    ) -> Self {
        Self {
            kind: MenuKind::Submenu { children },
            ..Self::item(id, label)
        }
    }
    pub fn separator() -> Self {
        Self {
            id: MENU_SEPARATOR_ID.into(),
            label: String::new(),
            enabled: false,
            kind: MenuKind::Separator,
        }
    }
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn is_separator(&self) -> bool {
        matches!(self.kind, MenuKind::Separator)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MenuModel {
    pub items: Vec<MenuItem>,
}

impl MenuModel {
    /// 深度优先遍历所有项（含子菜单内的）。
    pub fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a MenuItem, usize)) {
        fn go<'a>(items: &'a [MenuItem], depth: usize, f: &mut dyn FnMut(&'a MenuItem, usize)) {
            for i in items {
                f(i, depth);
                if let MenuKind::Submenu { children } = &i.kind {
                    go(children, depth + 1, f);
                }
            }
        }
        go(&self.items, 0, f);
    }

    /// 按 id 查找（分隔线不参与）。
    pub fn find(&self, id: &str) -> Option<&MenuItem> {
        let mut hit = None;
        self.walk(&mut |i, _| {
            if hit.is_none() && !i.is_separator() && i.id == id {
                hit = Some(i);
            }
        });
        hit
    }

    /// 子菜单最大层级（顶层=1，顶层的子菜单=2）。
    pub fn max_depth(&self) -> usize {
        let mut d = 0;
        self.walk(&mut |_, depth| d = d.max(depth + 1));
        d
    }

    /// 文本形式快照（缩进=层级；`[x]`/`[ ]`=勾选；`(灰)`=不可点；`▸`=子菜单；`---`=分隔线）。
    /// 供测试与设计走查文档逐字比对。
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        self.walk(&mut |i, depth| {
            out.push_str(&"    ".repeat(depth));
            match &i.kind {
                MenuKind::Separator => out.push_str("---"),
                MenuKind::Item => {
                    out.push_str(&i.label);
                }
                MenuKind::Check { checked } => {
                    out.push_str(if *checked { "[x] " } else { "[ ] " });
                    out.push_str(&i.label);
                }
                MenuKind::Submenu { .. } => {
                    out.push_str(&i.label);
                    out.push_str(" ▸");
                }
            }
            if !i.enabled && !i.is_separator() {
                out.push_str("  (灰)");
            }
            out.push('\n');
        });
        out
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    MenuItem(String),
    Snapshot,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    Sleep,
    Wake,
    ThermalChanged(ThermalState),
    NetworkChanged(NetworkPath),
    Snapshot,
}
#[derive(Debug, Clone, PartialEq)]
pub struct TtsChunk {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub is_last: bool,
}

/// 系统自带语音（`SystemSpeech::list_voices`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemVoice {
    pub id: String,
    pub name: String,
    /// BCP-47 语言标签，如 `zh-CN`、`en-US`。
    pub lang: String,
}

// ───────────── 系统翻译（Apple Translation，spec/translation-system-mt.md） ─────────────

/// 语言对三态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemMtState {
    /// 语言包已装好，可直接翻译。
    Installed,
    /// 框架支持该语言对，但语言包未下载（约 1.2 GB）。
    Supported,
    /// 系统版本不足或框架不支持该语言对。
    Unsupported,
}

impl SystemMtState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Supported => "supported",
            Self::Unsupported => "unsupported",
        }
    }
}

/// `system_mt_status` 的返回：三态 + 解析后的系统语言对。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemMtStatus {
    pub state: SystemMtState,
    pub src: String,
    pub dst: String,
}

/// `system_mt_prepare` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemMtPrepareOutcome {
    /// 用户确认并装好。
    Installed,
    /// 用户取消。
    Cancelled,
    /// 系统/语言对不支持。
    Unsupported,
    /// 系统流程失败。
    Failed,
}

// ───────────── 剪贴板（票 15 / C5） ─────────────

/// 一次富文本复制要写入剪贴板的上游表示。
/// `html` 由纪要导出生成；`text` 是 Markdown 纯文本。平台层只负责写入（并按 HTML 生成 RTFD），
/// 不解析业务语义、不二次渲染。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichClipboard {
    pub html: String,
    pub text: String,
}

/// 实际写入剪贴板的表示。平台实现按位如实报告：RTFD 生成/写入失败时 `rtfd=false`；
/// 只要还有任一表示成功，整体仍为成功（app 层按位回执）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClipboardFormats {
    pub html: bool,
    pub rtfd: bool,
    pub text: bool,
}

impl ClipboardFormats {
    pub const fn any(&self) -> bool {
        self.html || self.rtfd || self.text
    }
}

/// 修饰键的四个展示名（显示符号或单词）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModifierSet {
    pub ctrl: String,
    pub alt: String,
    pub shift: String,
    pub cmd: String,
}

/// 一条系统/会议软件保留键。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservedHotkey {
    /// 规范规格串（`Ctrl+Alt+X`）。
    pub spec: String,
    /// 为什么保留（给用户看的说明，如 `Spotlight`）。
    pub why: String,
}

/// 热键的**平台规则**：哪些键被系统/会议软件占用、修饰键怎么显示、主键怎么叫、仅 Option 是否拒绝。
///
/// 前端（设置页录入、速查表、读屏文案）只读这份规则，不再按 macOS 写死（铁律 7）；
/// 后端校验仍以 `hotkey_logic` 的解析/冲突检测为准。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HotkeyRules {
    /// 系统/会议软件保留键。空 = 该平台未提供清单（前端不做额外拦截）。
    pub reserved: Vec<ReservedHotkey>,
    /// 仅 Option（无 Ctrl/Cmd）的组合是否拒绝：macOS 15 起 `RegisterEventHotKey` 返回 -9868。
    pub rejects_option_only: bool,
    /// 修饰键显示符号（`⌃⌥⇧⌘`）。空串表示该修饰键用 `words` 里的名称。
    pub glyphs: ModifierSet,
    /// 修饰键朗读/文字名（`Control`/`Option`/`Shift`/`Command`）。
    pub words: ModifierSet,
    /// 主键显示名覆盖（`Enter → Return`、`Backspace → ⌫`）；未列出的用规范键名。
    pub key_labels: BTreeMap<String, String>,
    /// 主键朗读名覆盖（`Esc → Escape`、`Up → Up Arrow`）；未列出的用规范键名。
    pub spoken_keys: BTreeMap<String, String>,
}

impl HotkeyRules {
    /// 无平台规则的最小集合（Windows/未实现平台）：不拦保留键、不拒绝 Option、纯文字修饰键。
    pub fn generic() -> Self {
        Self {
            reserved: Vec::new(),
            rejects_option_only: false,
            glyphs: ModifierSet::default(),
            words: ModifierSet {
                ctrl: "Ctrl".into(),
                alt: "Alt".into(),
                shift: "Shift".into(),
                cmd: "Cmd".into(),
            },
            key_labels: BTreeMap::new(),
            spoken_keys: BTreeMap::new(),
        }
    }
}

/// 本机硬件/系统事实（向导“检查这台电脑”与启动档位判断用）。业务 crate 不再直接调用 sysinfo/系统 API。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemFacts {
    /// `std::env::consts::ARCH` 的值（`aarch64` / `x86_64` / …）。
    pub cpu_arch: String,
    /// 物理核心数；读不到按 1。
    pub physical_cores: u32,
    /// 物理内存字节数；读不到为 0。
    pub total_memory_bytes: u64,
    /// 系统版本串（macOS `15.1.1`）；读不到为 `None`。
    pub os_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCaps {
    pub platform: PlatformId,
    pub can_exclude_self_audio: bool,
    /// 能否按应用过滤系统声音（票 A6）；前端据此决定是否显示应用选择器。
    pub can_per_app_audio: bool,
    pub needs_virtual_mic_driver: bool,
    pub permissions_required: Vec<PermKind>,
    pub system_audio_perm_precheck: bool,
    pub supports_nonactivating_overlay: bool,
    pub overlay_hidden_from_capture: bool,
    pub virtual_mic_in_use: bool,
    pub tray_kind: TrayKind,
    pub modifier_labels: ModifierLabels,
    /// 热键的保留键与展示规则（前端唯一来源，票 bl-13）。
    pub hotkey_rules: HotkeyRules,
    pub secret_store_name: String,
}
