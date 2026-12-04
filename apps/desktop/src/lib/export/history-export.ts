// 历史页四种导出（主窗口 §3.9 / L4-12）：这场 Markdown（含总结）、这场 TXT、这场 SRT、当天全部 Markdown。
// 纯函数：只拼文本与文件名，保存文件由 `download.ts` 做。内容只有文字（原文/译文/总结/时间），不含音频、凭据与设置。
import { t, tf } from '$lib/i18n';
import { sessionFactJson, sessionFactLabel, sessionFacts, type SessionFactInput } from '$lib/history/logic';
import { formatClock, sanitizeFilename, type TranscriptLine } from './transcript';
import { estimateDurationMs, toSrt, type Cue } from './srt';

/** 一次导出用的一场：场次信息 + 逐句 + 会后总结（没有总结为 null）。 */
export interface HistorySessionExport {
  startedAt: number;
  endedAt: number | null;
  title: string;
  /** 后端记录的场次状态（票 72）：导出 JSON 原样写出，界面与导出同源。 */
  status: string;
  /** 非用户主动的结束原因（票 72）：`sleep`=休眠自动停。 */
  endedReason?: string | null;
  /** 最后一次心跳时刻（票 72）。 */
  lastAliveAt?: number | null;
  lines: TranscriptLine[];
  summary: string | null;
}

/** 导出对象 → 与界面同一套事实判定（`sessionFacts`）的输入。 */
function factInput(s: HistorySessionExport): SessionFactInput {
  return { ended_at: s.endedAt, status: s.status, ended_reason: s.endedReason, last_alive_at: s.lastAliveAt };
}

const pad = (n: number) => String(n).padStart(2, '0');
const oneLine = (s: string) => s.split(/\s+/).filter(Boolean).join(' ');

