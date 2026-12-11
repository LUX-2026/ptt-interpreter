//! 窗口管理（R-09：仅 overlay 常驻，其余按需创建、关闭即销毁以省 WebView 内存）。
//!
//! 规格表 `WindowKind::spec` 为纯数据，可无 Tauri 运行时单测；创建/关闭在 `open`/`close`。
//! 字幕悬浮窗在此只是普通无边框窗口；菜单栏快捷面板（`WindowKind::Panel`）是非激活 `NSPanel`，
//! 原生宿主在平台工厂 `platform.rs`（票 08 / ADR 0019）。
//!
//! 首次关窗气泡（`WindowKind::CloseHint`，票 41）是普通无边框置顶窗口：不抢焦点、不常驻，
//! 由 `close_hint::on_main_close` 在主窗口 `CloseRequested` 时按需创建。

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager, Runtime, WebviewUrl, WebviewWindowBuilder};

/// 五个 WebView 窗口（UI设计 §3；票 08 新增菜单栏快捷面板，
/// 票 17 退役确认窗，票 08 speak-inline 退役独立说话条；票 41 新增首次关窗气泡）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    Main,
    Overlay,
    Wizard,
    /// 菜单栏快捷面板 L3：非激活 `NSPanel`，左右键同一面板，`show`/`hide` 而不销毁。
    Panel,
    /// 首次关窗气泡（票 41 / V6）：菜单栏图标下方的一次性轻提示，按需创建、关闭即销毁。
    CloseHint,
}

/// 窗口静态规格（尺寸取自 UI设计 §3）。
#[derive(Debug, Clone, PartialEq)]
pub struct WindowSpec {
    pub label: &'static str,
    pub url: &'static str,
    pub title: &'static str,
    pub size: (f64, f64),
    pub min_size: Option<(f64, f64)>,
    pub resizable: bool,
    pub decorations: bool,
    pub transparent: bool,
    pub always_on_top: bool,
    /// true = 启动时创建并常驻；false = 按需创建、关闭即销毁。
    pub persistent: bool,
}

impl WindowKind {
    pub const ALL: [WindowKind; 5] = [
        WindowKind::Main,
        WindowKind::Overlay,
        WindowKind::Wizard,
        WindowKind::Panel,
        WindowKind::CloseHint,
    ];

    /// 打开时是否抢占键盘焦点：字幕窗在会中出现，不能把焦点从会议软件夺走（F4）。
    /// 快捷面板打开同样不激活会议软件之外的 app（spec/ipc/14 F1、快捷面板 §2.1「焦点」）。
    /// 首次关窗气泡也不抢焦点（V6：不阻断关闭、不抢会议软件焦点）。
    pub fn takes_focus(self) -> bool {
        !matches!(
            self,
            WindowKind::Overlay | WindowKind::Panel | WindowKind::CloseHint
        )
    }

    /// 窗口默认能否成为 key window：字幕窗默认不可聚焦（F4）——
    /// 需要键盘的控件（打字框/行内编辑）由 `TauriKeyDriver::grab` 临时 `set_focusable(true)`，`give_back` 复位为本值。
    /// 快捷面板点击后要能成为 key（Esc 才收得到），但它以非激活 `NSPanel` 打开，不抢前台。
    pub fn focusable(self) -> bool {
        !matches!(self, WindowKind::Overlay)
    }

    /// 建窗时是否立即可见：字幕窗对象常驻但默认隐藏（F1，D57 修订），首句字幕/用户动作才显示。
    /// 快捷面板按需创建，创建后也不显示（由托盘点击 `show`）。
    pub fn visible_on_create(self) -> bool {
        !matches!(self, WindowKind::Overlay | WindowKind::Panel)
    }

    /// 窗口里有需要键盘的输入框：点击不穿透（`ignoresMouseEvents` 恒为 false 的起点）、首次点击要直达 WebView，
    /// 创建后要激活应用（Accessory 应用不会自动激活，窗口不是 key 则输入框没有光标，N-160）。
    pub fn needs_keyboard(self) -> bool {
        matches!(
            self,
            WindowKind::Main | WindowKind::Overlay | WindowKind::Wizard
        )
    }

    /// 快捷面板是否以非激活 `NSPanel` 宿主（点击不把会议软件切到后台、全屏 Space 可见）。
    /// 只有 macOS 有原生面板；其它平台回落普通置顶窗口（ADR 0019 降级）。
    pub fn is_nonactivating_panel(self) -> bool {
        self == WindowKind::Panel
    }

    /// 首次点击是否直达网页（macOS `acceptsFirstMouse`）。需要键盘的窗口都要；
    /// 快捷面板也要：它不抢焦点（不是 key window、应用常在后台），不开这个，
    /// 用户在会议软件里点按钮的第一下只是把窗口激活，按钮收不到点击。关窗气泡同理（点「知道了」）。
    pub fn accepts_first_mouse(self) -> bool {
        self.needs_keyboard() || matches!(self, WindowKind::Panel | WindowKind::CloseHint)
    }

