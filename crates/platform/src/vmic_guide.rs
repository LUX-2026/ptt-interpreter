//! 虚拟麦核心判断（工单 #18；spec §6 首启与生命周期、§11 验收 17–21/26–29/33/34）。
//!
//! 这是全仓唯一一套“虚拟麦是否可用、该引导什么”的判断。界面（向导、完成页、设置页、
//! 状态页、发言门禁）只消费这里的状态与动作，不再各自判断 BlackHole。
//!
//! 纯逻辑：无系统 API、无 I/O、无 sleep、无时钟读取；时间由调用方以毫秒注入。
//! 平台侧只负责提供设备清单、BlackHole 驱动是否在盘、以及执行“打开 URL / 重启应用”。

use crate::{AudioDevice, DeviceId, PlatformError, Transport};

/// BlackHole 2ch 的推荐名称（仅作推荐项，不是唯一目标）。
pub const BLACKHOLE_NAME: &str = "BlackHole 2ch";
/// BlackHole 2ch 的设备 UID（安装后由驱动固定提供）。
pub const BLACKHOLE_UID: &str = "BlackHole2ch_UID";
/// 无配置时的推荐目标名（BlackHole 只是推荐，用户可以换成别的虚拟麦）。
pub const RECOMMENDED_VIRTUAL_MIC_NAME: &str = BLACKHOLE_NAME;
/// 安装等待中的轮询间隔（验收 18）。
pub const POLL_INTERVAL_MS: u64 = 2_000;
/// 10 分钟无变化后转「我装好了，重新检查」（验收 18）。
pub const MANUAL_RECHECK_AFTER_MS: u64 = 10 * 60 * 1_000;
/// 重启音频服务的可复制命令；应用只展示，不代执行（验收 21）。
pub const AUDIO_SERVICE_RESTART_COMMAND: &str = "sudo killall coreaudiod";

/// 配置里的虚拟麦目标：`devices.virtual_mic_uid` 优先，`devices.virtual_mic` 兜底。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VirtualMicTarget {
    pub uid: String,
    pub name: String,
}

impl VirtualMicTarget {
    /// 默认推荐目标（BlackHole 2ch）；只在用户没有配置时使用。
    pub fn recommended() -> Self {
        Self {
            uid: String::new(),
            name: RECOMMENDED_VIRTUAL_MIC_NAME.into(),
        }
    }

    /// 给用户看的设备名；名称、UID 都空时退回推荐名。
    pub fn display_label(&self) -> &str {
        let name = self.name.trim();
        if !name.is_empty() {
            name
        } else if !self.uid.trim().is_empty() {
            self.uid.trim()
        } else {
            RECOMMENDED_VIRTUAL_MIC_NAME
        }
    }

    /// 是否仍指向同一台设备：双方都有 UID 时按 UID，否则按名称（大小写不敏感）。
    /// uid-only 与 name-only 两种目标无法证明是同一台设备，返回 false。
    pub fn same_device(&self, other: &Self) -> bool {
        let (a_uid, b_uid) = (self.uid.trim(), other.uid.trim());
        if !a_uid.is_empty() && !b_uid.is_empty() {
            return a_uid == b_uid;
        }
        let (a_name, b_name) = (self.name.trim(), other.name.trim());
        if a_name.is_empty() || b_name.is_empty() {
            return false;
        }
        a_name.eq_ignore_ascii_case(b_name)
    }
}

/// 设备方向：虚拟麦对应用是输出（写），对会议软件是输入（读），双工设备两边都命中。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceSide {
    Input,
    Output,
}

impl DeviceSide {
    fn matches(self, d: &AudioDevice) -> bool {
        match self {
            Self::Input => d.is_input,
            Self::Output => d.is_output,
        }
    }
}

/// 虚拟麦状态（验收 17/29/33）。不再用单一 `installed`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualMicState {
    /// 设备已被系统枚举到，可以直接写。
    Ready {
        device_id: DeviceId,
        display_name: String,
    },
    /// 没找到目标设备，也没有证据说明驱动在盘。
    NotInstalled,
    /// 驱动在盘但系统没枚举到（当前只有 BlackHole 能探测驱动文件）。
    DriverOnDiskNotVisible,
    /// 读设备清单失败：状态未知，不得伪装成未安装。
    ReadFailed,
}