function localDate(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

function localTime(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function durationText(s: HistorySessionExport): string {
  if (s.endedAt === null) return '';
  const min = Math.max(0, Math.floor((s.endedAt - s.startedAt) / 60_000));
  return min < 1 ? t('history.duration.lt_min') : tf('history.duration.min', { n: String(min) });
}

/** 译文位的事实：翻译失败的句子保留原文并写「这句没翻成」，不放假译文。 */
function mainText(l: TranscriptLine): string {
  const tr = oneLine(l.translated ?? '');
  if (tr !== '') return tr;
  return oneLine(l.raw) || t('history.transcript.failed');
}

function sorted(lines: TranscriptLine[]): TranscriptLine[] {
  return lines.map((l, i) => ({ l, i })).sort((a, b) => a.l.ts - b.l.ts || a.i - b.i).map((x) => x.l);
}

function marks(l: TranscriptLine): string {
  const out: string[] = [];
  if (l.edited) out.push(t('export.mark.edited'));
  if (l.cancelled) out.push(t('export.mark.cancelled'));
  return out.length ? `（${out.join('、')}）` : '';
}

function escapeMd(s: string): string {
  return s.replace(/[\\*_`[\]#><~|]/g, (c) => `\\${c}`);
}

/** 场次信息（Markdown 列表）：记录时间 / 状态 / 名称 / 时长。状态行与界面同一套 `sessionFacts`。 */
function infoLines(s: HistorySessionExport): string[] {
  const rows = [`- ${t('export.history.started')}：${localTime(s.startedAt)}`];
  const facts = sessionFacts(factInput(s));
  const fact = facts[0];
  if (fact !== undefined) rows.push(`- ${t('export.history.status')}：${sessionFactLabel(fact)}`);
  const dur = durationText(s);
  if (dur !== '') rows.push(`- ${t('export.history.duration')}：${dur}`);
  return rows;
}

/** 这场的 Markdown（默认导出项）：场次信息 + 逐句（说话人/原文/译文）+ 总结正文。 */
export function sessionMarkdown(s: HistorySessionExport): string {
  const title = escapeMd(oneLine(s.title)) || t('export.title.transcript');
  const rows = sorted(s.lines).map((l) => {
    const head = `- **[${formatClock(l.ts - s.startedAt)}] ${escapeMd(oneLine(l.speaker))}**：${escapeMd(mainText(l))}${marks(l)}`;
    const raw = oneLine(l.raw);
    return raw ? `${head}\n  > ${escapeMd(raw)}` : head;
  });
  const parts = [`# ${title}`, '', ...infoLines(s), '', `## ${t('export.history.transcript')}`, '', rows.length ? rows.join('\n') : t('export.empty')];
  const summary = (s.summary ?? '').trim();
  if (summary !== '') parts.push('', `## ${t('export.history.summary')}`, '', summary);
  return `${parts.join('\n')}\n`;
}

/** 这场的纯文本：原文 / 译文 / 总结三段。 */
export function sessionText(s: HistorySessionExport): string {
  const lines = sorted(s.lines);
  const raw = lines.map((l) => `[${formatClock(l.ts - s.startedAt)}] ${l.speaker}：${oneLine(l.raw)}${marks(l)}`);
  const translated = lines.map((l) => `[${formatClock(l.ts - s.startedAt)}] ${l.speaker}：${mainText(l)}${marks(l)}`);
  const facts = sessionFacts(factInput(s));
  const fact = facts[0];
  const status = fact !== undefined ? [`${t('export.history.status')}：${sessionFactLabel(fact)}`, ''] : [];
  const parts = [
    oneLine(s.title) || t('export.title.transcript'),
    '',
    ...status,
    `## ${t('export.history.raw')}`,
    '',
    raw.length ? raw.join('\n') : t('export.empty'),
    '',
    `## ${t('export.history.translated')}`,
    '',
    translated.length ? translated.join('\n') : t('export.empty'),
  ];
  const summary = (s.summary ?? '').trim();
  if (summary !== '') parts.push('', `## ${t('export.history.summary')}`, '', summary);
  return `${parts.join('\n')}\n`;
}

/** 这场的 SRT：只含译文和时间；翻译失败的句子没有译文，不进字幕。 */
export function sessionSrt(s: HistorySessionExport): string {
  const live = sorted(s.lines).filter((l) => !l.cancelled && oneLine(l.translated ?? '') !== '');
  const cues: Cue[] = live.map((l, i) => {
    const start = Math.max(0, l.ts - s.startedAt);
    const text = oneLine(l.translated ?? '');
    const next = live[i + 1];
    const nextStart = next ? Math.max(0, next.ts - s.startedAt) : undefined;
    const est = start + estimateDurationMs(text);
    const end = nextStart !== undefined && nextStart > start ? Math.min(est, nextStart) : est;
    return { startMs: start, endMs: end, text };
  });
  return toSrt(cues);
}

/** 当天全部 · Markdown：当天多场按开始时间顺序合并。 */
export function dayMarkdown(sessions: HistorySessionExport[]): string {
  const list = [...sessions].sort((a, b) => a.startedAt - b.startedAt);
  if (list.length === 0) return `${t('export.empty')}\n`;
  return list.map((s) => sessionMarkdown(s)).join('\n\n');
}

/** 文件名：`同传箱_<YYYY-MM-DD>_<场次默认名>.<ext>`（数据.md）。 */
export function historyFileName(s: HistorySessionExport, ext: string): string {
  return `${t('app.name')}_${localDate(s.startedAt)}_${sanitizeFilename(s.title)}.${ext}`;
}

/** 当天全部的文件名：`同传箱_<YYYY-MM-DD>_当天全部.md`。 */
export function dayFileName(ms: number): string {
  return `${t('app.name')}_${localDate(ms)}_${t('history.export.day_all_name')}.md`;
}

export type HistoryExportKind = 'md' | 'txt' | 'srt' | 'day' | 'json';

export interface HistoryExportFile {
  filename: string;
  mime: string;
  content: string;
}

const MIME = {
  md: 'text/markdown;charset=utf-8',
  txt: 'text/plain;charset=utf-8',
  srt: 'application/x-subrip;charset=utf-8',
  json: 'application/json;charset=utf-8',
} as const;

/**
 * 这场的 JSON（票 17）：显式写出每句的 `scheme/provider/mode`，不依赖「缺省=本地」的隐式约定。
 * 旧记录（没有这些字段）照常导出，补 `scheme:"local"`、供应商/模式为 `null`，不报错。
 * 字段形状稳定，供二次处理；不含音频、凭据与设置。
 */
export function sessionJson(s: HistorySessionExport): string {
  const doc = {
    app: t('app.name'),
    title: oneLine(s.title) || t('export.title.transcript'),
    started_at: s.startedAt,
    ended_at: s.endedAt,
    // 票 72：中断事实写进导出，不只在界面里看得到。
    status: s.status,
    ended_reason: s.endedReason ?? null,
    last_alive_at: s.lastAliveAt ?? null,
    facts: sessionFacts(factInput(s)).map(sessionFactJson),
    summary: (s.summary ?? '').trim() || null,
    lines: sorted(s.lines).map((l) => ({
      id: l.id,
      ts: l.ts,
      time: formatClock(l.ts - s.startedAt),
      chain: l.chain,
      speaker: l.speaker,
      speaker_source: l.speakerSource ?? 'guess',
      speaker_label: l.speakerLabel ?? null,
      // 票 17：逐句各是各的，不按会话取众数。
      scheme: l.scheme === 'cloud' ? 'cloud' : 'local',
      provider: l.scheme === 'cloud' ? (l.provider ?? null) : null,
      mode: l.scheme === 'cloud' ? (l.mode ?? null) : null,
      raw: l.raw,
      translated: l.translated,
      edited: l.edited === true,
      cancelled: l.cancelled === true,
      undone: l.undone === true,
    })),
  };
  return `${JSON.stringify(doc, null, 2)}\n`;
}

export function buildHistoryExport(
  kind: HistoryExportKind,
  session: HistorySessionExport,
  daySessions: HistorySessionExport[] = [],
): HistoryExportFile {
  switch (kind) {
    case 'md':
      return { filename: historyFileName(session, 'md'), mime: MIME.md, content: sessionMarkdown(session) };
    case 'txt':
      return { filename: historyFileName(session, 'txt'), mime: MIME.txt, content: sessionText(session) };
    case 'srt':
      return { filename: historyFileName(session, 'srt'), mime: MIME.srt, content: sessionSrt(session) };
    case 'day':
      return { filename: dayFileName(session.startedAt), mime: MIME.md, content: dayMarkdown(daySessions) };
    case 'json':
      return { filename: historyFileName(session, 'json'), mime: MIME.json, content: sessionJson(session) };
  }
}
