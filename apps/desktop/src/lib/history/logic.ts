// 历史记录页的纯函数（02 §6）：今天/昨天/更早分组、记录列表项文案、逐句标记、导出默认文件名、筛选。
import { t, tf } from '$lib/i18n';
import { readOnlyWriteMessage } from '$lib/read-only';
import type { TranscriptLine } from '$lib/export/transcript';
import { resolveName, type ResolvedName } from '$lib/speakers/naming';
import { labelIndex } from '$lib/speakers/palette';
import { resolveSpeaker, type SpeakersState } from '$lib/speakers/reducer';
import { formatDuration } from '$lib/settings/history/logic';
import type { SessionSummary } from '$lib/settings/history/types';

export type DayGroup = 'today' | 'yesterday' | 'earlier';
export const DAY_GROUPS: DayGroup[] = ['today', 'yesterday', 'earlier'];

/** 「更早」里的一个月组（新→旧）。 */
export interface MonthGroup {
  key: string;
  label: string;
  sessions: SessionSummary[];
}

export interface SessionGroups {
  today: SessionSummary[];
  yesterday: SessionSummary[];
  months: MonthGroup[];
}

/** 本地时区的月份键 `YYYY-MM`。 */
export function monthKey(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}`;
}

/** 月份分组标题 `2026年10月`（月不补零）。 */
export function monthLabel(ms: number): string {
  const d = new Date(ms);
  return tf('history.month.title', { y: String(d.getFullYear()), m: String(d.getMonth() + 1) });
}

/** 左列三组（今天/昨天/更早按月），组内新→旧；月份按最新在前。 */
export function groupSessions(list: readonly SessionSummary[], now: number): SessionGroups {
  const today: SessionSummary[] = [];
  const yesterday: SessionSummary[] = [];
  const byMonth = new Map<string, SessionSummary[]>();
  for (const s of list) {
    const g = dayGroupOf(s.started_at, now);
    if (g === 'today') today.push(s);
    else if (g === 'yesterday') yesterday.push(s);
    else {
      const k = monthKey(s.started_at);
      const bucket = byMonth.get(k);
      if (bucket) bucket.push(s);
      else byMonth.set(k, [s]);
    }
  }
  const desc = (a: SessionSummary, b: SessionSummary) => b.started_at - a.started_at;
  today.sort(desc);
  yesterday.sort(desc);
  const months = [...byMonth.entries()]
    .sort((a, b) => (a[0] < b[0] ? 1 : -1))
    .map(([key, sessions]) => ({
      key,
      label: monthLabel(sessions[0]?.started_at ?? now),
      sessions: sessions.sort(desc),
    }));
  return { today, yesterday, months };
}

/** 行内开始时刻 `10月30日 15:02`。 */
export function rowTime(ms: number): string {
  const d = new Date(ms);
  return tf('history.row.time', { m: String(d.getMonth() + 1), d: String(d.getDate()), t: clock(ms) });
}

/** 默认场次名 `MM月DD日 HH:MM 的会议`；用户改过就用改后的名字。 */
export function displayTitle(s: SessionSummary): string {
  const title = s.title?.trim();
  if (title) return title;
  const d = new Date(s.started_at);
  return tf('history.row.default_title', { m: String(d.getMonth() + 1), d: String(d.getDate()), t: clock(s.started_at) });
}

/** 行内时长：不足 1 分钟 / N 分钟（记录中不显示时长）。 */
export function durationText(s: SessionSummary): string {
  if (s.ended_at === null) return '';
  const min = Math.floor(Math.max(0, s.ended_at - s.started_at) / 60_000);
  return min < 1 ? t('history.duration.lt_min') : tf('history.duration.min', { n: String(min) });
}

/** 搜索命中里属于某一场的条数（后端已按原文/译文/总结去重；每句或每篇算一处）。 */
export function hitsOfSession(hits: readonly { session_id: number }[], sessionId: number): number {
  return hits.filter((h) => h.session_id === sessionId).length;
}

const pad = (n: number) => String(n).padStart(2, '0');
const startOfDay = (ms: number) => {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
};

/** 本地时区的 今天/昨天/更早（以 `now` 为准）。 */
export function dayGroupOf(ms: number, now: number): DayGroup {
  const today = startOfDay(now);
  if (ms >= today) return 'today';
  const y = new Date(today);
  y.setDate(y.getDate() - 1);
  return ms >= y.getTime() ? 'yesterday' : 'earlier';
}

/** 某一分组下的记录，新的在前；“更早”可再按起止（毫秒，止为开区间）收窄。 */
export function sessionsOfGroup(list: readonly SessionSummary[], group: DayGroup, now: number, range?: { from?: number; to?: number }): SessionSummary[] {
  return list
    .filter((s) => dayGroupOf(s.started_at, now) === group)
    .filter((s) => (range?.from === undefined || s.started_at >= range.from) && (range?.to === undefined || s.started_at < range.to))
    .sort((a, b) => b.started_at - a.started_at);
}

/** 一开始应落在哪一组：今天有记录选今天，否则昨天，再否则更早（都没有也停在今天）。 */
export function initialGroup(list: readonly SessionSummary[], now: number): DayGroup {
  for (const g of DAY_GROUPS) if (list.some((s) => dayGroupOf(s.started_at, now) === g)) return g;
  return 'today';
}

export const clock = (ms: number) => {
  const d = new Date(ms);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
};

/**
 * 字节 → 可读大小（票 78）：1024 进制；B 不带小数，KB 起保留一位并去掉 `.0`。
 * 数值来自真实落盘字节，不四舍五入到 KB/MB 量级（0 显示「0 B」）。
 */
export function formatBytes(bytes: number): string {
  const n = Number.isFinite(bytes) && bytes > 0 ? Math.floor(bytes) : 0;
  if (n < 1024) return `${n} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  // ≥100 时小数没有信息量；保留一位避免“1.0 MB”这类假精度。
  const text = v >= 100 ? String(Math.round(v)) : v.toFixed(1).replace(/\.0$/, '');
  return `${text} ${units[i]}`;
}

