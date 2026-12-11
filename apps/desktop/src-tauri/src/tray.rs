//! 菜单栏图标与 Accessory 入口（T-0026）。
//!
//! Accessory 策略会隐藏 Dock 图标，菜单栏图标是找回主窗口/向导的唯一入口（菜单栏入口必须始终可用，见 docs/pitfalls.md）。
//! 2026-11-27 票 76：系统原生托盘菜单从未展示（左/右键都打开快捷面板），整层菜单模型/原生菜单/点击转发已删除；
//! 本模块只保留图标真正消费的纯函数与真实托盘薄转发：
//! - 状态灯：形状 + 文字 + 色调三重编码（ux-principles §3，色盲下靠形状与文字区分），同时只显示优先级最高的一个主状态；
//! - 窗口全隐时的重开逻辑（Dock 点击 Reopen / 第二次启动）、开机启动可见性、托盘创建失败时回落 Regular；
//! - 经 `ptt_platform::TrayService` trait 驱动（测试用 `MockTray`，真实实现 `TauriTray` 只做薄转发）；
//! - single-instance 经 [`InstanceGuard`] trait（插件实现见 `integration.rs`，接线要点见 docs/pitfalls.md），
//!   判定复用 `ptt_core::session::instance::decide_instance`。
//!
//! 悬停提示：`tray.tooltip` 键（原生层文案不经 WebView，故编译期嵌入同一份 JSON）。
//! 业务逻辑不在此处：本模块只决定“显示什么/该做什么”，窗口与会话动作由 `lib.rs` 转发。

use crate::windows::WindowKind;
use ptt_core::session::instance::{decide_instance, InstanceDecision, PidRecord, ProcessControl};
use ptt_platform::{PResult, TrayEvent, TrayService, TrayState};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use tauri::tray::{MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Runtime};
use tokio::sync::broadcast;

mod icon;
mod menu;
pub mod pill;
pub use icon::{Badge as IconBadge, IconSpec, Shape as IconShape};
pub use menu::*;

// ---------------------------------------------------------------- 文案

static ZH_CN_JSON: &str = include_str!("../../src/lib/i18n/zh-CN.json");

fn zh_cn() -> &'static HashMap<String, String> {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| serde_json::from_str(ZH_CN_JSON).unwrap_or_default())
}

/// 取文案；键缺失时回退为键名本身（测试保证所有 tray.* 键都存在）。
pub fn text(key: &str) -> String {
    zh_cn().get(key).cloned().unwrap_or_else(|| key.to_string())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- 状态灯（形状表 + tooltip）

/// 色调（与 UI设计「听=青绿、说=琥珀」一致；颜色之外永远还有形状与文字）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Listen,
    Speak,
    Warn,
    Bad,
}

/// 主状态（12 态 + 优先级）。IPC `tray_state.status` 快照由它派生（`quick_run::tray_state`）；
/// 菜单栏图标本身走 `icon.rs` 的四主形态（票 07），不经此枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayStatus {
    /// 运行总闸关着（`run.enabled=false`）：主状态优先级最高，所有消费者停止。
    RunOff,
    Idle,
    Preparing,
    Listening,
    ListenPaused,
    Recording,
    AwaitConfirm,
    OnAir,
    Degraded,
    Offline,
    EmergencyStop,
    Error,
}

impl TrayStatus {
    pub const ALL: [TrayStatus; 12] = [
        TrayStatus::RunOff,
        TrayStatus::Idle,
        TrayStatus::Preparing,
        TrayStatus::Listening,
        TrayStatus::ListenPaused,
        TrayStatus::Recording,
        TrayStatus::AwaitConfirm,
        TrayStatus::OnAir,
        TrayStatus::Degraded,
        TrayStatus::Offline,
        TrayStatus::EmergencyStop,
        TrayStatus::Error,
    ];