impl VirtualMicState {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub fn device_id(&self) -> Option<&DeviceId> {
        match self {
            Self::Ready { device_id, .. } => Some(device_id),
            _ => None,
        }
    }

    pub fn display_name(&self) -> Option<&str> {
        match self {
            Self::Ready { display_name, .. } => Some(display_name),
            _ => None,
        }
    }
}

/// 目标是否像一个 BlackHole（只有 BlackHole 有“驱动在盘但设备不可见”的探测）。
/// UID 或名称含 blackhole 都算，2ch/16ch/64ch 及改名后的设备都能覆盖；空目标等于推荐目标。
pub fn is_blackhole_target(target: &VirtualMicTarget) -> bool {
    let uid = target.uid.trim();
    let name = target.name.trim();
    (uid.is_empty() && name.is_empty())
        || uid.to_lowercase().contains("blackhole")
        || name.to_lowercase().contains("blackhole")
}

/// 解析目标设备（验收 19/33）：
/// - 配置了 UID：只按 UID 精确匹配；UID 不在清单里就返回 `None`，绝不按名称冒充。
/// - UID 为空：按名称精确匹配（大小写不敏感）；物理传输（内置/USB/蓝牙等）不参与名称兜底。
/// - UID 与名称都空：回落到推荐项 BlackHole（`Transport::Virtual` 且名字含 blackhole）。
pub fn find_target<'a>(
    target: &VirtualMicTarget,
    devices: &'a [AudioDevice],
    side: DeviceSide,
) -> Option<&'a AudioDevice> {
    let uid = target.uid.trim();
    if !uid.is_empty() {
        return devices.iter().find(|d| d.uid == uid && side.matches(d));
    }
    let name = target.name.trim();
    if !name.is_empty() {
        return devices.iter().find(|d| {
            side.matches(d)
                && d.name.trim().eq_ignore_ascii_case(name)
                // BlackHole 名称兜底仍要求 Virtual 传输，避免同名内置/USB 设备被误认；
                // 其它目标至少要是 Virtual 传输或已知虚拟麦（VB-Cable 等可能报 Other）。
                && (!is_blackhole_target(target) || d.transport == Transport::Virtual)
                && (d.transport == Transport::Virtual || known_virtual_mic(d).is_some())
        });
    }
    devices.iter().find(|d| {
        side.matches(d)
            && d.transport == Transport::Virtual
            && d.name.to_lowercase().contains("blackhole")
    })
}

/// 由设备实况算状态：`driver_on_disk` 只在目标是 BlackHole 时参与判断。
pub fn detect_state(
    target: &VirtualMicTarget,
    devices: &[AudioDevice],
    driver_on_disk: bool,
) -> VirtualMicState {
    match find_target(target, devices, DeviceSide::Output) {
        Some(d) => VirtualMicState::Ready {
            device_id: d.id.clone(),
            display_name: d.name.clone(),
        },
        None if is_blackhole_target(target) && driver_on_disk => {
            VirtualMicState::DriverOnDiskNotVisible
        }
        None => VirtualMicState::NotInstalled,
    }
}

/// 同 [`detect_state`]，但把平台读设备清单的错误单列为 [`VirtualMicState::ReadFailed`]。
pub fn probe(
    target: &VirtualMicTarget,
    devices: Result<Vec<AudioDevice>, PlatformError>,
    driver_on_disk: bool,
) -> VirtualMicState {
    match devices {
        Ok(devices) => detect_state(target, &devices, driver_on_disk),
        Err(_) => VirtualMicState::ReadFailed,
    }
}

/// 已知虚拟麦种类（验收 28）。识别只用于给建议，调用方不得据此自动选中。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownVirtualMic {
    BlackHole,
    Loopback,
    VbCable,
    Soundflower,
    /// 名称里含「虚拟」的其它设备。
    NameContainsVirtual,
}

/// 一条虚拟麦建议：设备本身 + 识别出的种类。只读，不改变任何选择。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualMicSuggestion<'a> {
    pub device: &'a AudioDevice,
    pub known: KnownVirtualMic,
}

