// 逐句记录与纪要的导出（Markdown / 纯文本 / SRT），纯函数。
// 形状镜像 spec/db.sql 的 utterances（ts=定稿时间 unix ms）；待 export_session / get_session 的 bindings
// 生成后，TranscriptLine 应改为从 bindings 映射（此处手写镜像，不手改 bindings.ts）。
import { t } from '$lib/i18n';
import type { NameSource } from '$lib/speakers/naming';
import { estimateDurationMs, toSrt, type Cue, type SrtOptions } from './srt';

export interface TranscriptLine {
  id: number;
  /** 定稿时间，unix 毫秒。 */
  ts: number;
  chain: 'listen' | 'speak';
  /** 已解析成显示名（如“对方 A”“王经理”“我”）。 */
  speaker: string;
  /** 名字来源（票 26）：user / profile / guess（本场自动称呼）。导出 JSON 一并写出。 */
  speakerSource?: NameSource;
  raw: string;
  translated: string | null;
  edited?: boolean;
  /** 首次译文编辑前的机器译文（ADR-0021，票 11）；从未编辑为 null/缺省。 */
  originalTranslated?: string | null;
  /** 最近一次译文编辑的 unix ms（票 11）；从未编辑为 null/缺省。 */
  editedAt?: number | null;
  cancelled?: boolean;
  /** 撤回窗口内撤回（同时 `cancelled`）：历史页显示「已撤回」。 */
  undone?: boolean;
  /** 说话人行 id 与标签（`spkN`/`me`/`unknown`）：界面画彩色字母标签、改归属用；导出不用。 */
  speakerId?: number | null;
  speakerLabel?: string;
  /** 票 17：这一句由哪条腿产出。旧记录/缺省按本地解释（`undefined` 视为 `local`）。 */
  scheme?: 'local' | 'cloud';
  /** `scheme=cloud` 时的供应商（`gemini`/`doubao`）。 */
  provider?: string | null;
  /** `scheme=cloud` 时的供应商内模式（`translate`/`live`/`s2s`/`s2t`）。 */
  mode?: string | null;
  /** N-701：面向界面的「经由」，与 `scheme` 同值（`local`/`cloud`）；缺省按本地解释。 */
  via?: 'local' | 'cloud';
  /** N-701：发言写入虚拟麦克风失败；旧记录/缺省为 false。 */
  send_failed?: boolean;
}

export interface TranscriptOptions {
  /** 是否含原文。 */
  includeRaw: boolean;
  /** 会话开始时间（unix 毫秒），时间轴相对它计算。 */
  sessionStartMs: number;
  title?: string;
}

export type ExportFormat = 'md' | 'txt' | 'srt';

const oneLine = (s: string) => s.split(/\s+/).filter(Boolean).join(' ');

/** `HH:MM:SS`（相对会话开始，不足 0 归 0，≥100 小时不截断）。 */
export function formatClock(ms: number): string {
  const total = Number.isFinite(ms) ? Math.max(0, Math.floor(ms / 1000)) : 0;
  const p = (n: number) => String(n).padStart(2, '0');
  return `${p(Math.floor(total / 3600))}:${p(Math.floor((total % 3600) / 60))}:${p(total % 60)}`;
}

function sortedLines(lines: TranscriptLine[]): TranscriptLine[] {
  return lines.map((l, i) => ({ l, i })).sort((a, b) => a.l.ts - b.l.ts || a.i - b.i).map((x) => x.l);
}

function marks(l: TranscriptLine): string {
  const out: string[] = [];
  if (l.edited) out.push(t('export.mark.edited'));
  if (l.cancelled) out.push(t('export.mark.cancelled'));
  return out.length ? `（${out.join('、')}）` : '';
}

/** 主文：优先译文；译文缺失（待补）时用原文。 */
function mainText(l: TranscriptLine): string {
  return oneLine(l.translated ?? '') || oneLine(l.raw);
}

