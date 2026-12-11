// V2-2a：手柄条 / 状态胶囊 / 锁定与解锁条 / 隐藏 / 交互区上报 / ⌃⌥F 键盘模型，均走真实组件 + FakeHudDriver + 假事件源（08 §V2-2a 验收）。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { OverlayModeChangedData } from '$lib/bindings';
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
  const emit = (k: string, d: unknown) => subs[k]?.forEach((f) => f(d as never));
  return { api, emit };
}

function fakeOverlayEvents() {
  let focus: () => void = () => {};
  let relocated: () => void = () => {};
  let mode: (p: OverlayModeChangedData) => void = () => {};
  let minutesSeen: () => void = () => {};
  let autoHint: () => void = () => {};
  let minutesMode: (on: boolean) => void = () => {};
  const ev: OverlayEvents = {
    focusHandle: async (cb) => ((focus = cb), () => {}),
    relocated: async (cb) => ((relocated = cb), () => {}),
    modeChanged: async (cb) => ((mode = cb), () => {}),
    recordChanged: async () => () => {},
    minutesSeen: async (cb) => ((minutesSeen = cb), () => {}),
    autoCaptionHint: async (cb) => ((autoHint = cb), () => {}),
    minutesMode: async (cb) => ((minutesMode = cb), () => {}),
  };
  return {
    ev,
    minutesSeen: () => minutesSeen(),
    autoHint: () => autoHint(),
    focus: () => focus(),
    relocated: () => relocated(),
    mode: (p: OverlayModeChangedData) => mode(p),
    minutesMode: (on: boolean) => minutesMode(on),
  };
}

let hud: FakeHudDriver;
let restore: () => void;
// jsdom 没有布局：给交互区元素一个非零矩形，才能验证“上报了哪些区”
function stubRects() {
  return vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const id = this.getAttribute?.('data-testid');
    const sized = id === 'subtitle-topbar' || id === 'unlock-bar' || id === 'collapsed-bar';
    const w = id === 'unlock-bar' ? 50 : sized ? 100 : 0;
    const h = sized ? 30 : 0;
    return { x: 1, y: 2, left: 1, top: 2, right: 1 + w, bottom: 2 + h, width: w, height: h, toJSON: () => ({}) } as DOMRect;
  });
}

async function setup(tray: TrayState = meeting, config?: Record<string, unknown>, store = new OverlayStore({ clock: () => 0 })) {
  const f = fakeQuick({ tray, config });
  const p = fakePillApi();
  const o = fakeOverlayEvents();
  const quick = createOverlayQuick(f.api, f.events, o.ev, p.api);
  render(OverlayWindow, { store, quick });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await waitFor(() => expect(p.api.levelsWatch).toHaveBeenCalledWith(true));
  await tick();
  await tick();
  return { f, p, o, quick };
}

beforeEach(() => {
  chains.reset();
  hud = new FakeHudDriver();
  restore = setHudDriver(hud);
});
afterEach(() => {
  cleanup();
  restore();
  vi.restoreAllMocks();
});

