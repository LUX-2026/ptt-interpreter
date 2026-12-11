import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { IpcError } from '$lib/ipc';
import type { QuickApi, QuickEvents } from './api';
import { QuickController } from './controller.svelte';
import type { QuickResult, QuickToast, SceneChangedData, TrayState, ListenHealthData } from './types';
import okToastUndo from '../../../../../tests/fixtures/quick/quick_result.ok_toast_undo.json';
import blockedWithOpen from '../../../../../tests/fixtures/quick/quick_result.blocked_with_open.json';
import minimal from '../../../../../tests/fixtures/quick/quick_result.minimal.json';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';

function fakes() {
  const cbs = {
    toast: [] as ((p: QuickToast) => void)[],
    open: [] as ((p: unknown) => void)[],
    tray: [] as ((p: TrayState) => void)[],
    health: [] as ((p: ListenHealthData) => void)[],
    scene: [] as ((p: SceneChangedData) => void)[],
  };
  // 同一事件可有多个订阅者（状态库与控制器各订一份），触发时全部调用
  const h = {
    toast: (p: QuickToast) => cbs.toast.forEach((f) => f(p)),
    open: (p: unknown) => cbs.open.forEach((f) => f(p)),
    tray: (p: TrayState) => cbs.tray.forEach((f) => f(p)),
    health: (p: ListenHealthData) => cbs.health.forEach((f) => f(p)),
    scene: (p: SceneChangedData) => cbs.scene.forEach((f) => f(p)),
  };
  const un = vi.fn();
  const events: QuickEvents = {
    toast: async (cb) => (cbs.toast.push(cb), un),
    open: async (cb) => (cbs.open.push(cb), un),
    trayState: async (cb) => (cbs.tray.push(cb), un),
    listenHealth: async (cb) => (cbs.health.push(cb), un),
    sceneChanged: async (cb) => (cbs.scene.push(cb), un),
    error: async () => un,
  };
  const api: QuickApi = {
    quickRun: vi.fn(async (): Promise<QuickResult | null> => ({ ok: true })),
    quickUndo: vi.fn(async () => ({ ok: true, restored: [], conflicts: [] })),
    sceneList: vi.fn(async () => null),
    sceneSave: vi.fn(async () => null),
    sceneUpdate: vi.fn(async () => null),
    sceneDelete: vi.fn(async () => null),
    trayState: vi.fn(async () => trayMeeting as unknown as TrayState),
    getConfig: vi.fn(async () => null),
    setConfig: vi.fn(async () => null),
    openMain: vi.fn(async () => {}),
    openPending: vi.fn(async (): Promise<string | null> => null),
    openWizard: vi.fn(async () => {}),
    openPermSettings: vi.fn(async () => {}),
    speakMute: vi.fn(async () => {}),
    speakPhrase: vi.fn(async () => ({ direct: false })),
    replayLast: vi.fn(async () => {}),
    speakCancel: vi.fn(async () => {}),
    speakRetry: vi.fn(async () => {}),
    confirmSend: vi.fn(async () => {}),
    confirmDiscard: vi.fn(async () => {}),
    speakOffChoice: vi.fn(async () => {}),
    speakUndo: vi.fn(async () => {}),
    stopPlayback: vi.fn(async () => {}),
    ttsReplay: vi.fn(async (): Promise<'speak' | 'listen' | 'none'> => 'listen'),
    subtitleListen: vi.fn(async () => {}),
    uttEditTranslation: vi.fn(async () => {}),
  };
  return { api, events, h, un };
}

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('QuickController.onOpen（拉取式落点）', () => {
  it('订阅事件后取一次“窗口创建前被请求的落点”并交给回调；没有就不调', async () => {
    const f = fakes();
    vi.mocked(f.api.openPending).mockResolvedValueOnce('settings/models');
    const c = new QuickController(f.api, f.events);
    const cb = vi.fn();
    await c.onOpen(cb);
    expect(cb).toHaveBeenCalledTimes(1);
    expect(cb).toHaveBeenCalledWith('settings/models');
    const cb2 = vi.fn();
    await c.onOpen(cb2); // 后端取走即清：第二次取到 null
    expect(cb2).not.toHaveBeenCalled();
  });

  it('取待取落点失败不影响事件订阅（已开窗口仍走事件）', async () => {
    const f = fakes();
    vi.mocked(f.api.openPending).mockRejectedValueOnce(new Error('x'));
    const c = new QuickController(f.api, f.events);
    const cb = vi.fn();
    await expect(c.onOpen(cb)).resolves.toBeTypeOf('function');
    expect(cb).not.toHaveBeenCalled();
  });
});

