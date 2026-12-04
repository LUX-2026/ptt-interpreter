import { describe, expect, it } from 'vitest';
import { cn, formatDuration } from './utils';

describe('formatDuration', () => {
  it('格式化分秒', () => {
    expect(formatDuration(0)).toBe('0:00');
    expect(formatDuration(65_000)).toBe('1:05');
    expect(formatDuration(3_599_999)).toBe('59:59');
  });
  it('负数按 0', () => {
    expect(formatDuration(-5)).toBe('0:00');
  });
});

describe('cn', () => {
  it('合并并去重冲突的 tailwind 类', () => {
    expect(cn('p-2', 'p-4')).toBe('p-4');
    expect(cn('px-2 py-1', 'p-4')).toBe('p-4');
    expect(cn('text-red-500', 'text-blue-500')).toBe('text-blue-500');
    expect(cn('p-2', { 'p-8': true })).toBe('p-8');
    const off = Math.random() > 2;
    expect(cn('a', off && 'b', 'c')).toBe('a c');
  });
});
