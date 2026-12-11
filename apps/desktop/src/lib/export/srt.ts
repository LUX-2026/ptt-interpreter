// SRT 字幕导出（纯函数）。格式：序号 / `HH:MM:SS,mmm --> HH:MM:SS,mmm` / 文本行 / 空行。
// 处理的边界：跨小时与 ≥100 小时、毫秒四舍五入进位（59999.6ms → 00:01:00,000）、负数/NaN/Infinity 归 0、
// 空文本整条丢弃并重新连续编号、超长行按显示宽度折行（CJK 宽 2）、超过行数上限的拆成相邻多条（按字数分摊时间）、
// 文本里的空行（会让播放器误判为条目结束）与 `-->` 被清理。

export interface Cue {
  startMs: number;
  endMs: number;
  text: string;
}

export interface SrtOptions {
  /** 每行最大显示宽度（半角=1，全角/CJK=2）。默认 52（约 26 个汉字，与字幕窗一致）。 */
  maxLineWidth?: number;
  /** 每条最多几行，超出则拆成多条。默认 2。 */
  maxLines?: number;
  /** 结束时间不晚于开始时的兜底时长（毫秒）。 */
  fallbackDurationMs?: number;
}

export const SRT_MAX_LINE_WIDTH = 52;
export const SRT_MAX_LINES = 2;
/** 每个显示宽度单位给多少毫秒、以及上下限：自拟初值（约每秒 11 个宽度单位≈5.5 个汉字），待实测调整。 */
export const MS_PER_WIDTH_UNIT = 90;
export const MIN_CUE_MS = 1200;
export const MAX_CUE_MS = 7000;
/** 功能设计 §18：相邻 cue 的最小间隔（毫秒）与单条最短时长（毫秒，放得下时保证）。 */
export const MIN_GAP_MS = 80;
export const MIN_CUE_MS_HARD = 1000;

const pad = (n: number, w: number) => String(n).padStart(w, '0');

/** 毫秒 → `HH:MM:SS,mmm`。非有限数与负数归 0；小数毫秒四舍五入后进位。 */
export function formatSrtTime(ms: number): string {
  const total = Number.isFinite(ms) ? Math.max(0, Math.round(ms)) : 0;
  const h = Math.floor(total / 3_600_000);
  const m = Math.floor((total % 3_600_000) / 60_000);
  const s = Math.floor((total % 60_000) / 1000);
  return `${pad(h, 2)}:${pad(m, 2)}:${pad(s, 2)},${pad(total % 1000, 3)}`;
}

function isWide(ch: string): boolean {
  const c = ch.codePointAt(0) ?? 0;
  return (
    (c >= 0x1100 && c <= 0x115f) ||
    (c >= 0x2e80 && c <= 0xa4cf) ||
    (c >= 0xac00 && c <= 0xd7a3) ||
    (c >= 0xf900 && c <= 0xfaff) ||
    (c >= 0xfe30 && c <= 0xfe6f) ||
    (c >= 0xff00 && c <= 0xff60) ||
    (c >= 0xffe0 && c <= 0xffe6) ||
    (c >= 0x20000 && c <= 0x3fffd)
  );
}

export function displayWidth(s: string): number {
  let w = 0;
  for (const ch of s) w += isWide(ch) ? 2 : 1;
  return w;
}

/** 按显示宽度折行：英文优先在空格处断，没有空格的超长词硬切；中文逐字可断。 */
export function wrapLine(line: string, maxWidth: number): string[] {
  const max = Math.max(2, Math.floor(maxWidth));
  const out: string[] = [];
  let cur = '';
  let curW = 0;
  let lastSpace = -1;
  for (const ch of line) {
    const w = isWide(ch) ? 2 : 1;
    if (ch === ' ' && cur === '') continue;
    if (curW + w > max) {
      if (ch === ' ') {
        out.push(cur.trimEnd());
        cur = '';
        curW = 0;
        lastSpace = -1;
        continue;
      }
      if (lastSpace > 0 && !isWide(ch)) {
        out.push(cur.slice(0, lastSpace).trimEnd());
        cur = cur.slice(lastSpace + 1);
        curW = displayWidth(cur);
      } else {
        out.push(cur);
        cur = '';
        curW = 0;
      }
      lastSpace = -1;
    }
    if (ch === ' ') lastSpace = cur.length;
    cur += ch;
    curW += w;
  }
  if (cur.trim() !== '') out.push(cur.trimEnd());
  return out;
}