/** 列表项第一行：`10:02–10:43`（未结束只写开始）。 */
export function timeRange(s: SessionSummary): string {
  return s.ended_at === null ? clock(s.started_at) : `${clock(s.started_at)}–${clock(s.ended_at)}`;
}

/** 列表项第二行：时长 · 句数。 */
export function recordMeta(s: SessionSummary): string {
  const dur = s.ended_at === null ? '' : `${formatDuration(s.ended_at - s.started_at)} · `;
  return `${dur}${tf('speakers.count', { n: String(s.utt_count) })}`;
}

/** 进行中的那条（=正在记录）：记录开关开着、没有结束时间、且是最新一条。 */
export function isLiveRecord(s: SessionSummary, newestId: number | null, recording: boolean): boolean {
  // 记录开关开着时的最新一条；或自动建的「总结」记录仍在写入（WB-2：记录开关关着，但这一场确实在落库）。
  return s.ended_at === null && s.id === newestId && (recording || s.source === 'summary');
}

/** 异常中断：不在记录中却没有结束时间（列表项标“异常中断”）。状态有值时以后端为准。 */
export function isAbnormal(s: SessionSummary, live: boolean): boolean {
  if (s.status !== undefined) return s.status === 'interrupted';
  return s.ended_at === null && !live;
}

/** 中断事实（票 72）：只列后端真记下的两类，不按时间间隔反推。 */
export type SessionFact =
  | { kind: 'sleep' }
  | { kind: 'abnormal'; aliveAt: number | null; range: { from: number; to: number | null } | null };

/** 事实的最小输入形状：列表 DTO、右栏 DTO、导出对象共用同一套判定。 */
export interface SessionFactInput {
  ended_at: number | null;
  status?: string;
  ended_reason?: string | null;
  last_alive_at?: number | null;
  /** 异常中断区间（N-701）：后端记下的 `[最后心跳, 判定中断的当下]`；旧库升级来的 `to` 可能为 null。 */
  abnormal?: { from: number; to: number | null } | null;
}

/**
 * 中断事实：休眠自动停的场次给 `sleep`；后端标记异常中断的给 `abnormal`（附最后心跳与区间）。
 * 记录中的那场不算中断；没有事实就返回空数组（界面与导出都不写）。
 */
export function sessionFacts(s: SessionFactInput, live = false): SessionFact[] {
  if (live) return [];
  if (s.ended_reason === 'sleep') return [{ kind: 'sleep' }];
  const interrupted = s.status !== undefined ? s.status === 'interrupted' : s.ended_at === null;
  return interrupted ? [{ kind: 'abnormal', aliveAt: s.last_alive_at ?? null, range: s.abnormal ?? null }] : [];
}

