//! 字幕悬浮窗纯逻辑（T-0014）：位置记忆/多显示器恢复、点击穿透命中检测、层级映射、一键隐藏状态。
//!
//! 统一坐标系：所有 `Rect`/位置均为逻辑像素（已按各屏缩放折算）、左上角为原点、y 向下、
//! 全局（虚拟桌面）坐标；副屏可位于主屏左侧/上方，故 x、y 可为负。`SavedPosition` 的
//! rel_x/rel_y 为相对所属显示器左上角的逻辑像素偏移，因此缩放比不同的显示器间恢复时按目标屏逻辑尺寸夹紧。
//! 与 nspanel 解耦，不含 `cfg(target_os)`；平台具体实现经 `platform::OverlayPanel` 注入。

use serde::{Deserialize, Serialize};

/// 矩形（逻辑像素）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

/// 显示器描述；`id` 为平台稳定标识。
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    pub id: String,
    pub frame: Rect,
    pub primary: bool,
}

/// 保存的位置：显示器标识 + 相对该显示器左上角的坐标。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedPosition {
    pub monitor_id: String,
    pub rel_x: f64,
    pub rel_y: f64,
}

/// 由绝对坐标生成保存值；窗口中心落在哪个屏就归属哪个屏，都不在则取主屏。
pub fn save_position(win: Rect, monitors: &[Monitor]) -> Option<SavedPosition> {
    if ![win.x, win.y, win.w, win.h].iter().all(|v| v.is_finite()) {
        return None;
    }
    let (cx, cy) = (win.x + win.w / 2.0, win.y + win.h / 2.0);
    let m = monitors
        .iter()
        .find(|m| m.frame.contains(cx, cy))
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or_else(|| monitors.first())?;
    Some(SavedPosition {
        monitor_id: m.id.clone(),
        rel_x: win.x - m.frame.x,
        rel_y: win.y - m.frame.y,
    })
}

/// 按屏尺寸记忆（`subtitle.screen_sizes`）→ 当前屏该用的逻辑尺寸。
///
/// 键是显示器标识（与 [`SavedPosition::monitor_id`] 同一套 id）。宽度决定字号，所以
/// 「宽度/字号按屏各一套」只需按屏记住宽度。当前屏没有记忆（或条目非法）时回退全局
/// `subtitle.size`；两者都没有返回 `None`（建窗用规格默认 720×240）。
/// 纯函数：配置值 → 尺寸，不碰窗口/显示器。
pub fn saved_size_for_screen(
    sizes: Option<&serde_json::Value>,
    monitor_id: Option<&str>,
    global: Option<(f64, f64)>,
) -> Option<(f64, f64)> {
    let from_screen = monitor_id.and_then(|id| sizes?.get(id)).and_then(|v| {
        let w = v.get("w")?.as_f64()?;
        let h = v.get("h")?.as_f64()?;
        (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h))
    });
    from_screen.or(global)
}

/// 恢复：目标显示器不存在则回落主屏（无主屏取第一个），并夹紧使窗口完整可见。
/// 窗口比显示器大时贴左上角。无显示器返回 None。
pub fn restore_position(
    saved: &SavedPosition,
    size: (f64, f64),
    monitors: &[Monitor],
) -> Option<(f64, f64)> {
    let m = monitors
        .iter()
        .find(|m| m.id == saved.monitor_id)
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or_else(|| monitors.first())?;
    let f = m.frame;
    // 非法（NaN/inf）输入回落：偏移按 0（显示器左上角），尺寸按 0
    let fin = |v: f64| if v.is_finite() { v } else { 0.0 };
    let (rel_x, rel_y) = (fin(saved.rel_x), fin(saved.rel_y));
    let size = (fin(size.0), fin(size.1));
    let max_x = (f.x + f.w - size.0).max(f.x);
    let max_y = (f.y + f.h - size.1).max(f.y);
    Some((
        (f.x + rel_x).clamp(f.x, max_x),
        (f.y + rel_y).clamp(f.y, max_y),
    ))
}

/// 窗口层级（配置 → 平台层级由平台实现映射）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayLevel {
    #[default]
    Floating,
    Status,
}

impl OverlayLevel {
    /// 配置串映射；未知值回落默认 floating。
    pub fn from_config(s: &str) -> Self {
        match s {
            "status" => OverlayLevel::Status,
            _ => OverlayLevel::Floating,
        }
    }

    /// macOS NSWindowLevel 数值（floating=3，status=25），供平台层使用。
    pub fn raw_level(self) -> i32 {
        match self {
            OverlayLevel::Floating => 3,
            OverlayLevel::Status => 25,
        }
    }
}

