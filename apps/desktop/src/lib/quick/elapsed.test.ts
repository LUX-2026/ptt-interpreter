import { describe, expect, it } from 'vitest';
import { meetingStartedAt } from './elapsed';

describe('会议计时基准', () => {
  it('后端给了已进行秒数：以它为准，重开窗口不归零', () => {
    expect(meetingStartedAt(100_000, 90, null)).toBe(10_000);
    expect(meetingStartedAt(100_000, 90, 99_000)).toBe(10_000); // 以后端为准，覆盖本地旧值
  });

  it('后端没给：沿用本地已记的开始时刻；都没有才从现在开始', () => {
    expect(meetingStartedAt(100_000, null, 40_000)).toBe(40_000);
    expect(meetingStartedAt(100_000, undefined, null)).toBe(100_000);
  });

  it('后端值异常（负数/非数）当没给', () => {
    expect(meetingStartedAt(100_000, -5, 40_000)).toBe(40_000);
    expect(meetingStartedAt(100_000, Number.NaN, null)).toBe(100_000);
  });
});