/** 行内标签：`休眠中断` / `异常中断 · 10:40–10:45` / `异常中断 · 最后记录 10:43`。 */
export function sessionFactLabel(f: SessionFact): string {
  if (f.kind === 'sleep') return t('history.fact.sleep');
  if (f.range) {
    return f.range.to === null
      ? tf('history.fact.abnormal_range_from', { from: clock(f.range.from) })
      : tf('history.fact.abnormal_range', { from: clock(f.range.from), to: clock(f.range.to) });
  }
  return f.aliveAt === null ? t('history.abnormal') : tf('history.fact.abnormal_at', { t: clock(f.aliveAt) });
}

/** 右栏说明（普通文字，不是标签）：`电脑休眠时记录中断，已保存 N 句` / `上次记录异常中断，已保存 N 句 · 10:40–10:45`。 */
export function sessionFactDetail(f: SessionFact, uttCount: number): string {
  const n = String(uttCount);
  if (f.kind === 'sleep') return tf('history.fact.sleep_detail', { n });
  if (f.range) {
    return f.range.to === null
      ? tf('history.fact.abnormal_detail_range_from', { n, from: clock(f.range.from) })
      : tf('history.fact.abnormal_detail_range', { n, from: clock(f.range.from), to: clock(f.range.to) });
  }
  return f.aliveAt === null
    ? tf('history.fact.abnormal_detail', { n })
    : tf('history.fact.abnormal_detail_at', { n, t: clock(f.aliveAt) });
}

/** 导出 JSON 的事实形状：字段稳定，供二次处理；不写界面文案。 */
export function sessionFactJson(f: SessionFact): { kind: SessionFact['kind']; last_alive_at?: number } {
  return f.kind === 'sleep' ? { kind: 'sleep' } : { kind: 'abnormal', ...(f.aliveAt === null ? {} : { last_alive_at: f.aliveAt }) };
}

export type MarkId = 'edited' | 'cancelled' | 'undone' | 'send_failed';
export const MARK_IDS: MarkId[] = ['edited', 'cancelled', 'undone', 'send_failed'];

/** 逐句标记（文字+图标，不只靠颜色）：已编辑｜已取消（撤回单列）｜发送失败（N-701）。 */
export function lineMarks(l: TranscriptLine): MarkId[] {
  const out: MarkId[] = [];
  if (l.edited) out.push('edited');
  if (l.undone) out.push('undone');
  else if (l.cancelled) out.push('cancelled');
  if (l.send_failed) out.push('send_failed');
  return out;
}

export function markLabel(m: MarkId): string {
  return t(`history.mark.${m}` as const);
}

/** 历史译文行内编辑的结果（票 12）：失败消息已按错误码逐条翻译成白话。 */
export type EditSaveResult = { ok: true; opId: number } | { ok: false; message: string };
export type EditUndoResult = { ok: true } | { ok: false; message: string };

/**
 * 编辑译文失败的白话（主窗口 §3.4a）：按后端 `detail` 逐条透出，不合并成一句；
 * 未知原因才落到「没保存上，再试一次」。
 */
export function editFailureText(detail: string | null | undefined): string {
  switch (detail) {
    case 'invalid:running':
      return t('history.edit.fail.running');
    case 'invalid:not_final':
      return t('history.edit.fail.not_final');
    case 'invalid:cancelled':
      return t('history.edit.fail.cancelled');
    case 'invalid:empty_text':
      return t('history.edit.fail.empty');
    case 'invalid:too_long':
      return t('history.edit.fail.too_long');
    case 'not_found:utterance':
      return t('history.edit.fail.gone');
    // 只读库写入被拒（版本更高 / 迁移失败）：与主窗口顶部横幅同一条原因，不合并成「出错了」。
    case 'store_read_only':
      return readOnlyWriteMessage();
    default:
      return t('history.edit.fail.db');
  }
}

/** 撤销失败的白话（票 12）：操作已失效（重启/已撤过/场次删除）单独说，其余按编辑失败口径。 */
export function undoFailureText(detail: string | null | undefined): string {
  return detail === 'not_found:history_op' ? t('history.edit.undo.expired') : editFailureText(detail);
}

