// 票 02（2026-11-25）：面板发言方式是互斥三态分段控件，唯一真值 `speak.mode`。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import SpeakGroup from '$lib/panel/SpeakGroup.svelte';
import { speakRowState } from '$lib/panel/speak-group';

afterEach(cleanup);

describe('speakRowState（纯决策）', () => {
  it('一直说开着时是只读事实（点它 = 关闭）', () => {
    expect(speakRowState(true, false, false)).toBe('on');
    expect(speakRowState(true, true, true)).toBe('on');
  });
});

describe('SpeakGroup（三态）', () => {
  it('三选一：点击各档写对应 speak.mode，选中态互斥', async () => {
    const onSetMode = vi.fn();
    render(SpeakGroup, { props: { mode: 'off', vmicMissing: false, onSetMode, onInstall: vi.fn() } });

    expect(screen.getByTestId('panel-speak-off')).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByTestId('panel-speak-hold')).toHaveAttribute('aria-checked', 'false');

    await fireEvent.click(screen.getByTestId('panel-speak-hold'));
    expect(onSetMode).toHaveBeenCalledWith('hold');
    await fireEvent.click(screen.getByTestId('panel-speak-auto'));
    expect(onSetMode).toHaveBeenCalledWith('auto');
    await fireEvent.click(screen.getByTestId('panel-speak-off'));
    expect(onSetMode).toHaveBeenCalledWith('off');
  });

  it('只剩一个选中态（没有并行的「一直说」开关）', () => {
    render(SpeakGroup, { props: { mode: 'auto', vmicMissing: false, onSetMode: vi.fn(), onInstall: vi.fn() } });
    expect(screen.getByTestId('panel-speak-auto')).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByTestId('panel-speak-hold')).toHaveAttribute('aria-checked', 'false');
    expect(screen.queryByRole('switch')).toBeNull();
  });

  it('键盘：只有选中项 tabindex=0；←/→ 循环选中并移动焦点，Home/End 到首尾', async () => {
    const onSetMode = vi.fn();
    render(SpeakGroup, { props: { mode: 'hold', vmicMissing: false, onSetMode, onInstall: vi.fn() } });
    const off = screen.getByTestId('panel-speak-off');
    const hold = screen.getByTestId('panel-speak-hold');
    const auto = screen.getByTestId('panel-speak-auto');
    expect(hold).toHaveAttribute('tabindex', '0');
    expect(off).toHaveAttribute('tabindex', '-1');
    expect(auto).toHaveAttribute('tabindex', '-1');

    hold.focus();
    await fireEvent.keyDown(hold, { key: 'ArrowRight' });
    expect(onSetMode).toHaveBeenLastCalledWith('auto');
    expect(document.activeElement).toBe(auto);

    await fireEvent.keyDown(auto, { key: 'ArrowRight' });
    expect(onSetMode).toHaveBeenLastCalledWith('off'); // 首尾循环
    expect(document.activeElement).toBe(off);

    await fireEvent.keyDown(off, { key: 'End' });
    expect(onSetMode).toHaveBeenLastCalledWith('auto');
    expect(document.activeElement).toBe(auto);

    await fireEvent.keyDown(auto, { key: 'Home' });
    expect(onSetMode).toHaveBeenLastCalledWith('off');
    expect(document.activeElement).toBe(off);
  });

  it('虚拟麦未装且选了一直说：就地出「去安装」，不静默', async () => {
    const onInstall = vi.fn();
    render(SpeakGroup, { props: { mode: 'auto', vmicMissing: true, onSetMode: vi.fn(), onInstall } });
    expect(screen.getByTestId('panel-speak-guide-install')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('panel-speak-install'));
    expect(onInstall).toHaveBeenCalledTimes(1);
  });
});
