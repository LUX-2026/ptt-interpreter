// item 194：面板窗口高度按「内容」量，绝不按 `<main>` 自己的盒子量。
//
// `<main class="panel">` 带 `max-height: min(可用高 − 48, 100vh)`，它的盒子被当前窗口高度夹住。
// 冷启动时面板还在 `configState !== 'ready'` 的占位阶段，那次量到的矮值经 `setSize` 写回窗口，
// `100vh` 随即变矮，之后再量还是这个矮值——窗口就永远停在占位高度（实测 360×193 vs 内容约 700），
// 听源所在的分组被切在窗外，只能靠滚动够到。
//
// 所以分成两步：占位阶段一律不上报；就绪后按三块内容之和上报——固定区上（运行 + 设备）、
// 滚动区内容、固定区下（出口）。这三个数都不受当前窗口高度影响，内容长了窗口就能跟着长
// （上限与内部滚动仍在 `clampPanelHeight`）。底部固定区必须计入：漏了它，窗口会比内容少一个出口组的高度，
// 上限吃得住时看不出来（360×791 正好等于可用高 − 48，差额被 cap 吞掉），大屏或内容少时就会露出来。

/** 构成面板内容高度的三块：固定区上（运行 + 设备）、滚动区内容、固定区下（出口）。 */
export interface PanelFitMetrics {
  pinTopHeight: number;
  scrollContentHeight: number;
  pinBottomHeight: number;
}

/**
 * 该上报给窗口的高度；`null` = 这一次不要调 `setSize`。
 *
 * - 还没就绪（占位阶段）：不上报，保留建窗时的默认高度，等真实内容出现再量。
 * - 三块还没挂上：不上报，避免量到 0 把窗口压没。
 *
 * 只做算式，不碰 DOM（DOM 由 {@link measurePanelFit} 提供），便于单测。
 * 取整留给 `clampPanelHeight`（那里一直是 `Math.ceil`），这里保持原始浮点，别把契约改成两处都取整。
 */
export function fitPanelHeight(ready: boolean, metrics: PanelFitMetrics | null): number | null {
  if (!ready || !metrics) return null;
  const height = metrics.pinTopHeight + metrics.scrollContentHeight + metrics.pinBottomHeight;
  return height > 0 ? height : null;
}

/**
 * 从 DOM 量那三个「与当前窗口高度无关」的数：两块固定区的高度、滚动区 `scrollHeight`。
 * 任一块缺就返回 `null`（占位阶段、或测试壳没渲染它们）。
 *
 * 传元素而不是按 `data-testid` 查：`data-testid` 是测试属性，改个名就会静默量到 `null`
 * 并退回默认高度，这种失败在真机上很难看出来。
 */
export function measurePanelFit(
  pinTop: HTMLElement | null,
  scroller: HTMLElement | null,
  pinBottom: HTMLElement | null,
): PanelFitMetrics | null {
  if (!pinTop || !scroller || !pinBottom) return null;
  return {
    pinTopHeight: pinTop.getBoundingClientRect().height,
    scrollContentHeight: scroller.scrollHeight,
    pinBottomHeight: pinBottom.getBoundingClientRect().height,
  };
}

/**
 * `<main class="panel">` 自己的竖向框（上下内边距 + 上下边框），加在三块内容之外。
 *
 * 这三块量的是内容，窗口要把 `.panel` 的框一起装下；框的宽度不是 100vh 管的，但它同样
 * 不进三块之和，漏掉时窗口比内容矮 2px 边框 + 2×内边距（本面板 26px），上限吃得住时看不出来。
 * 只读逐边属性，不读 `getBoundingClientRect().height`——后者被 `max-height: …100vh` 夹住。
 * 拿不到计算样式（单测壳、非浏览器环境）按 0 计，不因此放弃上报。
 */
export function frameHeightOf(root: HTMLElement | null): number {
  if (!root || typeof getComputedStyle !== 'function') return 0;
  const style = getComputedStyle(root);
  const px = (v: string): number => Number.parseFloat(v) || 0;
  return (
    px(style.paddingTop) +
    px(style.paddingBottom) +
    px(style.borderTopWidth) +
    px(style.borderBottomWidth)
  );
}