/** 复制及时总结的回执 → 成功文案（票 15）：按实际写入的剪贴板表示如实回报，不假装全有。 */
export function copySuccessText(r: { html: boolean; rtfd: boolean; text: boolean }): string {
  if (r.text && (r.html || r.rtfd)) return t('history.copy.ok');
  if (r.text) return t('history.copy.ok_text');
  return t('history.copy.ok_rich');
}

/** 替换预览的结果（票 13）：命中的句子数，或一条白话原因。 */
export type ReplacePreviewResult = { ok: true; hits: number } | { ok: false; message: string };

/** 替换执行的结果（票 13）：撤销号 + 命中句数，或一条白话原因。 */
export type ReplaceSaveResult = { ok: true; opId: number; hits: number } | { ok: false; message: string };

/** 替换失败的白话（票 13）：与逐句编辑同一套原因，另加“结果太长”“本场没有”“这场已不在”。 */
export function replaceFailureText(detail: string | null | undefined, from = ''): string {
  switch (detail) {
    case 'invalid:too_long':
      return t('history.replace.fail.too_long');
    case 'invalid:no_hits':
      return tf('history.replace.none', { from });
    case 'not_found:session':
      return t('history.replace.fail.gone');
    default:
      return editFailureText(detail);
  }
}

/** D12：历史展示的旁听说话人名 —— 用户改过名优先，否则「发言人 N」（`spk` 编号 + 1，合并沿链取较小号）。 */
/**
 * 历史逐句的称呼与来源（票 26）：与字幕窗、导出共用同一个 `resolveName` 优先级。
 * 库内名字按 `nameSource` 分 user/profile；迁移前的旧行只有名字、按 user。
 * 本场自动称呼只对 `spkN` 编号；云端供应商标识/空标签一律「发言人 ?」，不伪造编号。
 */
export function historySpeaker(state: SpeakersState, id: number | null): ResolvedName {
  const fallback: ResolvedName = { name: t('speakers.unknown'), source: 'guess' };
  if (id === null) return fallback;
  const eff = resolveSpeaker(state, id) ?? id;
  const s = state.speakers[eff];
  if (!s) return fallback;
  const idx = labelIndex(s.label);
  const guess = idx === null ? t('speakers.unknown') : tf('history.speaker.n', { n: String(idx + 1) });
  const stored = s.displayName?.trim() || null;
  const asProfile = s.nameSource === 'profile';
  return (
    resolveName(asProfile ? null : stored, asProfile ? stored : null, guess) ?? fallback
  );
}

/** 只要名字的调用方（保留旧签名）；来源用 `historySpeaker`。 */
export function historySpeakerName(state: SpeakersState, id: number | null): string {
  return historySpeaker(state, id).name;
}

/** 总结段落的出处：取 `src` 中时间最早的一行；跨发言人时界面加「等 N 句」。 */
export interface Origin {
  uttId: number;
  /** `HH:MM`（记录里的墙钟时间）。 */
  time: string;
  /** 「我」或「发言人 N」/改名后的称呼。 */
  speaker: string;
  /** 引用的句子数（=1 时不加「等 N 句」）。 */
  count: number;
  /** 引用的句子跨了不同说话人。 */
  crossSpeaker: boolean;
}

export function entryOrigin(srcIds: readonly number[], lines: readonly TranscriptLine[]): Origin | null {
  if (srcIds.length === 0) return null;
  const byId = new Map(lines.map((l) => [l.id, l]));
  const picked = srcIds
    .map((id) => byId.get(id))
    .filter((l): l is TranscriptLine => l !== undefined)
    .sort((a, b) => a.ts - b.ts)[0];
  if (!picked) return null;
  const speakers = new Set(
    srcIds.map((id) => byId.get(id)).filter((l): l is TranscriptLine => l !== undefined).map((l) => l.speaker),
  );
  return {
    uttId: picked.id,
    time: clock(picked.ts),
    speaker: picked.speaker,
    count: srcIds.length,
    crossSpeaker: speakers.size > 1,
  };
}

/** 票 17：方案标注短标。逐句按句；列表按场的本地/云端句数（混源不取众数）。 */
export type SchemeTag = 'none' | 'local' | 'cloud' | 'mixed';

