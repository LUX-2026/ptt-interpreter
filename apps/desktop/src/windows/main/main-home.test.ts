// 票 24：主窗口 IA —— 左栏恰好三项「设备状态 / 历史记录 / 设置」、无独立体检页、⌘3 不进入状态页。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import '@testing-library/jest-dom/vitest';
import { chains } from '$lib/stores/chains.svelte';
import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import { HomeStore } from '$lib/home/home.svelte';
import { fakeHome } from '$lib/home/testkit';
import { SelfTestStore } from '$lib/selftest/store.svelte';
import { fakeSelfTest, result } from '$lib/selftest/testkit';
import type { TrayState } from '$lib/quick/types';
import trayIdle from '../../../../../tests/fixtures/quick/tray_state.idle.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import MainWindow from './MainWindow.svelte';

const tray = { ...(trayIdle as unknown as TrayState), ai_unconfigured: false, banner: null } as TrayState;
const loadSetup = async () => ({ onboardingGuided: false, aiConfigured: true });

async function mount() {
  const f = fakeQuick({ tray, config: {} });
  const quick = new QuickController(f.api, f.events);
  const h = fakeHome();
  const home = new HomeStore(h.api, quick);
  const st = fakeSelfTest({ last: result() });
  const selftest = new SelfTestStore(st.api);
  render(MainWindow, { quick, home, selftest, loadSetup });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await waitFor(() => expect(selftest.loaded).toBe(true));
  await tick();
  await tick();
  return { f };
}
const page = () => screen.getByTestId('route').getAttribute('data-route');
const nav = (name: string) => screen.getByRole('button', { name });

beforeEach(() => {
  location.hash = '';
  chains.reset();
});
afterEach(cleanup);

describe('主窗口三项导航', () => {
  it('左栏恰好三项：设备状态 / 历史记录 / 设置；默认落在设备状态', async () => {
    await mount();
    const names = Array.from(document.querySelectorAll('nav button')).map((b) => b.textContent?.trim());
    expect(names).toEqual(['设备状态', '历史记录', '设置']);
    expect(names).toHaveLength(3);
    expect(page()).toBe('home');
    expect(nav('设备状态')).toHaveAttribute('aria-current', 'page');
    expect(screen.getByTestId('home-page')).toBeTruthy();
  });

  it('没有独立体检页：不存在「状态与诊断」导航项，也没有 status-page 内容', async () => {
    await mount();
    expect(Array.from(document.querySelectorAll('nav button')).some((b) => b.textContent?.includes('状态与诊断'))).toBe(false);
    expect(screen.queryByTestId('status-page')).toBeNull();
    expect(screen.queryByTestId('selftest-card')).toBeNull();
  });

  it('⌘3 不进入独立状态页：停在原页', async () => {
    await mount();
    await fireEvent.keyDown(window, { key: '3', metaKey: true });
    await tick();
    expect(page()).toBe('home');
    await fireEvent.click(nav('历史记录'));
    await fireEvent.keyDown(window, { key: '3', metaKey: true });
    await tick();
    expect(page()).toBe('hist');
    expect(screen.queryByTestId('status-page')).toBeNull();
  });

  it('focus 落点（spec/ipc/09 / 票 A4）：home?focus=listen_source 滚到听源行、短暂高亮并清掉查询串', async () => {
    location.hash = '#/home?focus=listen_source';
    await mount();
    await waitFor(() => expect(location.hash).toBe('#/home'));
    const row = document.querySelector('[data-listen-source-row]') as HTMLElement;
    expect(row).toBeTruthy();
    expect(row.dataset.flash).toBe('1');
    expect(document.activeElement).toBe(screen.getByTestId('listen-source-select'));
    expect(page()).toBe('home');
  });

  it('focus 落点（票 16）：home?focus=input_device 滚到输入设备行、聚焦下拉并清掉查询串', async () => {
    location.hash = '#/home?focus=input_device';
    await mount();
    await waitFor(() => expect(location.hash).toBe('#/home'));
    const row = document.querySelector('[data-device-input-row]') as HTMLElement;
    expect(row).toBeTruthy();
    expect(row.dataset.flash).toBe('1');
    expect(document.activeElement).toBe(screen.getByTestId('device-input-select'));
    expect(page()).toBe('home');
  });

  it('focus 落点（票 29）：home?focus=speak 滚到说组发言方式行并聚焦试说入口，清掉查询串', async () => {
    location.hash = '#/home?focus=speak';
    await mount();
    await waitFor(() => expect(location.hash).toBe('#/home'));
    const row = screen.getByTestId('speak-mode-row');
    expect(row.dataset.flash).toBe('1');
    const active = document.activeElement as HTMLElement | null;
    const tryHold = screen.queryByTestId('home-try-hold');
    const seg = screen.getByTestId('home-speak-mode');
    expect(active === tryHold || (active !== null && seg.contains(active))).toBe(true);
    expect(page()).toBe('home');
  });

  it('未识别的 focus：只完成导航、不滚动、不报错，并清掉查询串', async () => {
    location.hash = '#/home?focus=nope';
    await mount();
    await waitFor(() => expect(location.hash).toBe('#/home'));
    const row = document.querySelector('[data-listen-source-row]') as HTMLElement;
    expect(row.dataset.flash).toBeUndefined();
    expect(page()).toBe('home');
  });

  it('旧 status / prep 深链归一到设备状态页（不产生独立页）', async () => {
    const { f } = await mount();
    f.emit.open('status');
    await waitFor(() => expect(page()).toBe('home'));
    expect(location.hash).toBe('#/home');
    f.emit.open('prep?selftest=run');
    await tick();
    expect(page()).toBe('home');
    expect(screen.queryByTestId('status-page')).toBeNull();
  });
});
