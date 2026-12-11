/**
 * 字幕字号随窗宽等比缩放（字幕窗 §7，票 07）。
 *
 * 参照 Cicada `Overlay.swift` 的缩放口径：设一个参考宽度与参考字号，窗口拖宽/拖窄时按
 * `font × 当前宽 / 参考宽` 等比换算并取整，再夹回该字段的合法范围（不无限放大/缩小）。
 * 本项目的参考宽度取字幕窗默认宽 `OVERLAY_DEFAULT.w`、参考字号取用户设置的字号，
 * 所以「默认宽下 = 用户设的字号」，只有拖动窗口才改变实际字号。
 *
 * 纯函数：宽度为 0（测试环境无 ResizeObserver / 尚未测量）或参考宽非法时原样返回，
 * 保证未测量时显示与设置完全一致。
 */
export function fontForWidth(
  base: number,
  width: number,
  refWidth: number,
  min: number,
  max: number,
): number {
  if (!(width > 0) || !(refWidth > 0) || !(base > 0)) return base;
  const scaled = Math.round((base * width) / refWidth);
  return Math.min(max, Math.max(min, scaled));
}

/**
 * 字幕窗左右内边距（shell 的 `px-4`，Tailwind 4 = 1rem = 16px/侧）。
 * ResizeObserver 的 `contentRect.width` 不含 padding，直接拿来当窗宽会把默认 720 算成 688，
 * 字号因此少 1px（验收 P2）。宽度的唯一口径是 **border-box 逻辑宽**。
 */
export const OVERLAY_PAD_X = 16;

interface ResizeLike {
  contentRect?: { width?: number };
  borderBoxSize?: unknown;
}

function inlineSize(box: unknown): number | null {
  const one = Array.isArray(box) ? box[0] : box;
  if (one && typeof one === 'object') {
    const v = (one as { inlineSize?: unknown }).inlineSize;
    if (typeof v === 'number' && Number.isFinite(v)) return v;
  }
  return null;
}

/** ResizeObserver 条目 → 窗口逻辑宽（border-box）；没有 borderBoxSize 时用 contentRect + 左右内边距。 */
export function measuredWidth(entry: ResizeLike | undefined): number {
  if (!entry) return 0;
  const border = inlineSize(entry.borderBoxSize);
  if (border !== null && border > 0) return border;
  const content = entry.contentRect?.width ?? 0;
  return content > 0 ? content + OVERLAY_PAD_X * 2 : 0;
}

/**
 * 每行可容纳的全角字数（字幕窗 §7「行数按宽度算」，Cicada `neededLines(barWidth:)` 口径）。
 *
 * 参考宽 `refWidth` + 参考字号 `baseFontPx` 下恰好是用户设置的 `baseCpl`；宽度变化时按
 * 「可用宽度 ÷ 实际字号」重算——字号随宽度等比期间每行字数不变，字号被夹到上下限之后
 * （宽窗停在 48、窄窗停在 12）字数才随之增减。宽度未测量（0）时原样返回设置值。
 */
export function cplForWidth(
  baseCpl: number,
  width: number,
  refWidth: number,
  fontPx: number,
  baseFontPx: number,
  min = 10,
  max = 60,
): number {
  if (!(width > 0) || !(refWidth > 0) || !(fontPx > 0) || !(baseFontPx > 0) || !(baseCpl > 0)) return baseCpl;
  const usable = Math.max(1, width - OVERLAY_PAD_X * 2);
  const refUsable = Math.max(1, refWidth - OVERLAY_PAD_X * 2);
  const raw = (baseCpl * usable * baseFontPx) / (refUsable * fontPx);
  return Math.min(max, Math.max(min, Math.round(raw)));
}

/** 一行译文/原文的最小结构（避免依赖 model 类型循环）。 */
export interface BandRow {
  slotLines: number;
  rawText: string;
}

export interface BandMetrics {
  fontSize: number;
  fontSizeRaw: number;
  showRaw: boolean;
  showTrans: boolean;
}

/** 单行消息最少要占的高度：圆形代号行 20 + 上下 padding 12。 */
const ROW_CHROME = 32;
/** 代号行与正文、正文行之间的间隙（SubtitleRow 的 gap 2px）。 */
const ROW_GAP = 2;
/** 字幕带高度上限（超出由窗口可用高兜底；这里只防异常输入把窗口撑爆）。 */
export const MAX_BAND_H = 560;

/**
 * 字幕带需要的高度（字幕窗 §7「高度自适应」）：按当前字号/原文/译文行数算，
 * 至少留两行译文的空位（空态/一句未完时窗口不塌），上限 [`MAX_BAND_H`]。
 * 只做纯计算，窗口撑高交给 `OverlayFit`（有屏高与用户窗口上限）。
 */
export function subtitleBandHeight(rows: readonly BandRow[], m: BandMetrics): number {
  const transLine = m.fontSize * 1.4;
  const rawLine = m.fontSizeRaw * 1.4;
  const minBand = transLine * 2 + ROW_CHROME + ROW_GAP;
  let total = 0;
  for (const r of rows) {
    const rawN = m.showRaw ? r.rawText.split('\n').filter((s) => s.trim() !== '').length : 0;
    const transN = m.showTrans ? Math.max(1, r.slotLines) : 0;
    total += ROW_CHROME + (rawN > 0 ? rawN * rawLine + ROW_GAP : 0) + (transN > 0 ? transN * transLine + ROW_GAP : 0);
  }
  return Math.ceil(Math.min(MAX_BAND_H, Math.max(minBand, total)));
}
