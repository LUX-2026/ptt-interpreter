// 工单 21：虚拟麦状态块的呈现契约——选麦指引只留一处、状态点是 6px 圆角方点、
// 深链高亮只抢一次焦点（状态刷新不反复夺焦）。
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import VmicStatusBlock from './VmicStatusBlock.svelte';
import type { VmicStatus } from './logic';

afterEach(cleanup);

const ready = (over: Partial<VmicStatus> = {}): VmicStatus => ({
  state: 'ready',
  display_name: 'BlackHole 2ch',
  device_id: 'bh',
  device_name: 'BlackHole 2ch',
  target_uid: 'bh-uid',
  target_name: 'BlackHole 2ch',
  acknowledged: false,
  confirmation_pending: false,
  selected_target_missing: false,
  read_only: false,
  devices: [{ id: 'bh', uid: 'bh-uid', name: 'BlackHole 2ch', transport: 'virtual', known_virtual: true }],
  suggestions: [],
  steps: [],
  needs_admin: false,
  official_url: null,
  restarts: [],
  ...over,
});

const rowFocusCalls = (spy: ReturnType<typeof vi.spyOn>, row: HTMLElement): number =>
  spy.mock.contexts.filter((c: unknown) => c === row).length;

describe('VmicStatusBlock · 选麦指引只留一处', () => {
  it('默认显示就地选麦指引', () => {
    render(VmicStatusBlock, { status: ready() });
    const hint = screen.getByTestId('vmic-pick-hint');
    // 会议软件里看到的是系统设备名；产品名只出现在标题里。
    expect(hint).toHaveTextContent('在会议软件的麦克风设置里选「BlackHole 2ch」');
    expect(hint).not.toHaveTextContent('同传箱麦克风');
    expect(screen.getByTestId('vmic-state')).toHaveTextContent('同传箱麦克风 (BlackHole 2ch) 已可用');
  });

  it('showPickHint=false 时收起指引（确认卡在场时由确认卡讲这一步）', () => {
    render(VmicStatusBlock, { status: ready(), showPickHint: false });
    expect(screen.queryByTestId('vmic-pick-hint')).toBeNull();
    // 状态标题/说明仍在：收起的只是重复的选麦动作。
    expect(screen.getByTestId('vmic-state')).toHaveTextContent('同传箱麦克风 (BlackHole 2ch) 已可用');
  });
});

describe('VmicStatusBlock · 就绪态按钮（spec 04a:14）', () => {
  it('向导 compact 里也保留「重新检查」，不只卡片里有', () => {
    render(VmicStatusBlock, { status: ready(), compact: true });
    expect(screen.getByTestId('vmic-open-sound')).toHaveTextContent('打开声音设置');
    expect(screen.getByTestId('vmic-recheck')).toHaveTextContent('重新检查');
  });
});

describe('VmicStatusBlock · 设备选择器只在就绪时出现', () => {
  it('未装好 / 驱动在盘未加载即使读到设备也不给选择（spec 04a:14）', async () => {
    const devices = [
      { id: 'bh', uid: 'bh-uid', name: 'BlackHole 2ch', transport: 'virtual', known_virtual: true },
    ];
    const { rerender } = render(VmicStatusBlock, { status: ready() });
    expect(screen.getByTestId('vmic-device-picker')).toBeInTheDocument();

    await rerender({ status: ready({ state: 'not_installed', devices }) });
    expect(screen.queryByTestId('vmic-device-picker')).toBeNull();

    await rerender({ status: ready({ state: 'driver_on_disk_not_visible', devices }) });
    expect(screen.queryByTestId('vmic-device-picker')).toBeNull();
  });
});

describe('VmicStatusBlock · 状态点', () => {  it('是 6px 圆角方点（圆角 2px），不是 9px 圆点', () => {
    render(VmicStatusBlock, { status: ready() });
    expect(document.querySelector('[data-testid="vmic-state-row"] .dot')).not.toBeNull();
    const src = readFileSync(resolve(process.cwd(), 'src/lib/vmic/VmicStatusBlock.svelte'), 'utf8');
    const dot = /\.dot\s*\{([\s\S]*?)\}/.exec(src)?.[1] ?? '';
    expect(dot).toMatch(/width:\s*6px/);
    expect(dot).toMatch(/height:\s*6px/);
    expect(dot).toMatch(/border-radius:\s*2px/);
    expect(dot).not.toMatch(/999px/);
  });
});

describe('VmicStatusBlock · 深链高亮焦点', () => {
  it('挂载即高亮时只聚焦一次；后续状态刷新不再夺焦', async () => {
    const focusSpy = vi.spyOn(HTMLElement.prototype, 'focus');
    try {
      const { rerender } = render(VmicStatusBlock, { status: ready(), focus: 'vmic' });
      const row = screen.getByTestId('vmic-state-row');
      await waitFor(() => expect(document.activeElement).toBe(row));
      expect(rowFocusCalls(focusSpy, row)).toBe(1);

      // 两次状态刷新：highlighted 仍为 true，不得再次 focus。
      await rerender({ status: ready({ display_name: 'BlackHole 2ch' }), focus: 'vmic' });
      await tick();
      await rerender({ status: ready({ devices: [], target_uid: 'bh-uid' }), focus: 'vmic' });
      await tick();
      expect(rowFocusCalls(focusSpy, row)).toBe(1);
      expect(document.activeElement).toBe(row);
    } finally {
      focusSpy.mockRestore();
    }
  });

  it('highlighted 之后才为 true 时聚焦一次', async () => {
    const { rerender } = render(VmicStatusBlock, { status: ready(), focus: null });
    const row = screen.getByTestId('vmic-state-row');
    expect(document.activeElement).not.toBe(row);
    await rerender({ status: ready(), focus: 'vmic' });
    await waitFor(() => expect(document.activeElement).toBe(row));
  });
});
