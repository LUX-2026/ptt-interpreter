// 发言进度条组件：S1“准备中”、录音计时从就绪起算、撤回倒计时。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import SpeakProgress from './SpeakProgress.svelte';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('SpeakProgress', () => {
  it('idle 不显示', () => {
    render(SpeakProgress, { props: { phase: 'idle', onAction: vi.fn() } });
    expect(screen.queryByTestId('speak-progress')).toBeNull();
  });

  it('S1：麦克风还没出第一个采样块 → “准备中”，计时不走；就绪后从 0 开始计秒；取消始终可点', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const onAction = vi.fn();
    const { rerender } = render(SpeakProgress, { props: { phase: 'capturing', micReady: false, onAction } });
    expect(screen.getByTestId('speak-progress')).toHaveAttribute('data-stage', 'preparing');
    expect(screen.getByTestId('speak-progress-label')).toHaveTextContent('准备中');
    await vi.advanceTimersByTimeAsync(2000);
    expect(screen.getByTestId('speak-progress-label')).toHaveTextContent('准备中'); // 没就绪：不计时
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    expect(onAction).toHaveBeenCalledWith('cancel');

    await rerender({ phase: 'capturing', micReady: true, onAction });
    await tick();
    expect(screen.getByTestId('speak-progress')).toHaveAttribute('data-stage', 'recording');
    expect(screen.getByTestId('speak-progress-label')).toHaveTextContent('录音中 0.0 秒');
    await vi.advanceTimersByTimeAsync(3200);
    expect(screen.getByTestId('speak-progress-label').textContent).toMatch(/录音中 3\.[0-9] 秒/);
  });

  it('撤回窗口：倒计时条随剩余时间收缩；点撤回交给上层；失败给一行白话', async () => {
    const onAction = vi.fn().mockRejectedValueOnce(new Error('x')).mockResolvedValue(undefined);
    render(SpeakProgress, { props: { phase: 'holding', undoWindow: { at: performance.now(), ms: 1200 }, onAction } });
    expect(screen.getByTestId('speak-progress-label')).toHaveTextContent('将发送');
    expect(screen.getByTestId('speak-progress-action')).toHaveTextContent('撤回 Esc');
    expect(screen.getByTestId('speak-progress-action')).toHaveAccessibleName('撤回这一句，不发出去');
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    expect(await screen.findByTestId('speak-progress-error')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    expect(onAction).toHaveBeenCalledTimes(2);
  });

  it('等你确认的阶段不给按钮（确认在说话条里操作）；读屏文案不带走秒的数字', async () => {
    render(SpeakProgress, { props: { phase: 'await_confirm', onAction: vi.fn() } });
    expect(screen.queryByTestId('speak-progress-action')).toBeNull();
    cleanup();
    render(SpeakProgress, { props: { phase: 'capturing', onAction: vi.fn() } });
    expect(screen.getByTestId('speak-progress-sr')).toHaveTextContent('录音中');
    expect(screen.getByTestId('speak-progress-sr').textContent).not.toMatch(/\d/);
  });
});