/// 识别单个输出设备的虚拟麦种类。
pub fn known_virtual_mic(d: &AudioDevice) -> Option<KnownVirtualMic> {
    if !d.is_output {
        return None;
    }
    // 内置/USB/蓝牙等物理输出即使被改名成品牌名，也不得当成虚拟麦。
    if !matches!(d.transport, Transport::Virtual | Transport::Other) {
        return None;
    }
    let name = d.name.to_lowercase();
    if name.contains("blackhole") {
        return Some(KnownVirtualMic::BlackHole);
    }
    if name.contains("loopback") {
        return Some(KnownVirtualMic::Loopback);
    }
    if name.contains("vb-cable") || name.contains("vbcable") || name.contains("vb cable") {
        return Some(KnownVirtualMic::VbCable);
    }
    if name.contains("soundflower") {
        return Some(KnownVirtualMic::Soundflower);
    }
    if d.name.contains("虚拟") {
        return Some(KnownVirtualMic::NameContainsVirtual);
    }
    None
}

/// 列出可建议的虚拟麦（验收 28）。**只给建议，不自动选**；调用方必须让用户确认。
pub fn suggest_known_virtual_mics(devices: &[AudioDevice]) -> Vec<VirtualMicSuggestion<'_>> {
    devices
        .iter()
        .filter_map(|device| {
            known_virtual_mic(device).map(|known| VirtualMicSuggestion { device, known })
        })
        .collect()
}

/// 选择判定：虚拟麦可写入；物理输出会被拦截（验收 19，文案由界面层给）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionVerdict {
    VirtualMic,
    PhysicalOutput,
}

pub fn selection_verdict(d: &AudioDevice) -> SelectionVerdict {
    if known_virtual_mic(d).is_some() {
        SelectionVerdict::VirtualMic
    } else {
        SelectionVerdict::PhysicalOutput
    }
}

/// 用户选择的目标：必须命中一个输出设备；命中的是物理输出则拦截。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetChoice {
    Accepted(VirtualMicTarget),
    PhysicalOutput,
    UnknownDevice,
}

/// 把界面传来的 uid/名称解析成一个真实存在的输出设备。
///
/// - uid 非空：只按 uid 匹配输出设备；不存在即 `UnknownDevice`，绝不按名称冒充。
/// - uid 为空、名称非空：按名称（大小写不敏感）匹配输出设备。
/// - uid 与名称都空：回落到推荐目标。
pub fn choose_target(uid: &str, name: &str, devices: &[AudioDevice]) -> TargetChoice {
    let uid = uid.trim();
    let name = name.trim();
    if uid.is_empty() && name.is_empty() {
        return TargetChoice::Accepted(VirtualMicTarget::recommended());
    }
    let found = if !uid.is_empty() {
        devices.iter().find(|d| d.is_output && d.uid == uid)
    } else {
        devices
            .iter()
            .find(|d| d.is_output && d.name.trim().eq_ignore_ascii_case(name))
    };
    let Some(d) = found else {
        return TargetChoice::UnknownDevice;
    };
    if selection_verdict(d) == SelectionVerdict::PhysicalOutput {
        return TargetChoice::PhysicalOutput;
    }
    TargetChoice::Accepted(VirtualMicTarget {
        uid: d.uid.clone(),
        name: d.name.clone(),
    })
}

/// 安装闭环：打开官方下载页（来自清单 `driver.urls.official`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallAction {
    OpenUrl(String),
}

/// 轮询结果：调用方收到 `CheckNow` 时重新探测设备，收到 `ManualRecheck` 时停止自动轮询并显示按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallTick {
    Wait,
    CheckNow,
    ManualRecheck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallPhase {
    Idle,
    Waiting,
    ManualRecheck,
}

/// 安装等待状态机（验收 18）：纯时钟注入，不 sleep、不执行任何命令。
#[derive(Debug, Clone)]
pub struct InstallSession {
    target: VirtualMicTarget,
    official_url: String,
    phase: InstallPhase,
    started_ms: u64,
    last_check_ms: u64,
}

impl InstallSession {
    /// 准备一次安装；`official_url` 由调用方从清单 `driver.urls.official` 取出。
    pub fn new(target: VirtualMicTarget, official_url: impl Into<String>) -> Self {
        Self {
            target,
            official_url: official_url.into(),
            phase: InstallPhase::Idle,
            started_ms: 0,
            last_check_ms: 0,
        }
    }