/// 一键隐藏/显示浮层的状态（接托盘 toggle_overlay 与快捷键）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayVisibility {
    pub visible: bool,
}

impl Default for OverlayVisibility {
    fn default() -> Self {
        Self { visible: true }
    }
}

impl OverlayVisibility {
    /// 切换并返回新状态。
    pub fn toggle(&mut self) -> bool {
        self.visible = !self.visible;
        self.visible
    }

    /// 托盘菜单文案随状态变化。
    pub fn menu_label(&self) -> &'static str {
        if self.visible {
            "隐藏浮层"
        } else {
            "显示浮层"
        }
    }
}

// ---------------------------------------------------------------------------
// T-0041：多显示器选择、位置记忆、跟随
// ---------------------------------------------------------------------------

/// 底部居中时离屏幕底边的距离（逻辑像素，避开 Dock/会议工具条）。
pub const BOTTOM_MARGIN: f64 = 48.0;

/// 字幕窗跟随哪块屏（`subtitle.screen_follow`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenFollow {
    /// 固定在记忆的显示器。
    #[default]
    Fixed,
    /// 跟随鼠标所在显示器。
    FollowCursor,
    /// 跟随会议窗口（前台会议应用）所在显示器。
    FollowMeeting,
}

impl ScreenFollow {
    pub fn from_config(s: &str) -> Self {
        match s {
            "follow_cursor" => Self::FollowCursor,
            "follow_meeting" => Self::FollowMeeting,
            _ => Self::Fixed,
        }
    }
}

fn base_monitor<'a>(saved: Option<&SavedPosition>, monitors: &'a [Monitor]) -> Option<&'a Monitor> {
    saved
        .and_then(|s| monitors.iter().find(|m| m.id == s.monitor_id))
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or_else(|| monitors.first())
}

/// 选目标显示器。Fixed → 记忆的屏（不在则主屏）；跟随模式取不到目标位置时回落 Fixed 的结果。
pub fn pick_monitor<'a>(
    follow: ScreenFollow,
    saved: Option<&SavedPosition>,
    cursor: Option<(f64, f64)>,
    meeting: Option<Rect>,
    monitors: &'a [Monitor],
) -> Option<&'a Monitor> {
    let base = base_monitor(saved, monitors)?;
    let hit = match follow {
        ScreenFollow::Fixed => None,
        ScreenFollow::FollowCursor => cursor
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .and_then(|(x, y)| monitors.iter().find(|m| m.frame.contains(x, y))),
        ScreenFollow::FollowMeeting => meeting
            .filter(|r| [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite()))
            .and_then(|r| {
                let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                monitors.iter().find(|m| m.frame.contains(cx, cy))
            }),
    };
    Some(hit.unwrap_or(base))
}

/// 目标显示器底部居中的默认位置（夹紧使窗口完整可见）。
pub fn default_position(size: (f64, f64), monitor: &Monitor) -> (f64, f64) {
    let f = monitor.frame;
    let fin = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let (w, h) = (fin(size.0), fin(size.1));
    let max_x = (f.x + f.w - w).max(f.x);
    let max_y = (f.y + f.h - h).max(f.y);
    (
        (f.x + (f.w - w) / 2.0).clamp(f.x, max_x),
        (f.y + f.h - h - BOTTOM_MARGIN).clamp(f.y, max_y),
    )
}

/// 字幕窗尺寸恢复（N-187，配置 `subtitle.size` → 建窗尺寸）：夹到最小尺寸、**所在屏可用宽的 90%**、
/// 可用高（窗口完整可见）。非有限值回落最小尺寸；屏比最小尺寸还小时取最小尺寸（由建窗夹紧兜底）。
pub fn fit_size_to_monitor(size: (f64, f64), min: (f64, f64), monitor: &Monitor) -> (f64, f64) {
    let f = monitor.frame;
    let fin = |v: f64, dv: f64| if v.is_finite() { v.max(0.0) } else { dv };
    let w = fin(size.0, min.0);
    let h = fin(size.1, min.1);
    let max_w = (f.w * 0.9).floor().max(min.0);
    let max_h = f.h.max(min.1);
    (w.clamp(min.0, max_w), h.clamp(min.1, max_h))
}

