//! 窗口尺寸与最小尺寸的单一真源（票 03）。
//!
//! `WindowKind::spec()`、尺寸记忆夹紧与断言都从这里取数；改这里一处，窗口规格、建窗尺寸与
//! 测试断言一起变。前端投影在 `apps/desktop/src/lib/layout.ts`，`layout-constants.test.ts`
//! 解析本文件校验两边一致——**不要**在 `windows.rs` 或前端组件里再写一遍这些字面量。
//!
//! 单位：逻辑像素（画板尺寸的口径是内容区，见 docs/design/DESIGN.md）。
//! 迁移原则：本票只换来源、保留原值，不改窗口行为语义。

/// 一个尺寸（逻辑像素）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub w: f64,
    pub h: f64,
}

impl Size {
    /// 转成建窗用的元组口径。
    pub const fn pair(self) -> (f64, f64) {
        (self.w, self.h)
    }
}

/// 一个窗口的尺寸规格：默认内容区尺寸 + 可选最小尺寸。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowLayout {
    pub size: Size,
    pub min: Option<Size>,
}

/// 主窗（UI设计 §3）：可缩放，最小 760×520。
pub const MAIN: WindowLayout = WindowLayout {
    size: Size { w: 880.0, h: 600.0 },
    min: Some(Size { w: 760.0, h: 520.0 }),
};

/// 字幕窗（UI设计 §22.5）：默认 720×240；140 太矮，场景菜单与提示会被窗口底边切断。
pub const OVERLAY: WindowLayout = WindowLayout {
    size: Size { w: 720.0, h: 240.0 },
    min: Some(Size { w: 360.0, h: 80.0 }),
};

/// 首次设置向导（票 73 / N-253）：默认 560×640，与 L5 定稿帧一致；可缩放，最小 480×480。
/// 窗口内标题区与页脚常驻，只有内容区滚动（`docs/design/DESIGN.md`）。
pub const WIZARD: WindowLayout = WindowLayout {
    size: Size { w: 560.0, h: 640.0 },
    min: Some(Size { w: 480.0, h: 480.0 }),
};

/// 快捷面板 L3：宽固定 360、默认高 640；高度随内容增长，上限 = 屏幕可用高 − 48
/// （`docs/design/DESIGN.md`「窗口尺寸」）。
pub const PANEL: WindowLayout = WindowLayout {
    size: Size { w: 360.0, h: 640.0 },
    min: None,
};

/// 首次关窗气泡（票 41 / V6）：锚在菜单栏图标下方的一次性轻提示，固定 320×96，不可缩放。
pub const CLOSE_HINT: WindowLayout = WindowLayout {
    size: Size { w: 320.0, h: 96.0 },
    min: None,
};