describe('顶栏只读状态位（GD-3 / UX-7）', () => {
  it('控件齐全且没有语言/场景 chip；常驻位只有「在听」，没有胶囊按钮/弹层/七态词', async () => {
    await setup(meeting, { listen: { enabled: true } });
    for (const id of ['subtitle-top-status', 'handle-display', 'collapse-button']) {
      expect(screen.getByTestId(id)).toBeTruthy();
    }
    expect(screen.queryByTestId('lock-toggle')).toBeNull();
    expect(screen.queryByTestId('unlock-bar')).toBeNull();
    for (const id of ['scene-chip', 'lang-swap', 'speak-mode-chip', 'font-inc', 'pill-button', 'status-pill', 'rec-badge']) {
      expect(screen.queryByTestId(id)).toBeNull();
    }
    const status = screen.getByTestId('subtitle-top-status');
    expect(status).toHaveTextContent(zh['overlay.status.subtitle_on']);
    const text = status.textContent ?? '';
    for (const w of ['待命', '翻译中', '原声 →', '原声 ↔', '未运行']) expect(text).not.toContain(w);
  });

  it('发言信号（原声/静音/全停）不再改变顶栏状态位，也不写“对方听到”', async () => {
    const { p, f } = await setup(meeting, { listen: { enabled: true } });
    p.emit('passthroughState', { state: 'passing', reason: null });
    p.emit('audioLevels', { mic_dbfs: -30, out_dbfs: -30, voiced_recent: true, sending: 'orig' });
    await tick();
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_on']);
    p.emit('muteState', { on: true });
    await tick();
    f.emit.tray({ ...meeting, stopped: true });
    await tick();
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_on']);
    expect(document.body.textContent).not.toMatch(/对方(将|直接)?听|听不到你/);
  });

  it('record_changed：记录状态不挤进状态行（状态行只有「字幕 · 相位」），也不新增控件行', async () => {
    const p = fakePillApi();
    p.api.recordState.mockResolvedValue({ on: true, count: 3 });
    const f = fakeQuick({ tray: meeting });
    const quick = createOverlayQuick(f.api, f.events, fakeOverlayEvents().ev, p.api);
    render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick });
    await waitFor(() => expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_off']));
    const status = screen.getByTestId('subtitle-top-status');
    // 票 #134 6.1：状态行固定「字幕：开|关 · 相位」两项，记录不再作为第三项塞进来。
    expect(status.textContent).not.toContain(zh['overlay.switch.record']);
    expect(status.tagName).toBe('SPAN');
    expect(screen.queryByTestId('rec-badge')).toBeNull();
    expect(f.api.openMain).not.toHaveBeenCalledWith('history');
    p.emit('recordChanged', { on: false, record_id: 1, since_ms: null, count: 3, duration_s: 5 });
    await waitFor(() => expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_off']));
    expect(screen.getByTestId('subtitle-top-status').textContent).not.toContain(zh['overlay.switch.record']);
  });

  it('连续 2 句最终翻译失败 → 顶栏只读事实「翻译服务好像断了」；正文没有「现在放的是原声」类自述；恢复后自动消失', async () => {
    const { f } = await setup(meeting, { listen: { enabled: true } });
    const broken = { kind: 'ok' as const, since_ms: 0, tr_fail_streak: 2, translate_broken: true };
    f.emit.health(broken);
    await tick();
    const fact = screen.getByTestId('topbar-fact');
    expect(fact).toHaveAttribute('data-kind', 'unusable');
    expect(fact).toHaveTextContent(zh['overlay.status.translate_broken']);
    // 降级态只有顶栏事实，正文不再自述（「现在放的是原声」已于 2026-11-11 废止）
    expect(screen.queryByTestId('translate-broken-self')).toBeNull();
    expect(document.body.textContent).not.toContain('现在放的是原声');
    expect(document.body.textContent).not.toContain('已恢复');
    f.emit.health({ kind: 'ok', since_ms: 0, tr_fail_streak: 0, translate_broken: false });
    await tick();
    expect(screen.queryByTestId('topbar-fact')).toBeNull();
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_on']);
    expect(screen.queryByTestId('translate-broken-self')).toBeNull();
  });

  it('翻译断了：旁听句只显原文，译文不再上屏', async () => {
    const store = new OverlayStore({ clock: () => 0 });
    store.final({ id: 'u1', chain: 'listen', speaker: '对方 A', raw: 'hello', translated: '你好' });
    const { f } = await setup(meeting, undefined, store);
    expect(screen.getByTestId('trans')).toHaveTextContent('你好');
    f.emit.health({ kind: 'ok', since_ms: 0, tr_fail_streak: 2, translate_broken: true });
    await tick();
    expect(screen.queryByTestId('trans')).toBeNull();
    expect(screen.getByTestId('raw')).toHaveTextContent('hello');
  });

  it('WB-12：首次自动出窗的轻提示收到事件后出现一次，不新增控件行', async () => {
    const { o } = await setup();
    expect(screen.queryByTestId('auto-caption-hint')).toBeNull();
    o.autoHint();
    await tick();
    expect(screen.getByTestId('auto-caption-hint')).toHaveTextContent(zh['overlay.auto_caption_hint']);
    expect(screen.getByTestId('auto-caption-hint').tagName).toBe('SPAN');
    expect(screen.getAllByTestId('subtitle-top-status')).toHaveLength(1); // 不新增常驻位/控件行
  });

  it('受限只在明确不能用时出现；运行总闸关掉按「没在听」', async () => {
    const { f } = await setup(meeting, { listen: { enabled: true } });
    f.emit.health({ kind: 'perm_lost', since_ms: 100, tr_fail_streak: 0, translate_broken: false });
    await tick();
    expect(screen.getByTestId('topbar-fact')).toHaveTextContent(zh['overlay.status.restricted']);
    f.emit.tray({ ...meeting, run_enabled: false });
    await tick();
    expect(screen.queryByTestId('topbar-fact')).toBeNull();
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_off']);
  });
});

