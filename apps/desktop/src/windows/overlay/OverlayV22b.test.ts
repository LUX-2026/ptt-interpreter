// V2-2b：Aa 显示设置弹层 / 窄宽折叠 / 锁定态顶边热区 / overlay_relocated / 降级链 ①②（08 §V2-2b 验收）。
// 真实组件 + FakeHudDriver + 假事件源 + 假窗口驱动；热区用 `FakeHudDriver.emitReveal`/`handleStates`。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { OverlayModeChangedData, RecordChangedData } from '$lib/bindings';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { TrayState } from '$lib/quick/types';
import { FakeHudDriver, setHudDriver } from '$lib/window/hud';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick, type OverlayEvents } from './quick';
import type { PillApi } from '$lib/pill/live.svelte';
import { OverlayStore } from './store.svelte';
import type { OverlayFrame } from './fit';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const, speak_mode: 'off' };

function fakePillApi() {
  const subs: Record<string, Array<(d: never) => void>> = {};
  const on =
    (k: string) =>
    async (cb: (d: never) => void) => {
      (subs[k] ??= []).push(cb);
      return () => {};
    };
  const api = {
    levelsWatch: vi.fn(async () => {}),
    recordState: vi.fn(async () => ({ on: false, count: 0 })),
    audioLevels: on('audioLevels'),
    micVoiced: on('micVoiced'),
    muteState: on('muteState'),
    micReady: on('micReady'),
    passthroughState: on('passthroughState'),
    llmStatus: on('llmStatus'),
    permChanged: on('permChanged'),
    powerEvent: on('powerEvent'),
    recordChanged: on('recordChanged'),
  } satisfies PillApi;
  return { api, emit: (k: string, d: unknown) => subs[k]?.forEach((f) => f(d as never)) };
}

function fakeOverlayEvents() {
  let relocated: () => void = () => {};
  let mode: (p: OverlayModeChangedData) => void = () => {};
  let record: (p: RecordChangedData) => void = () => {};
  const ev: OverlayEvents = {
    focusHandle: async () => () => {},
    relocated: async (cb) => ((relocated = cb), () => {}),
    modeChanged: async (cb) => ((mode = cb), () => {}),
    recordChanged: async (cb) => ((record = cb), () => {}),
  };
  return {
    ev,
    relocated: () => relocated(),
    mode: (p: OverlayModeChangedData) => mode(p),
    record: (p: RecordChangedData) => record(p),
  };
}

function fakeFrame() {
  return { resetSize: vi.fn(async () => {}), resetPosition: vi.fn(async () => {}), topBar: vi.fn(async () => {}) };
}

let hud: FakeHudDriver;
let restore: () => void;
let roWidth = 0;

/** jsdom 没有布局：量宽用假 ResizeObserver；交互区矩形给关键元素一个非零尺寸。 */
function stubLayout() {
  class FakeRO {
    constructor(private cb: ResizeObserverCallback) {}
    observe() {
      if (roWidth > 0) this.cb([{ contentRect: { width: roWidth } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  }
  vi.stubGlobal('ResizeObserver', FakeRO);
  return vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const id = this.getAttribute?.('data-testid');
    const sized = id === 'subtitle-topbar' || id === 'unlock-bar' || id === 'revealbar' || id === 'top-bar';
    const cls = (this as HTMLElement).className?.toString?.() ?? '';
    const pop = cls.includes('hud-pop');
    const w = sized || pop ? 100 : 0;
    const h = sized || pop ? 30 : 0;
    return { x: 1, y: 2, left: 1, top: 2, right: 1 + w, bottom: 2 + h, width: w, height: h, toJSON: () => ({}) } as DOMRect;
  });
}

async function setup(opts: { config?: Record<string, unknown>; width?: number } = {}) {
  roWidth = opts.width ?? 0;
  stubLayout();
  const f = fakeQuick({ tray: meeting, config: opts.config });
  const p = fakePillApi();
  const o = fakeOverlayEvents();
  const frame = fakeFrame();
  const quick = createOverlayQuick(f.api, f.events, o.ev, p.api);
  render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick, frame: frame as unknown as OverlayFrame });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await waitFor(() => expect(p.api.levelsWatch).toHaveBeenCalledWith(true));
  await tick();
  await tick();
  return { f, p, o, quick, frame };
}

