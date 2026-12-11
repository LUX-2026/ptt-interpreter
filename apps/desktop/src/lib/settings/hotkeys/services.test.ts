// 热键保存的非原子失败（第 3 波评审 P2-3）：set_config 与逐个 scene_update 是多次落盘，中途失败要说清“已保存几项、第几项失败”。
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { commands, events } = vi.hoisted(() => {
  const ok = <T,>(data: T) => ({ status: 'ok' as const, data });
  return {
    commands: {
      setConfig: vi.fn(async (...args: unknown[]) => (void args, ok({}))),
      sceneUpdate: vi.fn(async (...args: unknown[]) => (void args, ok({}))),
      getConfig: vi.fn(),
      sceneList: vi.fn(),
      hotkeysCheck: vi.fn(),
      hotkeyTest: vi.fn(async () => ok(null)),
      hotkeysSuspend: vi.fn(async () => ok(null)),
    },
    events: {
      hotkeyTestResult: { listen: vi.fn(async () => () => {}) },
    },
  };
});
vi.mock('$lib/bindings', () => ({ commands, events }));

import { PartialApplyError, realHotkeyServices, TEST_TIMEOUT_MS } from './services';

const conflict = {
  status: 'error' as const,
  error: { code: 'E_HOTKEY_CONFLICT', user_message: 'x', buttons: [], retryable: false, detail: 'hotkey:scene_b:register_failed' },
};

beforeEach(() => vi.clearAllMocks());

describe('realHotkeyServices.test / suspend（波 4b-E）', () => {
  type Listener = (e: { payload: { key: string; received: boolean } }) => void;

  it('[测试] 收到同名键的结果事件即返回；别的键的事件不算', async () => {
    let listener: Listener = () => {};
    events.hotkeyTestResult.listen.mockImplementationOnce(async (...args: unknown[]) => {
      listener = args[0] as Listener;
      return () => {};
    });
    const p = realHotkeyServices.test('hold');
    listener({ payload: { key: 'toggle', received: true } });
    listener({ payload: { key: 'hold', received: true } });
    await expect(p).resolves.toBe(true);
    expect(commands.hotkeyTest).toHaveBeenCalledWith('hold');
  });

  it('[测试] 没有结果事件时超时按“没收到”处理，不挂起', async () => {
    vi.useFakeTimers();
    try {
      const p = realHotkeyServices.test('replay');
      await vi.advanceTimersByTimeAsync(TEST_TIMEOUT_MS);
      await expect(p).resolves.toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it('suspend 调 hotkeys_suspend（录入开始 true、结束 false）', async () => {
    await realHotkeyServices.suspend(true);
    await realHotkeyServices.suspend(false);
    expect(commands.hotkeysSuspend).toHaveBeenNthCalledWith(1, true);
    expect(commands.hotkeysSuspend).toHaveBeenNthCalledWith(2, false);
  });
});

describe('realHotkeyServices.apply', () => {
  it('全部成功：一次 set_config + 逐个 scene_update', async () => {
    await realHotkeyServices.apply({ panic: 'Ctrl+Alt+K', scene_a: 'Ctrl+Alt+1' });
    expect(commands.setConfig).toHaveBeenCalledTimes(1);
    expect(commands.sceneUpdate).toHaveBeenCalledWith('a', null, null, 'Ctrl+Alt+1');
  });

  it('前面已落盘、后面某项失败：抛 PartialApplyError，带已保存数与失败序号，原错误保留', async () => {
    commands.sceneUpdate.mockResolvedValueOnce({ status: 'ok', data: {} }).mockResolvedValueOnce(conflict as never);
    const err = await realHotkeyServices
      .apply({ panic: 'Ctrl+Alt+K', scene_a: 'Ctrl+Alt+1', scene_b: 'Ctrl+Alt+2' })
      .then(() => null, (e: unknown) => e);
    expect(err).toBeInstanceOf(PartialApplyError);
    const p = err as PartialApplyError;
    expect([p.saved, p.failedIndex, p.total]).toEqual([2, 3, 3]);
    expect(p.cause).toBeTruthy();
  });

  it('第一项就失败：没有任何落盘，原样抛出原错误（不包成部分成功）', async () => {
    commands.setConfig.mockResolvedValueOnce(conflict as never);
    const err = await realHotkeyServices.apply({ panic: 'Ctrl+Alt+K', scene_a: 'Ctrl+Alt+1' }).then(() => null, (e: unknown) => e);
    expect(err).not.toBeInstanceOf(PartialApplyError);
    expect(commands.sceneUpdate).not.toHaveBeenCalled();
  });
});