describe('隐藏 / 锁定 / 交互区上报', () => {
  it('收起按钮调 cmd.overlay.hide 且出可撤销「字幕已收起 · 撤销」；点它走 cmd.overlay.show（UX-4）', async () => {
    const { f } = await setup();
    await fireEvent.click(screen.getByTestId('collapse-button'));
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.overlay.hide', undefined);
    const act = await screen.findByTestId('toast-action');
    expect(act.textContent).toBe(zh['overlay.collapsed.undo_line']);
    await fireEvent.click(act);
    expect(f.api.quickRun).toHaveBeenLastCalledWith('cmd.overlay.show', undefined);
  });

  it('点击穿透已移除：交互区照常上报手柄条与顶栏，没有穿透档位可切', async () => {
    stubRects();
    await setup();
    await waitFor(() => expect(hud.regions.length).toBeGreaterThan(0), { timeout: 2000 });
    expect(hud.regions).toContainEqual({ x: 1, y: 2, w: 100, h: 30 });
    expect(screen.queryByTestId('lock-toggle')).toBeNull();
    expect(screen.queryByTestId('unlock-bar')).toBeNull();
  });
});

describe('键盘模型（⌃⌥F）', () => {
  it('overlay_focus_handle → requestKey 恰 1 次并聚焦首个控件；←→/Home/End 漫游；Esc → releaseKey', async () => {
    const { o } = await setup();
    o.focus();
    await waitFor(() => expect(hud.count('requestKey')).toBe(1));
    const first = screen.getByRole('switch', { name: zh['overlay.switch.translate'] });
    await waitFor(() => expect(document.activeElement).toBe(first));
    await fireEvent.keyDown(first, { key: 'ArrowRight' });
    expect(document.activeElement).toBe(screen.getByRole('switch', { name: zh['overlay.switch.voice'] }));
    await fireEvent.keyDown(document.activeElement as Element, { key: 'End' });
    expect(document.activeElement).toBe(screen.getByTestId('collapse-button'));
    await fireEvent.keyDown(document.activeElement as Element, { key: 'ArrowRight' });
    expect(document.activeElement).toBe(first);
    await fireEvent.keyDown(first, { key: 'Escape' });
    await waitFor(() => expect(hud.count('releaseKey')).toBe(1));
  });

  it('←/→ 漫游跳过 disabled 项；Home 回到首项（复用 lib/a11y/roving）', async () => {
    const { f } = await setup(meeting, { listen: { enabled: true } });
    f.emit.health({ kind: 'perm_lost', since_ms: 100, tr_fail_streak: 0, translate_broken: false });
    await tick();
    const display = screen.getByTestId('handle-display');
    expect(display).toBeDisabled();
    const record = screen.getByRole('switch', { name: zh['overlay.switch.record'] });
    record.focus();
    await fireEvent.keyDown(record, { key: 'ArrowRight' });
    expect(document.activeElement).toBe(screen.getByTestId('collapse-button'));
    await fireEvent.keyDown(screen.getByTestId('collapse-button'), { key: 'Home' });
    expect(document.activeElement).toBe(screen.getByRole('switch', { name: zh['overlay.switch.translate'] }));
  });

  it('取键失败：不抛、顶栏仍可鼠标操作', async () => {
    const { o } = await setup();
    hud.keyResult = { key: false, reason: 'no_activation_policy' };
    o.focus();
    await waitFor(() => expect(hud.count('requestKey')).toBe(1));
    expect(screen.getByTestId('collapse-button')).toBeTruthy();
  });

  it('旧锁定态已不存在：带 cite 穿透配置也不会出现解锁条', async () => {
    await setup(meeting, { subtitle: { click_through: 'full' } });
    expect(screen.queryByTestId('unlock-bar')).toBeNull();
    expect(screen.queryByTestId('lock-toggle')).toBeNull();
  });
});

describe('形态 A/B（展开 ↔ 收成小条）', () => {
  it('subtitle.collapsed 为真时收成小条；小条显示最新译文，⤢ 展开写回 false', async () => {
    stubRects();
    const { f } = await setup(meeting, { subtitle: { collapsed: true } });
    await screen.findByTestId('collapsed-bar');
    expect(screen.queryByTestId('subtitle-topbar')).toBeNull();
    await fireEvent.click(screen.getByTestId('collapsed-expand'));
    await waitFor(() => expect(f.api.setConfig).toHaveBeenLastCalledWith({ subtitle: { collapsed: false } }));
    await screen.findByTestId('subtitle-topbar');
  });

  it('Q72：状态点是只读展示（role=img、不是按钮/漫游项），点击不触发暂停旁听', async () => {
    stubRects();
    const { f } = await setup(meeting, { subtitle: { collapsed: true } });
    const dot = await screen.findByTestId('collapsed-state');
    expect(dot.tagName).not.toBe('BUTTON');
    expect(dot).toHaveAttribute('role', 'img');
    expect(dot.getAttribute('aria-label')).toBeTruthy();
    expect(dot).not.toHaveAttribute('data-handle-item');
    expect(dot.closest('button')).toBeNull();
    await fireEvent.click(dot);
    expect(f.api.quickRun).not.toHaveBeenCalledWith('cmd.listen.pause_toggle', undefined);
  });
});

