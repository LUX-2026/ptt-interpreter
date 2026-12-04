// 快捷面板出口「上次会议」行（WB-13）：有上次会议时多一行并直达该场；没有时整行不出现。
// 首页不聚合（UX-12）。数据只取最近一场正常结束的显式记录，不把总结记录/进行中场次当上次会议。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import LastMeetingRow from './LastMeetingRow.svelte';
import { lastMeetingRow, type LastMeetingLike } from './last-meeting';

afterEach(cleanup);

const NOW = new Date(2026, 10, 15, 12, 0);
const at = (h: number, m: number) => new Date(2026, 10, 15, h, m).getTime();

const sessions: LastMeetingLike[] = [
  { id: 1, started_at: at(8, 0), ended_at: at(8, 41), utt_count: 38, source: 'record' },
  { id: 2, started_at: at(9, 0), ended_at: at(9, 20), utt_count: 5, source: 'summary' },
  { id: 3, started_at: at(10, 0), ended_at: null, utt_count: 2, source: 'record' },
  { id: 4, started_at: at(6, 0), ended_at: at(6, 5), utt_count: 1, source: 'record' },
];

describe('lastMeetingRow', () => {
  it('取最近一场正常结束的显式记录；没有则 null', () => {
    const row = lastMeetingRow(sessions, NOW);
    expect(row).toMatchObject({ id: 1, minutes: 41, count: 38 });
    expect(row?.when).toBe('今天 08:41');
    expect(lastMeetingRow([], NOW)).toBeNull();
    expect(lastMeetingRow([{ ...sessions[2]! }], NOW)).toBeNull();
  });
});

describe('LastMeetingRow', () => {
  it('有上次会议：一行「上次会议 · 日期 · 时长 · N 条」，点击直达该场', async () => {
    const onOpen = vi.fn();
    render(LastMeetingRow, { onOpen, api: { listSessions: async () => sessions }, now: () => NOW });
    const btn = await screen.findByTestId('panel-last-meeting');
    expect(btn.textContent?.replace(/\s+/g, ' ').trim()).toBe('上次会议 · 今天 08:41 · 41 分钟 · 38 条');
    await fireEvent.click(btn);
    expect(onOpen).toHaveBeenCalledWith(1);
  });

  it('没有上次会议：整行不出现，不留空态占位', async () => {
    render(LastMeetingRow, { onOpen: vi.fn(), api: { listSessions: async () => [] }, now: () => NOW });
    await waitFor(() => expect(screen.queryByTestId('panel-last-meeting')).toBeNull());
  });

  it('读取失败也不出现，不猜一份假回执', async () => {
    render(LastMeetingRow, {
      onOpen: vi.fn(),
      api: {
        listSessions: async () => {
          throw new Error('db');
        },
      },
      now: () => NOW,
    });
    await waitFor(() => expect(screen.queryByTestId('panel-last-meeting')).toBeNull());
  });
});