export function sessionScheme(s: SessionSummary): SchemeTag {
  const local = s.local_count ?? 0;
  const cloud = s.cloud_count ?? 0;
  if (local === 0 && cloud === 0) return s.utt_count > 0 ? 'local' : 'none';
  if (cloud === 0) return 'local';
  if (local === 0) return 'cloud';
  return 'mixed';
}

/** 短标：本地 / 云端 / 本地+云端（无句子的场次不显示；不用单字缩写，避免歧义）。 */
export function schemeTagLabel(tag: SchemeTag): string {
  return tag === 'none' ? '' : t(`history.scheme.short.${tag}` as const);
}

export function schemeTagAria(tag: SchemeTag): string {
  return tag === 'none' ? '' : t(`history.scheme.aria.${tag}` as const);
}

function providerLabel(p: string | null | undefined): string {
  if (p === 'gemini') return t('history.scheme.provider.gemini');
  if (p === 'doubao') return t('history.scheme.provider.doubao');
  return p ?? '';
}

function modeLabel(m: string | null | undefined): string {
  if (m === 'translate') return t('history.scheme.mode.translate');
  if (m === 'live') return t('history.scheme.mode.live');
  if (m === 's2s') return t('history.scheme.mode.s2s');
  if (m === 's2t') return t('history.scheme.mode.s2t');
  return m ?? '';
}

/**
 * 逐句完整标注：本地「本地」；云端「云端 · Gemini · 翻译」（缺供应商/模式时只写已知项）。
 * 逐句各是各的：同一场先云后本地时，每行仍按自己的 `scheme` 显示。
 */
export function lineSchemeText(l: TranscriptLine): string {
  // N-701：优先用后端给的 `via`；旧记录没有时回退到 `scheme`。
  const scheme = (l.via ?? l.scheme) === 'cloud' ? 'cloud' : 'local';
  if (scheme === 'local') return t('history.scheme.short.local');
  const parts = [t('history.scheme.cloud')];
  const p = providerLabel(l.provider);
  const m = modeLabel(l.mode);
  if (p) parts.push(p);
  if (m) parts.push(m);
  return parts.join(' · ');
}

/** 列表行总结状态标签：有总结「已总结」，没有「未总结」。 */
export function summaryStatusLabel(has: boolean | undefined): string {
  return has ? t('history.summary.status.has') : t('history.summary.status.none');
}

/** 当天全部导出的场次筛选：与 `ms` 同一本地日期，按开始时间升序。 */
export function sameDaySessions(list: readonly SessionSummary[], ms: number): SessionSummary[] {
  const day = startOfDay(ms);
  const next = new Date(day);
  next.setDate(next.getDate() + 1);
  return list.filter((s) => s.started_at >= day && s.started_at < next.getTime()).sort((a, b) => a.started_at - b.started_at);
}

/** 中断片段类别标签（N-701）：`list_interruptions` 的 `kind` → 界面文案。 */
export function interruptionKindLabel(kind: string): string {
  switch (kind) {
    case 'sleep':
      return t('history.interruptions.sleep');
    case 'send_failed':
      return t('history.interruptions.send_failed');
    case 'abnormal':
      return t('history.interruptions.abnormal');
    default:
      return t('history.interruptions.other');
  }
}

/** 标记筛选：没选=不筛；选了=命中任一。 */
export function filterByMarks(lines: TranscriptLine[], marks: readonly MarkId[]): TranscriptLine[] {
  if (marks.length === 0) return lines;
  return lines.filter((l) => lineMarks(l).some((m) => marks.includes(m)));
}

export function filterBySpeaker(lines: TranscriptLine[], speaker: string | null): TranscriptLine[] {
  return speaker === null || speaker === '' ? lines : lines.filter((l) => l.speaker === speaker);
}

/** 默认文件名 `同传箱-2026-11-03-10-02.md`（取这次对话的开始时间）。 */
export function defaultExportName(startMs: number, ext: string): string {
  const d = new Date(startMs);
  return `${t('app.name')}-${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}-${pad(d.getHours())}-${pad(d.getMinutes())}.${ext}`;
}

/** 命中分布：多少次对话、多少句。 */
export function hitSummary(hits: readonly { session_id: number }[]): { sessions: number; lines: number } {
  return { sessions: new Set(hits.map((h) => h.session_id)).size, lines: hits.length };
}
