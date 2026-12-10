use crate::mic_routes::MicRoutingFacts;
use crate::output_apps::AudioAppFacts;
use crate::types::*;
use crate::vmic_guide::VirtualMicState;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::broadcast;

pub trait SystemAudioCapture: Send + Sync {
    fn capabilities(&self) -> CaptureCaps;
    /// 最近一次探测到的 tap 声道事实（AC-01；三态，默认 `Unprobed`）。
    fn tap_caps(&self) -> TapCaps {
        TapCaps::Unprobed
    }
    /// 轻量探测一次 tap 声道事实（设置页打开时触发）：不启动采集。
    /// 默认直接返回现状；支持的平台用不开聚合设备/IOProc 的临时探测实现。
    fn probe_tap_caps(&self) -> TapCaps {
        self.tap_caps()
    }
    /// blocking
    fn start(&self, opts: CaptureOpts) -> PResult<CaptureHandle>;
    /// blocking
    fn stop(&self, h: CaptureHandle) -> PResult<()>;
    fn frames(&self) -> broadcast::Receiver<AudioFrame>;
    fn events(&self) -> broadcast::Receiver<CaptureEvent>;
}
/// 麦克风采集（发言链路的音频源，`FrameSource::Mic`）。**按住说话期间才开、松开即关**（隐私：不按键不开麦），
/// 所以 `start/stop` 是高频调用，须幂等友好；帧一律为 [`MIC_FRAME_RATE`] 单声道 f32。
///
/// 错误约定：麦克风权限被拒返回 `PlatformError::PermissionDenied(PermKind::Microphone)`（app 映射 `E_PERM_MIC`），
/// 并同时发 `CaptureEvent::PermissionLost`；设备找不到/断开返回 `DeviceNotFound`/`DeviceLost`。
/// “未授权”与“静音”必须可区分（T-0035）：开着却一直全零由 `CaptureEvent::PermissionLost`（疑似）/`Silence` 上报，
/// 由上层回读 `PermissionManager::state(Microphone)` 二次确认。
pub trait MicCapture: Send + Sync {
    /// blocking（可能触发系统权限弹窗，只能用户点）。同一时刻只允许一路采集。
    fn start(&self, opts: MicOpts) -> PResult<CaptureHandle>;
    /// blocking
    fn stop(&self, h: CaptureHandle) -> PResult<()>;
    fn frames(&self) -> broadcast::Receiver<AudioFrame>;
    fn events(&self) -> broadcast::Receiver<CaptureEvent>;
    /// 提交一段 AEC 参考信号（播放端实际格式：24kHz 单声道 f32，AC-02）。
    /// 只对 `MicOpts.aec=true` 且正在采集的房间麦有意义；其余实现默认忽略。
    fn push_reference(&self, _samples: &[f32]) {}
}
pub trait AudioOutput: Send + Sync {
    fn list_devices(&self) -> PResult<Vec<AudioDevice>>;
    /// blocking
    fn open(&self, dev: &DeviceId, fmt: OutFormat) -> PResult<OutputStream>;
    fn events(&self) -> broadcast::Receiver<DeviceEvent>;
}
/// 系统默认输入设备的读写（票 16，`devices.auto_default_input`）：只碰操作系统的默认输入，
/// 不改变本应用发言用的麦克风。读写均 blocking；读不到/写不了返回 `Err`，调用方按失败处理。
pub trait DefaultInputControl: Send + Sync {
    fn default_input(&self) -> PResult<Option<DeviceId>>;
    fn set_default_input(&self, id: &DeviceId) -> PResult<()>;
}
pub trait VirtualMicProvider: Send + Sync {
    fn detect(&self) -> PResult<VmicState>;
    /// 唯一一套四态判断（`vmic_guide`）。默认由旧 [`Self::detect`] 兼容映射，平台实现应覆盖：
    /// 只有平台知道“驱动在盘但系统没枚举到”，默认映射只能保守收成 `NotInstalled`。
    fn guide_state(&self) -> VirtualMicState {
        match self.detect() {
            Ok(VmicState::Present { device_id }) => VirtualMicState::Ready {
                device_id,
                display_name: self.display_name(),
            },
            Ok(VmicState::Installing) => VirtualMicState::DriverOnDiskNotVisible,
            Ok(VmicState::Missing) => VirtualMicState::NotInstalled,
            Err(_) => VirtualMicState::ReadFailed,
        }
    }
    fn install_guide(&self) -> InstallGuide;
    /// blocking
    fn install(&self, progress: ProgressTx) -> PResult<()>;
    fn device(&self) -> Option<DeviceId>;
    /// 打开虚拟麦写入端时用的设备解析：`Ok(id)` = 就绪；`Err(DriverMissing)` = 未安装；
    /// `Err(DeviceNotReady)` = 已安装但系统尚未加载。默认只看 [`Self::device`]（分不清时按未安装处理）。
    fn device_for_open(&self) -> PResult<DeviceId> {
        self.device().ok_or(PlatformError::DriverMissing)
    }
    fn display_name(&self) -> String;
    fn virtual_mic_in_use(&self) -> PResult<bool>;
}
/// 需要管理员权限的一次操作结果。取消是用户的选择（不弹错误、不改状态），失败才需要提示重试。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminOutcome {
    Ok,
    Cancelled,
    Failed,
}