/// 窗口物理尺寸 → 写入 `subtitle.size` 的整数逻辑像素（N-187，用户缩放后写回）：
/// 按缩放比折算、四舍五入、夹到 `[min, max]`；非法缩放按 1。
pub fn size_for_config(physical: (u32, u32), scale: f64, min: (f64, f64), max: f64) -> (i64, i64) {
    let sf = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let conv = |p: u32, m: f64| {
        let v = f64::from(p) / sf;
        let v = if v.is_finite() { v.round() } else { m };
        v.clamp(m, max.max(m)) as i64
    };
    (conv(physical.0, min.0), conv(physical.1, min.1))
}

/// 恢复结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub monitor_id: String,
    pub x: f64,
    pub y: f64,
    /// 记忆的显示器已不存在，已回落主屏底部居中。
    pub fell_back: bool,
}

/// 由记忆位置得出实际位置：屏在 → 按相对坐标恢复（夹紧）；屏不在 → 主屏底部居中并标记 fell_back；
/// 没有记忆 → 主屏底部居中。无显示器返回 None。
pub fn resolve_placement(
    saved: Option<&SavedPosition>,
    size: (f64, f64),
    monitors: &[Monitor],
) -> Option<Placement> {
    let primary = monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())?;
    match saved {
        Some(s) => match monitors.iter().find(|m| m.id == s.monitor_id) {
            Some(m) => {
                let (x, y) = restore_position(s, size, monitors)?;
                Some(Placement {
                    monitor_id: m.id.clone(),
                    x,
                    y,
                    fell_back: false,
                })
            }
            None => {
                let (x, y) = default_position(size, primary);
                Some(Placement {
                    monitor_id: primary.id.clone(),
                    x,
                    y,
                    fell_back: true,
                })
            }
        },
        None => {
            let (x, y) = default_position(size, primary);
            Some(Placement {
                monitor_id: primary.id.clone(),
                x,
                y,
                fell_back: false,
            })
        }
    }
}

/// 带“只提示一次”的恢复结果。
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPlacement {
    pub placement: Placement,
    /// 应弹一次提示“字幕窗已移到主屏”。
    pub notify_moved_to_main: bool,
}

/// 位置记忆：用户拖动才更新记忆；显示器消失时回落主屏但**不覆盖**记忆（外接屏回来后自动回去）。
#[derive(Debug, Clone, Default)]
pub struct PositionMemory {
    saved: Option<SavedPosition>,
    /// “同一块缺失的屏只提示一次”（与主窗口共用 `frame_memory::MissingNotice`，V2 G16）。
    notice: crate::frame_memory::MissingNotice,
}

impl PositionMemory {
    pub fn new(saved: Option<SavedPosition>) -> Self {
        Self {
            saved,
            notice: crate::frame_memory::MissingNotice::default(),
        }
    }

    pub fn saved(&self) -> Option<&SavedPosition> {
        self.saved.as_ref()
    }

    /// 用户拖动结束：记下新位置（非法几何忽略）。
    pub fn user_moved(&mut self, win: Rect, monitors: &[Monitor]) {
        if let Some(p) = save_position(win, monitors) {
            self.saved = Some(p);
            self.notice.clear();
        }
    }

    /// 菜单栏“重置字幕窗位置”。
    pub fn reset(&mut self) {
        self.saved = None;
        self.notice.clear();
    }

    /// 启动/显示器变化时调用。同一块缺失的屏只提示一次，该屏回来后重置。
    pub fn resolve(&mut self, size: (f64, f64), monitors: &[Monitor]) -> Option<ResolvedPlacement> {
        let placement = resolve_placement(self.saved.as_ref(), size, monitors)?;
        let missing = placement
            .fell_back
            .then(|| self.saved.as_ref().map(|s| s.monitor_id.clone()))
            .flatten();
        let notify = self.notice.check(missing);
        Some(ResolvedPlacement {
            placement,
            notify_moved_to_main: notify,
        })
    }
}

/// 跟随去抖：目标显示器连续 `required` 次观测一致才切换，避免鼠标/会议窗在屏间边缘抖动时字幕窗来回跳。
#[derive(Debug, Clone)]
pub struct FollowGate {
    required: u32,
    current: Option<String>,
    candidate: Option<String>,
    count: u32,
}

impl FollowGate {
    pub fn new(required: u32) -> Self {
        Self {
            required: required.max(1),
            current: None,
            candidate: None,
            count: 0,
        }
    }

    pub fn set_current(&mut self, id: &str) {
        self.current = Some(id.to_string());
        self.candidate = None;
        self.count = 0;
    }

    pub fn current(&self) -> Option<&str> {
        self.current.as_deref()
    }

