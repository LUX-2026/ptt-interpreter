import { describe, expect, it } from 'vitest';
import { DEFAULT_OVERLAY_CFG } from './config';
import { holdMs, readSeconds } from './timing';

const cfg = DEFAULT_OVERLAY_CFG;

describe('overlay 最短停留按阅读速度', () => {
  it('短句取下限 1.5 秒', () => {
    expect(holdMs('好的', cfg)).toBe(1500);
    expect(holdMs('OK', cfg)).toBe(1500);
  });
  it('中文 9 字/秒：36 字 = 4 秒', () => {
    expect(readSeconds('字'.repeat(36), 9, 17)).toBeCloseTo(4, 5);
    expect(holdMs('字'.repeat(36), cfg)).toBe(4000);
  });
  it('英文 17 字符/秒（空白不计）：85 字符 = 5 秒', () => {
    expect(holdMs('a'.repeat(85), cfg)).toBe(5000);
    expect(holdMs(`${'a'.repeat(40)} ${'b'.repeat(45)}`, cfg)).toBe(5000);
  });
  it('最长 7 秒封顶', () => {
    expect(holdMs('字'.repeat(500), cfg)).toBe(7000);
  });
  it('落后时压缩到一半', () => {
    expect(holdMs('字'.repeat(36), cfg, true)).toBe(2000);
    expect(holdMs('好', cfg, true)).toBe(750);
  });
  it('慢/正常/快（7/9/12）阅读速度随配置变化', () => {
    const text = '字'.repeat(36);
    expect(holdMs(text, { ...cfg, readCpsZh: 7 })).toBeGreaterThan(holdMs(text, cfg));
    expect(holdMs(text, { ...cfg, readCpsZh: 12 })).toBe(3000);
  });
  it('中英混排按各自速度累加', () => {
    expect(readSeconds('字'.repeat(9) + 'a'.repeat(17), 9, 17)).toBeCloseTo(2, 5);
  });
});