/// 驱动安装/修复的管理员操作。blocking：会弹系统密码框，必须由用户点。
/// 平台实现负责提权（macOS 走 `osascript … with administrator privileges`）；
/// 业务层只根据 [`AdminOutcome`] 决定状态，不接触系统 API。
pub trait DriverAdmin: Send + Sync {
    /// 安装本地 pkg（`installer -pkg <pkg> -target /`）。
    /// `sha256` 是清单里的期望值：实现必须在提权后、读文件之前重新校验（不能只信调用方用户态的校验结果，
    /// 密码框开着的这段时间里同用户进程可以换包）。
    fn install_pkg(&self, pkg: &Path, sha256: &str) -> AdminOutcome;
    /// 重启系统音频服务（`killall coreaudiod`），让已装驱动重新枚举。
    fn restart_audio_service(&self) -> AdminOutcome;
}

/// 虚拟麦写入端（发言链路的真实出口，T-0010）：生产者推 24kHz 单声道 s16，由平台侧重采样到设备格式并在
/// 实时回调里取走（欠载补零）。写入端持有设备流，drop 即关闭。线程安全；`push` 不得阻塞实时回调。
/// 与 `VirtualMicProvider`（装机/探测）分开：这里只管“把一句话的 PCM 送进去”。
pub trait VirtualMicWriter: Send + Sync {
    /// 追加 24kHz 单声道 s16；返回因缓冲满而丢弃的样本数（0 = 全部写入）。
    fn push_pcm24k(&self, pcm: &[i16]) -> usize;
    /// 一句话写完后冲刷重采样器尾巴（否则最后十几毫秒会滞留到下一句开头）；返回丢弃样本数。
    fn flush(&self) -> usize;
    /// 设备流是否仍可用（采样率/格式变化、设备被拔会返回 Err，上层须丢弃并重开）。
    fn check_alive(&self) -> PResult<()>;
    /// 写端健康统计（V2 G53）；不提供统计的实现返回 `None`。
    fn stats(&self) -> Option<crate::WriterStats> {
        None
    }
}

/// 打开虚拟麦写入端。`open` 为 blocking（系统调用）；虚拟声卡未装返回 `PlatformError::DriverMissing`，
/// 已安装但系统尚未加载返回 `PlatformError::DeviceNotReady`，设备中途丢失返回 `DeviceLost`，
/// 由 app 映射到 `driver_absent/driver_not_loaded/device_lost`。
pub trait VirtualMicOpener: Send + Sync {
    fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>>;
}