describe('前端接线遗漏（N-401 纪要徽章 / N-352 录音上限提示）', () => {
  async function withFeed(config?: Record<string, unknown>) {
    const handlers: { current: import('./store.svelte').FeedHandlers | null } = { current: null };
    const store = new OverlayStore({ clock: () => 0 });
    await store.attach({ subscribe: async (h) => ((handlers.current = h), () => {}) });
    const ctx = await setup(meeting, config, store);
    return { ...ctx, store, h: handlers };
  }

  it('没有 minutes_count 信号时不出纪要钮；信号到后显示 +N，点开后清零并去 minutes 路由', async () => {
    const { h, f } = await withFeed();
    expect(screen.queryByTestId('handle-minutes')).toBeNull();
    h.current?.onMinutesCount?.(9, 0);
    await tick();
    expect(screen.getByTestId('handle-minutes')).toBeTruthy();
    expect(screen.queryByTestId('icon-button-badge')).toBeNull();
    h.current?.onMinutesCount?.(9, 3);
    await tick();
    expect(screen.getByTestId('icon-button-badge').textContent).toBe('3');
    await fireEvent.click(screen.getByTestId('handle-minutes'));
    await tick();
    expect(screen.queryByTestId('icon-button-badge')).toBeNull();
    expect(f.api.openMain).toHaveBeenCalledWith('minutes');
  });

  it('N-770：主窗口看过纪要（ui_minutes_seen）也清零角标；之后新增的条数重新计数', async () => {
    const { h, o } = await withFeed();
    h.current?.onMinutesCount?.(9, 3);
    await tick();
    expect(screen.getByTestId('icon-button-badge').textContent).toBe('3');
    o.minutesSeen();
    await tick();
    expect(screen.queryByTestId('icon-button-badge')).toBeNull();
    h.current?.onMinutesCount?.(9, 4);
    await tick();
    expect(screen.getByTestId('icon-button-badge').textContent).toBe('1');
  });

  it('换了会议（session_id 变）基线清零', async () => {
    const { h, store } = await withFeed();
    h.current?.onMinutesCount?.(1, 4);
    store.markMinutesSeen();
    h.current?.onMinutesCount?.(2, 1);
    await tick();
    expect(store.minutesBadge).toBe(1);
  });

});

describe('单顶栏（D2 / 票 05）', () => {
  it('只有一个标题与一个在听状态；旧手柄条不再渲染标题/状态', async () => {
    await setup();
    expect(screen.getAllByTestId('subtitle-title')).toHaveLength(1);
    expect(screen.getAllByTestId('subtitle-top-status')).toHaveLength(1);
    expect(screen.queryByTestId('overlay-title')).toBeNull();
    expect(screen.queryByTestId('top-status')).toBeNull();
    expect(screen.queryByTestId('statusbar')).toBeNull();
  });

  it('四开关写各自的键：翻译字幕 / 听译文 / 总结 / 记录', async () => {
    const { f } = await setup();
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.translate'] }));
    expect(f.api.setConfig).toHaveBeenCalledWith({ listen: { enabled: true } });
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.voice'] }));
    expect(f.api.setConfig).toHaveBeenCalledWith({ listen: { voice: true } });
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.minutes'] }));
    expect(f.api.setConfig).toHaveBeenCalledWith({ llm: { tasks: { minutes: { enabled: true } } } });
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.record'] }));
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.record.toggle', undefined);
  });

  it('收起按钮可用：走 cmd.overlay.hide 并给可撤销', async () => {
    const { f } = await setup();
    await fireEvent.click(screen.getByTestId('collapse-button'));
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.overlay.hide', undefined);
    const act = await screen.findByTestId('toast-action');
    expect(act.textContent).toBe(zh['overlay.collapsed.undo_line']);
  });
});

describe('总结带：不再整窗切换（字幕窗 §4 / §6.2）', () => {
  it('打开总结只在内容区上方多一条带：标题、字幕区、显示内容都不受影响', async () => {
    await setup(meeting, { subtitle: { show: 'both', font_size: 20 }, llm: { tasks: { minutes: { enabled: true } } } });
    await waitFor(() => expect(screen.queryByTestId('summary-band')).not.toBeNull());
    expect(screen.getByTestId('subtitle-title')).toHaveTextContent(zh['overlay.region']);
    expect(screen.getByTestId('handle-display')).not.toBeDisabled();
    expect(screen.getByTestId('subtitles')).toBeTruthy();
    expect(screen.queryByTestId('minutes-mode')).toBeNull();
  });
});