/** 清理并折行：去掉空行与 `-->`，每行 trim，再按宽度折行。 */
export function wrapCueText(text: string, maxWidth: number): string[] {
  const lines: string[] = [];
  for (const raw of text.replace(/-->/g, '→').split(/\r\n|\r|\n/)) {
    const line = raw.replace(/\s+/g, ' ').trim();
    if (line === '') continue;
    lines.push(...wrapLine(line, maxWidth));
  }
  return lines;
}

/** 按文字量估一个展示时长（用于没有结束时间时）。 */
export function estimateDurationMs(text: string): number {
  return Math.min(MAX_CUE_MS, Math.max(MIN_CUE_MS, displayWidth(text) * MS_PER_WIDTH_UNIT));
}

interface PreparedCue {
  startMs: number;
  endMs: number;
  lines: string[];
}

function normalizeTime(ms: number): number {
  return Number.isFinite(ms) ? Math.max(0, Math.round(ms)) : 0;
}

/** 把 cue 列表变成合法 SRT 文本；无有效条目返回空字符串。 */
export function toSrt(cues: Cue[], opts: SrtOptions = {}): string {
  const maxWidth = opts.maxLineWidth ?? SRT_MAX_LINE_WIDTH;
  const maxLines = Math.max(1, Math.floor(opts.maxLines ?? SRT_MAX_LINES));
  const fallback = opts.fallbackDurationMs;

  const sorted = cues
    .map((c, i) => ({ c, i }))
    .sort((a, b) => normalizeTime(a.c.startMs) - normalizeTime(b.c.startMs) || a.i - b.i)
    .map((x) => x.c);

  const prepared: PreparedCue[] = [];
  for (let i = 0; i < sorted.length; i++) {
    const cue = sorted[i];
    if (!cue) continue;
    const lines = wrapCueText(cue.text, maxWidth);
    if (lines.length === 0) continue; // 空文本：丢弃
    const start = normalizeTime(cue.startMs);
    let end = normalizeTime(cue.endMs);
    if (end <= start) end = start + (fallback ?? estimateDurationMs(lines.join('')));
    // 下一条“有内容的”cue 的开始（空文本 cue 会被丢弃，不参与截断；与本条同刻开始的也不算）。
    const nextStart = sorted
      .slice(i + 1)
      .filter((n) => wrapCueText(n.text, maxWidth).length > 0)
      .map((n) => normalizeTime(n.startMs))
      .find((s) => s > start);
    if (nextStart !== undefined) {
      // 功能设计 §18：相邻 cue 间隔 ≥ MIN_GAP_MS，且每条 ≥ MIN_CUE_MS_HARD。
      // 先截到“下一条开始 − 间隔”，不足 1 秒则在该上限内尽量延长。
      // 取舍：下一条开始离本条不足 1 秒+间隔时放不下，则以“间隔”优先，时长可 <1 秒；
      // 连间隔都放不下（下一条开始距本条 ≤ MIN_GAP_MS+1ms）时只保证时长为正且不越过下一条开始。
      const cap = nextStart - MIN_GAP_MS;
      if (end > cap) end = cap;
      if (end - start < MIN_CUE_MS_HARD) end = Math.min(start + MIN_CUE_MS_HARD, cap);
      if (end <= start) end = Math.min(start + 1, nextStart);
      if (end <= start) end = start + 1;
    } else if (end - start < MIN_CUE_MS_HARD) {
      end = start + MIN_CUE_MS_HARD;
    }

    if (lines.length <= maxLines) {
      prepared.push({ startMs: start, endMs: end, lines });
      continue;
    }
    const chunks: string[][] = [];
    for (let k = 0; k < lines.length; k += maxLines) chunks.push(lines.slice(k, k + maxLines));
    // 极端：时长连每块 1ms 都分不够时，只能越过 end（块数毫秒），保证每块时长为正。
    if (end - start < chunks.length) end = start + chunks.length;
    const widths = chunks.map((ch) => Math.max(1, displayWidth(ch.join(''))));
    const totalW = widths.reduce((a, b) => a + b, 0);
    let t0 = start;
    let acc = 0;
    chunks.forEach((ch, k) => {
      acc += widths[k] ?? 1;
      const isLast = k === chunks.length - 1;
      let t1 = isLast ? end : start + Math.round(((end - start) * acc) / totalW);
      // 每块至少 1ms 且不越过 end：给后面每块各留 1ms。
      if (!isLast) t1 = Math.min(Math.max(t1, t0 + 1), end - (chunks.length - 1 - k));
      prepared.push({ startMs: t0, endMs: t1, lines: ch });
      t0 = t1;
    });
  }

  return prepared
    .map((p, i) => `${i + 1}\n${formatSrtTime(p.startMs)} --> ${formatSrtTime(p.endMs)}\n${p.lines.join('\n')}\n`)
    .join('\n');
}