pub trait HotkeyService: Send + Sync {
    fn register(&self, id: HotkeyId, combo: KeyCombo) -> PResult<()>;
    fn unregister(&self, id: HotkeyId) -> PResult<()>;
    fn events(&self) -> broadcast::Receiver<HotkeyEvent>;
    fn is_reserved(&self, combo: &KeyCombo) -> bool;
    fn backend(&self) -> HotkeyBackend;
    /// 当前处于**按住**状态的热键集合（T-06）：事件通道积压丢事件后，上层据此重同步，
    /// 免得“松开”丢了、麦克风一直录到上限。`None` = 该后端不支持查询（上层只能退回按住上限兜底），
    /// 因此“不支持”必须与“现在没按键”区分开，不能返回空集合。
    fn pressed(&self) -> Option<Vec<HotkeyId>> {
        None
    }
    /// 面向用户的热键显示串（平台习惯记法）。默认 = 规范写法 `Ctrl+Alt+K`；macOS 覆写为 `⌃⌥K`。
    /// app 层一律经此入口取显示串，不直接调某平台的格式化函数（T-0051，评审 P2）。
    fn format_hotkey_display(&self, combo: &KeyCombo) -> String {
        crate::hotkey_logic::format_hotkey(combo)
    }
}
pub trait PermissionManager: Send + Sync {
    fn state(&self, k: PermKind) -> PermState;
    /// blocking
    fn request(&self, k: PermKind) -> PResult<PermState>;
    /// blocking（系统声音最长约 2.5 秒）：在 [`Self::state`] 之上做**真实探测**校正（见 `verify_system_audio`），
    /// 给“重新检查”这类用户主动动作用；默认 = `state`。
    fn verify(&self, k: PermKind) -> PermState {
        self.state(k)
    }
    fn open_settings(&self, k: PermKind) -> PResult<()>;
    /// 打开系统设置里的“声音 → 输出”页（自测 `out_is_bh` 的出路，N-290；它不是权限，所以不走 [`PermKind`]）。
    /// 默认不支持。
    fn open_sound_output_settings(&self) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    /// 打开系统设置里的“声音 → 输入”页（系统默认输入被设成虚拟设备时的出路；它不是权限，所以不走 [`PermKind`]）。
    /// 默认不支持。
    fn open_sound_input_settings(&self) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    /// 打开系统设置里的“通知”页（通知被拒后的出路，N-1173；它也不是 [`PermKind`]）。
    /// 默认不支持。
    fn open_notification_settings(&self) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn events(&self) -> broadcast::Receiver<PermEvent>;
}
pub trait OverlayWindow: Send + Sync {
    fn create(&self, style: OverlayStyle) -> PResult<()>;
    fn set_style(&self, s: OverlayStyle) -> PResult<()>;
    fn set_visible(&self, on: bool) -> PResult<()>;
    fn probe_fullscreen(&self) -> PResult<ProbeResult>;
}
pub trait TrayService: Send + Sync {
    fn set_state(&self, s: TrayState) -> PResult<()>;
    fn set_menu(&self, m: MenuModel) -> PResult<()>;
    fn events(&self) -> broadcast::Receiver<TrayEvent>;
}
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
    fn data_dir(&self) -> PathBuf;
    fn cache_dir(&self) -> PathBuf;
    fn log_dir(&self) -> PathBuf;
    fn voices_dir(&self) -> PathBuf;
}
pub trait PowerAssertion: Send {}
pub trait PowerService: Send + Sync {
    fn events(&self) -> broadcast::Receiver<PowerEvent>;
    fn prevent_idle_sleep(&self) -> PResult<Box<dyn PowerAssertion>>;
    fn thermal_state(&self) -> PResult<ThermalState>;
    fn network_path(&self) -> PResult<NetworkPath>;
}
/// 人不在场事实（GE-2）：系统键鼠空闲秒数。按**墙钟**返回，睡眠期间照常累计；
/// app 层按心跳轮询，平台层不做“人不在场”判断。
pub trait UserIdleMonitor: Send + Sync {
    /// blocking；返回自最后一次键鼠输入以来的秒数。
    fn idle_seconds(&self) -> PResult<u64>;
}

/// 人不在场事实（GE-2）：当前会话屏幕是否已锁定（macOS `CGSSessionScreenIsLocked`）。
/// 与休眠共用同一业务处理；app 层按心跳轮询。
pub trait ScreenLockState: Send + Sync {
    /// blocking；读不到会话状态时返回 `PlatformError::Unsupported`（Windows 预留）。
    fn locked(&self) -> PResult<bool>;
}

/// 本机硬件/系统事实（向导与档位判断）。阻塞读取由平台实现声明；读不到的字段按 [`SystemFacts`] 的默认值。
/// 业务 crate（含 app 装配）只经本 trait，不直接调用 sysinfo/系统 API（票 bl-13）。
pub trait SystemInfo: Send + Sync {
    /// blocking
    fn facts(&self) -> SystemFacts;
}

/// 系统自带语音合成（固定音色降级链的第二档，T-0024）。macOS 真实实现放 `platform-macos`
/// （AVSpeechSynthesizer 写缓冲），业务 crate 只经本 trait 使用；经 `PlatformServices.speech` 取得。
pub trait SystemSpeech: Send + Sync {
    /// blocking
    fn list_voices(&self) -> PResult<Vec<SystemVoice>>;
    /// blocking：把一小段文本合成为单声道 f32 PCM。`voice=None` 按 `lang` 选默认音色；
    /// `rate` 1.0 为系统默认语速。无该语言音色返回 `PlatformError::Unsupported`。
    fn synthesize(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: &str,
        rate: f32,
    ) -> PResult<TtsChunk>;
}

