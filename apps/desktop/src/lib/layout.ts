// 窗口尺寸的前端单一真源（票 03）：与 Rust `apps/desktop/src-tauri/src/window_layout.rs` 同值。
// `layout-constants.test.ts` 解析 Rust 真源校验两边一致；窗口/组件里不要再写 `720`/`880` 这类
// 窗口级尺寸字面量，一律从这里取。单位：逻辑像素（内容区口径，见 docs/design/DESIGN.md）。
export interface WindowSize {
  readonly w: number;
  readonly h: number;
}

export interface WindowLayout {
  readonly size: WindowSize;
  readonly min: WindowSize | null;
}

/** 主窗（UI设计 §3）：可缩放，最小 760×520。 */
export const MAIN: WindowLayout = {
  size: { w: 880, h: 600 },
  min: { w: 760, h: 520 },
};

/** 字幕窗（UI设计 §22.5）：默认 720×240，最小 360×80。 */
export const OVERLAY: WindowLayout = {
  size: { w: 720, h: 240 },
  min: { w: 360, h: 80 },
};

/** 首次设置向导（票 73 / N-253）：默认 560×640，与 L5 定稿帧一致；可缩放，最小 480×480。 */
export const WIZARD: WindowLayout = { size: { w: 560, h: 640 }, min: { w: 480, h: 480 } };

/** 快捷面板 L3（票 08）：宽固定 320、默认高 640；高度随内容增长，上限屏幕可用高度的 70%。 */
export const PANEL: WindowLayout = { size: { w: 320, h: 640 }, min: null };

/** 首次关窗气泡（票 41 / V6）：锚在菜单栏图标下方的一次性轻提示，固定 320×96，不可缩放。 */
export const CLOSE_HINT: WindowLayout = { size: { w: 320, h: 96 }, min: null };

/** 字幕窗「重置大小」回到默认尺寸（与窗口规格同值）。 */
export const OVERLAY_DEFAULT: WindowSize = OVERLAY.size;
/** 形态 D 顶部字幕条：高 44，宽 = min(屏可用宽 − 两侧留白, 上限)。 */
export const OVERLAY_BAR_H = 44;
export const OVERLAY_BAR_MAX_W = 1200;
export const OVERLAY_BAR_SIDE = 16;

export const WINDOW_LAYOUTS = {
  main: MAIN,
  overlay: OVERLAY,
  wizard: WIZARD,
  panel: PANEL,
  'close-hint': CLOSE_HINT,
} as const;

export type WindowName = keyof typeof WINDOW_LAYOUTS;

/** 按窗口名取规格（窗口入口装配用）。 */
export function layoutOf(name: WindowName): WindowLayout {
  return WINDOW_LAYOUTS[name];
}