    /// 喂入一次目标显示器；需要切换时返回新显示器 id。
    pub fn observe(&mut self, target: &str) -> Option<String> {
        if self.current.as_deref() == Some(target) {
            self.candidate = None;
            self.count = 0;
            return None;
        }
        if self.candidate.as_deref() == Some(target) {
            self.count += 1;
        } else {
            self.candidate = Some(target.to_string());
            self.count = 1;
        }
        if self.count >= self.required {
            self.current = Some(target.to_string());
            self.candidate = None;
            self.count = 0;
            return self.current.clone();
        }
        None
    }
}

// ---------------------------------------------------------------------------
// T-0041：全屏/Spaces/Stage Manager 行为标志、共享屏幕时隐藏
// ---------------------------------------------------------------------------

/// 浮层的窗口集合行为（平台层把它映射成 NSWindowCollectionBehavior 等；本结构为纯数据，便于测试与审查）。
/// 全屏 App 之上显示 = join_all_spaces + full_screen_auxiliary；Stage Manager/Mission Control 不把它当普通窗口
/// 收纳或轮换 = stationary + ignores_cycle；不抢焦点 = 非激活面板且不成为 key/main。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceBehavior {
    pub join_all_spaces: bool,
    pub full_screen_auxiliary: bool,
    pub stationary: bool,
    pub ignores_cycle: bool,
    pub hides_on_deactivate: bool,
    pub can_become_key: bool,
}

impl SpaceBehavior {
    pub const OVERLAY: Self = Self {
        join_all_spaces: true,
        full_screen_auxiliary: true,
        stationary: true,
        ignores_cycle: true,
        hides_on_deactivate: false,
        can_become_key: false,
    };
}

/// 隐藏原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HideReason {
    UserHidden,
    ScreenSharing,
}

/// 可见性裁决。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibilityDecision {
    pub visible: bool,
    pub reason: Option<HideReason>,
}

impl VisibilityDecision {
    /// 托盘菜单文案（不承诺“他人看不到”）。
    pub fn menu_label(&self) -> &'static str {
        match (self.visible, self.reason) {
            (true, _) => "隐藏浮层",
            (false, Some(HideReason::ScreenSharing)) => "显示浮层（共享屏幕时已隐藏）",
            (false, _) => "显示浮层",
        }
    }
}

/// 隐藏策略：用户手动隐藏优先；开启“共享屏幕时隐藏字幕”且检测到共享时自动隐藏；
/// 平台能力表 `overlay_hidden_from_capture=true`（浮层本就不进共享画面）时无需隐藏。
/// 共享检测为尽力而为，无法检测时不会自动隐藏（见 spec 与 README.md「已知限制」）。
#[derive(Debug, Clone, Copy, Default)]
pub struct VisibilityPolicy {
    user_hidden: bool,
    hide_when_sharing: bool,
    sharing: bool,
    hidden_from_capture: bool,
    /// 共享期间用户手动点了“显示”：本次共享内不再自动隐藏。
    share_override: bool,
}

impl VisibilityPolicy {
    pub fn new(hide_when_sharing: bool, hidden_from_capture: bool) -> Self {
        Self {
            hide_when_sharing,
            hidden_from_capture,
            ..Self::default()
        }
    }

    pub fn set_hide_when_sharing(&mut self, on: bool) {
        self.hide_when_sharing = on;
    }

    pub fn set_hidden_from_capture(&mut self, v: bool) {
        self.hidden_from_capture = v;
    }

    /// 共享状态变化；共享结束时清除本次“强制显示”。
    pub fn set_sharing(&mut self, sharing: bool) {
        self.sharing = sharing;
        if !sharing {
            self.share_override = false;
        }
    }

    pub fn decide(&self) -> VisibilityDecision {
        if self.user_hidden {
            return VisibilityDecision {
                visible: false,
                reason: Some(HideReason::UserHidden),
            };
        }
        if self.hide_when_sharing
            && self.sharing
            && !self.hidden_from_capture
            && !self.share_override
        {
            return VisibilityDecision {
                visible: false,
                reason: Some(HideReason::ScreenSharing),
            };
        }
        VisibilityDecision {
            visible: true,
            reason: None,
        }
    }

    /// 托盘/快捷键“显示/隐藏字幕”。当前可见 → 手动隐藏；当前隐藏 → 显示（共享中则本次共享内不再自动隐藏）。
    pub fn toggle(&mut self) -> VisibilityDecision {
        if self.decide().visible {
            self.user_hidden = true;
        } else {
            self.user_hidden = false;
            if self.decide().reason == Some(HideReason::ScreenSharing) {
                self.share_override = true;
            }
        }
        self.decide()
    }
}

