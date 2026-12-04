// 关闭态「保持关闭」toast 的 [重新选择]：点真实按钮 → 该条 toast 收起 + ui_speak_off_reopen 发出（票 11 体验缺陷）。
import zh from '$lib/i18n/zh-CN.json';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import HudToastHost from './HudToastHost.svelte';
import { ToastStore, type ToastDeps } from './toast.svelte';
import type { QuickToast } from './types';

afterEach(cleanup);

const deps = (over: Partial<ToastDeps> = {}): ToastDeps => ({
  undo: vi.fn(async () => null),
  open: vi.fn(),
  unmute: vi.fn(async () => {}),
  speakOffReopen: vi.fn(),
  ...over,
});

describe('toast 的 [重新选择]（票 11）', () => {
  it('点按钮后该条 toast 消失，且 ui_speak_off_reopen 已发出', async () => {
    const calls: string[] = [];
    const speakOffReopen = vi.fn(() => {
      // 事件发出时该条必须已从列表收起（DOM 在 tick 后更新，这里等 DOM 断言放在点击之后）
      expect(store.current).toBeNull();
      calls.push('reopen');
    });
    const store = new ToastStore(deps({ speakOffReopen }));
    store.fromQuickToast({ text: zh['quick.toast.speak_off_hold'], action: 'speak_off_reopen' } as QuickToast);
    render(HudToastHost, { toasts: store });

    const btn = screen.getByTestId('toast-action');
    expect(btn.textContent).toBe(zh['quick.toast.reselect_btn']);
    await fireEvent.click(btn);

    expect(speakOffReopen).toHaveBeenCalledTimes(1);
    expect(calls).toEqual(['reopen']);
    expect(store.current).toBeNull();
    expect(screen.queryByTestId('toast')).toBeNull();
  });
});
