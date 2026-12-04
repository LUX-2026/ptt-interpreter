// U6：热键 [测试] 的监听释放（P3-v2-14-4）与录入器“常用组合”chip（S13）。
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const { commands, events } = vi.hoisted(() => {
  const ok = <T,>(data: T) => ({ status: 'ok' as const, data });
  return {
    commands: { hotkeyTest: vi.fn(async () => ok(null)) },
    events: { hotkeyTestResult: { listen: vi.fn(async () => () => {}) } },
  };
});
vi.mock('$lib/bindings', () => ({ commands, events }));

import ShortcutRecorder from './ShortcutRecorder.svelte';
import { commonCombos } from './logic';
import { realHotkeyServices, TEST_TIMEOUT_MS } from './services';

beforeEach(() => vi.clearAllMocks());
afterEach(cleanup);

describe('[测试] 监听不泄漏、不悬挂', () => {
  it('listen 在超时之后才 resolve：拿到取消函数立即调用', async () => {
    vi.useFakeTimers();
    try {
      let late: (u: () => void) => void = () => {};
      const unlisten = vi.fn();
      events.hotkeyTestResult.listen.mockImplementationOnce(() => new Promise((r) => (late = r as never)));
      const p = realHotkeyServices.test('hold');
      await vi.advanceTimersByTimeAsync(TEST_TIMEOUT_MS + 10);
      await expect(p).resolves.toBe(false);
      late(unlisten);
      await Promise.resolve();
      await Promise.resolve();
      expect(unlisten).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('listen 失败：直接按“没收到”返回，不等满超时', async () => {
    events.hotkeyTestResult.listen.mockImplementationOnce(async () => Promise.reject(new Error('no channel')));
    await expect(realHotkeyServices.test('hold')).resolves.toBe(false);
  });

  it('命令本身失败：释放监听并把错误抛给调用方', async () => {
    const unlisten = vi.fn();
    events.hotkeyTestResult.listen.mockImplementationOnce(async () => unlisten);
    commands.hotkeyTest.mockImplementationOnce(async () => ({ status: 'error', error: { code: 'E_INTERNAL', user_message: 'x', buttons: [], retryable: false, detail: null } }) as never);
    await expect(realHotkeyServices.test('hold')).rejects.toBeTruthy();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });
});

describe('S13 录入弹层的常用组合', () => {
  it('commonCombos 去掉已被占用的与规则不通过的，最多 4 个', () => {
    const all = commonCombos({}, 'hold');
    expect(all.length).toBeLessThanOrEqual(4);
    expect(all).toContain('Ctrl+Alt+Space');
    const used = commonCombos({ toggle: 'Ctrl+Alt+Space' }, 'hold');
    expect(used).not.toContain('Ctrl+Alt+Space');
  });

  it('录入中显示 chip，点 chip 等同按下该组合（不先失焦结束录入）', async () => {
    const onCommit = vi.fn();
    render(ShortcutRecorder, { props: { name: '按住说话', testid: 'f', suggestions: ['Ctrl+Alt+Space', 'Ctrl+Alt+K'], onCommit } });
    expect(screen.queryByTestId('f-chips')).toBeNull(); // 没在录入时不显示
    await fireEvent.click(screen.getByTestId('f'));
    const chips = screen.getAllByTestId('f-chip');
    expect(chips).toHaveLength(2);
    await fireEvent.click(chips[1]!);
    expect(onCommit).toHaveBeenCalledWith('Ctrl+Alt+K');
    expect(screen.queryByTestId('f-chips')).toBeNull(); // 提交后结束录入
  });
});
