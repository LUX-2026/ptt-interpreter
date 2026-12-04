/** 字幕排版常量与截断（T-0041 规则的先行实现：默认 2 行、约 26 字/行）。 */
export const DEFAULT_MAX_LINES = 2;
/** “约 26 字/行”按全角字计；全角/CJK 宽度记 2，半角记 1，故每行宽度预算为其 2 倍。 */
export const CHARS_PER_LINE = 26;
/** 每行显示宽度预算（半角单位）= 26 个全角字宽。 */
export const LINE_WIDTH = CHARS_PER_LINE * 2;
const ELLIPSIS = '…';

const WIDE =
  /[ᄀ-ᅟ⺀-〾ぁ-㏿㐀-䶿一-鿿ꀀ-꓏가-힣豈-﫿︰-﹯＀-｠￠-￦\u{1f300}-\u{1f64f}\u{1f680}-\u{1f6ff}\u{1f900}-\u{1f9ff}\u{20000}-\u{3fffd}]/u;

/** 按用户感知字符切分；无 Intl.Segmenter 时回落码点。 */
export function graphemes(s: string): string[] {
  const Seg = (Intl as unknown as { Segmenter?: new (l?: string, o?: object) => { segment(s: string): Iterable<{ segment: string }> } }).Segmenter;
  if (Seg) return Array.from(new Seg(undefined, { granularity: 'grapheme' }).segment(s), (x) => x.segment);
  return Array.from(s);
}

/** 单个字符簇的显示宽度：全角/CJK/emoji 记 2，其余记 1。 */
export function gWidth(g: string): number {
  return WIDE.test(g) || /\p{Extended_Pictographic}|\p{Regional_Indicator}/u.test(g) ? 2 : 1;
}

function wrapAll(text: string, width: number): string[] {
  const gs = graphemes(text.replace(/\s+/g, ' ').trim());
  // 词元：连续半角非空白 = 一个词；其余每个字符簇单独成元
  const tokens: string[][] = [];
  for (const g of gs) {
    const isWord = g !== ' ' && gWidth(g) === 1;
    const last = tokens[tokens.length - 1];
    if (isWord && last && last[0] !== ' ' && gWidth(last[0] ?? '') === 1) last.push(g);
    else tokens.push([g]);
  }
  const lines: string[] = [];
  let cur = '';
  let w = 0;
  const flush = () => {
    lines.push(cur.trimEnd());
    cur = '';
    w = 0;
  };
  for (const tok of tokens) {
    const tw = tok.reduce((a, g) => a + gWidth(g), 0);
    if (tok[0] === ' ') {
      if (w === 0) continue;
      if (w + 1 > width) flush();
      else {
        cur += ' ';
        w += 1;
      }
      continue;
    }
    if (w + tw > width && w > 0) flush();
    if (tw > width) {
      // 超长词强切
      for (const g of tok) {
        const gw = gWidth(g);
        if (w + gw > width) flush();
        cur += g;
        w += gw;
      }
    } else {
      cur += tok.join('');
      w += tw;
    }
  }
  if (cur.trim() !== '') flush();
  return lines;
}

/** 按显示宽度折成全部行（不截断；分页用）。perLine 以全角字计。 */
export function wrapLines(text: string, perLine = CHARS_PER_LINE): string[] {
  return wrapAll(text, Math.max(2, perLine * 2));
}

/**
 * 按显示宽度折行（全角记 2、半角记 1，每行预算 LINE_WIDTH），不拆代理对/ZWJ emoji/国旗/组合字符，
 * 英文优先按词断行；返回至多 maxLines 行并保留最新内容，被截断时首行以省略号开头。
 */
export function wrapSubtitle(
  text: string,
  maxLines = DEFAULT_MAX_LINES,
  perLine = CHARS_PER_LINE,
): string[] {
  const width = Math.max(2, perLine * 2);
  const all = wrapAll(text, width);
  const keep = Math.max(1, maxLines);
  if (all.length <= keep) return all;
  const out = all.slice(-keep);
  // 首行前加省略号，必要时从末尾裁掉字符簇以不超宽
  const gs = graphemes(out[0] ?? '');
  let tw = gs.reduce((a, g) => a + gWidth(g), 0);
  while (gs.length > 0 && tw + 1 > width) tw -= gWidth(gs.pop() as string);
  out[0] = ELLIPSIS + gs.join('');
  return out;
}

/** 状态点：与链路状态对应的颜色/可访问文案。 */
export type DotState = 'idle' | 'listening' | 'busy' | 'error';
