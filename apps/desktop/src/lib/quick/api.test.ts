// api.ts 的真实映射：mock 底层 commands / events / emitTo，验证生产实现（而不是测试替身）把调用和事件接对了。
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { order, listeners, commands, evHandlers, mkEvent } = vi.hoisted(() => {
  const order: string[] = [];
  const listeners: Record<string, (e: { payload: unknown }) => void> = {};
  const ok = <T,>(data: T) => ({ status: 'ok' as const, data });
  const commands = {
    openWindow: vi.fn(async (label: string) => {
      order.push(`openWindow:${label}`);
      return ok(null);
    }),
    quickRun: vi.fn(async (...args: unknown[]) => (void args, ok({ ok: true }))),
    quickOpenMain: vi.fn(async (...args: unknown[]) => (void args, ok(null))),
    quickOpenPending: vi.fn(async () => ok(null as string | null)),
    trayStateGet: vi.fn(async () => ok({ meeting_active: true })),
    sceneList: vi.fn(async () => ok({ user: [], builtin: [], state: { current_id: null, dirty: false } })),
    getConfig: vi.fn(async () => ok({ a: 1 })),
    setConfig: vi.fn(async (...args: unknown[]) => (void args, ok({ a: 2 }))),
    speakPhrase: vi.fn(async (...args: unknown[]) => (void args, ok({ direct: true }))),
    replayLast: vi.fn(async () => ok(null)),
  };
  const evHandlers: Record<string, (e: { payload: { data: unknown; chain?: unknown } }) => void> = {};
  const mkEvent = (name: string) => ({
    listen: vi.fn(async (cb: (e: { payload: { data: unknown; chain?: unknown } }) => void) => {
      evHandlers[name] = cb;
      return () => {};
    }),
  });
  return { order, listeners, commands, evHandlers, mkEvent };
});

vi.mock('@tauri-apps/api/event', () => ({
  emitTo: vi.fn(async (target: string, name: string, payload: unknown) => {
    order.push(`emitTo:${target}:${name}:${String(payload)}`);
  }),
  listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
    listeners[name] = cb;
    return () => {};
  }),
}));

const err = { status: 'error' as const, error: { code: 'E_INTERNAL', user_message: '不行', buttons: [], retryable: false, detail: 'x' } };

vi.mock('$lib/bindings', () => ({
  commands,
  events: {
    trayState: mkEvent('tray'),
    listenHealth: mkEvent('health'),
    sceneChanged: mkEvent('scene'),
    error: mkEvent('error'),
  },
}));

import { tauriQuickApi, tauriQuickEvents } from './api';

beforeEach(() => {
  order.length = 0;
  vi.clearAllMocks();
});

describe('tauriQuickApi（生产实现）', () => {
  it('openMain：交给后端 quick_open_main（主窗口未开时落点存为待取，不再前端先开窗再发事件而丢事件）', async () => {
    await tauriQuickApi.openMain('settings/scenes');
    expect(commands.quickOpenMain).toHaveBeenCalledWith('settings/scenes');
    expect(order).toEqual([]); // 不再自己 openWindow / emitTo
  });

  it('openMain：后端失败就抛出', async () => {
    commands.quickOpenMain.mockResolvedValueOnce(err as never);
    await expect(tauriQuickApi.openMain('home')).rejects.toBeTruthy();
  });

  it('openPending：取后端存的待取落点（没有则 null）', async () => {
    commands.quickOpenPending.mockResolvedValueOnce({ status: 'ok', data: 'settings/ai' } as never);
    expect(await tauriQuickApi.openPending()).toBe('settings/ai');
    commands.quickOpenPending.mockResolvedValueOnce({ status: 'ok', data: null } as never);
    expect(await tauriQuickApi.openPending()).toBeNull();
  });

  it('openWizard 只开向导窗口', async () => {
    await tauriQuickApi.openWizard();
    expect(order).toEqual(['openWindow:wizard']);
  });

  it('trayState / sceneList / getConfig / setConfig 解包 ok 数据', async () => {
    expect(await tauriQuickApi.trayState()).toEqual({ meeting_active: true });
    expect((await tauriQuickApi.sceneList())?.user).toEqual([]);
    expect(await tauriQuickApi.getConfig()).toEqual({ a: 1 });
    expect(await tauriQuickApi.setConfig({ a: 2 })).toEqual({ a: 2 });
    expect(commands.setConfig).toHaveBeenCalledWith({ a: 2 });
  });

  it('quickRun：参数原样传下去，缺省 arg 传 null；后端报错时抛出', async () => {
    await tauriQuickApi.quickRun('cmd.lang.swap');
    expect(commands.quickRun).toHaveBeenCalledWith('cmd.lang.swap', null);
    commands.quickRun.mockResolvedValueOnce(err as never);
    await expect(tauriQuickApi.quickRun('x', { k: 1 })).rejects.toBeTruthy();
  });
});

describe('常用语（生产实现）', () => {
  it('speakPhrase 返回 direct；replayLast 调 replay_last', async () => {
    expect(await tauriQuickApi.speakPhrase('p1')).toEqual({ direct: true });
    expect(commands.speakPhrase).toHaveBeenCalledWith('p1');
    await tauriQuickApi.replayLast();
    expect(commands.replayLast).toHaveBeenCalled();
  });
});

describe('tauriQuickEvents（生产实现）', () => {
  it('error 事件把信封里的 data（AppErrorDto）与 chain 交给回调', async () => {
    const cb = vi.fn();
    await tauriQuickEvents.error(cb);
    evHandlers.error!({ payload: { chain: 'speak', data: err.error } });
    expect(cb).toHaveBeenCalledWith({ dto: err.error, chain: 'speak' });
  });

  it('trayState / listenHealth / sceneChanged 把信封里的 data 交给回调', async () => {
    const tray = vi.fn();
    const health = vi.fn();
    const scene = vi.fn();
    await tauriQuickEvents.trayState(tray);
    await tauriQuickEvents.listenHealth(health);
    await tauriQuickEvents.sceneChanged(scene);
    evHandlers.tray!({ payload: { data: { meeting_active: false } } });
    evHandlers.health!({ payload: { data: { kind: 'idle', since_ms: 1 } } });
    evHandlers.scene!({ payload: { data: { current_id: 's1', dirty: false } } });
    expect(tray).toHaveBeenCalledWith({ meeting_active: false });
    expect(health).toHaveBeenCalledWith({ kind: 'idle', since_ms: 1 });
    expect(scene).toHaveBeenCalledWith({ current_id: 's1', dirty: false });
  });

  it('quick://toast 与 quick://open 直接取 payload', async () => {
    const toast = vi.fn();
    const open = vi.fn();
    await tauriQuickEvents.toast(toast);
    await tauriQuickEvents.open(open);
    listeners['quick://toast']!({ payload: { text: '好了' } });
    listeners['quick://open']!({ payload: 'history' });
    expect(toast).toHaveBeenCalledWith({ text: '好了' });
    expect(open).toHaveBeenCalledWith('history');
  });
});
