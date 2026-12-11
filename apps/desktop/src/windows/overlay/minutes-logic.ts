// 字幕窗「及时总结」的纯展示逻辑（票 58）：出处行、置顶排序、按刷新节奏计数。不依赖 Svelte。
import type { MinutesItem, SourceLine } from '$lib/minutes-panel/types';
import { resolveSources, sortPinned } from '$lib/minutes-panel/logic';

/** 出处时间：本地时区 `HH:MM`；时间缺失时 `--:--`（不编造时刻）。 */
export function formatHm(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return '--:--';
  const d = new Date(ms);
  const h = String(d.getHours()).padStart(2, '0');
  const m = String(d.getMinutes()).padStart(2, '0');
  return `${h}:${m}`;
}

/**
 * 一行出处：`HH:MM · 我` / `HH:MM · 发言人 N`（来源句已按历史页同一口径解析好称呼；
 * 无法区分说话人时历史页给「发言人 ?」，这里不另造词）。
 */
export function sourceLineOf(item: MinutesItem, lines: SourceLine[]): string {
  const found = resolveSources(item, lines).found;
  const first = found[0];
  const who = first && first.speaker.trim() !== '' ? first.speaker.trim() : '发言人 ?';
  return `${formatHm(item.at_ms ?? first?.ts ?? null)} · ${who}`;
}

/** 置顶恒在最上，其余保持条目顺序（新条目因此增量落在底部）。 */
export function orderedItems(items: MinutesItem[]): MinutesItem[] {
  return sortPinned(items);
}

/** 按「每 30 秒或每 3 条新字幕」累计：调用方在定稿字幕到达时喂入增量。 */
export function shouldRefresh(n: number): boolean {
  return n >= 3;
}

/** 总结带默认显示三行（字幕窗 §6.2）；条目从第 4 条起滚动。 */
export const BAND_ROWS = 3;

export function bandScrollable(count: number): boolean {
  return count > BAND_ROWS;
}

/** 滚动容器是否贴底；留一点余量，触控板停在临界时不被误判成「上翻」。内容没撑满时算贴底。 */
export function atBottom(m: { scrollHeight: number; scrollTop: number; clientHeight: number }, slack = 8): boolean {
  if (m.scrollHeight <= m.clientHeight) return true;
  return m.scrollHeight - m.scrollTop - m.clientHeight <= slack;
}
