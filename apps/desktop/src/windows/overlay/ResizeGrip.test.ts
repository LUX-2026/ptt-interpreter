// 缩放把手 ◢（01 §2.3 ResizeGrip，N-187）：登记为交互区，按下左键触发缩放；非左键忽略；
// 用户缩放结束后去抖 400ms 调一次 `persist`（默认写回 `subtitle.size`）。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';

const { win } = vi.hoisted(() => {
  const listeners: Array<() => void> = [];
  return {
    win: {
      listeners,
      unlisten: vi.fn(),
      startResizeDragging: vi.fn(),
    },
  };
});

vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    startResizeDragging: win.startResizeDragging,
    onResized: vi.fn(async (cb: () => void) => {
      win.listeners.push(cb);
      return win.unlisten;
    }),
  }),
}));

import ResizeGrip from './ResizeGrip.svelte';
import { REGION_ATTR } from './regions';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

beforeEach(() => {
  win.listeners.length = 0;
  win.unlisten.mockClear();
  win.startResizeDragging.mockClear();
});

describe('ResizeGrip', () => {
  it('是交互区且对读屏隐藏；左键按下触发缩放，右键不触发', async () => {
    const onresize = vi.fn();
    render(ResizeGrip, { onresize });
    const g = screen.getByTestId('resize-grip');
    expect(g.hasAttribute(REGION_ATTR)).toBe(true);
    expect(g.getAttribute('aria-hidden')).toBe('true');
    await fireEvent.pointerDown(g, { button: 2 });
    expect(onresize).not.toHaveBeenCalled();
    await fireEvent.pointerDown(g, { button: 0 });
    expect(onresize).toHaveBeenCalledTimes(1);
  });

  it('缩放驱动抛错时静默（不影响字幕窗）', async () => {
    const onresize = vi.fn(() => {
      throw new Error('no window');
    });
    render(ResizeGrip, { onresize });
    await fireEvent.pointerDown(screen.getByTestId('resize-grip'), { button: 0 });
    expect(onresize).toHaveBeenCalled();
  });

  it('用户缩放结束后去抖写一次尺寸（拖动期间的多次 Resized 合并）', async () => {
    vi.useFakeTimers();
    const persist = vi.fn();
    render(ResizeGrip, { persist });
    await fireEvent.pointerDown(screen.getByTestId('resize-grip'), { button: 0 });
    expect(win.startResizeDragging).toHaveBeenCalledWith('SouthEast');
    expect(win.listeners).toHaveLength(1);
    const [resized] = win.listeners;
    if (!resized) throw new Error('按下把手后应注册 onResized 监听');
    // 拖动中连续三次尺寸变化：只有松手 400ms 后的那一次写回
    for (let i = 0; i < 3; i += 1) {
      resized();
      await vi.advanceTimersByTimeAsync(100);
    }
    expect(persist).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(400);
    expect(persist).toHaveBeenCalledTimes(1);
    expect(win.unlisten).toHaveBeenCalled();
    // 再等也不会重复写
    await vi.advanceTimersByTimeAsync(1000);
    expect(persist).toHaveBeenCalledTimes(1);
  });

  it('写回失败静默，且不重复写', async () => {
    vi.useFakeTimers();
    const persist = vi.fn(() => Promise.reject(new Error('window gone')));
    render(ResizeGrip, { persist });
    await fireEvent.pointerDown(screen.getByTestId('resize-grip'), { button: 0 });
    win.listeners[0]?.();
    await vi.advanceTimersByTimeAsync(400);
    expect(persist).toHaveBeenCalledTimes(1);
  });

  it('右键不注册尺寸监听（不写程序化尺寸）', async () => {
    render(ResizeGrip, {});
    await fireEvent.pointerDown(screen.getByTestId('resize-grip'), { button: 2 });
    expect(win.listeners).toHaveLength(0);
    expect(win.startResizeDragging).not.toHaveBeenCalled();
  });
});