    /// 尺寸规格来自单一真源 [`crate::window_layout`]（票 03）：本文件不再写窗口级尺寸字面量，
    /// 改真源一处，建窗尺寸、最小尺寸与测试断言一起变。
    fn layout(self) -> &'static crate::window_layout::WindowLayout {
        use crate::window_layout as l;
        match self {
            WindowKind::Main => &l::MAIN,
            WindowKind::Overlay => &l::OVERLAY,
            WindowKind::Wizard => &l::WIZARD,
            WindowKind::Panel => &l::PANEL,
            WindowKind::CloseHint => &l::CLOSE_HINT,
        }
    }

    pub fn spec(self) -> WindowSpec {
        let layout = self.layout();
        let (size, min_size) = (
            layout.size.pair(),
            layout.min.map(crate::window_layout::Size::pair),
        );
        match self {
            WindowKind::Main => WindowSpec {
                label: "main",
                url: "src/windows/main/index.html",
                title: "同传箱",
                size,
                min_size,
                resizable: true,
                decorations: true,
                transparent: false,
                always_on_top: false,
                persistent: false,
            },
            WindowKind::Overlay => WindowSpec {
                label: "overlay",
                url: "src/windows/overlay/index.html",
                title: "字幕",
                size,
                min_size,
                resizable: true,
                decorations: false,
                transparent: true,
                always_on_top: true,
                persistent: true,
            },
            WindowKind::Wizard => WindowSpec {
                label: "wizard",
                url: "src/windows/wizard/index.html",
                title: "首次设置",
                size,
                min_size,
                // 票 73 / N-253：小屏 / 放大字号下用户要能拉开窗口；页脚吸底由前端保证。
                resizable: true,
                decorations: true,
                transparent: false,
                always_on_top: false,
                persistent: false,
            },
            WindowKind::Panel => WindowSpec {
                label: "panel",
                url: "src/windows/panel/index.html",
                title: "快捷面板",
                size,
                min_size,
                // 宽固定 360、高随内容（由面板宿主按内容与屏幕可用高 − 48 调），不让用户拖边框改宽。
                resizable: false,
                decorations: false,
                transparent: true,
                always_on_top: true,
                persistent: false,
            },
            WindowKind::CloseHint => WindowSpec {
                label: "close-hint",
                url: "src/windows/close-hint/index.html",
                title: "关掉窗口 ≠ 退出",
                size,
                min_size,
                // 一次性轻提示：固定尺寸、不可缩放、无边框；关闭即销毁（不常驻）。
                resizable: false,
                decorations: false,
                transparent: true,
                always_on_top: true,
                persistent: false,
            },
        }
    }
}

/// 快捷面板层级（NSWindowLevel floating = 4）：低于字幕窗（status 25），高于主窗口与会议软件
/// （`docs/design/DESIGN.md` §2.1「层级」）。平台层用 `PanelLevel::Floating`，数值必须与这里一致。
pub const PANEL_WINDOW_LEVEL: i64 = 4;

/// 打开窗口：已存在则显示并聚焦，否则按规格创建（字幕窗显示但不抢焦点）。
pub fn open<R: Runtime>(app: &AppHandle<R>, kind: WindowKind) -> tauri::Result<()> {
    open_inner(app, kind, true)
}

/// 启动期创建窗口：字幕窗只创建对象、保持隐藏（F1）；其余窗口照常显示。
pub fn open_at_startup<R: Runtime>(app: &AppHandle<R>, kind: WindowKind) -> tauri::Result<()> {
    open_inner(app, kind, kind.visible_on_create())
}

