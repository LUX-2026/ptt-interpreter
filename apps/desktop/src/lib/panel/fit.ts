// item 194：面板窗口高度按「内容」量，绝不按 `<main>` 自己的盒子量。
//
// `<main class="panel">` 带 `max-height: min(70% 可用高, 100vh)`，它的盒子被当前窗口高度夹住。
// 冷启动时面板还在 `configState !== 'ready'` 的占位阶段，那次量到的矮值经 `setSize` 写回窗口，
// `100vh` 随即变矮，之后再量还是这个矮值——窗口就永远停在占位高度（实测 320×193 vs 内容约 700），
// 听源所在的分组被切在窗外，只能靠滚动够到。
//
// 所以分成两步：占位阶段一律不上报；就绪后按「固定区高度 + 滚动区内容高度」上报，
// 这两个数不受当前窗口高度影响，内容长了窗口就能跟着长（上限与内部滚动仍归票 56）。

/** 构成面板内容高度的两块：固定区（运行 + 设备）与滚动区（听 → 术语表）。 */
export interface PanelFitMetrics {
  pinHeight: number;
  scrollContentHeight: number;
}

/**
 * 该上报给窗口的高度；`null` = 这一次不要调 `setSize`。
 *
 * - 还没就绪（占位阶段）：不上报，保留建窗时的默认高度，等真实内容出现再量。
 * - 两块还没挂上：不上报，避免量到 0 把窗口压没。
 *
 * 只做算式，不碰 DOM（DOM 由 {@link measurePanelFit} 提供），便于单测。
 * 取整留给 `clampPanelHeight`（那里一直是 `Math.ceil`），这里保持原始浮点，别把契约改成两处都取整。
 */
export function fitPanelHeight(ready: boolean, metrics: PanelFitMetrics | null): number | null {
  if (!ready || !metrics) return null;
  const height = metrics.pinHeight + metrics.scrollContentHeight;
  return height > 0 ? height : null;
}

/**
 * 从 DOM 量那两个「与当前窗口高度无关」的数：固定区矩形高度、滚动区 `scrollHeight`。
 * 两块缺一块就返回 `null`（占位阶段、或测试壳没渲染这两块）。
 */
export function measurePanelFit(
  root: HTMLElement | null,
  scroller: HTMLElement | null,
): PanelFitMetrics | null {
  const pin = root?.querySelector<HTMLElement>('[data-testid="panel-fixed-top"]') ?? null;
  if (!pin || !scroller) return null;
  return {
    pinHeight: pin.getBoundingClientRect().height,
    scrollContentHeight: scroller.scrollHeight,
  };
}