    pub fn id(self) -> &'static str {
        match self {
            TrayStatus::RunOff => "run_off",
            TrayStatus::Idle => "idle",
            TrayStatus::Preparing => "preparing",
            TrayStatus::Listening => "listening",
            TrayStatus::ListenPaused => "listen_paused",
            TrayStatus::Recording => "recording",
            TrayStatus::AwaitConfirm => "await_confirm",
            TrayStatus::OnAir => "on_air",
            TrayStatus::Degraded => "degraded",
            TrayStatus::Offline => "offline",
            TrayStatus::EmergencyStop => "emergency_stop",
            TrayStatus::Error => "error",
        }
    }

    /// 形状字符：全部互不相同（色盲可区分）；与前端 `lib/tray/legend.ts` 一致（有测试守护）。
    pub fn glyph(self) -> &'static str {
        match self {
            TrayStatus::RunOff => "□",
            TrayStatus::Idle => "○",
            TrayStatus::Preparing => "◌",
            TrayStatus::Listening => "●",
            TrayStatus::ListenPaused => "‖",
            TrayStatus::Recording => "■●",
            TrayStatus::AwaitConfirm => "■?",
            TrayStatus::OnAir => "■)))",
            TrayStatus::Degraded => "▲",
            TrayStatus::Offline => "⊘",
            TrayStatus::EmergencyStop => "■✕",
            TrayStatus::Error => "!",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            TrayStatus::RunOff
            | TrayStatus::Idle
            | TrayStatus::Preparing
            | TrayStatus::ListenPaused => Tone::Neutral,
            TrayStatus::Listening => Tone::Listen,
            TrayStatus::Recording | TrayStatus::AwaitConfirm | TrayStatus::OnAir => Tone::Speak,
            TrayStatus::Degraded | TrayStatus::Offline => Tone::Warn,
            TrayStatus::EmergencyStop | TrayStatus::Error => Tone::Bad,
        }
    }

    pub fn label_key(self) -> String {
        format!("tray.status.{}", self.id())
    }

    pub fn label(self) -> String {
        text(&self.label_key())
    }

    /// 悬停提示（含文字，不只靠颜色）。
    pub fn tooltip(self) -> String {
        text("tray.tooltip").replace("{status}", &self.label())
    }
}

/// 旁听链路开关状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListenMode {
    #[default]
    Off,
    On,
    Paused,
}

/// 决定主状态的输入（由 app 层从 `state` 事件汇总；IPC 的 `tray` 快照也用它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrayInputs {
    pub listen: ListenMode,
    pub preparing: bool,
    pub recording: bool,
    pub await_confirm: bool,
    pub on_air: bool,
    pub degraded: bool,
    pub offline: bool,
    pub emergency_stop: bool,
    pub error: bool,
    /// 有会话在进行（即使旁听被关、尚无发言）：退出同样需要确认（W1 状态源接线）。
    pub session_active: bool,
    /// 发言静音（运行态，T-0048；镜像自发言 actor，不影响主状态灯优先级）。
    pub speak_muted: bool,
    /// 降级原因（`degraded=true` 时才有）：`translate_down`（翻译熔断）| `perf`（性能降级台阶）。供 `tray_state.degraded`。
    pub degraded_reason: Option<&'static str>,
    /// 运行总闸关着（`run.enabled=false`，票 10）：主状态最高优先级显示「未运行」。
    pub run_off: bool,
}

impl TrayInputs {
    /// 同时只显示优先级最高的一个主状态：出错 > 全停 > 发声中 > 录音 > 待确认 > 降级 > 离线 > 准备中 > 暂停 > 旁听 > 空闲。
    pub fn resolve(&self) -> TrayStatus {
        // 运行总闸优先级最高：关着时一切都停，图标必须回答「它没在跑」（票 10）。
        if self.run_off {
            TrayStatus::RunOff
        } else if self.error {
            TrayStatus::Error
        } else if self.emergency_stop {
            TrayStatus::EmergencyStop
        } else if self.on_air {
            TrayStatus::OnAir
        } else if self.recording {
            TrayStatus::Recording
        } else if self.await_confirm {
            TrayStatus::AwaitConfirm
        } else if self.degraded {
            TrayStatus::Degraded
        } else if self.offline {
            TrayStatus::Offline
        } else if self.preparing {
            TrayStatus::Preparing
        } else {
            match self.listen {
                ListenMode::Paused => TrayStatus::ListenPaused,
                ListenMode::On => TrayStatus::Listening,
                ListenMode::Off => TrayStatus::Idle,
            }
        }
    }