fn open_inner<R: Runtime>(app: &AppHandle<R>, kind: WindowKind, show: bool) -> tauri::Result<()> {
    // 快捷面板不是普通 WebView 窗口：由平台工厂创建非激活 NSPanel（macOS）/置顶普通窗口（其它平台）。
    // 创建只能在 setup 之后（运行期）发生，见 `docs/pitfalls.md` 的 nspanel 条目与票 08。
    if kind == WindowKind::Panel {
        return if show {
            crate::platform::show_panel(app)
        } else {
            Ok(())
        };
    }
    let spec = kind.spec();
    if let Some(w) = app.get_webview_window(spec.label) {
        if show {
            if kind == WindowKind::CloseHint {
                if let Some(p) = close_hint_plan(app, spec.size) {
                    let _ = w.set_position(tauri::LogicalPosition::new(p.x, p.y));
                }
            }
            w.show()?;
            if kind.takes_focus() {
                w.set_focus()?;
            }
        }
        return Ok(());
    }
    // V2 G16：主窗口恢复位置/尺寸记忆（`ui.window_frame.main`）；屏不在 → 主屏居中，且**不覆盖**记忆。
    let remembered = (kind == WindowKind::Main)
        .then(|| main_frame_plan(app, &spec))
        .flatten();
    // N-187：字幕窗恢复用户缩放后的尺寸（`subtitle.size`）；夹到最小尺寸与所在屏可用区。
    let overlay_size = (kind == WindowKind::Overlay)
        .then(|| overlay_size_plan(app, &spec))
        .flatten();
    // 票 41：首次关窗气泡锚在菜单栏图标下方；取不到图标矩形则主屏顶部居中。
    let close_hint = (kind == WindowKind::CloseHint)
        .then(|| close_hint_plan(app, spec.size))
        .flatten();
    let size = remembered
        .as_ref()
        .map(|p| (p.w, p.h))
        .or(overlay_size)
        .unwrap_or(spec.size);
    let mut b = WebviewWindowBuilder::new(app, spec.label, WebviewUrl::App(spec.url.into()))
        .title(spec.title)
        .focused(show && kind.takes_focus())
        .visible(show)
        .focusable(kind.focusable())
        .accept_first_mouse(kind.accepts_first_mouse())
        .inner_size(size.0, size.1)
        .resizable(spec.resizable)
        .decorations(spec.decorations)
        .transparent(spec.transparent)
        .always_on_top(spec.always_on_top);
    if let Some((w, h)) = spec.min_size {
        b = b.min_inner_size(w, h);
    }
    if let Some(p) = &remembered {
        b = b.position(p.x, p.y);
    } else if let Some(p) = &close_hint {
        b = b.position(p.x, p.y);
    }
    let w = b.build()?;
    // V2 G09：窗口销毁即自动 `levels_watch{on:false}`（按窗口 label 计数的订阅不能因窗口消失而泄漏）。
    {
        let (app2, label) = (app.clone(), spec.label);
        w.on_window_event(move |ev| {
            // 票 41 / V6：用户点主窗口系统关闭按钮时，窗口照常关闭；首次在菜单栏图标旁补一次轻提示。
            // 其他退出路径不产生主窗口 `CloseRequested`（⌘Q / 菜单 / Dock / 面板退出都走 `app.exit`），
            // 因此不会触发本提示——退出矩阵归 `quit.rs`。
            if kind == WindowKind::Main && matches!(ev, tauri::WindowEvent::CloseRequested { .. }) {
                crate::close_hint::on_main_close(&app2);
            }
            if matches!(ev, tauri::WindowEvent::Destroyed) {
                if let Some(st) = app2.try_state::<crate::ipc::AppState>() {
                    crate::ipc::levels_watch_for(&st, label, false);
                }
            }
        });
    }
    if kind == WindowKind::Main {
        remember_main_frame(app, &w);
    }
    // 新建的窗口同样要激活应用并成为 key window：tao 创建时只 makeKeyAndOrderFront，不 activate，
    // Accessory（LSUIElement）应用下输入框会没有光标（N-160）。字幕窗/说话条不抢焦点（F4）：
    // 需要键盘时由前端经 `window_request_key` 按需取键。
    if show && kind.takes_focus() {
        w.set_focus()?;
    }
    Ok(())
}

/// 一块屏的**可用区**（逻辑像素、全局坐标；已扣菜单栏/Dock）：物理像素 / 该屏自己的缩放。
/// 仓库里唯一的 physical work area → logical 换算；字幕窗（`work_areas_of`）与面板（`platform.rs`）共用（PWC-6）。
pub(crate) fn work_area_of(m: &tauri::Monitor) -> crate::overlay::Rect {
    let sf = m.scale_factor().max(0.1);
    let wa = m.work_area();
    let (p, s) = (wa.position, wa.size);
    crate::overlay::Rect {
        x: f64::from(p.x) / sf,
        y: f64::from(p.y) / sf,
        w: f64::from(s.width) / sf,
        h: f64::from(s.height) / sf,
    }
}

/// 各屏**可用区**（逻辑像素、全局坐标；已扣菜单栏/Dock）。`Monitor.frame` 放的是可用区而不是整屏。
pub fn work_areas_of<R: Runtime>(app: &AppHandle<R>) -> Vec<crate::overlay::Monitor> {
    let Ok(list) = app.available_monitors() else {
        return Vec::new();
    };
    let primary = app.primary_monitor().ok().flatten();
    list.into_iter()
        .map(|m| crate::overlay::Monitor {
            id: m
                .name()
                .cloned()
                .unwrap_or_else(|| format!("{},{}", m.position().x, m.position().y)),
            frame: work_area_of(&m),
            primary: primary
                .as_ref()
                .is_some_and(|pm| pm.position() == m.position() && pm.size() == m.size()),
        })
        .collect()
}

