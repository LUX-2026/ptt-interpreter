import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  PHASE_LINE_DELAY_MS,
  nextReconnectCount,
  phaseLineOf,
} from './phase-line';
import { LinkPhaseLine } from './phase-line.svelte';

const facts = (over: Partial<Parameters<typeof phaseLineOf>[0]> = {}) => ({
  listen: 'idle' as const,
  speak: 'idle' as const,
  listenReconnects: 0,
  speakReconnects: 0,
  micReady: true,
  ...over,
});

describe('链路阶段只读事实', () => {
  it('连接中 / 重连中第 n 次 / 等待麦克风；正常相位不显示', () => {
    expect(phaseLineOf(facts({ listen: 'connecting' }))).toBe('连接中');
    expect(phaseLineOf(facts({ speak: 'connecting' }))).toBe('连接中');
    expect(phaseLineOf(facts({ listen: 'reconnecting', listenReconnects: 2 }))).toBe('重连中第 2 次');
    expect(phaseLineOf(facts({ speak: 'reconnecting', speakReconnects: 3 }))).toBe('重连中第 3 次');
    expect(phaseLineOf(facts({ speak: 'connecting', micReady: false }))).toBe('等待麦克风');
    expect(phaseLineOf(facts({ listen: 'live' }))).toBeNull();
    expect(phaseLineOf(facts({ listen: 'stopped' }))).toBeNull();
    expect(phaseLineOf(facts({ speak: 'live', micReady: false }))).toBe('等待麦克风');
  });

  it('重连计数只在进入 reconnecting 时 +1，恢复清零', () => {
    expect(nextReconnectCount(undefined, 'connecting', 0)).toBe(0);
    expect(nextReconnectCount('connecting', 'reconnecting', 0)).toBe(1);
    expect(nextReconnectCount('reconnecting', 'reconnecting', 1)).toBe(1);
    expect(nextReconnectCount('reconnecting', 'live', 1)).toBe(0);
    expect(nextReconnectCount('reconnecting', 'connecting', 1)).toBe(1);
    expect(nextReconnectCount('connecting', 'stopped', 1)).toBe(0);
  });

  it('≥5 秒才显示；恢复立即消失（阈值就是 5000，改成 0 本用例会红）', () => {
    vi.useFakeTimers();
    const line = new LinkPhaseLine();
    line.onLinkState('listen', 'connecting');
    expect(line.text).toBeNull();
    vi.advanceTimersByTime(PHASE_LINE_DELAY_MS - 1);
    expect(line.text).toBeNull();
    vi.advanceTimersByTime(1);
    expect(line.text).toBe('连接中');
    line.onLinkState('listen', 'live');
    expect(line.text).toBeNull();
    line.dispose();
  });

  it('等待麦克风优先于重连中；只有发言方向的实际事件才显示', () => {
    vi.useFakeTimers();
    const line = new LinkPhaseLine();
    line.onLinkState('listen', 'reconnecting');
    line.onMicReady(false);
    // 发言还没开始：麦克风未就绪不显示，重连中仍显示。
    vi.advanceTimersByTime(PHASE_LINE_DELAY_MS);
    expect(line.text).toBe('重连中第 1 次');
    line.onLinkState('speak', 'connecting');
    vi.advanceTimersByTime(PHASE_LINE_DELAY_MS);
    expect(line.text).toBe('等待麦克风');
    line.dispose();
    vi.useRealTimers();
  });
});

afterEach(() => {
  vi.useRealTimers();
});