describe('SpeakProgress：阶段×动作表（01 §5，V2-4）', () => {
  const table: Array<[string, string, string | null]> = [
    ['capturing', 'cancel', '取消'],
    ['locked', 'cancel', '取消'],
    ['recognizing', 'cancel', '取消'],
    ['translating', 'cancel', '取消'],
    ['holding', 'undo', '撤回'],
    ['synthesizing', 'cancel', '取消'],
    ['outputting', 'stop', '停止'],
  ];
  it.each(table)('阶段 %s：按钮动作 %s，文案含「%s」，点击把动作交给上层', async (phase, action, text) => {
    const onAction = vi.fn();
    render(SpeakProgress, { props: { phase: phase as never, undoWindow: { at: performance.now(), ms: 1000 }, onAction } });
    const btn = screen.getByTestId('speak-progress-action');
    expect(btn).toHaveAttribute('data-action', action);
    expect(btn.textContent).toContain(text);
    await fireEvent.click(btn);
    expect(onAction).toHaveBeenCalledWith(action);
  });

  it('撤回钮的按键提示随持键切换：输入坞持键写 Esc，否则写 ⌃⌥N；从不写死“按 Esc 撤回”', async () => {
    const r = render(SpeakProgress, { props: { phase: 'holding', undoKey: 'Esc', onAction: vi.fn() } });
    expect(screen.getByTestId('speak-progress-action')).toHaveTextContent('撤回 Esc');
    await r.rerender({ phase: 'holding', undoKey: '⌃⌥N', onAction: vi.fn() });
    expect(screen.getByTestId('speak-progress-action')).toHaveTextContent('撤回 ⌃⌥N');
    expect(document.body.textContent).not.toContain('按 Esc 撤回');
  });

  it('Esc 只在字幕窗持键（escActs）时撤回/取消；不持键的 Esc 一律不管', async () => {
    const onAction = vi.fn();
    const r = render(SpeakProgress, { props: { phase: 'holding', onAction } });
    await fireEvent.keyDown(window, { key: 'Escape' });
    expect(onAction).not.toHaveBeenCalled();
    await r.rerender({ phase: 'holding', escActs: true, onAction });
    await fireEvent.keyDown(window, { key: 'Escape' });
    expect(onAction).toHaveBeenCalledWith('undo');
    await r.rerender({ phase: 'translating', escActs: true, onAction });
    await fireEvent.keyDown(window, { key: 'Escape' });
    expect(onAction).toHaveBeenLastCalledWith('cancel');
  });

  it('播完：已发送 ✓ + [重播 ⌃⌥Z] 留 8 秒；点重播交给上层；用户点过停止则说明只送出了前半句', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const onAction = vi.fn();
    const r = render(SpeakProgress, { props: { phase: 'outputting', replayKey: '⌃⌥Z', onAction } });
    await r.rerender({ phase: 'idle', replayKey: '⌃⌥Z', onAction });
    await tick();
    expect(screen.getByTestId('speak-progress-label')).toHaveTextContent('已发送 ✓');
    const replay = screen.getByTestId('speak-progress-replay');
    expect(replay).toHaveTextContent('重播 ⌃⌥Z');
    await fireEvent.click(replay);
    expect(onAction).toHaveBeenCalledWith('replay');
    await vi.advanceTimersByTimeAsync(8100);
    expect(screen.queryByTestId('speak-progress')).toBeNull();

    // 播放中点停止：不出“已发送”
    cleanup();
    const r2 = render(SpeakProgress, { props: { phase: 'outputting', onAction } });
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    await r2.rerender({ phase: 'idle', onAction });
    await tick();
    expect(screen.getByTestId('speak-progress-label')).toHaveTextContent('前半句');
    expect(screen.queryByTestId('speak-progress-replay')).toBeNull();
  });

  it('取消（非播放阶段）后不出“已发送”', async () => {
    const onAction = vi.fn();
    const r = render(SpeakProgress, { props: { phase: 'translating', onAction } });
    await r.rerender({ phase: 'idle', onAction });
    await tick();
    expect(screen.queryByTestId('speak-progress')).toBeNull();
  });

  // N-789：停止/撤回/重播失败不再共用“没能取消”，按动作各给一句白话。
  it('动作失败按动作分文案：停止≠撤回≠重播≠取消', async () => {
    const fail = vi.fn().mockRejectedValue(new Error('x'));
    render(SpeakProgress, { props: { phase: 'outputting', onAction: fail } });
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    expect(await screen.findByTestId('speak-progress-error')).toHaveTextContent('没能停止播放，请再试一次。');
    expect(screen.getByTestId('speak-progress-error')).not.toHaveTextContent('没能取消');

    cleanup();
    render(SpeakProgress, { props: { phase: 'holding', undoWindow: { at: performance.now(), ms: 1000 }, onAction: fail } });
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    expect(await screen.findByTestId('speak-progress-error')).toHaveTextContent('没能撤回，请再试一次。');

    cleanup();
    const r = render(SpeakProgress, { props: { phase: 'outputting' as never, onAction: vi.fn() } });
    await r.rerender({ phase: 'idle', onAction: fail });
    await tick();
    await fireEvent.click(screen.getByTestId('speak-progress-replay'));
    expect(await screen.findByTestId('speak-progress-error')).toHaveTextContent('没能重播，请再试一次。');

    cleanup();
    render(SpeakProgress, { props: { phase: 'translating', onAction: fail } });
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    expect(await screen.findByTestId('speak-progress-error')).toHaveTextContent('没能取消，请再试一次。');
  });
});

