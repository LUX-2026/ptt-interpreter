// 票 10：自研 tab / radiogroup 的方向键走位（ARIA APG）——前后循环、Home/End、跳过 disabled。
import { describe, expect, it } from 'vitest';
import { rovingIndex } from './roving';

describe('rovingIndex', () => {
  const none = [false, false, false] as const;

  it('水平组：←/→ 前后循环，Home/End 到首尾；↑/↓ 不处理', () => {
    expect(rovingIndex('ArrowRight', 0, none, 'horizontal')).toBe(1);
    expect(rovingIndex('ArrowRight', 2, none, 'horizontal')).toBe(0);
    expect(rovingIndex('ArrowLeft', 0, none, 'horizontal')).toBe(2);
    expect(rovingIndex('Home', 2, none, 'horizontal')).toBe(0);
    expect(rovingIndex('End', 0, none, 'horizontal')).toBe(2);
    expect(rovingIndex('ArrowDown', 0, none, 'horizontal')).toBeNull();
    expect(rovingIndex('ArrowUp', 0, none, 'horizontal')).toBeNull();
  });

  it('垂直组：↑/↓ 前后循环；←/→ 不处理', () => {
    expect(rovingIndex('ArrowDown', 0, none, 'vertical')).toBe(1);
    expect(rovingIndex('ArrowDown', 2, none, 'vertical')).toBe(0);
    expect(rovingIndex('ArrowUp', 0, none, 'vertical')).toBe(2);
    expect(rovingIndex('ArrowRight', 0, none, 'vertical')).toBeNull();
  });

  it('跳过 disabled；全禁用返回 null；无选中（-1）从首/尾进入', () => {
    expect(rovingIndex('ArrowRight', 0, [false, true, false], 'horizontal')).toBe(2);
    expect(rovingIndex('ArrowLeft', 2, [false, true, false], 'horizontal')).toBe(0);
    expect(rovingIndex('Home', 2, [true, true, false], 'horizontal')).toBe(2);
    expect(rovingIndex('End', 0, [false, true, true], 'horizontal')).toBe(0);
    expect(rovingIndex('ArrowRight', 0, [true, true, true], 'horizontal')).toBeNull();
    expect(rovingIndex('ArrowRight', -1, none, 'horizontal')).toBe(0);
    expect(rovingIndex('ArrowLeft', -1, none, 'horizontal')).toBe(2);
  });
});
