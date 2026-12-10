// 快捷面板宿主（票 08）：只做窗口壳，8 段内容归票 47。
// 这里放三条出口的纯决策，便于单测；原生侧（托盘点击、点外判定）在 `src-tauri`。
import { LogicalSize } from '@tauri-apps/api/dpi';
import { currentMonitor, getCurrentWindow } from '@tauri-apps/api/window';
import { layoutOf } from '$lib/layout';

/** 面板宽固定 360（窗口尺寸见 `docs/design/DESIGN.md`「窗口尺寸」）。从尺寸真源取，不写死。 */
export const PANEL_WIDTH = layoutOf('panel').size.w;

/**
 * 把面板窗口高度设为 height（宽度固定 PANEL_WIDTH）。
 * 失败（capability 缺 `core:window:allow-set-size` / 非 Tauri 演示环境）不抛给用户，
 * 只 `console.warn` 记录、不再静默吞掉；内容区由 `PanelBody` 的 `min(可用高 − 48, 100vh)`
 * 封顶自身滚动兜底，出口不会被切在窗口外。
 */
export async function applyPanelWindowSize(height: number): Promise<void> {
  try {
    await getCurrentWindow().setSize(new LogicalSize(PANEL_WIDTH, height));
  } catch (err) {
    console.warn('[快捷面板] 设置窗口高度失败，保留当前尺寸，内容区自身滚动', err);
  }
}

/** 屏幕可用高度（逻辑像素）：当前屏 workArea 排除菜单栏 / Dock；拿不到时退回 `screen.availHeight`。 */
export async function screenAvailableHeight(): Promise<number> {
  try {
    const m = await currentMonitor();
    if (m) {
      const area = m.workArea ?? { position: m.position, size: m.size };
      const h = area.size.toLogical(m.scaleFactor).height;
      if (Number.isFinite(h) && h > 0) return h;
    }
  } catch {
    // 浏览器演示 / 非 Tauri 环境没有 monitor 接口：走下面的 screen 兜底。
  }
  return typeof window !== 'undefined' && window.screen ? window.screen.availHeight : 0;
}

/**
 * 演示 / 截图用的可用高度覆盖（仅 dev 构建）：`?avail=800`。
 * 生产构建恒为 null；非正数 / 非数字一律忽略，不改变真实屏幕口径。
 */
export function availableHeightOverride(search: string, dev: boolean): number | null {
  if (!dev) return null;
  const raw = new URLSearchParams(search).get('avail');
  if (raw === null) return null;
  const n = Number(raw);
  return Number.isFinite(n) && n > 0 ? n : null;
}

/** 面板的三种收起方式（快捷面板 §2.1 出口 1–3）。 */
export type PanelCloseReason = 'escape' | 'outside' | 'icon';

/** Esc 收起面板；票 47 接入下拉后，下拉展开时由内容层先消费，面板本身只在没有展开层时响应该键。 */
export function isPanelCloseKey(key: string): boolean {
  return key === 'Escape';
}

/** 点面板外（本 app 内）收起；点到别的 app 由后端保持打开（ADR 0019）。 */
export function closesOnOutsidePointer(targetIsPanel: boolean): boolean {
  return !targetIsPanel;
}

/** 再点菜单栏图标：可见则收起、隐藏则打开（同一个动作开关，快捷面板 §2.1 出口 2）。 */
export function iconToggleAction(visible: boolean): 'close' | 'open' {
  return visible ? 'close' : 'open';
}