    /// 记录/发言进行中（退出需二次确认）。
    pub fn meeting_active(&self) -> bool {
        // V2：旁听常开（`listen != Off` 不再等于“在开会”）；这里只看记录/发言动作。
        self.session_active || self.recording || self.await_confirm || self.on_air
    }
}

// ---------------------------------------------------------------- 窗口重开 / 启动可见 / 激活策略

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReopenTrigger {
    TrayOpenMain,
    TrayOpenWizard,
    /// Dock/Finder 再次点击应用（`RunEvent::Reopen`）。
    AppReopen,
    /// 第二次启动被 single-instance 拦下，回调到首个实例。
    SecondInstance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsState {
    pub main_visible: bool,
    pub wizard_visible: bool,
    /// 流程层 `onboarding.guided`：自动开向导与 Dock 激活只看它。
    pub guided: bool,
}

/// 决定要打开/聚焦哪些窗口。只剩常驻浮层（主窗口与向导都不可见）时，Reopen/二次启动必须把主窗口找回来；
/// 向导未完成时一并带出向导。已有可见窗口则只聚焦它们，不再多开。
/// **引导未完成时 Dock 激活 / 二次启动只带出向导**（引导是唯一模态，`docs/design/DESIGN.md`）：
/// 不能并行弹出主窗口；完成后恢复「打开主窗口」。
pub fn decide_reopen(trigger: ReopenTrigger, st: &WindowsState) -> Vec<WindowKind> {
    match trigger {
        ReopenTrigger::TrayOpenMain => vec![WindowKind::Main],
        ReopenTrigger::TrayOpenWizard => vec![WindowKind::Wizard],
        ReopenTrigger::AppReopen | ReopenTrigger::SecondInstance => {
            if !st.guided {
                return vec![WindowKind::Wizard];
            }
            let mut v = Vec::new();
            if st.main_visible {
                v.push(WindowKind::Main);
            }
            if st.wizard_visible {
                v.push(WindowKind::Wizard);
            }
            if v.is_empty() {
                v.push(WindowKind::Main);
            }
            v
        }
    }
}

/// 启动时要打开的窗口：首次（向导未完成）一定可见；其余冷启动（登录项 / Dock / 应用图标）只常驻菜单栏，
/// **绝不自动弹主窗口**（spec §1.2，N-1167）。托盘图标无论哪种情况都创建。
pub fn startup_windows_for(guided: bool) -> Vec<WindowKind> {
    crate::windows::startup_windows(guided)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationPolicyKind {
    Regular,
    Accessory,
}

/// 激活策略：托盘创建成功 → Accessory（无 Dock 图标，浮层可盖全屏）；托盘创建失败 → 回落 Regular，
/// 保住 Dock 图标这个唯一入口，绝不出现“既无菜单栏图标也无 Dock 图标”。
pub fn activation_policy(tray_ok: bool) -> ActivationPolicyKind {
    if tray_ok {
        ActivationPolicyKind::Accessory
    } else {
        ActivationPolicyKind::Regular
    }
}

// ---------------------------------------------------------------- single-instance（trait + 插件实现）

/// 单实例守卫。真实实现 = `integration::PluginInstanceGuard`（tauri-plugin-single-instance 已在 Builder 阶段拦截二次启动）；
/// 测试/mock 实现见 [`RecordInstanceGuard`]。
pub trait InstanceGuard: Send + Sync {
    fn try_acquire(&self) -> InstanceDecision;
}

/// 用 pid 记录 + `ProcessControl` 判定的守卫（复用 T-0037 `decide_instance`；记录读写与真实进程查询由 app 层提供）。
pub struct RecordInstanceGuard {
    pub record: Option<PidRecord>,
    pub my_pid: u32,
    pub ctl: Box<dyn ProcessControl + Send + Sync>,
}

impl InstanceGuard for RecordInstanceGuard {
    fn try_acquire(&self) -> InstanceDecision {
        decide_instance(self.record.as_ref(), self.my_pid, self.ctl.as_ref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupGate {
    Continue {
        stale_record: bool,
    },
    /// 已有存活实例：让它重开窗口（`ReopenTrigger::SecondInstance`），本进程退出。
    ExitAndFocusExisting {
        pid: u32,
    },
}

pub fn startup_gate(guard: &dyn InstanceGuard) -> StartupGate {
    match guard.try_acquire() {
        InstanceDecision::Proceed { stale_record } => StartupGate::Continue { stale_record },
        InstanceDecision::AlreadyRunning { pid } => StartupGate::ExitAndFocusExisting { pid },
    }
}

// ---------------------------------------------------------------- 真实实现（Tauri 托盘，薄转发）

/// Tauri 托盘的 `TrayService` 实现。per-state 图标资源尚无，用运行时绘制的模板图 + 悬停文字表达状态。
/// 2026-11-27 票 76：不再构建系统原生菜单；左/右键都打开/收起快捷面板。
pub struct TauriTray<R: Runtime> {
    _icon: TrayIcon<R>,
    events: broadcast::Sender<TrayEvent>,
}

/// 菜单栏图标点击要做什么（纯决策，可单测）。左键与右键在抬起时**都**打开/收起同一个快捷面板
/// （快捷面板 §2.1「入口」Q84/Q85）；只有抬起事件算一次点击：macOS 按下与抬起各发一条 Click。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIconClick {
    TogglePanel,
    Ignore,
}

pub fn plan_tray_icon_click(event: &TrayIconEvent) -> TrayIconClick {
    match event {
        TrayIconEvent::Click {
            button_state: MouseButtonState::Up,
            ..
        } => TrayIconClick::TogglePanel,
        _ => TrayIconClick::Ignore,
    }
}

/// 托盘图标点击：左/右键同一路径，收起或打开面板。
fn on_tray_icon_event<R: Runtime>(tray: &TrayIcon<R>, event: TrayIconEvent) {
    if plan_tray_icon_click(&event) != TrayIconClick::TogglePanel {
        return;
    }
    let app = tray.app_handle().clone();
    // 面板创建必须在 setup 之后的主线程上（nspanel 的 `to_panel()` 会向主线程投递并等待；事件循环已起后安全）。
    let handle = app.clone();
    if let Err(e) = app.run_on_main_thread(move || {
        if let Err(e) = crate::windows::toggle_panel(&handle) {
            tracing::warn!(target: "ptt::app", err = %e, "panel toggle failed");
        }
    }) {
        tracing::warn!(target: "ptt::app", err = %e, "panel toggle dispatch failed");
    }
}

impl<R: Runtime> TauriTray<R> {
    /// 创建托盘图标；失败由调用方回落 Regular 激活策略（[`activation_policy`]）。
    /// 不安装系统菜单，也不监听菜单点击：左右键都走快捷面板。
    pub fn create(app: &AppHandle<R>, tooltip: String) -> tauri::Result<Self> {
        let events = broadcast::channel(ptt_platform::EVENT_CHANNEL_CAP).0;
        let mut b = TrayIconBuilder::with_id("main")
            .tooltip(tooltip)
            .show_menu_on_left_click(false)
            .on_tray_icon_event(on_tray_icon_event::<R>);
        // V2-7（06 §3 方案 B）：运行时绘制的单色模板图，随菜单栏浅/深外观反相；形状由 `apply_icon` 随状态更新。
        b = b
            .icon(icon_image(IconSpec {
                shape: IconShape::Idle,
                badge: IconBadge::None,
            }))
            .icon_as_template(true);
        let icon = b.build(app)?;
        // 右键也不自动弹菜单（tray-icon 默认 true，Tauri 未暴露右键开关）：左右键都走快捷面板。
        let _ = icon.with_inner_tray_icon(|t| t.set_show_menu_on_right_click(false));
        Ok(Self {
            _icon: icon,
            events,
        })
    }
}

/// 图标规格 → Tauri 图像（36×36 单色 RGBA，模板图）。
pub fn icon_image(spec: IconSpec) -> tauri::image::Image<'static> {
    let side = icon::SIZE as u32;
    tauri::image::Image::new_owned(icon::render(spec), side, side)
}

/// 把图标与悬停提示落到菜单栏图标上（模板图 + 形状/角标）。重复规格不重设（防闪烁）。
pub fn apply_icon<R: Runtime>(app: &AppHandle<R>, spec: IconSpec, tooltip: &str) {
    static LAST: Mutex<Option<(IconSpec, String)>> = Mutex::new(None);
    let Some(tray) = app.tray_by_id("main") else {
        return;
    };
    {
        let mut last = lock(&LAST);
        if last
            .as_ref()
            .is_some_and(|(s, t)| *s == spec && t == tooltip)
        {
            return;
        }
        *last = Some((spec, tooltip.to_string()));
    }
    if let Err(e) = tray
        .set_icon(Some(icon_image(spec)))
        .and_then(|()| tray.set_icon_as_template(true))
        .and_then(|()| tray.set_tooltip(Some(tooltip)))
    {
        tracing::warn!(target: "ptt::app", err = %e, "tray icon update failed");
    }
}

/// 完整状态 → 图标规格 + 悬停提示（纯函数）。
pub fn icon_spec_of(st: &crate::quick::TrayState) -> (IconSpec, String) {
    let pill = menu::pill_of(st);
    (icon::spec_of(st, &pill), icon::tooltip(st, &pill))
}

impl<R: Runtime> TrayService for TauriTray<R> {
    /// 票 76 起没有系统菜单；图标由 `apply_icon` 按完整 `TrayState` 更新。
    fn set_state(&self, _s: TrayState) -> PResult<()> {
        Ok(())
    }

    fn set_menu(&self, _m: ptt_platform::MenuModel) -> PResult<()> {
        Ok(())
    }

    fn events(&self) -> broadcast::Receiver<TrayEvent> {
        self.events.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_core::session::instance::{ProcError, ProcInfo};
    use std::collections::HashSet;

    #[test]
    fn tray_status_shapes_and_labels_are_all_distinct() {
        let glyphs: HashSet<_> = TrayStatus::ALL.iter().map(|s| s.glyph()).collect();
        let labels: HashSet<_> = TrayStatus::ALL.iter().map(|s| s.label()).collect();
        let ids: HashSet<_> = TrayStatus::ALL.iter().map(|s| s.id()).collect();
        assert_eq!(glyphs.len(), TrayStatus::ALL.len(), "形状必须两两不同");
        assert_eq!(labels.len(), TrayStatus::ALL.len(), "文字必须两两不同");
        assert_eq!(ids.len(), TrayStatus::ALL.len());
        for s in TrayStatus::ALL {
            assert!(!s.glyph().is_empty());
            assert!(!s.label().is_empty());
            assert!(s.tooltip().contains(&s.label()));
            assert!(
                !s.label().starts_with("tray."),
                "{} 缺 zh-CN.json 文案",
                s.label_key()
            );
        }
    }

    #[test]
    fn tray_tooltip_text_exists_in_zh_cn() {
        assert!(zh_cn().contains_key("tray.tooltip"));
    }

    #[test]
    fn tray_glyphs_match_frontend_legend() {
        let legend = include_str!("../../src/lib/tray/legend.ts");
        for s in TrayStatus::ALL {
            assert!(
                legend.contains(&format!("'{}'", s.glyph())),
                "legend.ts 缺 {} 的形状 {}",
                s.id(),
                s.glyph()
            );
            assert!(legend.contains(&format!("tray.status.{}", s.id())));
        }
    }

    #[test]
    fn tray_status_priority_error_over_everything() {
        let all_on = TrayInputs {
            listen: ListenMode::On,
            run_off: false,
            preparing: true,
            recording: true,
            await_confirm: true,
            on_air: true,
            degraded: true,
            offline: true,
            emergency_stop: true,
            error: true,
            session_active: true,
            // 静音是运行态标志，不影响主状态灯优先级。
            speak_muted: true,
            degraded_reason: Some("perf"),
        };
        assert_eq!(all_on.resolve(), TrayStatus::Error);
        let mut i = all_on;
        let order = [
            TrayStatus::EmergencyStop,
            TrayStatus::OnAir,
            TrayStatus::Recording,
            TrayStatus::AwaitConfirm,
            TrayStatus::Degraded,
            TrayStatus::Offline,
            TrayStatus::Preparing,
            TrayStatus::Listening,
        ];
        i.error = false;
        assert_eq!(i.resolve(), order[0]);
        i.emergency_stop = false;
        assert_eq!(i.resolve(), order[1]);
        i.on_air = false;
        assert_eq!(i.resolve(), order[2]);
        i.recording = false;
        assert_eq!(i.resolve(), order[3]);
        i.await_confirm = false;
        assert_eq!(i.resolve(), order[4]);
        i.degraded = false;
        assert_eq!(i.resolve(), order[5]);
        i.offline = false;
        assert_eq!(i.resolve(), order[6]);
        i.preparing = false;
        assert_eq!(i.resolve(), order[7]);
        i.listen = ListenMode::Paused;
        assert_eq!(i.resolve(), TrayStatus::ListenPaused);
        i.listen = ListenMode::Off;
        assert_eq!(i.resolve(), TrayStatus::Idle);
    }

    #[test]
    fn tray_reopen_when_all_windows_hidden_brings_back_main() {
        let hidden = WindowsState {
            main_visible: false,
            wizard_visible: false,
            guided: true,
        };
        for t in [ReopenTrigger::AppReopen, ReopenTrigger::SecondInstance] {
            assert_eq!(decide_reopen(t, &hidden), [WindowKind::Main]);
            // 引导未完成：Dock 激活 / 二次启动只带出向导，绝不并行弹主窗口（引导是唯一模态）。
            let first_run = WindowsState {
                guided: false,
                ..hidden
            };
            assert_eq!(decide_reopen(t, &first_run), [WindowKind::Wizard]);
            let wizard_only = WindowsState {
                wizard_visible: true,
                guided: false,
                ..hidden
            };
            assert_eq!(decide_reopen(t, &wizard_only), [WindowKind::Wizard]);
            // 即使主窗口已经开着，引导期激活也只聚焦向导，不多开主窗口。
            let both = WindowsState {
                main_visible: true,
                wizard_visible: true,
                guided: false,
            };
            assert_eq!(decide_reopen(t, &both), [WindowKind::Wizard]);
        }
        assert_eq!(
            decide_reopen(ReopenTrigger::TrayOpenMain, &hidden),
            [WindowKind::Main]
        );
        assert_eq!(
            decide_reopen(ReopenTrigger::TrayOpenWizard, &hidden),
            [WindowKind::Wizard]
        );
    }

    #[test]
    fn tray_startup_first_run_visible_and_cold_start_never_opens_main() {
        use WindowKind::*;
        // 首次（无论登录项还是手动打开）：弹向导（用户必须看见入口）。
        assert_eq!(startup_windows_for(false), [Overlay, Wizard]);
        // N-1167：引导已完成时，冷启动一律只常驻菜单栏，不弹主窗口。
        assert_eq!(startup_windows_for(true), [Overlay]);
    }

    /// 票 09：悬浮球窗口已删除。启动装配就用本函数（`lib.rs` 启动时按它建窗），
    /// 因此“启动后不再出现悬浮球”在这里断言：窗口种类与各启动组合都不得出现 ball 窗口。
    #[test]
    fn tray_startup_window_list_has_no_ball() {
        for guided in [false, true] {
            let labels: Vec<&str> = startup_windows_for(guided)
                .into_iter()
                .map(|k| k.spec().label)
                .collect();
            assert!(
                !labels.iter().any(|l| l.contains("ball")),
                "启动窗口列表不得含悬浮球（guided={guided}）：{labels:?}"
            );
        }
        // 窗口种类本身也不得再有球（即使某天它被改成非常驻）。
        let all: Vec<&str> = crate::windows::WindowKind::ALL
            .iter()
            .map(|k| k.spec().label)
            .collect();
        assert!(
            !all.iter().any(|l| l.contains("ball")),
            "窗口种类不得含悬浮球：{all:?}"
        );
        assert_eq!(
            all.len(),
            5,
            "只有 main/overlay/wizard/panel/close-hint 五个窗口（panel 票 08、close-hint 票 41 加入；确认窗票 17、说话条票 08/speak-inline 退役）"
        );
    }

    #[test]
    fn tray_activation_policy_falls_back_to_regular_when_tray_fails() {
        assert_eq!(activation_policy(true), ActivationPolicyKind::Accessory);
        assert_eq!(activation_policy(false), ActivationPolicyKind::Regular);
    }

    struct FakeProcs(Option<ProcInfo>);
    impl ProcessControl for FakeProcs {
        fn probe(&self, _pid: u32) -> Option<ProcInfo> {
            self.0.clone()
        }
        fn terminate(&mut self, _pid: u32) -> Result<(), ProcError> {
            Err(ProcError::NotFound)
        }
        fn kill(&mut self, _pid: u32) -> Result<(), ProcError> {
            Err(ProcError::NotFound)
        }
    }

    struct FixedGuard(InstanceDecision);
    impl InstanceGuard for FixedGuard {
        fn try_acquire(&self) -> InstanceDecision {
            self.0.clone()
        }
    }

    #[test]
    fn tray_instance_gate_exits_when_other_instance_alive() {
        let rec = PidRecord {
            pid: 42,
            name: "app".into(),
            started_at_ms: 1_000,
        };
        let alive = RecordInstanceGuard {
            record: Some(rec.clone()),
            my_pid: 7,
            ctl: Box::new(FakeProcs(Some(ProcInfo {
                name: "app".into(),
                started_at_ms: 1_000,
            }))),
        };
        assert_eq!(
            startup_gate(&alive),
            StartupGate::ExitAndFocusExisting { pid: 42 }
        );
        let dead = RecordInstanceGuard {
            record: Some(rec),
            my_pid: 7,
            ctl: Box::new(FakeProcs(None)),
        };
        assert_eq!(
            startup_gate(&dead),
            StartupGate::Continue { stale_record: true }
        );
        assert_eq!(
            startup_gate(&FixedGuard(InstanceDecision::Proceed {
                stale_record: false
            })),
            StartupGate::Continue {
                stale_record: false
            }
        );
    }

    fn icon_click(button: tauri::tray::MouseButton, state: MouseButtonState) -> TrayIconEvent {
        TrayIconEvent::Click {
            id: tauri::tray::TrayIconId::new("main"),
            position: tauri::PhysicalPosition::new(0.0, 0.0),
            rect: tauri::Rect {
                position: tauri::Position::Physical(tauri::PhysicalPosition::new(0, 0)),
                size: tauri::Size::Physical(tauri::PhysicalSize::new(1, 1)),
            },
            button,
            button_state: state,
        }
    }

    /// 票 08：菜单栏图标左键与右键都路由到同一个快捷面板；只有抬起算一次点击（Down/Up 各一条）。
    #[test]
    fn tray_icon_left_and_right_click_open_the_same_panel_once() {
        use tauri::tray::MouseButton;
        for button in [MouseButton::Left, MouseButton::Right] {
            assert_eq!(
                plan_tray_icon_click(&icon_click(button, MouseButtonState::Up)),
                TrayIconClick::TogglePanel,
                "{button:?} 抬起应切面板"
            );
            assert_eq!(
                plan_tray_icon_click(&icon_click(button, MouseButtonState::Down)),
                TrayIconClick::Ignore,
                "{button:?} 按下不重复触发"
            );
        }
        // 悬停/移动不触发。
        assert_eq!(
            plan_tray_icon_click(&TrayIconEvent::Enter {
                id: tauri::tray::TrayIconId::new("main"),
                position: tauri::PhysicalPosition::new(0.0, 0.0),
                rect: tauri::Rect {
                    position: tauri::Position::Physical(tauri::PhysicalPosition::new(0, 0)),
                    size: tauri::Size::Physical(tauri::PhysicalSize::new(1, 1)),
                },
            }),
            TrayIconClick::Ignore
        );
    }
}
