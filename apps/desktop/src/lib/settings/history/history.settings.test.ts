import { afterEach, describe, expect, it } from 'vitest';
import { cleanup } from '@testing-library/svelte';
import { dayEndMs, dayStartMs, filterSessions, formatDuration, formatStart, selectionAfterDelete, sessionMeta, sessionTitle } from './logic';
import type { SessionSummary } from './types';

afterEach(cleanup);

const at = (y: number, mo: number, d: number, h = 10, mi = 0) => new Date(y, mo - 1, d, h, mi).getTime();
const sess = (id: number, startedAt: number, mins: number | null, over: Partial<SessionSummary> = {}): SessionSummary => ({
  id,
  started_at: startedAt,
  ended_at: mins === null ? null : startedAt + mins * 60_000,
  title: null,
  utt_count: 10,
  source: 'record',
  status: 'ended',
  ...over,
});
describe('settings 历史逻辑', () => {
  it('时长白话、标题回退为开始时间、元信息', () => {
    expect(formatDuration(20_000)).toBe('不到 1 分钟');
    expect(formatDuration(12 * 60_000)).toBe('12 分钟');
    expect(formatDuration(60 * 60_000)).toBe('1 小时');
    expect(formatDuration(65 * 60_000)).toBe('1 小时 5 分钟');
    const s = sess(1, at(2026, 10, 27, 9, 5), 30);
    expect(formatStart(s.started_at)).toBe('2026-10-27 09:05');
    expect(sessionTitle(s)).toBe('2026-10-27 09:05');
    expect(sessionTitle({ ...s, title: ' 周会 ' })).toBe('周会');
    expect(sessionMeta(s)).toBe('2026-10-27 09:05 · 30 分钟 · 10 句');
    expect(sessionMeta({ ...s, ended_at: null })).toContain('未正常结束');
  });

  it('按日期范围（含起止当天）与标题筛选，新的在前', () => {
    const list = [sess(1, at(2026, 10, 1), 10), sess(2, at(2026, 10, 15, 23, 59), 10, { title: 'Q3 复盘' }), sess(3, at(2026, 10, 27), 10)];
    expect(filterSessions(list, {}).map((s) => s.id)).toEqual([3, 2, 1]);
    const from = dayStartMs('2026-10-15');
    const to = dayEndMs('2026-10-15');
    expect(filterSessions(list, { fromMs: from, toMs: to }).map((s) => s.id)).toEqual([2]);
    expect(filterSessions(list, {}, 'q3 复盘').map((s) => s.id)).toEqual([2]);
    expect(filterSessions(list, {}, '没有').length).toBe(0);
    expect(dayStartMs('')).toBeUndefined();
    expect(dayStartMs('bad')).toBeUndefined();
  });

  it('删除后的选中项：优先下一场，其次上一场，没有则空', () => {
    const l = [sess(3, 3, 1), sess(2, 2, 1), sess(1, 1, 1)];
    expect(selectionAfterDelete(l, 2)).toBe(1);
    expect(selectionAfterDelete(l, 1)).toBe(2);
    expect(selectionAfterDelete([sess(9, 1, 1)], 9)).toBeNull();
  });
});
