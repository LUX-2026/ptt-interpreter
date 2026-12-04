// 热词页的纯函数：校验、增删改、搜索、粘贴“原词=译法”、CSV 导入导出、拼音预览文案、会中一键加入。可单测，不依赖 Svelte。
import { t, tf } from '$lib/i18n';
import {
  MAX_HOTWORDS_PER_SIDE,
  MAX_TERM_CHARS,
  type Hotword,
  type ImportReport,
  type PinyinPreview,
  type TermError,
} from './types';

/** 去换行/制表、收敛空白（热词是单行词条）。 */
export function cleanText(s: string): string {
  return s.replace(/[\r\n\t]+/g, ' ').replace(/\s+/g, ' ').trim();
}

/** 判重用：全角半角统一、忽略大小写与首尾空白。 */
export function normTerm(s: string): string {
  return cleanText(s).normalize('NFKC').toLowerCase();
}

const len = (s: string) => [...s].length;

export interface ValidateOpts {
  /** 编辑某一行时排除它自己。 */
  ignoreIndex?: number;
  /** 新增时才检查数量上限。 */
  adding?: boolean;
}

export function validateTerm(list: readonly Hotword[], term: string, target?: string | null, o: ValidateOpts = {}): TermError | null {
  const c = cleanText(term);
  if (c === '') return 'empty';
  if (len(c) > MAX_TERM_CHARS) return 'too_long';
  if (target && len(cleanText(target)) > MAX_TERM_CHARS) return 'target_too_long';
  const n = normTerm(c);
  if (list.some((h, i) => i !== o.ignoreIndex && normTerm(h.term) === n)) return 'duplicate';
  if (o.adding && list.length >= MAX_HOTWORDS_PER_SIDE) return 'full';
  return null;
}

export function termErrorText(e: TermError): string {
  return t(`settings.hotwords.error.${e}` as const);
}

export interface EditResult {
  list: Hotword[];
  error: TermError | null;
}

function normalize(h: Hotword): Hotword {
  const target = h.target == null ? null : cleanText(h.target) || null;
  return { term: cleanText(h.term), target, note: h.note ? cleanText(h.note) : '', on: h.on ?? true };
}

export function addHotword(list: readonly Hotword[], h: Hotword): EditResult {
  const error = validateTerm(list, h.term, h.target, { adding: true });
  return error ? { list: [...list], error } : { list: [...list, normalize(h)], error: null };
}

export function updateHotword(list: readonly Hotword[], index: number, patch: Partial<Hotword>): EditResult {
  const cur = list[index];
  if (!cur) return { list: [...list], error: null };
  const next = { ...cur, ...patch };
  const error = validateTerm(list, next.term, next.target, { ignoreIndex: index });
  if (error) return { list: [...list], error };
  return { list: list.map((x, i) => (i === index ? normalize(next) : x)), error: null };
}

export function removeHotword(list: readonly Hotword[], index: number): Hotword[] {
  return list.filter((_, i) => i !== index);
}

/** 搜索：按空格分词，全部命中（原词/译法/备注，忽略大小写与全角半角）。返回带原下标的行，便于编辑。 */
export function filterHotwords(list: readonly Hotword[], query: string): { item: Hotword; index: number }[] {
  const tokens = normTerm(query).split(' ').filter(Boolean);
  const all = list.map((item, index) => ({ item, index }));
  if (tokens.length === 0) return all;
  return all.filter(({ item }) => {
    const hay = normTerm(`${item.term} ${item.target ?? ''} ${item.note ?? ''}`);
    return tokens.every((k) => hay.includes(k));
  });
}

/** 启用的原词（交给 ptt_asr::HotwordCorrector；总开关关闭时为空）。 */
export function activeTerms(list: readonly Hotword[], enabled = true): string[] {
  return enabled ? list.filter((h) => h.on !== false).map((h) => h.term) : [];
}

// ───────── 粘贴“原词=译法”（功能设计 §热词快速加入） ─────────

/** 每行一条：`原词=译法`（也认 ＝ → -> 制表符）；只有原词则译法留空。 */
export function parsePasted(text: string): Hotword[] {
  const out: Hotword[] = [];
  for (const line of text.split(/\r?\n/)) {
    const raw = line.trim();
    if (!raw) continue;
    const m = /^(.*?)(?:=|＝|→|->|\t)(.*)$/.exec(raw);
    const term = cleanText(m?.[1] ?? raw);
    const target = m ? cleanText(m[2] ?? '') : '';
    out.push({ term, target: target || null, note: '', on: true });
  }
  return out;
}

