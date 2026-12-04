/** 超长独白分页与续行标记（T-0041）：每页 `pageLines` 行；非末页行尾加“…”，续页行首加“…”。 */
import { CHARS_PER_LINE, DEFAULT_MAX_LINES, gWidth, graphemes, wrapLines } from './subtitle';

export const CONT_MARK = '…';

export interface Page {
  /** 已含续行标记的行。 */
  lines: string[];
  /** 不含续行标记的纯文本（用于计时）。 */
  plain: string;
  index: number;
  total: number;
  /** 后面还有页（本页行尾带标记）。 */
  more: boolean;
  /** 前面有页（本页行首带标记）。 */
  continued: boolean;
}

/** 在宽度预算内给行尾加标记：必要时从末尾裁字符簇腾出位置。 */
export function withTrailingMark(line: string, budget: number): string {
  const gs = graphemes(line);
  let w = gs.reduce((a, g) => a + gWidth(g), 0);
  while (gs.length > 0 && w + gWidth(CONT_MARK) > budget) w -= gWidth(gs.pop() as string);
  return gs.join('') + CONT_MARK;
}

function withLeadingMark(line: string, budget: number): string {
  const gs = graphemes(line);
  let w = gs.reduce((a, g) => a + gWidth(g), 0);
  while (gs.length > 0 && w + gWidth(CONT_MARK) > budget) w -= gWidth(gs.shift() as string);
  return CONT_MARK + gs.join('');
}

/**
 * 把文本折行后按 `pageLines` 行一页切分。标记会占用本行宽度，因此被挤掉的字符不会丢：
 * 这里选择“标记另占半行预算”的做法——折行时对有分页的文本预留 1 个全角宽度，保证任何字符都不被裁掉。
 */
export function paginate(
  text: string,
  perLine = CHARS_PER_LINE,
  pageLines = DEFAULT_MAX_LINES,
): Page[] {
  const per = Math.max(1, pageLines);
  const plainLines = wrapLines(text, perLine);
  if (plainLines.length === 0) return [];
  if (plainLines.length <= per) {
    return [
      { lines: plainLines, plain: plainLines.join(''), index: 0, total: 1, more: false, continued: false },
    ];
  }
  // 需要分页：每行预留 1 个全角宽度给续行标记，重新折行，保证不裁字
  const narrow = wrapLines(text, Math.max(1, perLine - 1));
  const budget = Math.max(2, perLine * 2);
  const chunks: string[][] = [];
  for (let i = 0; i < narrow.length; i += per) chunks.push(narrow.slice(i, i + per));
  return chunks.map((c, i) => {
    const more = i < chunks.length - 1;
    const continued = i > 0;
    const lines = c.slice();
    if (continued && lines.length > 0) lines[0] = withLeadingMark(lines[0] as string, budget);
    if (more && lines.length > 0) {
      const last = lines.length - 1;
      lines[last] = withTrailingMark(lines[last] as string, budget);
    }
    return { lines, plain: c.join(''), index: i, total: chunks.length, more, continued };
  });
}
