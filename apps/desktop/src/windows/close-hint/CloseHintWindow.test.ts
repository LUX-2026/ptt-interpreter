// 首次关窗气泡（票 41 / V6）：逐字文案 + 「知道了」；5 秒自然收起；悬停 / 键盘聚焦暂停计时；
// 点「知道了」或自然收起写 `ui.close_hint_seen` 并关窗；写失败不阻断关窗。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';

const { cmds } = vi.hoisted(() => ({
  cmds: {
    uiStateSet: vi.fn(async () => ({ status: 'ok', data: {} })),
    closeWindow: vi.fn(async () => ({ status: 'ok', data: null })),
  },
}));

vi.mock('$lib/bindings', () => ({ commands: cmds }));

import CloseHintWindow from './CloseHintWindow.svelte';

beforeEach(() => {
  vi.useFakeTimers();
  cmds.uiStateSet.mockClear();
  cmds.closeWindow.mockClear();
  cmds.uiStateSet.mockImplementation(async () => ({ status: 'ok', data: {} }));
  cmds.closeWindow.mockImplementation(async () => ({ status: 'ok', data: null }));
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('CloseHintWindow', () => {
  it('逐字显示「关掉窗口 ≠ 退出，它还在菜单栏运行」与「知道了」', () => {
    render(CloseHintWindow);
    expect(screen.getByTestId('close-hint')).toHaveTextContent('关掉窗口 ≠ 退出，它还在菜单栏运行');
    expect(screen.getByTestId('close-hint-ok')).toHaveTextContent('知道了');
  });

  it('气泡顶部有指向菜单栏图标的箭头（只做视觉指向，不加新文案）', () => {
    render(CloseHintWindow);
    const bubble = screen.getByTestId('close-hint');
    const pointer = screen.getByTestId('close-hint-pointer');
    expect(bubble.contains(pointer)).toBe(true);
    expect(pointer).toHaveAttribute('aria-hidden', 'true');
    expect(bubble).not.toHaveTextContent('菜单栏图标在');
  });

  it('5 秒自然收起：写 close_hint_seen 后关窗', async () => {
    render(CloseHintWindow);
    await vi.advanceTimersByTimeAsync(4999);
    expect(cmds.uiStateSet).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(cmds.uiStateSet).toHaveBeenCalledWith({ close_hint_seen: true });
    expect(cmds.closeWindow).toHaveBeenCalledWith('close_hint');
  });

  it('悬停暂停计时，移开后从剩余时间继续', async () => {
    render(CloseHintWindow);
    const bubble = screen.getByTestId('close-hint');
    await vi.advanceTimersByTimeAsync(4000);
    await fireEvent.mouseEnter(bubble);
    await vi.advanceTimersByTimeAsync(10000);
    expect(cmds.uiStateSet).not.toHaveBeenCalled();
    await fireEvent.mouseLeave(bubble);
    await vi.advanceTimersByTimeAsync(999);
    expect(cmds.uiStateSet).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(cmds.uiStateSet).toHaveBeenCalledWith({ close_hint_seen: true });
  });

  it('键盘聚焦（按钮获得焦点）暂停计时', async () => {
    render(CloseHintWindow);
    await vi.advanceTimersByTimeAsync(4000);
    screen.getByTestId('close-hint-ok').focus();
    await vi.advanceTimersByTimeAsync(10000);
    expect(cmds.uiStateSet).not.toHaveBeenCalled();
  });

  it('点「知道了」立刻写标记并关窗', async () => {
    render(CloseHintWindow);
    await fireEvent.click(screen.getByTestId('close-hint-ok'));
    expect(cmds.uiStateSet).toHaveBeenCalledWith({ close_hint_seen: true });
    expect(cmds.closeWindow).toHaveBeenCalledWith('close_hint');
  });

  it('写配置失败不打断关窗（下次仍按未看过）', async () => {
    cmds.uiStateSet.mockImplementation(async () => {
      throw new Error('disk full');
    });
    render(CloseHintWindow);
    await fireEvent.click(screen.getByTestId('close-hint-ok'));
    expect(cmds.closeWindow).toHaveBeenCalledWith('close_hint');
  });
});