/** 批量并入：重复、过长、空的跳过；满了就停，汇总各类数量。 */
export function mergeImported(list: readonly Hotword[], entries: readonly Hotword[]): { list: Hotword[]; report: ImportReport } {
  let cur = [...list];
  const report: ImportReport = { added: 0, duplicate: 0, invalid: 0, full: 0 };
  for (const e of entries) {
    const r = addHotword(cur, e);
    if (!r.error) {
      cur = r.list;
      report.added += 1;
    } else if (r.error === 'duplicate') report.duplicate += 1;
    else if (r.error === 'full') report.full += 1;
    else report.invalid += 1;
  }
  return { list: cur, report };
}

export function importSummary(r: ImportReport): string {
  const parts = [tf('settings.hotwords.import.added', { n: String(r.added) })];
  if (r.duplicate) parts.push(tf('settings.hotwords.import.duplicate', { n: String(r.duplicate) }));
  if (r.invalid) parts.push(tf('settings.hotwords.import.invalid', { n: String(r.invalid) }));
  if (r.full) parts.push(tf('settings.hotwords.import.full', { n: String(r.full) }));
  return parts.join('，') + '。';
}

// ───────── CSV ─────────

export const CSV_HEADER = ['原词', '译法', '备注', '启用'] as const;
/** UTF-8 BOM（Excel 打开中文 CSV 不乱码）。 */
const BOM = String.fromCharCode(0xfeff);

/** 以 = + - @ 开头的单元格前加 `'`，避免被表格软件当公式执行；导入时去掉。 */
function csvCell(s: string): string {
  const safe = /^[=+\-@]/.test(s) ? `'${s}` : s;
  return /[",\r\n]/.test(safe) ? `"${safe.replace(/"/g, '""')}"` : safe;
}

export function toCsv(list: readonly Hotword[]): string {
  const rows = list.map((h) =>
    [h.term, h.target ?? '', h.note ?? '', h.on === false ? '否' : '是'].map(csvCell).join(','),
  );
  return BOM + [CSV_HEADER.join(','), ...rows].join('\r\n') + '\r\n';
}

/** 解析一份 CSV 文本为二维数组（支持引号、转义引号、引号内逗号与换行）。 */
export function parseCsvRows(text: string): string[][] {
  const src = text.startsWith(BOM) ? text.slice(1) : text;
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = '';
  let quoted = false;
  for (let i = 0; i < src.length; i++) {
    const ch = src[i];
    if (quoted) {
      if (ch === '"') {
        if (src[i + 1] === '"') {
          cell += '"';
          i++;
        } else quoted = false;
      } else cell += ch;
    } else if (ch === '"') quoted = true;
    else if (ch === ',') {
      row.push(cell);
      cell = '';
    } else if (ch === '\n' || ch === '\r') {
      if (ch === '\r' && src[i + 1] === '\n') i++;
      row.push(cell);
      cell = '';
      if (row.some((c) => c !== '')) rows.push(row);
      row = [];
    } else cell += ch;
  }
  row.push(cell);
  if (row.some((c) => c !== '')) rows.push(row);
  return rows;
}

const unCsvSafe = (s: string) => (/^'[=+\-@]/.test(s) ? s.slice(1) : s);

/** CSV → 热词（第一行是表头“原词/term”时跳过；启用列 是/否/1/0/true/false，缺省启用）。 */
export function parseCsv(text: string): Hotword[] {
  const rows = parseCsvRows(text);
  const first = rows[0]?.[0]?.trim().toLowerCase();
  const body = first === '原词' || first === 'term' ? rows.slice(1) : rows;
  return body.map((r) => {
    const on = (r[3] ?? '').trim().toLowerCase();
    return {
      term: cleanText(unCsvSafe(r[0] ?? '')),
      target: cleanText(unCsvSafe(r[1] ?? '')) || null,
      note: cleanText(unCsvSafe(r[2] ?? '')),
      on: !['否', '0', 'false', 'no', 'off'].includes(on),
    };
  });
}

// ───────── 拼音预览 / 会中一键加入 ─────────

/** “这个词会按什么拼音匹配”。未知字提示只做精确匹配；预览不可用返回空串。 */
export function pinyinLine(p: PinyinPreview | null): string {
  if (!p || p.syllables.length === 0) return '';
  const line = p.syllables.join(' ');
  return p.complete
    ? tf('settings.hotwords.pinyin', { py: line })
    : tf('settings.hotwords.pinyin_partial', { py: line });
}

/** 会中一键加入：选中文字 → 一条热词；默认加到“对方说”（字幕里选的是对方识别错的词）。 */
export function quickAddEntry(selected: string): Hotword {
  return { term: cleanText(selected), target: null, note: '', on: true };
}

export function quickAddMessage(error: TermError | null): string {
  return error === null ? t('settings.hotwords.quick.done') : error === 'duplicate' ? t('settings.hotwords.quick.exists') : termErrorText(error);
}

export function usageText(n: number): string {
  return tf('settings.hotwords.usage', { n: String(n), max: String(MAX_HOTWORDS_PER_SIDE) });
}
