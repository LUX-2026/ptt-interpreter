// U6b：字幕窗状态条常驻显示发言模式（N-070）。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { SceneList, TrayState } from '$lib/quick/types';
import trayIdle from '../../../../../tests/fixtures/quick/tray_state.idle.json';
import sceneListFx from '../../../../../tests/fixtures/quick/scene_list.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick } from './quick';
import { OverlayStore, type FeedHandlers, type SubtitleFeed } from './store.svelte';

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
afterEach(cleanup);

// 旧“发言模式 chip（点一下切 A/B）”已退役：切换入口归菜单栏/设置/热键（V2-7、V2-10）。
// GD-3 起顶栏只留只读状态位（在听/没在听 + 最多一个额外事实），不再显示发言方式后缀。
describe('发言方式不再上字幕窗顶栏（N-070 / N-256 由面板与说话条承载）', () => {
  it('off/hold/auto 三态都不在顶栏出现「翻译开」后缀，也没有“直说＋按键”的 chip', async () => {
    const f = await setup({ ...(trayIdle as unknown as TrayState), speak_mode: 'off' });
    const topText = () => screen.getByTestId('subtitle-top-status').textContent ?? '';
    expect(screen.queryByTestId('speak-mode-chip')).toBeNull();
    expect(topText()).not.toContain(zh['status.pill.tr_on_suffix']);
    f.emit.tray({ ...(trayIdle as unknown as TrayState), speak_mode: 'auto' });
    await tick();
    expect(topText()).not.toContain(zh['status.pill.tr_on_suffix']);
    f.emit.tray({ ...(trayIdle as unknown as TrayState), speak_mode: 'hold' });
    await tick();
    expect(topText()).not.toContain(zh['status.pill.tr_on_suffix']);
  });
});

describe('发言麦克风“准备中”→就绪（N-038/S1；N-132 防抖）', () => {
  it('mic_ready{false} 不足 150ms 就变 true：不闪“准备中”；持续超过 150ms 才显示', async () => {
    vi.useFakeTimers();
    const store = new OverlayStore({ clock: () => 0 });
    let h: FeedHandlers | undefined;
    const feed: SubtitleFeed = { subscribe: async (handlers) => ((h = handlers), () => {}) };
    await store.attach(feed);
    expect(h).toBeDefined();
    // 同一帧就恢复：不算准备中
    h?.onMicReady?.(false);
    vi.advanceTimersByTime(100);
    h?.onMicReady?.(true);
    vi.advanceTimersByTime(500);
    expect(store.micReady).toBe(true);
    // 持续 false 超过阈值：才显示准备中
    h?.onMicReady?.(false);
    vi.advanceTimersByTime(149);
    expect(store.micReady).toBe(true);
    vi.advanceTimersByTime(1);
    expect(store.micReady).toBe(false);
    h?.onMicReady?.(true);
    expect(store.micReady).toBe(true);
    store.detach();
    vi.useRealTimers();
  });

  it('字幕窗跟着 store 走：防抖后再进入录音计时', async () => {
    vi.useFakeTimers();
    const store = new OverlayStore({ clock: () => 0 });
    let h: FeedHandlers | undefined;
    const feed: SubtitleFeed = { subscribe: async (handlers) => ((h = handlers), () => {}) };
    const f = fakeQuick({ tray: trayIdle as unknown as TrayState, scenes: sceneListFx as unknown as SceneList });
    render(OverlayWindow, { store, feed, quick: createOverlayQuick(f.api, f.events) });
    await vi.waitFor(() => expect(h).toBeDefined());
    chains.speak = 'capturing';
    h?.onMicReady?.(false);
    vi.advanceTimersByTime(150);
    await tick();
    expect(screen.getByTestId('speak-progress')).toHaveAttribute('data-stage', 'preparing');
    h?.onMicReady?.(true);
    await tick();
    expect(screen.getByTestId('speak-progress')).toHaveAttribute('data-stage', 'recording');
    cleanup();
    vi.useRealTimers();
  });
});