describe('QuickController', () => {
  it('run：把 quick_run 结果变成一行反馈（含撤销）', async () => {
    const f = fakes();
    vi.mocked(f.api.quickRun).mockResolvedValue(okToastUndo as unknown as QuickResult);
    const c = new QuickController(f.api, f.events);
    await c.run('cmd.lang.swap');
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.lang.swap', undefined);
    expect(c.toasts.current?.text).toBe(okToastUndo.toast.text);
    expect(c.toasts.current?.actions).toHaveLength(1);
  });

  it('run：失败带出路 → 反馈 + [去看看]，点击走 navigate（不报错、不死胡同）', async () => {
    const f = fakes();
    vi.mocked(f.api.quickRun).mockResolvedValue(blockedWithOpen as unknown as QuickResult);
    const navigate = vi.fn();
    const c = new QuickController(f.api, f.events, { navigate });
    await c.run('cmd.window.settings');
    expect(c.toasts.current?.tone).toBe('error');
    await c.toasts.current!.actions[0]!.run();
    expect(navigate).toHaveBeenCalledWith(blockedWithOpen.open.route);
  });

  it('run：只带 open 的成功项（cmd.window.*）直接导航，不弹反馈', async () => {
    const f = fakes();
    vi.mocked(f.api.quickRun).mockResolvedValue({ ok: true, open: { window: 'main', route: 'history' } });
    const navigate = vi.fn();
    const c = new QuickController(f.api, f.events, { navigate });
    await c.run('cmd.window.history');
    expect(navigate).toHaveBeenCalledWith('history');
    expect(c.toasts.current).toBeNull();
  });

  it('run：命令抛错 → 显示后端白话 user_message；无法识别则通用文案', async () => {
    const f = fakes();
    const dto = { code: 'E_INTERNAL', user_message: '发言功能还没准备好', buttons: [], retryable: false, detail: 'not_ready:speak' };
    vi.mocked(f.api.quickRun).mockRejectedValueOnce(new IpcError(dto));
    const c = new QuickController(f.api, f.events);
    await c.run('cmd.speak.mute_toggle');
    expect(c.toasts.current?.text).toBe('发言功能还没准备好');
    vi.mocked(f.api.quickRun).mockRejectedValueOnce(new Error('x'));
    await c.run('cmd.panic');
    expect(c.toasts.current?.text).toBe(zh['quick.toast.generic_fail']);
  });

  it('run：后端返回空（IPC 不可用）也有反馈', async () => {
    const f = fakes();
    vi.mocked(f.api.quickRun).mockResolvedValue(null);
    const c = new QuickController(f.api, f.events);
    await c.run('cmd.panic');
    expect(c.toasts.current?.text).toBe(zh['quick.toast.generic_fail']);
  });

  it('attach：quick://toast 事件显示；scene_changed 回执显示且与 toast 不重复', async () => {
    const f = fakes();
    const c = new QuickController(f.api, f.events);
    await c.attach();
    f.h.toast!({ text: '已锁定录音', undo: null });
    expect(c.toasts.current?.text).toBe('已锁定录音');
    f.h.scene!({ current_id: 'a', dirty: false, name: 'A', receipt: { op_id: 5, kind: 'scene_apply', label: '已切到「A」', expires_ms: 10000 } });
    expect(c.toasts.current?.text).toBe('已切到「A」');
    c.toasts.dismiss();
    f.h.toast!({ text: '已切到「A」', undo: { op_id: 5, kind: 'scene_apply', label: '已切到「A」', expires_ms: 10000 } });
    expect(c.toasts.current).toBeNull();
  });

  it('attach：showEventToasts 为假时（字幕窗可见，主窗口不重复显示）事件不弹', async () => {
    const f = fakes();
    const c = new QuickController(f.api, f.events, { showEventToasts: () => false });
    await c.attach();
    f.h.toast!({ text: '已锁定录音', undo: null });
    expect(c.toasts.current).toBeNull();
    // 自己发起的动作仍然显示
    vi.mocked(f.api.quickRun).mockResolvedValue({ ok: true, toast: { text: '好了' } });
    await c.run('cmd.listen.pause_toggle');
    expect(c.toasts.current?.text).toBe('好了');
  });

  it('attach：把 tray_state / listen_health 交给状态库；detach 取消全部订阅', async () => {
    const f = fakes();
    const c = new QuickController(f.api, f.events);
    const detach = await c.attach();
    f.h.health!({ kind: 'perm_lost', since_ms: 3500 });
    expect(c.state.notice?.kind).toBe('perm_lost');
    detach();
    expect(f.un.mock.calls.length).toBeGreaterThanOrEqual(5);
  });

  it('attach 中途订阅失败：已订阅的全部回收、不抛未处理异常、返回可安全调用的取消函数', async () => {
    const f = fakes();
    let n = 0;
    // 状态库订阅 3 个、控制器 2 个：让第 4 个订阅失败
    const wrap = <T,>(fn: (cb: (p: T) => void) => Promise<() => void>) => async (cb: (p: T) => void) => {
      n += 1;
      if (n === 4) throw new Error('listen failed');
      return fn(cb);
    };
    const events: QuickEvents = {
      toast: wrap(f.events.toast),
      open: f.events.open,
      trayState: wrap(f.events.trayState),
      listenHealth: wrap(f.events.listenHealth),
      sceneChanged: wrap(f.events.sceneChanged),
      error: f.events.error,
    };
    const c = new QuickController(f.api, events);
    const detach = await c.attach();
    expect(f.un.mock.calls.length).toBe(n - 1); // 失败之前成功的订阅都被取消
    expect(() => detach()).not.toThrow();
  });

  it('run 的最小结果样例不弹窗（minimal.json）', async () => {
    const f = fakes();
    vi.mocked(f.api.quickRun).mockResolvedValue(minimal as unknown as QuickResult);
    const c = new QuickController(f.api, f.events);
    await c.run('x');
    expect(c.toasts.current).toBeNull();
  });
});