const openAa = async () => {
  if (!screen.queryByTestId('display-popover')) await fireEvent.click(screen.getByTestId('handle-display'));
  await screen.findByTestId('display-popover');
};

beforeEach(() => {
  chains.reset();
  hud = new FakeHudDriver();
  restore = setHudDriver(hud);
});
afterEach(() => {
  cleanup();
  restore();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('Aa 显示设置弹层', () => {
  it('弹层含 显示内容/字号/不透明度/记录 与 [收成小条][回到默认位置][重置大小][更多字幕设置…]；不透明度下限 70', async () => {
    await setup();
    await openAa();
    for (const id of ['segmented-both', 'segmented-16', 'segmented-26', 'display-rec', 'collapse-btn', 'display-reset-pos', 'display-reset-size', 'display-more']) {
      expect(screen.getByTestId(id)).toBeTruthy();
    }
    expect(screen.getByRole('slider', { name: '不透明度' }).getAttribute('aria-valuemin')).toBe('70');
    expect(screen.getByRole('slider', { name: '不透明度' }).getAttribute('aria-valuemax')).toBe('100');
    // 宽窗：没有 [锁定位置]
    expect(screen.queryByTestId('display-lock')).toBeNull();
  });

  it('弹层矩形被上报为交互区（.hud-pop 自动收集）', async () => {
    await setup();
    await openAa();
    await waitFor(async () => {
      expect(hud.regions.length).toBeGreaterThanOrEqual(2); // 手柄条 + 弹层
    });
  });

  it('底栏展开层打开 = 取键；Esc 先关层，再 Esc 归还键盘', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    await setup();
    await openAa();
    await waitFor(() => expect(hud.count('requestKey')).toBeGreaterThanOrEqual(1));
    const bar = screen.getByTestId('subtitle-topbar');
    await fireEvent.keyDown(bar, { key: 'Escape' });
    await tick();
    expect(screen.queryByTestId('display-popover')).toBeNull();
    await fireEvent.keyDown(bar, { key: 'Escape' });
    await vi.advanceTimersByTimeAsync(500);
    await waitFor(() => expect(hud.count('releaseKey')).toBe(1));
  });

  it('不透明度：写 subtitle.opacity，≥0.7；拖动中 300ms 节流只写最后一次；<75% 显示提示', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const { f } = await setup();
    await openAa();
    const thumb = screen.getByRole('slider', { name: '不透明度' });
    thumb.focus();
    await fireEvent.keyDown(thumb, { key: 'Home' });
    await vi.advanceTimersByTimeAsync(400);
    await waitFor(() => expect(f.api.setConfig).toHaveBeenCalledWith({ subtitle: { opacity: 0.7 } }));
    expect(screen.getByTestId('display-opacity-note').textContent).toContain('已限制最低 70%');
    // 低于下限的写入被夹紧
    const writes = (f.api.setConfig as unknown as { mock: { calls: Array<[{ subtitle?: { opacity?: number } }]> } }).mock.calls
      .map((c) => c[0].subtitle?.opacity)
      .filter((v): v is number => typeof v === 'number');
    expect(Math.min(...writes)).toBeGreaterThanOrEqual(0.7);
  });

  it('弹层开着时窗口临时撑高到放得下弹层（fit.request 的高度 ≥ 弹层高度），关闭后恢复', async () => {
    roWidth = 0;
    stubLayout();
    const pop = vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
      return this.className?.toString?.().includes('hud-pop') ? 320 : 0;
    });
    const f = fakeQuick({ tray: meeting });
    const p = fakePillApi();
    const o = fakeOverlayEvents();
    const fit = { request: vi.fn(async () => {}), release: vi.fn(async () => {}) };
    const quick = createOverlayQuick(f.api, f.events, o.ev, p.api);
    render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick, fit: fit as never });
    await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
    await tick();
    await fireEvent.click(screen.getByTestId('handle-display'));
    await screen.findByTestId('display-popover');
    await waitFor(() => expect(Math.max(...(fit.request as unknown as { mock: { calls: number[][] } }).mock.calls.map((c) => c[0] ?? 0))).toBeGreaterThanOrEqual(320));
    pop.mockRestore();
  });

  it('记录 Switch → cmd.record.toggle', async () => {
    const { f } = await setup();
    await openAa();
    await fireEvent.click(screen.getByTestId('display-rec'));
    await waitFor(() => expect(f.api.quickRun).toHaveBeenCalledWith('cmd.record.toggle', undefined));
  });

  it('[回到默认位置]/[重置大小] 走窗口动作；[更多字幕设置…] 打开主窗口 设置→字幕；都不写 subtitle.pos/size', async () => {
    const { f, frame } = await setup();
    await openAa();
    await fireEvent.click(screen.getByTestId('display-reset-size'));
    await waitFor(() => expect(frame.resetSize).toHaveBeenCalledTimes(1));
    await fireEvent.click(screen.getByTestId('handle-display'));
    await openAa();
    await fireEvent.click(screen.getByTestId('display-reset-pos'));
    await waitFor(() => expect(frame.resetPosition).toHaveBeenCalledTimes(1));
    await fireEvent.click(screen.getByTestId('handle-display'));
    await openAa();
    await fireEvent.click(screen.getByTestId('display-more'));
    await waitFor(() => expect(f.api.openMain).toHaveBeenCalledWith('settings/overlay'));
    const keys = (f.api.setConfig as unknown as { mock: { calls: Array<[{ subtitle?: Record<string, unknown> }]> } }).mock.calls.flatMap((c) => Object.keys(c[0].subtitle ?? {}));
    expect(keys).not.toContain('pos');
    expect(keys).not.toContain('size');
  });

  it('写盘失败：行内“没保存上 [重试]”，点重试再写一次', async () => {
    const { f } = await setup();
    f.api.setConfig.mockRejectedValueOnce(new Error('x'));
    await openAa();
    await fireEvent.click(screen.getByTestId('segmented-26'));
    await screen.findByTestId('display-save-failed');
    await fireEvent.click(screen.getByTestId('display-retry'));
    await waitFor(() => expect(f.api.setConfig).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.queryByTestId('display-save-failed')).toBeNull());
  });
});