/// 字幕窗记忆尺寸（N-187 / 票 07 验收 P1-5）：先按记忆位置所属屏读 `subtitle.screen_sizes.<id>`
/// （内置屏与外接屏各自一套宽度/字号），没有该屏记忆再回退全局 `subtitle.size`；
/// 都没有/读不到配置/无显示器 → `None`，用规格默认 720×240。
fn overlay_size_plan<R: Runtime>(app: &AppHandle<R>, spec: &WindowSpec) -> Option<(f64, f64)> {
    let state = app.try_state::<crate::ipc::AppState>()?;
    let cfg = state.services().config.get();
    let saved = saved_overlay_size(&cfg);
    let pos = crate::overlay_rt::saved_position_from_config(&cfg);
    overlay_size_from(saved, pos.as_ref(), spec.min_size?, &work_areas_of(app))
}

/// 记忆尺寸的读取接线（票 07 验收 P1-5）：全局 `subtitle.size` + 记忆位置所在屏的
/// `subtitle.screen_sizes.<monitor_id>` → 先当屏再全局。抽成纯函数便于测试（无窗口/显示器）。
pub(crate) fn saved_overlay_size(cfg: &ptt_core::Config) -> Option<(f64, f64)> {
    let global = match (
        cfg.get_f64("subtitle.size.w"),
        cfg.get_f64("subtitle.size.h"),
    ) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => None,
    };
    let pos = crate::overlay_rt::saved_position_from_config(cfg);
    crate::overlay::saved_size_for_screen(
        cfg.get("subtitle.screen_sizes"),
        pos.as_ref().map(|p| p.monitor_id.as_str()),
        global,
    )
}

/// `overlay_size_plan` 的纯逻辑：按记忆位置所属屏（不在 → 主屏 → 第一块）夹紧尺寸。
pub(crate) fn overlay_size_from(
    saved: Option<(f64, f64)>,
    pos: Option<&crate::overlay::SavedPosition>,
    min: (f64, f64),
    monitors: &[crate::overlay::Monitor],
) -> Option<(f64, f64)> {
    let size = saved?;
    let monitor = pos
        .and_then(|s| monitors.iter().find(|m| m.id == s.monitor_id))
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or_else(|| monitors.first())?;
    Some(crate::overlay::fit_size_to_monitor(size, min, monitor))
}

/// 主窗口的记忆几何（读 `ui.window_frame.main`；没有记忆/读不到配置/无显示器 → `None`，用规格默认摆位）。
fn main_frame_plan<R: Runtime>(
    app: &AppHandle<R>,
    spec: &WindowSpec,
) -> Option<crate::frame_memory::FramePlan> {
    let state = app.try_state::<crate::ipc::AppState>()?;
    let cfg = state.services().config.get();
    let saved = crate::frame_memory::record_from_config(&cfg, crate::frame_memory::KEY_MAIN)?;
    crate::frame_memory::resolve_frame(
        Some(&saved),
        spec.min_size.unwrap_or((0.0, 0.0)),
        &monitors_of(app),
    )
}

/// 当前显示器清单（逻辑像素、全局坐标、左上原点）；`platform::app_monitors` 与主窗口位置记忆共用。
pub fn monitors_of<R: Runtime>(app: &AppHandle<R>) -> Vec<crate::overlay::Monitor> {
    let Ok(list) = app.available_monitors() else {
        return Vec::new();
    };
    let primary = app.primary_monitor().ok().flatten();
    list.into_iter()
        .map(|m| {
            let sf = m.scale_factor().max(0.1);
            let (p, s) = (m.position(), m.size());
            crate::overlay::Monitor {
                id: m
                    .name()
                    .cloned()
                    .unwrap_or_else(|| format!("{},{}", p.x, p.y)),
                frame: crate::overlay::Rect {
                    x: f64::from(p.x) / sf,
                    y: f64::from(p.y) / sf,
                    w: f64::from(s.width) / sf,
                    h: f64::from(s.height) / sf,
                },
                primary: primary
                    .as_ref()
                    .is_some_and(|pm| pm.position() == m.position() && pm.size() == m.size()),
            }
        })
        .collect()
}

/// 首次关窗气泡落点（票 41）：菜单栏图标正下方居中，水平夹进主屏可用区；`cfg(test)` 下 mock 运行时
/// 没有图标矩形/显示器枚举，返回 `None`（纯几何由 [`close_hint_rect_from`] 单测）。
fn close_hint_plan<R: Runtime>(
    app: &AppHandle<R>,
    size: (f64, f64),
) -> Option<crate::overlay::Rect> {
    if cfg!(test) {
        return None;
    }
    let scale = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| m.scale_factor().max(0.1))
        .unwrap_or(1.0);
    let work_w = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| f64::from(m.work_area().size.width) / scale)
        .unwrap_or(size.0);
    let tray = app
        .tray_by_id("main")
        .and_then(|t| t.rect().ok().flatten())
        .map(|r| {
            let p = r.position.to_physical::<f64>(scale);
            let s = r.size.to_physical::<f64>(scale);
            (p.x / scale, p.y / scale, s.width / scale, s.height / scale)
        });
    close_hint_rect_from(tray, size, work_w)
}