    pub fn target(&self) -> &VirtualMicTarget {
        &self.target
    }

    pub fn official_url(&self) -> &str {
        &self.official_url
    }

    pub fn phase(&self) -> InstallPhase {
        self.phase
    }

    /// 点「下载并安装」：打开官方下载页并开始等待。
    pub fn start(&mut self, now_ms: u64) -> InstallAction {
        self.phase = InstallPhase::Waiting;
        self.started_ms = now_ms;
        self.last_check_ms = now_ms;
        InstallAction::OpenUrl(self.official_url.clone())
    }

    /// 窗口回到前台：立即查一次，不等 2s。
    pub fn foreground(&mut self, now_ms: u64) -> InstallTick {
        match self.phase {
            InstallPhase::Waiting | InstallPhase::ManualRecheck => {
                self.last_check_ms = now_ms;
                InstallTick::CheckNow
            }
            InstallPhase::Idle => InstallTick::Wait,
        }
    }

    /// 轮询：每 [`POLL_INTERVAL_MS`] 一次；满 [`MANUAL_RECHECK_AFTER_MS`] 转手动复查。
    pub fn tick(&mut self, now_ms: u64) -> InstallTick {
        match self.phase {
            InstallPhase::Idle => InstallTick::Wait,
            InstallPhase::ManualRecheck => InstallTick::ManualRecheck,
            InstallPhase::Waiting => {
                if now_ms.saturating_sub(self.started_ms) >= MANUAL_RECHECK_AFTER_MS {
                    self.phase = InstallPhase::ManualRecheck;
                    return InstallTick::ManualRecheck;
                }
                if now_ms.saturating_sub(self.last_check_ms) >= POLL_INTERVAL_MS {
                    self.last_check_ms = now_ms;
                    InstallTick::CheckNow
                } else {
                    InstallTick::Wait
                }
            }
        }
    }

    /// 点「我装好了，重新检查」：重新开始一轮等待并立即查。
    pub fn recheck(&mut self, now_ms: u64) -> InstallTick {
        self.phase = InstallPhase::Waiting;
        self.started_ms = now_ms;
        self.last_check_ms = now_ms;
        InstallTick::CheckNow
    }
}

/// 三种重启严格分开（验收 21）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartKind {
    /// 重启同传箱：应用可以自己做。
    App,
    /// 重启音频服务：只给可复制命令，应用不代执行。
    AudioService,
    /// 重启电脑：只引导。
    Computer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartAction {
    pub kind: RestartKind,
    pub command: Option<&'static str>,
    pub app_can_execute: bool,
}

/// 固定三条重启动作；一条只指一种动作，互不替代。
pub fn restart_actions() -> [RestartAction; 3] {
    [
        RestartAction {
            kind: RestartKind::App,
            command: None,
            app_can_execute: true,
        },
        RestartAction {
            kind: RestartKind::AudioService,
            command: Some(AUDIO_SERVICE_RESTART_COMMAND),
            app_can_execute: false,
        },
        RestartAction {
            kind: RestartKind::Computer,
            command: None,
            app_can_execute: false,
        },
    ]
}

/// 是否该出一次性「去会议软件里选它」（验收 27/34）：
/// 设备可用且未确认 → 待确认；设备不可用不提示，但也不改 ack。
pub fn confirmation_pending(state: &VirtualMicState, acknowledged: bool) -> bool {
    state.is_ready() && !acknowledged
}

/// 换设备时把 ack 置回 false；同一台设备（含设备消失后回来）保持原值。
/// 设备消失不是目标变化，调用方不得因此重置。
pub fn ack_after_target_change(
    previous: &VirtualMicTarget,
    current: &VirtualMicTarget,
    acknowledged: bool,
) -> bool {
    acknowledged && previous.same_device(current)
}

/// 一次性确认的写入决策：待确认才写 `true`；否则空操作（绝不把 `false` 翻成 `true`）。
pub fn ack_to_write(confirmation_pending: bool) -> Option<bool> {
    confirmation_pending.then_some(true)
}