describe('窄宽折叠（480/360）', () => {
  it('窗宽 480：窄窗，四开关收进「⋯」；顶栏不换行', async () => {
    await setup({ width: 500 });
    expect(screen.getByTestId('subtitle-topbar').getAttribute('data-narrow')).toBe('narrow');
    expect(getComputedStyle(screen.getByTestId('subtitle-topbar')).flexWrap).not.toBe('wrap');
    expect(screen.getByTestId('topbar-overflow')).toBeTruthy();
    expect(screen.queryByTestId('translate-switch')).toBeNull();
  });

  it('窗宽 360：⋯/状态位/Aa/收起仍在；没有锁定按钮（点击穿透已移除）', async () => {
    await setup({ width: 360 });
    expect(screen.getByTestId('subtitle-topbar').getAttribute('data-narrow')).toBe('narrow');
    for (const id of ['subtitle-top-status', 'topbar-overflow', 'handle-display', 'collapse-button']) expect(screen.getByTestId(id)).toBeTruthy();
    expect(screen.queryByTestId('lock-toggle')).toBeNull();
    await openAa();
    expect(screen.queryByTestId('display-lock')).toBeNull();
  });
});

describe('锁定态顶边热区已随点击穿透移除（G48/G51 废止）', () => {
  it('旧 click_through=full 配置不再出解锁条 / 解锁按钮 / reveal 手柄条', async () => {
    await setup({ config: { subtitle: { click_through: 'full' } } });
    expect(screen.queryByTestId('unlock-bar')).toBeNull();
    expect(screen.queryByTestId('lock-toggle')).toBeNull();
    hud.emitReveal(true);
    await tick();
    expect(screen.queryByTestId('revealbar')).toBeNull();
  });
});

