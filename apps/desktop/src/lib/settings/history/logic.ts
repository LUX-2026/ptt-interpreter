// 历史页的纯函数：会话列表排序/筛选/显示文案。逐句搜索与导出复用 `lib/export`，不在此重复实现。
import { t, tf } from '$lib/i18n';
import type { DateRange, SessionSummary } from './types';

const pad = (n: number) => String(n).padStart(2, '0');

/** 本地时区 `YYYY-MM-DD HH:mm`。 */
export function formatStart(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** 时长白话：不到 1 分钟 / N 分钟 / N 小时 M 分钟；未结束返回“进行中/未正常结束”由调用方处理。 */
export function formatDuration(ms: number): string {
  const min = Math.floor(Math.max(0, ms) / 60_000);
  if (min < 1) return t('settings.history.dur.lt_min');
  if (min < 60) return tf('settings.history.dur.min', { n: String(min) });
  const h = Math.floor(min / 60);
  const m = min % 60;
  return m === 0 ? tf('settings.history.dur.hour', { h: String(h) }) : tf('settings.history.dur.hour_min', { h: String(h), m: String(m) });
}

export function sessionTitle(s: SessionSummary): string {
  const title = s.title?.trim();
  return title ? title : formatStart(s.started_at);
}

/** 列表第二行：时间 · 时长 · 句数。 */
export function sessionMeta(s: SessionSummary): string {
  const dur = s.ended_at === null ? t('settings.history.dur.unfinished') : formatDuration(s.ended_at - s.started_at);
  return tf('settings.history.meta', { start: formatStart(s.started_at), dur, n: String(s.utt_count) });
}

/** `<input type="date">` 的 `YYYY-MM-DD`（本地日）→ 当天 0 点毫秒；空/非法返回 undefined。 */
export function dayStartMs(v: string): number | undefined {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(v);
  if (!m) return undefined;
  const ms = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])).getTime();
  return Number.isNaN(ms) ? undefined : ms;
}

/** 当天 24 点（含当天整日）。 */
export function dayEndMs(v: string): number | undefined {
  const s = dayStartMs(v);
  if (s === undefined) return undefined;
  const d = new Date(s);
  d.setDate(d.getDate() + 1);
  return d.getTime();
}

/** 新的在前；按日期范围与标题关键词（空格分词，全部命中，忽略大小写）筛选。 */
export function filterSessions(list: readonly SessionSummary[], range: DateRange, query = ''): SessionSummary[] {
  const tokens = query.toLowerCase().split(/\s+/).filter(Boolean);
  return list
    .filter((s) => {
      if (range.fromMs !== undefined && s.started_at < range.fromMs) return false;
      if (range.toMs !== undefined && s.started_at >= range.toMs) return false;
      const hay = sessionTitle(s).toLowerCase();
      return tokens.every((k) => hay.includes(k));
    })
    .sort((a, b) => b.started_at - a.started_at);
}

/** 删除后该选哪一场：同位置的下一场，没有就上一场，都没有为 null。 */
export function selectionAfterDelete(shown: readonly SessionSummary[], deletedId: number): number | null {
  const i = shown.findIndex((s) => s.id === deletedId);
  if (i < 0) return shown[0]?.id ?? null;
  return (shown[i + 1] ?? shown[i - 1])?.id ?? null;
}
