import { describe, expect, it } from 'vitest';
import { CONT_MARK, paginate } from './paging';
import { LINE_WIDTH, gWidth, graphemes } from './subtitle';

const width = (s: string) => graphemes(s).reduce((a, g) => a + gWidth(g), 0);

describe('overlay 超长独白分页与续行标记', () => {
  it('短文本一页，无标记', () => {
    const p = paginate('你好，世界');
    expect(p).toHaveLength(1);
    expect(p[0]).toMatchObject({ more: false, continued: false, index: 0, total: 1 });
    expect(p[0]?.lines).toEqual(['你好，世界']);
  });
  it('恰好两行仍一页', () => {
    const p = paginate('甲'.repeat(52));
    expect(p).toHaveLength(1);
    expect(p[0]?.lines).toHaveLength(2);
  });
  it('超过两行分页：每页至多 pageLines 行，非末页行尾带 …，续页行首带 …', () => {
    const p = paginate('字'.repeat(26 * 5), 26, 2);
    expect(p.length).toBeGreaterThanOrEqual(3);
    for (const [i, pg] of p.entries()) {
      expect(pg.lines.length).toBeLessThanOrEqual(2);
      expect(pg.more).toBe(i < p.length - 1);
      expect(pg.continued).toBe(i > 0);
      if (pg.more) expect(pg.lines[pg.lines.length - 1]?.endsWith(CONT_MARK)).toBe(true);
      else expect(pg.lines[pg.lines.length - 1]?.endsWith(CONT_MARK)).toBe(false);
      if (pg.continued) expect(pg.lines[0]?.startsWith(CONT_MARK)).toBe(true);
      else expect(pg.lines[0]?.startsWith(CONT_MARK)).toBe(false);
    }
  });
  it('分页不丢字、不超宽（标记已计入宽度预算）', () => {
    const text = '大家好，今天我们来讨论一下第三季度的销售情况以及下一步的计划安排。'.repeat(6);
    const p = paginate(text, 26, 2);
    expect(p.length).toBeGreaterThan(1);
    expect(p.map((x) => x.plain).join('')).toBe(text.replace(/\s+/g, ' ').trim());
    for (const pg of p) for (const l of pg.lines) expect(width(l)).toBeLessThanOrEqual(LINE_WIDTH);
  });
  it('英文长独白按词分页且不丢词', () => {
    const text = Array.from({ length: 60 }, (_, i) => `word${i}`).join(' ');
    const p = paginate(text, 26, 2);
    expect(p.length).toBeGreaterThan(1);
    const rebuilt = p.flatMap((x) => x.plain.split(' ')).filter(Boolean);
    expect(rebuilt.join('')).toBe(text.split(' ').join(''));
  });
  it('pageLines=3 时每页至多 3 行；空串无页', () => {
    const p = paginate('字'.repeat(26 * 8), 26, 3);
    for (const pg of p) expect(pg.lines.length).toBeLessThanOrEqual(3);
    expect(paginate('')).toEqual([]);
  });
});
