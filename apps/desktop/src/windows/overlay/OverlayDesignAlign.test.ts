// 设计对齐修复（对照验收 20261105）：H1 全停文案不写“对方听到”、H2 旁听暂停空态、H3 字幕落后条原因入口、D1 坞标题随发言方式。
// 走真实装配（createOverlayQuick + fakeQuick 事件通道），不绕过。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { SceneList, TrayState } from '$lib/quick/types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';
import sceneListFx from '../../../../../tests/fixtures/quick/scene_list.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick } from './quick';
import { OverlayStore } from './store.svelte';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const, output_locked: false, speak: { phase: 'idle', muted: false } } as TrayState;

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

describe('字幕窗内容区状态（01 §2.7）', () => {
  it('旁听已暂停：空态显示「旁听已暂停：现在没有字幕。」+ [继续旁听]，点了走 cmd.listen.pause_toggle', async () => {
    const f = await setup({ ...meeting, listen: 'paused' } as TrayState);
    expect(screen.getByTestId('subtitle-empty-paused').textContent).toBe(zh['hud.paused']);
    expect(screen.queryByText(zh['hud.idle'])).toBeNull();
    await fireEvent.click(screen.getByTestId('subtitle-empty-continue'));
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.listen.pause_toggle', undefined);
  });

  it('全停：不显示「等对方说话…」；提示条文案不含“对方听”（D5/D56）且按钮是「恢复」', async () => {
    await setup({ ...meeting, output_locked: true } as TrayState);
    expect(screen.getByTestId('subtitle-empty-stopped')).toBeInTheDocument();
    expect(screen.queryByText(zh['hud.idle'])).toBeNull();
    const n = screen.getByTestId('output-pause');
    expect(n.textContent).toContain(zh['hud.stopped']);
    expect(n.textContent).not.toMatch(/对方.*(听|收)/);
    expect(screen.getByTestId('output-pause-action').textContent).toBe(zh['common.resume']);
  });

  it('全部用户可见新文案不含「对方听到/听不到」（D56）', () => {
    for (const k of ['hud.stopped', 'hud.paused', 'overlay.output_paused.text', 'overlay.muted.text'] as const) {
      expect((zh as Record<string, string>)[k]).not.toMatch(/对方.{0,3}(听到|听不到|会听)/);
    }
  });
});

describe('后端 cmd.overlay.reset_pos → 字幕窗（N-412）', () => {
  it('字幕窗订阅 ui_overlay_reset_pos 并触发 onResetPosition', async () => {
    const f = fakeQuick({ tray: meeting, scenes: sceneListFx as unknown as SceneList });
    let fire: (() => void) | undefined;
    const noop = async () => () => {};
    const quick = createOverlayQuick(f.api, f.events, {
      focusHandle: noop,
      relocated: noop,
      modeChanged: noop,
      recordChanged: noop,
      resetPosition: async (cb) => ((fire = cb), () => {}),
    });
    const onResetPosition = vi.fn();
    await quick.watchOverlayEvents({ onFocusHandle: () => {}, onResetPosition });
    fire?.();
    expect(onResetPosition).toHaveBeenCalledTimes(1);
  });
});