/// 气泡落点的纯几何：图标矩形 `(x, y, w, h)`（逻辑像素、左上原点）正下方居中，留 6px 缝；
/// 水平夹进 `[0, work_w - width]`；取不到图标矩形时退化为顶部居中（8px 边距）。
pub(crate) fn close_hint_rect_from(
    tray: Option<(f64, f64, f64, f64)>,
    size: (f64, f64),
    work_w: f64,
) -> Option<crate::overlay::Rect> {
    let (w, h) = size;
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 && work_w.is_finite() && work_w > 0.0)
    {
        return None;
    }
    let (x, y) = match tray {
        Some((tx, ty, tw, th)) if (tw.is_finite() && th.is_finite()) => {
            (tx + tw / 2.0 - w / 2.0, ty + th + 6.0)
        }
        _ => ((work_w - w) / 2.0, 8.0),
    };
    Some(crate::overlay::Rect {
        x: x.clamp(0.0, (work_w - w).max(0.0)),
        y: y.max(0.0),
        w,
        h,
    })
}

/// 用户移动/缩放主窗口后写回 `ui.window_frame.main`：去抖 [`FRAME_SETTLE_MS`]（拖动过程中不反复落盘），
/// 且创建后 [`FRAME_SUPPRESS_MS`] 内的几何变化（程序性摆位/回落）不记，免得回落位置覆盖记忆。
fn remember_main_frame<R: Runtime>(app: &AppHandle<R>, w: &tauri::WebviewWindow<R>) {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let created = Instant::now();
    let generation = Arc::new(AtomicU64::new(0));
    let app = app.clone();
    let win = w.clone();
    w.on_window_event(move |ev| {
        if !matches!(
            ev,
            tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_)
        ) {
            return;
        }
        if created.elapsed() < Duration::from_millis(FRAME_SUPPRESS_MS) {
            return;
        }
        let g = generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (generation, app, win) = (generation.clone(), app.clone(), win.clone());
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(FRAME_SETTLE_MS)).await;
            if generation.load(Ordering::SeqCst) != g {
                return; // 之后又动过：由后一次去抖负责
            }
            persist_main_frame(&app, &win);
        });
    });
}

/// 拖动/缩放稳定多久才写回（毫秒）。
pub const FRAME_SETTLE_MS: u64 = 800;
/// 创建后多久内的几何变化视为程序性摆位、不写回（毫秒）。
pub const FRAME_SUPPRESS_MS: u64 = 1500;

fn persist_main_frame<R: Runtime>(app: &AppHandle<R>, w: &tauri::WebviewWindow<R>) {
    // 最小化/全屏/隐藏时的几何不是用户摆的位置，不记。
    if w.is_minimized().unwrap_or(false)
        || w.is_fullscreen().unwrap_or(false)
        || !w.is_visible().unwrap_or(false)
    {
        return;
    }
    let Some(sf) = w.scale_factor().ok().map(|s| s.max(0.1)) else {
        return;
    };
    let (Ok(p), Ok(s)) = (w.outer_position(), w.inner_size()) else {
        return;
    };
    let rect = crate::overlay::Rect {
        x: f64::from(p.x) / sf,
        y: f64::from(p.y) / sf,
        w: f64::from(s.width) / sf,
        h: f64::from(s.height) / sf,
    };
    let Some(rec) = crate::frame_memory::record_of(rect, &monitors_of(app)) else {
        return;
    };
    let Some(state) = app.try_state::<crate::ipc::AppState>() else {
        return;
    };
    let Ok(v) = serde_json::to_value(&rec) else {
        return;
    };
    let patch =
        serde_json::json!({ "ui": { "window_frame": { crate::frame_memory::KEY_MAIN: v } } });
    if let Err(e) = state.services().config.set_patch(&patch) {
        tracing::warn!(target: "ptt::app", err = %e, "persist main window frame failed");
    }
}

/// 关闭并销毁窗口（常驻的 overlay 也允许被命令关闭，由调用方决定）。不存在时视为成功。
/// 快捷面板例外：只 `hide`（保留 WebView 与面板内状态，反复开合不重建；ADR 0019）。
pub fn close<R: Runtime>(app: &AppHandle<R>, kind: WindowKind) -> tauri::Result<()> {
    if kind == WindowKind::Panel {
        crate::platform::hide_panel(app);
        return Ok(());
    }
    if let Some(w) = app.get_webview_window(kind.spec().label) {
        w.destroy()?;
    }
    Ok(())
}