/// 浮层控制器：把裁决/位置应用到 `OverlayPanel`（真实窗口行为由平台实现，测试用 mock）。
pub struct OverlayController {
    panel: std::sync::Arc<dyn crate::platform::OverlayPanel>,
    policy: VisibilityPolicy,
    applied: Option<bool>,
    /// 跟随显示器的去抖（见 [`place_following`](Self::place_following)）。
    follow: FollowGate,
}

impl OverlayController {
    pub fn new(
        panel: std::sync::Arc<dyn crate::platform::OverlayPanel>,
        policy: VisibilityPolicy,
    ) -> Self {
        Self {
            panel,
            policy,
            applied: None,
            follow: FollowGate::new(FOLLOW_OBSERVATIONS),
        }
    }

    /// 创建后一次性设置层级与空间行为（全屏/Spaces/Stage Manager）。
    pub fn init_panel(&self, level: OverlayLevel) {
        self.panel.set_level(level);
        self.panel.set_space_behavior(&SpaceBehavior::OVERLAY);
    }

    /// 按当前策略裁决并仅在变化时调用 show/hide。
    pub fn apply(&mut self) -> VisibilityDecision {
        let d = self.policy.decide();
        if self.applied != Some(d.visible) {
            if d.visible {
                self.panel.show();
            } else {
                self.panel.hide();
            }
            self.applied = Some(d.visible);
        }
        d
    }

    pub fn toggle(&mut self) -> VisibilityDecision {
        self.policy.toggle();
        self.apply()
    }

    pub fn set_sharing(&mut self, sharing: bool) -> VisibilityDecision {
        self.policy.set_sharing(sharing);
        self.apply()
    }

    pub fn set_hide_when_sharing(&mut self, on: bool) -> VisibilityDecision {
        self.policy.set_hide_when_sharing(on);
        self.apply()
    }

    /// 按记忆恢复位置并移动窗口；返回含“是否提示已移到主屏”的结果。
    pub fn place(
        &self,
        memory: &mut PositionMemory,
        size: (f64, f64),
        monitors: &[Monitor],
    ) -> Option<ResolvedPlacement> {
        let r = memory.resolve(size, monitors)?;
        self.panel.move_to(r.placement.x, r.placement.y);
        Some(r)
    }

    /// 带“跟随显示器”的定位（`subtitle.screen_follow`）。
    ///
    /// - `Fixed`：与 [`place`](Self::place) 一致，并把“当前所在屏”记给跟随去抖器；
    /// - `FollowCursor` / `FollowMeeting`：`pick_monitor` 选目标屏（取不到鼠标/会议窗位置时回落记忆的屏），
    ///   经 [`FollowGate`] 连续 [`FOLLOW_OBSERVATIONS`] 次观测一致才换屏（防屏间边缘抖动）。换屏后放到该屏的
    ///   记忆相对位置（记忆就在该屏时）或底部居中；**不改写位置记忆**（用户拖动才更新，外接屏回来自动回去）。
    ///
    /// 返回 `None`：没有显示器，或“跟随中、本次无需移动”（窗口保持在上次跟随到的屏上，不动）。
    pub fn place_following(
        &mut self,
        memory: &mut PositionMemory,
        size: (f64, f64),
        monitors: &[Monitor],
        follow: ScreenFollow,
        cursor: Option<(f64, f64)>,
        meeting: Option<Rect>,
    ) -> Option<ResolvedPlacement> {
        if follow == ScreenFollow::Fixed || self.follow.current().is_none() {
            let r = self.place(memory, size, monitors)?;
            self.follow.set_current(&r.placement.monitor_id);
            return Some(r);
        }
        let target = pick_monitor(follow, memory.saved(), cursor, meeting, monitors)?;
        let new_id = self.follow.observe(&target.id)?;
        let m = monitors.iter().find(|m| m.id == new_id)?;
        let (x, y) = match memory.saved() {
            Some(s) if s.monitor_id == new_id => restore_position(s, size, monitors)?,
            _ => default_position(size, m),
        };
        self.panel.move_to(x, y);
        Some(ResolvedPlacement {
            placement: Placement {
                monitor_id: new_id,
                x,
                y,
                fell_back: false,
            },
            notify_moved_to_main: false,
        })
    }
}

/// 跟随换屏需要连续一致的观测次数（自拟初值，见 git 历史 D 节「浮层」）。
pub const FOLLOW_OBSERVATIONS: u32 = 3;

#[cfg(test)]
mod tests;
