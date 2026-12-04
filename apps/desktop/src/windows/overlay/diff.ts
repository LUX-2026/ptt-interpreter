/**
 * 草稿→定稿差异重绘（T-0041）：把文本维护成一串“稳定块”。更新时只保留与新文本公共前缀内的块，
 * 前缀之后的部分重建为新块；稳定块的 id 不变，Svelte 用 id 作 key 即不会重绘其 DOM 节点。
 * 以字符簇为单位，不拆 emoji/组合字符。
 */
import { graphemes } from './subtitle';

export interface Seg {
  id: number;
  text: string;
}

export class SegmentList {
  private segs: Seg[] = [];
  private nextId = 1;
  private cur: string[] = [];

  /** 当前完整文本。 */
  get text(): string {
    return this.segs.map((s) => s.text).join('');
  }

  /** 更新为 `text`，返回新的块列表（公共前缀内的块沿用原 id 与对象文本）。 */
  update(text: string): Seg[] {
    const next = graphemes(text);
    let common = 0;
    const lim = Math.min(this.cur.length, next.length);
    while (common < lim && this.cur[common] === next[common]) common++;

    // 保留完整落在公共前缀内的块；跨过边界的块截短（保留原 id，文本变短）
    const kept: Seg[] = [];
    let pos = 0;
    for (const s of this.segs) {
      const n = graphemes(s.text).length;
      if (pos + n <= common) {
        kept.push(s);
        pos += n;
      } else {
        const keep = common - pos;
        if (keep > 0) kept.push({ id: s.id, text: graphemes(s.text).slice(0, keep).join('') });
        break;
      }
    }
    const tail = next.slice(common).join('');
    if (tail !== '') kept.push({ id: this.nextId++, text: tail });
    this.segs = kept;
    this.cur = next;
    return kept;
  }

  reset(): void {
    this.segs = [];
    this.cur = [];
  }
}