/// 系统翻译（Apple Translation，spec/translation-system-mt.md）。macOS 经独立 Swift helper 进程实现
/// （15–25 走隐藏 SwiftUI 宿主，26+ 走命令式构造器）；业务 crate 只经本 trait 使用。
///
/// 三个方法都可能因语言包未装 / 语言对不支持 / helper 崩溃失败，分别映射
/// `PlatformError::SystemMtPack` / `SystemMtUnsupported` / `SystemMtUnavailable`。
/// `src`/`dst` 是已解析的系统框架语言码（`zh-Hans` / `en`）。同一时刻只应有一个 `prepare`。
pub trait SystemMt: Send + Sync {
    fn status(&self, src: String, dst: String) -> crate::BoxFuture<PResult<crate::SystemMtStatus>>;
    fn prepare(
        &self,
        src: String,
        dst: String,
    ) -> crate::BoxFuture<PResult<crate::SystemMtPrepareOutcome>>;
    /// 翻译一句；`id` 仅用于协议内配对，日志不记文本。
    fn translate(
        &self,
        id: u64,
        text: String,
        src: String,
        dst: String,
    ) -> crate::BoxFuture<PResult<String>>;
}

/// 剪贴板（票 15 / C5）：一次写入 HTML / RTFD / Markdown 纯文本，让目标应用各取所需。
/// 平台层负责按 HTML 生成 RTFD（富文本表示），不写文件、不联网。
pub trait Clipboard: Send + Sync {
    /// blocking；清空后写入多个表示。纯文本是兜底：三位全失败返回 `Err`（app 映射 `copy_failed`），
    /// 否则按位返回实际成功的表示（RTFD 失败但 HTML/纯文本成功时 `rtfd=false`）。
    fn write_rich(&self, payload: &RichClipboard) -> PResult<ClipboardFormats>;
}

pub struct PlatformServices {
    pub capture: Arc<dyn SystemAudioCapture>,
    /// 麦克风采集（发言链路音频源）。
    pub mic: Arc<dyn MicCapture>,
    /// 房间麦克风采集（旁听链路的同室收音源，ADR-0023 / 票 A2）：**独立实例**，不与 `mic` 共用句柄。
    /// 只准以 `MicOpts { device: Some(uid) }` 启动（UID 来自 `link.listen.room_mic`）；`None` = 系统默认输入，
    /// 听源路径**不得**使用（票 80：不回落默认设备）。两路同时存活由 app 层状态机互斥（room/both 下不开 `mic`）。
    pub room_mic: Arc<dyn MicCapture>,
    pub output: Arc<dyn AudioOutput>,
    /// 系统默认输入读写（票 16）：自动切换设置开启时用；未实现平台返回 `Unsupported`。
    pub default_input: Arc<dyn DefaultInputControl>,
    pub vmic: Arc<dyn VirtualMicProvider>,
    pub hotkey: Arc<dyn HotkeyService>,
    pub perms: Arc<dyn PermissionManager>,
    /// “系统音频录制”权限探测（#153）：旁听 actor 在采集启动时读它决定 `permission.system_audio`。
    /// 与 `perms` 分开：`PermissionManager::state_of` 会因历史信号把 `Denied` 升级为 `Granted`，
    /// 而本票的映射明确禁止（见 `listen/status.rs`）。
    pub system_audio_perm: Arc<dyn crate::perm_probe::SystemAudioPermProbe>,
    pub overlay: Arc<dyn OverlayWindow>,
    pub tray: Arc<dyn TrayService>,
    pub secrets: Arc<dyn SecretStore>,
    pub autolaunch: Arc<dyn AutoLaunch>,
    pub dirs: Arc<dyn AppDirs>,
    pub power: Arc<dyn PowerService>,
    /// 键鼠空闲事实（GE-2）；平台未实现时返回 `Unsupported`。
    pub idle: Arc<dyn UserIdleMonitor>,
    /// 屏幕锁定事实（GE-2）；平台未实现时返回 `Unsupported`。
    pub screen_lock: Arc<dyn ScreenLockState>,
    /// 本机硬件/系统事实（向导与档位判断）；未实现的平台返回保守值。
    pub sys: Arc<dyn SystemInfo>,
    /// 系统自带语音合成（固定音色降级链第二档）；平台未实现时全部返回 `Unsupported`。
    pub speech: Arc<dyn SystemSpeech>,
    /// 系统翻译（Apple Translation）；平台未实现时全部返回 `Unsupported`。
    pub system_mt: Arc<dyn SystemMt>,
    /// 剪贴板多格式写入（票 15 / C5）；平台未实现时 `write_rich` 返回 `Unsupported`。
    pub clipboard: Arc<dyn Clipboard>,
    /// 应用麦克风路由事实（v1 卡 05）：只读列出「应用 → 此刻打开的输入设备」；未实现平台 `Unsupported`。
    pub mic_routing: Arc<dyn MicRoutingFacts>,
    /// 正在出声的应用（v1 卡 06，A6）：只读列出「此刻有输出流的应用」；未实现平台 `Unsupported`。
    pub output_apps: Arc<dyn AudioAppFacts>,
    pub caps: PlatformCaps,
}