/// 启动时应**创建**的窗口（纯决策）：常驻窗口（字幕窗，创建但默认隐藏，见 [`open_at_startup`]）
/// + 首启向导；**主窗口一律不在启动时创建**。
///
/// N-1167 / spec §1.2：冷启动（登录项、Dock 点击、应用图标）从不自动弹出主窗口；主窗口只在运行中由
/// Dock 激活（`reopen`）、热键、面板或菜单栏召出。首启例外：`onboarding.guided=false` 时创建设置向导，
/// 用户必须看见入口（F8）。
pub fn startup_windows(guided: bool) -> Vec<WindowKind> {
    let mut v: Vec<WindowKind> = WindowKind::ALL
        .into_iter()
        .filter(|k| k.spec().persistent)
        .collect();
    if !guided {
        v.push(WindowKind::Wizard);
    }
    v
}

/// 菜单栏应用：全部窗口关闭时进程不退出；仅显式 `exit(code)`（托盘“退出”）放行。
pub fn should_prevent_exit(code: Option<i32>) -> bool {
    code.is_none()
}

/// 显示/隐藏浮层；不存在则创建。
pub fn toggle_overlay<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    match app.get_webview_window(WindowKind::Overlay.spec().label) {
        Some(w) if w.is_visible()? => w.hide(),
        _ => open(app, WindowKind::Overlay),
    }
}