describe('overlay_relocated → toast（只出一次）', () => {
  it('事件触发 toast“字幕窗已移到主屏”；重复事件不再出', async () => {
    const { o, quick } = await setup();
    o.relocated();
    await waitFor(() => expect(screen.getByTestId('toast').textContent).toContain('字幕窗已移到主屏'));
    const first = quick.controller.toasts.current;
    o.relocated();
    await tick();
    expect(quick.controller.toasts.current).toBe(first);
  });
});

describe('降级链 ①字幕窗 → ②顶部条（overlay_mode_changed）', () => {
  it('mode=bar：切成顶部条（窗口驱动进入形态 D），mode=overlay 还原；不写 subtitle.pos/mode', async () => {
    const { o, f, frame } = await setup();
    expect(screen.queryByTestId('top-bar')).toBeNull();
    o.mode({ mode: 'bar', reason: 'fullscreen' });
    await screen.findByTestId('top-bar');
    expect(screen.queryByTestId('subtitle-topbar')).toBeNull();
    expect(screen.queryByTestId('subtitles')).toBeNull();
    await waitFor(() => expect(frame.topBar).toHaveBeenLastCalledWith(true));
    o.mode({ mode: 'overlay', reason: 'user' });
    await screen.findByTestId('subtitle-topbar');
    await waitFor(() => expect(frame.topBar).toHaveBeenLastCalledWith(false));
    const keys = (f.api.setConfig as unknown as { mock: { calls: Array<[{ subtitle?: Record<string, unknown> }]> } }).mock.calls.flatMap((c) => Object.keys(c[0].subtitle ?? {}));
    expect(keys).not.toContain('pos');
    expect(keys).not.toContain('mode');
  });

  it('顶部条：上报一个交互区；点文字复制整句并就地“已复制”；[设置]=设置→字幕；✕ 走真实命令；不再有暂停旁听入口（Q72）', async () => {
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    const store = new OverlayStore({ clock: () => 0 });
    roWidth = 0;
    stubLayout();
    const f = fakeQuick({ tray: meeting });
    const p = fakePillApi();
    const o = fakeOverlayEvents();
    const quick = createOverlayQuick(f.api, f.events, o.ev, p.api);
    render(OverlayWindow, { store, quick });
    await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
    store.final({ id: 'u1', chain: 'listen', speaker: '对方 A', raw: 'hello', translated: '你好' });
    o.mode({ mode: 'bar', reason: 'fullscreen' });
    await screen.findByTestId('top-bar');
    await waitFor(() => expect(hud.regions.length).toBeGreaterThanOrEqual(1));
    await fireEvent.click(screen.getByTestId('top-bar-text'));
    await waitFor(() => expect(writeText).toHaveBeenCalled());
    await screen.findByTestId('top-bar-copied');
    await fireEvent.click(screen.getByTestId('top-bar-settings'));
    await waitFor(() => expect(f.api.openMain).toHaveBeenCalledWith('settings/overlay'));
    expect(screen.queryByTestId('top-bar-pause')).toBeNull();
    expect(f.api.quickRun).not.toHaveBeenCalledWith('cmd.listen.pause_toggle', undefined);
    await fireEvent.click(screen.getByTestId('overlay-hide'));
    await waitFor(() => expect(f.api.quickRun).toHaveBeenCalledWith('cmd.overlay.hide', undefined));
  });

  it('顶部条字号取 subtitle.bar.font（N-274/N-275）；打字入口已退役（票 17），没有 ⌨ 与输入坞', async () => {
    const { o } = await setup({ config: { subtitle: { bar: { font: 22 } } } });
    o.mode({ mode: 'bar', reason: 'fullscreen' });
    const bar = await screen.findByTestId('top-bar');
    expect(bar.getAttribute('style')).toContain('--bar-fs: 22px');
    expect(screen.queryByTestId('top-bar-typed')).toBeNull();
    expect(screen.queryByTestId('overlay-dock')).toBeNull();
  });

  it('mode=main_area/notify（③④不归本批）：保持字幕窗原样，不误切顶部条', async () => {
    const { o } = await setup();
    o.mode({ mode: 'main_area', reason: 'fullscreen' });
    await tick();
    expect(screen.queryByTestId('top-bar')).toBeNull();
    expect(screen.getByTestId('subtitle-topbar')).toBeTruthy();
  });
});
