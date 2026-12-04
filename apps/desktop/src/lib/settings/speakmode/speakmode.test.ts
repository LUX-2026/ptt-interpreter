import { describe, expect, it } from 'vitest';
import { clampConfirm, modeOf } from './logic';

describe('speakmode logic', () => {
  it('取值归一与秒数范围', () => {
    expect(modeOf({ mode: 'auto', auto_confirm_s: 0 })).toBe('auto');
    expect(modeOf({ mode: 'zzz', auto_confirm_s: 0 })).toBe('hold');
    expect(clampConfirm(0.1)).toBe(0.5);
    expect(clampConfirm(9)).toBe(5);
    expect(clampConfirm(Number.NaN)).toBe(1.5);
    expect(clampConfirm(2.26)).toBe(2.3);
  });
});