/// 菜单栏快捷面板：可见则收起，否则显示（不存在则创建）。左右键走同一路径（快捷面板 §2.1 出口 2）。
pub fn toggle_panel<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    if crate::platform::panel_visible(app) {
        crate::platform::hide_panel(app);
        Ok(())
    } else {
        crate::platform::show_panel(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn startup_never_opens_main_window() {
        use WindowKind::*;
        // F8：首启只开向导（字幕窗对象照建但隐藏，见 `overlay_never_visible_on_create`）。
        assert_eq!(startup_windows(false), [Overlay, Wizard]);
        // N-1167：已完成引导的冷启动只建常驻窗口，主窗口不自动出现（由 Dock/热键/面板/菜单栏召出）。
        assert_eq!(startup_windows(true), [Overlay]);
    }

    #[test]
    fn overlay_never_visible_on_create() {
        // F1：字幕窗启动不自动显示；其余窗口建窗即显示。快捷面板按需创建、创建后也等托盘 show。
        assert!(!WindowKind::Overlay.visible_on_create());
        assert!(!WindowKind::Panel.visible_on_create());
        for k in [WindowKind::Main, WindowKind::Wizard] {
            assert!(k.visible_on_create());
        }
    }

    /// 票 17：确认窗已退役，职责并入 L1 说话条——说话全流程（按住/打字/一直说）只由说话条承载，
    /// 不得再出现第二个确认窗口。
    #[test]
    fn confirm_window_is_retired_and_never_opened() {
        assert_eq!(WindowKind::ALL.len(), 5);
        assert!(
            WindowKind::ALL.iter().all(|k| k.spec().label != "confirm"),
            "窗口枚举里不得再有确认窗"
        );
        assert!(
            WindowKind::ALL
                .iter()
                .all(|k| !k.spec().url.contains("/confirm/")),
            "不得再有确认窗的页面入口"
        );
        assert!(
            !std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../src/windows/confirm")
                .exists(),
            "确认窗前端目录必须已删除"
        );
    }

    /// speak-inline 票 08：说话条窗口退役——任何路径都显示不出它。
    /// 说话进度与确认全部留在字幕窗固定区；窗口枚举、页面入口、前端目录、
    /// capability 与 vite 多页入口都不得再出现说话条。
    #[test]
    fn speech_bar_is_retired_and_never_opened() {
        assert!(
            WindowKind::ALL
                .iter()
                .all(|k| k.spec().label != "speech-bar"),
            "窗口枚举里不得再有说话条"
        );
        assert!(
            WindowKind::ALL
                .iter()
                .all(|k| !k.spec().url.contains("/speech-bar/")),
            "不得再有说话条页面入口"
        );
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(
            !manifest.join("../src/windows/speech-bar").exists(),
            "说话条前端目录必须已删除"
        );
        let caps = std::fs::read_to_string(manifest.join("capabilities/default.json"))
            .expect("读 capabilities/default.json");
        assert!(!caps.contains("\"speech-bar\""), "不得再给说话条授权");
        let vite =
            std::fs::read_to_string(manifest.join("../vite.config.ts")).expect("读 vite.config.ts");
        assert!(!vite.contains("speech-bar"), "不得再有说话条多页入口");
        let src = include_str!("windows.rs");
        assert!(
            !src.contains(concat!("SPEECH_BAR", "_WINDOW_LEVEL")),
            "说话条窗口层级常量必须已删除"
        );
    }

    /// 票 08：快捷面板宿主规格。非激活面板、宽固定 360、层级低于字幕窗、创建即隐藏。
    #[test]
    fn panel_window_is_nonactivating_and_hidden_on_create() {
        let k = WindowKind::Panel;
        let s = k.spec();
        assert_eq!(s.label, "panel");
        assert_eq!(s.url, "src/windows/panel/index.html");
        assert_eq!(s.size.0, 360.0, "面板宽固定 360");
        assert!(s.size.1 > 0.0 && s.size.1 <= 640.0);
        assert!(!s.resizable, "宽固定、高由宿主按内容调");
        assert!(s.transparent && s.always_on_top);
        assert!(!s.persistent, "按需创建，不随启动常驻");
        assert!(!k.visible_on_create(), "创建即隐藏，等托盘点击 show");
        assert!(!k.takes_focus(), "打开不把会议软件切到后台");
        assert!(k.focusable(), "点击后要能成为 key 才收得到 Esc");
        assert!(k.is_nonactivating_panel());
        assert!(k.accepts_first_mouse(), "第一次点击就直达面板内容");
        assert_eq!(PANEL_WINDOW_LEVEL, 4);
        // 层级低于字幕窗（status 25），高于主窗口（normal 0）；编译期校验。
        const { assert!(PANEL_WINDOW_LEVEL > 0 && PANEL_WINDOW_LEVEL < 25) };
    }

    #[test]
    fn only_panel_is_nonactivating() {
        for k in WindowKind::ALL {
            assert_eq!(k.is_nonactivating_panel(), k == WindowKind::Panel, "{k:?}");
        }
    }

    #[test]
    fn exit_prevented_only_when_no_explicit_code() {
        assert!(should_prevent_exit(None));
        assert!(!should_prevent_exit(Some(0)));
    }

    #[test]
    fn overlay_never_steals_focus_from_the_meeting_app() {
        // F4：字幕窗不抢焦点、默认不可成为 key window（打字/行内编辑取键时临时放开）
        assert!(!WindowKind::Overlay.takes_focus());
        assert!(!WindowKind::Overlay.focusable());
        assert!(WindowKind::Main.focusable() && WindowKind::Wizard.focusable());
        for k in [WindowKind::Main, WindowKind::Wizard] {
            assert!(k.takes_focus());
        }
    }

    #[test]
    fn keyboard_windows_are_focusable() {
        // N-160：有输入框的窗口（设置所在的 Main、向导）必须能成为 key window；
        // 键入发言所在的 Overlay 默认不可聚焦（F4），由 `TauriKeyDriver::grab` 临时放开、`give_back` 复位。
        for k in WindowKind::ALL {
            if k.needs_keyboard() && k != WindowKind::Overlay {
                assert!(k.focusable(), "{k:?} 有输入框却不可聚焦");
            }
        }
        assert!(WindowKind::Main.needs_keyboard());
        assert!(WindowKind::Overlay.needs_keyboard());
        // 设置窗/向导不是透明置顶面板，也不会被点击穿透轮询接管（穿透只属于 overlay_rt 对 overlay 面板）
        assert!(!WindowKind::Main.spec().transparent && !WindowKind::Main.spec().always_on_top);
    }

    #[test]
    fn capability_grants_set_focus_to_keyboard_windows() {
        let cap = include_str!("../capabilities/default.json");
        assert!(cap.contains("core:window:allow-set-focus"));
        for k in WindowKind::ALL.into_iter().filter(|k| k.needs_keyboard()) {
            assert!(cap.contains(&format!("\"{}\"", k.spec().label)));
        }
    }

    #[test]
    fn only_overlay_is_persistent() {
        let persistent: Vec<_> = WindowKind::ALL
            .iter()
            .filter(|k| k.spec().persistent)
            .collect();
        assert_eq!(persistent, [&WindowKind::Overlay]);
    }

    #[test]
    fn labels_and_urls_are_unique_and_match_frontend_entries() {
        let labels: HashSet<_> = WindowKind::ALL.iter().map(|k| k.spec().label).collect();
        assert_eq!(labels.len(), WindowKind::ALL.len());
        for k in WindowKind::ALL {
            let s = k.spec();
            assert_eq!(s.url, format!("src/windows/{}/index.html", s.label));
        }
    }

    #[test]
    fn sizes_read_from_the_single_source() {
        // 票 03：全部窗口的建窗尺寸 / 最小尺寸都取自 `window_layout`。断言与真源对比而非抄字面量，
        // 改真源一处，这条断言跟着变。
        for k in WindowKind::ALL {
            let layout = k.layout();
            assert_eq!(k.spec().size, layout.size.pair(), "{k:?} 尺寸未取自真源");
            assert_eq!(
                k.spec().min_size,
                layout.min.map(crate::window_layout::Size::pair),
                "{k:?} 最小尺寸未取自真源"
            );
        }
        // 夹具联动：换算函数对任意夹具值成立，说明断言走真源、不是把现值写死。
        assert_eq!(
            crate::window_layout::Size {
                w: 1234.0,
                h: 567.0
            }
            .pair(),
            (1234.0, 567.0)
        );
        // 可缩放属性不属于尺寸来源，本票不改语义，原样钉住。
        assert!(WindowKind::Main.spec().resizable && WindowKind::Overlay.spec().resizable);
        assert!(
            WindowKind::Wizard.spec().resizable,
            "向导窗可缩放（票 73 / N-253）"
        );
        assert!(!WindowKind::Panel.spec().resizable);
    }

    /// 票 73 / N-253：向导默认尺寸对齐 L5 定稿帧（560×640），并带最小尺寸，避免小屏/放大字号时
    /// 页脚被挤出可视区。页脚吸底本身由前端布局保证（`WizardWindow.test.ts` 的结构断言）。
    #[test]
    fn wizard_uses_frame_size_is_resizable_and_has_a_min() {
        let s = WindowKind::Wizard.spec();
        assert_eq!(s.size, (560.0, 640.0), "默认尺寸取 L5 定稿帧 560×640");
        assert!(s.resizable, "向导窗可缩放");
        let (min_w, min_h) = s.min_size.expect("向导窗必须有最小尺寸");
        assert!(min_w > 0.0 && min_h > 0.0, "最小尺寸必须为正");
        assert!(
            min_w <= s.size.0 && min_h <= s.size.1,
            "最小尺寸不得大于默认尺寸"
        );
    }

    fn mon(id: &str, x: f64, w: f64, h: f64, primary: bool) -> crate::overlay::Monitor {
        crate::overlay::Monitor {
            id: id.into(),
            frame: crate::overlay::Rect { x, y: 0.0, w, h },
            primary,
        }
    }

    fn saved(monitor_id: &str) -> crate::overlay::SavedPosition {
        crate::overlay::SavedPosition {
            monitor_id: monitor_id.into(),
            rel_x: 0.0,
            rel_y: 0.0,
        }
    }

    #[test]
    fn overlay_size_from_uses_the_monitor_of_the_saved_position_and_clamps() {
        let work = vec![
            mon("A", 0.0, 1920.0, 1080.0, true),
            mon("B", 1920.0, 1280.0, 800.0, false),
        ];
        let min = WindowKind::Overlay.spec().min_size.unwrap();
        // 正常尺寸原样恢复
        assert_eq!(
            overlay_size_from(Some((600.0, 180.0)), Some(&saved("B")), min, &work),
            Some((600.0, 180.0))
        );
        // 记忆尺寸超出所在屏（B 1280×800）→ 压到 90% 宽 / 可用高
        assert_eq!(
            overlay_size_from(Some((5000.0, 5000.0)), Some(&saved("B")), min, &work),
            Some((1152.0, 800.0))
        );
        // 记忆屏已拔掉 → 主屏
        assert_eq!(
            overlay_size_from(Some((5000.0, 5000.0)), Some(&saved("Z")), min, &work),
            Some((1728.0, 1080.0))
        );
        // 没有记忆尺寸 / 没有显示器 → None（用规格默认 720×240）
        assert_eq!(overlay_size_from(None, Some(&saved("A")), min, &work), None);
        assert_eq!(
            overlay_size_from(Some((600.0, 180.0)), None, min, &[]),
            None
        );
    }

    /// 票 07 验收 P1-5 的读取接线：`subtitle.pos.monitor_id` 决定读哪块屏的记忆，
    /// 没有当屏记忆才回退全局 `subtitle.size`。
    #[test]
    fn saved_overlay_size_reads_this_screen_then_global() {
        let with_pos = |monitor_id: &str| {
            ptt_core::Config::from_value(serde_json::json!({
                "subtitle": {
                    "pos": { "monitor_id": monitor_id, "rel_x": 10.0, "rel_y": 20.0 },
                    "size": { "w": 720.0, "h": 240.0 },
                    "screen_sizes": {
                        "External": { "w": 1000.0, "h": 300.0 },
                        "BuiltIn": { "w": 800.0, "h": 260.0 }
                    }
                }
            }))
            .expect("合法配置")
        };
        assert_eq!(
            saved_overlay_size(&with_pos("External")),
            Some((1000.0, 300.0)),
            "记忆位置在外接屏 → 读外接屏那一套"
        );
        assert_eq!(
            saved_overlay_size(&with_pos("BuiltIn")),
            Some((800.0, 260.0)),
            "换到内置屏 → 读内置屏那一套"
        );
        assert_eq!(
            saved_overlay_size(&with_pos("NewScreen")),
            Some((720.0, 240.0)),
            "没见过的屏 → 回退全局"
        );
        let no_pos = ptt_core::Config::from_value(serde_json::json!({
            "subtitle": { "size": { "w": 760.0, "h": 250.0 } }
        }))
        .expect("合法配置");
        assert_eq!(
            saved_overlay_size(&no_pos),
            Some((760.0, 250.0)),
            "没有位置记忆 → 全局"
        );
    }
}
