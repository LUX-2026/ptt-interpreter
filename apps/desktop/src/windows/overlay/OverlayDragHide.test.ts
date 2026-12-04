// 字幕窗能拖动、能隐藏、能锁定（N-180/181 最小可用）：真实 OverlayWindow + fakeQuick。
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

import dragJs from '../../test/tauri-drag.js?raw';
import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick } from './quick';
import { OverlayStore } from './store.svelte';

async function setup(subtitle: Record<string, unknown> = {}) {
  const f = fakeQuick({ tray: trayMeeting as unknown as TrayState, scenes: sceneListFx as unknown as SceneList });
  f.api.getConfig = vi.fn(async () => ({ subtitle }));
  const quick = createOverlayQuick(f.api, f.events);
  render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick });
  await waitFor(() => expect(f.api.getConfig).toHaveBeenCalled());
  await tick();
  await tick();
  return f;
}

beforeEach(() => chains.reset());
afterEach(cleanup);

describe('字幕窗拖动/隐藏/锁定', () => {
  it('默认档：唯一顶栏带拖动属性；按钮自身不在拖动区内（点击不会变成拖动）', async () => {
    await setup();
    const bar = screen.getByTestId('subtitle-topbar');
    expect(bar.hasAttribute('data-tauri-drag-region')).toBe(true);
    expect(screen.getByTestId('collapse-button').hasAttribute('data-tauri-drag-region')).toBe(false);
  });

  it('收起按钮走 quick_run cmd.overlay.hide', async () => {
    const f = await setup();
    await fireEvent.click(screen.getByTestId('collapse-button'));
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.overlay.hide', undefined);
  });

  it('点击穿透移除后不再有锁定按钮/解锁条；唯一顶栏整条可控', async () => {
    await setup();
    expect(screen.queryByTestId('lock-toggle')).toBeNull();
    expect(screen.queryByTestId('unlock-bar')).toBeNull();
    expect(screen.getByTestId('subtitle-topbar')).toBeTruthy();
    expect(screen.getByTestId('collapse-button')).toBeTruthy();
  });

  // F2 回归：载入真 Tauri drag.js（裸属性只认点击目标自身，"deep" 才覆盖子树），按“点哪里”断言是否发起拖动。
  it('F2：顶栏空白/标题/间隔 mousedown 都发起 start_dragging，开关与收起不发起', async () => {
    const invoke = vi.fn();
    (window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = { invoke };
    (0, eval)(dragJs);
    await setup();
    const bar = screen.getByTestId('subtitle-topbar');
    const press = (el: Element) => fireEvent.mouseDown(el, { button: 0, detail: 1 });
    const spacer = bar.querySelector('.spacer') as Element;
    const title = screen.getByTestId('subtitle-title');
    for (const el of [bar, spacer, title]) {
      invoke.mockClear();
      await press(el);
      expect(invoke).toHaveBeenCalledWith('plugin:window|start_dragging');
    }
    for (const el of [screen.getByRole('switch', { name: zh['overlay.switch.translate'] }), screen.getByTestId('collapse-button')]) {
      invoke.mockClear();
      await press(el);
      expect(invoke).not.toHaveBeenCalled();
    }
  });
});
