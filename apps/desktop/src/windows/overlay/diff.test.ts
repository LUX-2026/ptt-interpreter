import { describe, expect, it } from 'vitest';
import { SegmentList } from './diff';

describe('overlay 草稿→定稿差异重绘（SegmentList）', () => {
  it('追加：已有块 id 与文本不变，只新增一个块', () => {
    const l = new SegmentList();
    const a = l.update('Hello wor');
    const b = l.update('Hello world, nice');
    expect(b[0]).toEqual(a[0]);
    expect(b).toHaveLength(2);
    expect(b[1]?.text).toBe('ld, nice');
    expect(l.text).toBe('Hello world, nice');
  });
  it('尾部被替换：公共前缀内的块原样保留，仅差异段是新块', () => {
    const l = new SegmentList();
    l.update('大家好，');
    const draft = l.update('大家好，我们开始吧');
    const fin = l.update('大家好，我们开会吧！');
    expect(fin[0]).toEqual(draft[0]); // 稳定前缀块不动
    expect(l.text).toBe('大家好，我们开会吧！');
    const stable = fin[0]?.text ?? '';
    expect(stable.startsWith('大家好，')).toBe(true);
  });
  it('相同文本：返回同样的块 id，无任何新块', () => {
    const l = new SegmentList();
    const a = l.update('same');
    const b = l.update('same');
    expect(b.map((s) => s.id)).toEqual(a.map((s) => s.id));
  });
  it('完全不同：全部重建；回退到更短前缀时截短边界块', () => {
    const l = new SegmentList();
    const a = l.update('abcdef');
    const b = l.update('xyz');
    expect(b.some((s) => a.map((x) => x.id).includes(s.id))).toBe(false);
    const c = l.update('xy');
    expect(l.text).toBe('xy');
    expect(c).toHaveLength(1);
    expect(c[0]?.id).toBe(b[0]?.id);
  });
  it('不拆 emoji/组合字符', () => {
    const l = new SegmentList();
    l.update('a👨‍👩‍👧‍👦');
    l.update('a👨‍👩‍👧‍👦b');
    expect(l.text).toBe('a👨‍👩‍👧‍👦b');
    l.update('a👨');
    expect(l.text).toBe('a👨');
  });
  it('空串得到空列表；reset 清空', () => {
    const l = new SegmentList();
    expect(l.update('')).toEqual([]);
    l.update('x');
    l.reset();
    expect(l.text).toBe('');
  });
});