export function transcriptToText(lines: TranscriptLine[], o: TranscriptOptions): string {
  const rows = sortedLines(lines).map((l) => {
    const head = `[${formatClock(l.ts - o.sessionStartMs)}] ${l.speaker}：${mainText(l)}${marks(l)}`;
    const raw = oneLine(l.raw);
    return o.includeRaw && l.translated && raw ? `${head}\n    ${raw}` : head;
  });
  return rows.length ? `${rows.join('\n')}\n` : `${t('export.empty')}\n`;
}

/**
 * Markdown 转义（仅转录导出；纪要导出与 Rust `ptt_minutes::export` 逐字一致，不走这里）：
 * 对 `\ * _ ` [ ] # > < ~ |` 加反斜杠（CommonMark 允许转义任意 ASCII 标点），
 * 使说话人名/正文里的这些字符不会变成加粗、标题、链接、引用或 HTML。内容已被 oneLine 折成一行。
 */
export function escapeMd(s: string): string {
  return s.replace(/[\\*_`[\]#><~|]/g, (c) => `\\${c}`);
}

export function transcriptToMarkdown(lines: TranscriptLine[], o: TranscriptOptions): string {
  const title = escapeMd(oneLine(o.title ?? '')) || t('export.title.transcript');
  const rows = sortedLines(lines).map((l) => {
    const head = `- **[${formatClock(l.ts - o.sessionStartMs)}] ${escapeMd(oneLine(l.speaker))}**：${escapeMd(mainText(l))}${marks(l)}`;
    const raw = oneLine(l.raw);
    return o.includeRaw && l.translated && raw ? `${head}\n  > ${escapeMd(raw)}` : head;
  });
  return `# ${title}\n\n${rows.length ? rows.join('\n') : t('export.empty')}\n`;
}

/** 每句一条 cue：开始=定稿时间（相对会话开始），结束=下一句开始或按字数估算。取消的发言不进 SRT。 */
export function transcriptToCues(lines: TranscriptLine[], o: TranscriptOptions): Cue[] {
  const live = sortedLines(lines).filter((l) => !l.cancelled && mainText(l) !== '');
  return live.map((l, i) => {
    const start = Math.max(0, l.ts - o.sessionStartMs);
    const body = mainText(l);
    const raw = oneLine(l.raw);
    const text = [`${l.speaker}：${body}`, o.includeRaw && l.translated && raw ? raw : ''].filter(Boolean).join('\n');
    const next = live[i + 1];
    const nextStart = next ? Math.max(0, next.ts - o.sessionStartMs) : undefined;
    const est = start + estimateDurationMs(text);
    const end = nextStart !== undefined && nextStart > start ? Math.min(est, nextStart) : est;
    return { startMs: start, endMs: end, text };
  });
}

export function transcriptToSrt(lines: TranscriptLine[], o: TranscriptOptions, srt?: SrtOptions): string {
  return toSrt(transcriptToCues(lines, o), srt);
}

export interface ExportFile {
  filename: string;
  mime: string;
  content: string;
}

const MIME: Record<ExportFormat, string> = {
  md: 'text/markdown;charset=utf-8',
  txt: 'text/plain;charset=utf-8',
  srt: 'application/x-subrip;charset=utf-8',
};

/** 文件名清理：去掉路径分隔符与不允许的字符，限长，空则用默认名。 */
export function sanitizeFilename(name: string, fallback = t('export.title.transcript')): string {
  // eslint-disable-next-line no-control-regex
  const cleaned = name.replace(/[\\/:*?"<>|\u0000-\u001f]/g, ' ').replace(/\s+/g, ' ').trim().replace(/^\.+|\.+$/g, '');
  const limited = [...cleaned].slice(0, 60).join('').trim();
  return limited || fallback;
}

export function buildTranscriptExport(format: ExportFormat, lines: TranscriptLine[], o: TranscriptOptions): ExportFile {
  const stamp = new Date(Number.isFinite(o.sessionStartMs) ? o.sessionStartMs : 0).toISOString().slice(0, 10);
  const base = `${sanitizeFilename(o.title ?? '')}-${stamp}`;
  const content =
    format === 'srt' ? transcriptToSrt(lines, o) : format === 'md' ? transcriptToMarkdown(lines, o) : transcriptToText(lines, o);
  return { filename: `${base}.${format}`, mime: MIME[format], content };
}
