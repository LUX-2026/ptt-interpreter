// 历史搜索（UI设计 §8.2）：按关键词（空格分词，全部命中）、说话人、日期范围筛选逐句记录。纯函数。
// 暂在前端对已载入的会话做；跨会话全文检索走后端（待 ipc 登记的 utterances_search，见 spec/ipc.md）。
import type { TranscriptLine } from './transcript';

export interface HistoryFilter {
  query?: string;
  /** 说话人显示名集合；空/缺省=不筛。 */
  speakers?: string[];
  /** 起止时间（unix ms，含端点）。 */
  fromMs?: number;
  toMs?: number;
  /** 搜索是否包含原文，默认包含。 */
  includeRaw?: boolean;
}

/** 统一比较口径：全角半角归一（NFKC）、大小写不敏感、空白折叠。 */
export function normalizeForSearch(s: string): string {
  return s.normalize('NFKC').toLowerCase().replace(/\s+/g, ' ').trim();
}

export function queryTokens(query: string): string[] {
  const n = normalizeForSearch(query);
  return n === '' ? [] : n.split(' ');
}

export function isFilterActive(f: HistoryFilter): boolean {
  return (
    queryTokens(f.query ?? '').length > 0 ||
    (f.speakers?.length ?? 0) > 0 ||
    f.fromMs !== undefined ||
    f.toMs !== undefined
  );
}

export function searchLines(lines: TranscriptLine[], f: HistoryFilter): TranscriptLine[] {
  const tokens = queryTokens(f.query ?? '');
  const speakers = new Set(f.speakers ?? []);
  const includeRaw = f.includeRaw ?? true;
  return lines.filter((l) => {
    if (speakers.size > 0 && !speakers.has(l.speaker)) return false;
    if (f.fromMs !== undefined && l.ts < f.fromMs) return false;
    if (f.toMs !== undefined && l.ts > f.toMs) return false;
    if (tokens.length === 0) return true;
    const hay = normalizeForSearch([l.translated ?? '', includeRaw ? l.raw : '', l.speaker].join(' '));
    return tokens.every((tk) => hay.includes(tk));
  });
}

export interface Part {
  text: string;
  hit: boolean;
}

/**
 * 把文本按关键词切成“命中/未命中”片段，供界面高亮。匹配按 NFKC 归一后的字符位置，
 * 仅当归一不改变长度（绝大多数文本）时才精确切分；否则整段当作未命中，避免切错位置。
 */
export function highlightParts(text: string, query: string): Part[] {
  const tokens = queryTokens(query);
  if (tokens.length === 0 || text === '') return [{ text, hit: false }];
  const norm = text.normalize('NFKC').toLowerCase();
  if (norm.length !== text.length) return [{ text, hit: false }];
  const hit: boolean[] = new Array<boolean>(text.length).fill(false);
  for (const tk of tokens) {
    let from = 0;
    for (;;) {
      const at = norm.indexOf(tk, from);
      if (at < 0) break;
      for (let i = at; i < at + tk.length; i++) hit[i] = true;
      from = at + Math.max(1, tk.length);
    }
  }
  const parts: Part[] = [];
  for (let i = 0; i < text.length; i++) {
    const h = hit[i] === true;
    const last = parts[parts.length - 1];
    if (last && last.hit === h) last.text += text[i];
    else parts.push({ text: text[i] ?? '', hit: h });
  }
  return parts;
}