/// 验收 33：用户先前显式选过、且不是推荐默认的设备，现在不可用 → 需要「之前选的设备不在了」并可重选。
pub fn selected_target_missing(target: &VirtualMicTarget, state: &VirtualMicState) -> bool {
    !state.is_ready() && !target.same_device(&VirtualMicTarget::recommended())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn dev(id: &str, uid: &str, name: &str, transport: Transport) -> AudioDevice {
        AudioDevice {
            id: DeviceId(id.into()),
            uid: uid.into(),
            name: name.into(),
            is_input: true,
            is_output: true,
            transport,
        }
    }

    #[test]
    fn empty_target_falls_back_to_recommended_blackhole() {
        let devices = [dev("bh", "uid", BLACKHOLE_NAME, Transport::Virtual)];
        let target = VirtualMicTarget::default();
        assert_eq!(
            find_target(&target, &devices, DeviceSide::Output).map(|d| d.id.clone()),
            Some(DeviceId("bh".into()))
        );
    }

    #[test]
    fn install_session_ignores_ticks_before_start() {
        let mut s = InstallSession::new(VirtualMicTarget::recommended(), "https://example.invalid");
        assert_eq!(s.phase(), InstallPhase::Idle);
        assert_eq!(s.tick(10_000), InstallTick::Wait);
        assert_eq!(s.foreground(10_000), InstallTick::Wait);
    }

    #[test]
    fn ack_compares_uid_when_present_else_name() {
        let a = VirtualMicTarget {
            uid: "u".into(),
            name: "A".into(),
        };
        let b = VirtualMicTarget {
            uid: "u".into(),
            name: "Renamed".into(),
        };
        assert!(a.same_device(&b), "同一 UID 改名不算换设备");
        let c = VirtualMicTarget {
            uid: String::new(),
            name: "a".into(),
        };
        assert!(a.same_device(&c), "一侧无 UID 时按名称");
    }

    fn bh() -> AudioDevice {
        dev("bh", "BlackHole2ch_UID", BLACKHOLE_NAME, Transport::Virtual)
    }
    fn loopback() -> AudioDevice {
        dev("lb", "lb-uid", "Loopback Audio", Transport::Virtual)
    }
    fn speakers() -> AudioDevice {
        dev("spk", "spk-uid", "MacBook Pro Speakers", Transport::BuiltIn)
    }

    #[test]
    fn choose_target_uid_priority_and_no_name_impersonation() {
        let devices = [bh(), loopback(), speakers()];
        assert_eq!(
            choose_target("lb-uid", "", &devices),
            TargetChoice::Accepted(VirtualMicTarget {
                uid: "lb-uid".into(),
                name: "Loopback Audio".into()
            })
        );
        // uid 不存在：不得按同名设备冒充。
        assert_eq!(
            choose_target("missing-uid", BLACKHOLE_NAME, &devices),
            TargetChoice::UnknownDevice
        );
        // uid 为空才按名称兜底。
        assert_eq!(
            choose_target("", "blackhole 2CH", &devices),
            TargetChoice::Accepted(VirtualMicTarget {
                uid: "BlackHole2ch_UID".into(),
                name: BLACKHOLE_NAME.into()
            })
        );
    }

    #[test]
    fn choose_target_rejects_physical_outputs_and_accepts_other_virtual_mics() {
        let devices = [bh(), loopback(), speakers()];
        assert_eq!(
            choose_target("spk-uid", "", &devices),
            TargetChoice::PhysicalOutput
        );
        assert_eq!(
            choose_target("", "MacBook Pro Speakers", &devices),
            TargetChoice::PhysicalOutput
        );
        assert_eq!(
            choose_target("", "Loopback Audio", &devices),
            TargetChoice::Accepted(VirtualMicTarget {
                uid: "lb-uid".into(),
                name: "Loopback Audio".into()
            })
        );
        // 空选择回落到推荐目标。
        assert_eq!(
            choose_target("", "", &devices),
            TargetChoice::Accepted(VirtualMicTarget::recommended())
        );
    }

    #[test]
    fn ack_is_written_only_when_pending() {
        assert_eq!(ack_to_write(true), Some(true));
        assert_eq!(ack_to_write(false), None, "不待确认时绝不写确认位");
    }
}
