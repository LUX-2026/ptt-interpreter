// N-140：一键全停 = “已全停”常驻提示与恢复入口；与“静音我的发言”文案/按钮区分。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import { outputPauseView } from '$lib/quick/outputPause';
import type { SceneList, TrayState } from '$lib/quick/types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';
import sceneListFx from '../../../../../tests/fixtures/quick/scene_list.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick } from './quick';
import { OverlayStore } from './store.svelte';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const, output_locked: false, speak: { phase: 'idle', muted: false } } as TrayState;
const locked = { ...meeting, output_locked: true, hotkeys: { ...meeting.hotkeys, panic: '⌃⌥X' } } as TrayState;
const muted = { ...meeting, speak: { phase: 'idle', muted: true } } as TrayState;

async function setup(tray: TrayState) {
  const f = fakeQuick({ tray, scenes: sceneListFx as unknown as SceneList });
  const quick = createOverlayQuick(f.api, f.events);
  render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await tick();
  await tick();
  return f;
}

beforeEach(() => chains.reset());
afterEach(() => cleanup());

describe('outputPauseView', () => {
  it('全停优先于静音；全停不依赖 meeting_active，静音仍只给会中提示', () => {
    expect(outputPauseView(null)).toBeNull();
    expect(outputPauseView(meeting)).toBeNull();
    // 票 11：全停是随时可能发生的止血事实（结束记录后 meeting_active 也会落回 false），
    // 字幕窗必须照常显示「已全停 + 恢复」。
    expect(outputPauseView({ ...locked, meeting_active: false })?.kind).toBe('panic');
    expect(outputPauseView(locked)?.kind).toBe('panic');
    expect(outputPauseView({ ...muted, meeting_active: false })).toBeNull();
    expect(outputPauseView(muted)?.kind).toBe('muted');
    expect(outputPauseView({ ...locked, speak: { phase: 'idle', muted: true } } as TrayState)?.kind).toBe('panic');
  });
});

describe('字幕窗：输出暂停提示', () => {
  it('全停：显示“已全停”+ 恢复入口 + ⌃⌥X 提示；点按钮走 cmd.output.unlock；恢复后消失', async () => {
    const f = await setup(locked);
    const n = screen.getByTestId('output-pause');
    expect(n.getAttribute('data-kind')).toBe('panic');
    expect(n.textContent).toContain('已全停');
    expect(n.textContent).toContain('原声');
    expect(n.textContent).toContain('⌃⌥X');
    const btn = screen.getByTestId('output-pause-action');
    expect(btn.textContent).toBe(zh['common.resume']);
    await fireEvent.click(btn);
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.output.unlock', undefined);
    f.emit.tray(meeting);
    await tick();
    expect(screen.queryByTestId('output-pause')).toBeNull();
  });

  it('提示放在常驻 role=status 的 live 区里（读屏出现时播报一次，同状态不重复）', async () => {
    await setup(locked);
    const live = screen.getByTestId('output-pause-live');
    expect(live.getAttribute('role')).toBe('status');
    expect(live.getAttribute('aria-live')).toBe('polite');
    expect(live.contains(screen.getByTestId('output-pause'))).toBe(true);
  });

  it('静音我的发言与一键全停文案、按钮不同，不混淆', async () => {
    const f = await setup(muted);
    const m = screen.getByTestId('output-pause');
    expect(m.getAttribute('data-kind')).toBe('muted');
    expect(m.textContent).toContain('已静音');
    expect(m.textContent).not.toContain('输出已暂停');
    expect(screen.getByTestId('output-pause-action').textContent).toBe('取消静音');
    await fireEvent.click(screen.getByTestId('output-pause-action'));
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.speak.mute_toggle', undefined);
    f.emit.tray(locked);
    await tick();
    const p = screen.getByTestId('output-pause');
    expect(p.getAttribute('data-kind')).toBe('panic');
    expect(p.textContent).not.toContain('已静音');
  });

  it('文案全部在 zh-CN.json，且全停用语一致：托盘状态行、字幕窗', () => {
    expect(zh['tray.status.emergency_stop']).toBe('已全停');
    expect(zh['overlay.output_paused.text']).toContain(zh['tray.status.emergency_stop']);
    expect(zh['tray.menu.output_resume']).toBe(zh['common.resume']);
    expect(zh['passthrough.reason.panic']).toContain('原声');
  });
});
