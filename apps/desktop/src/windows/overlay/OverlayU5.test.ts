// U5：会中 UI 与说话人显示（X-09/10/12/13、V2-04/06/07、W-05、S1/S5、B342、B438、N-028 前端接线）。
// 走真实 OverlayWindow + OverlayStore + 真实 createOverlayQuick（只替换 IPC/事件的替身），不 mock 掉组件本身。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import zh from '$lib/i18n/zh-CN.json';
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
import { OverlayStore, type FeedHandlers, type SubtitleFeed } from './store.svelte';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const };
let now = 0;
const mkStore = () => new OverlayStore({ clock: () => now });
const fin = (id: string, translated: string | null, raw: string, speaker = 'spk0', uncertain = false, chain: 'listen' | 'speak' = 'listen') => ({
  id,
  chain,
  speaker,
  uncertain,
  raw,
  translated,
});

async function setup(over: { config?: Record<string, unknown>; feed?: SubtitleFeed } = {}) {
  const f = fakeQuick({ tray: meeting, scenes: sceneListFx as unknown as SceneList, config: over.config });
  const quick = createOverlayQuick(f.api, f.events);
  const store = mkStore();
  const r = render(OverlayWindow, { store, quick, feed: over.feed });
  await waitFor(() => expect(f.api.getConfig).toHaveBeenCalled());
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await tick();
  await tick();
  return { f, quick, store, ...r };
}

beforeEach(() => {
  now = 0;
  chains.reset();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('X-09：降级行不是死胡同', () => {
  it('字幕通道没连上：给 [重试] 与 [打开主窗口]；重试成功后提示消失，打开主窗口走 quick_open_main', async () => {
    const subscribe = vi
      .fn()
      .mockRejectedValueOnce(new Error('boom'))
      .mockResolvedValue(() => {});
    const { f } = await setup({ feed: { subscribe } });
    const line = await screen.findByTestId('overlay-degraded');
    expect(line).toHaveTextContent('字幕通道没连上');
    await fireEvent.click(screen.getByTestId('degraded-open-main'));
    expect(f.api.openMain).toHaveBeenCalledWith('home');
    await fireEvent.click(screen.getByTestId('degraded-retry'));
    await waitFor(() => expect(screen.queryByTestId('overlay-degraded')).toBeNull());
    expect(subscribe).toHaveBeenCalledTimes(2);
  });
});

describe('W-05 / N-028：未朗读 ▶ 与后端信号', () => {
  it('未朗读行点一下走 subtitle_listen（只自听）；只有播放成功才移除标记', async () => {
    const { f, store } = await setup();
    store.final(fin('5', '你好', 'hello'));
    store.unspoken('5');
    await tick();
    expect(screen.getByTestId('unspoken-btn')).toHaveAccessibleName('听这句译文（这句还没念过）');
    expect(screen.getByTestId('unspoken-btn')).toHaveTextContent('未念 ▶');
    await fireEvent.click(screen.getByTestId('unspoken-btn'));
    await waitFor(() => expect(f.api.subtitleListen).toHaveBeenCalledWith(5, 'listen', '你好'));
    // 点击起播不清标记：只有后端 `subtitle_unread.spoken_utt_id`（实际播放成功）才清。
    expect(screen.getByTestId('unspoken-btn')).toBeInTheDocument();
    store.setUnread({ count: 0, firstUttId: null, pauseReasons: [], spokenUttId: 5 });
    await waitFor(() => expect(screen.queryByTestId('unspoken-btn')).toBeNull());
  });

  it('自听失败：给白话提示，按钮保留（可再试）', async () => {
    const { f, store } = await setup();
    f.api.subtitleListen.mockRejectedValueOnce(new Error('x'));
    store.final(fin('7', '你好', 'hello'));
    store.unspoken('7');
    await tick();
    await fireEvent.click(screen.getByTestId('unspoken-btn'));
    expect(await screen.findByText('这句没合成出来，再点一次试试。')).toBeInTheDocument();
    expect(screen.getByTestId('unspoken-btn')).toBeInTheDocument();
  });

  it('后台合成失败（tts_listen_failed）就地给白话，不清未念标记', async () => {
    const { store } = await setup();
    store.final(fin('8', '你好', 'hello'));
    store.unspoken('8');
    await tick();
    store.listenFailedUtt = '8';
    expect(await screen.findByText('这句没合成出来，再点一次试试。')).toBeInTheDocument();
    expect(screen.getByTestId('unspoken-btn')).toBeInTheDocument();
  });

  it('tts_listen_failed 真实走订阅（后端事件 → store → 就地提示），不是测试直接写状态', async () => {
    const captured: { handlers: FeedHandlers | null } = { handlers: null };
    const feed: SubtitleFeed = {
      subscribe: async (h) => {
        captured.handlers = h;
        return () => {};
      },
    };
    const { store } = await setup({ feed });
    store.final(fin('12', '你好', 'hello'));
    store.unspoken('12');
    await tick();
    captured.handlers?.onListenFailed?.('12');
    expect(await screen.findByText('这句没合成出来，再点一次试试。')).toBeInTheDocument();
    expect(screen.getByTestId('unspoken-btn')).toBeInTheDocument();
    expect(store.listenFailedUtt).toBeNull(); // 取走即清，不重复弹
  });

  it('已念过的句子也能点「▶ 听」：传该句完整译文与链路，只自听', async () => {
    const { f, store } = await setup();
    store.final(fin('9', '你好', 'hello'));
    await tick();
    await fireEvent.click(screen.getByTestId('listen-btn'));
    await waitFor(() => expect(f.api.subtitleListen).toHaveBeenCalledWith(9, 'listen', '你好'));
  });

  it('发言链路（speak）的行内「听」也按该行链路传参，不改写成旁听', async () => {
    const { f, store } = await setup();
    store.final(fin('10', 'Hello', '你好', 'spk1', false, 'speak'));
    await tick();
    await fireEvent.click(screen.getByTestId('listen-btn'));
    await waitFor(() => expect(f.api.subtitleListen).toHaveBeenCalledWith(10, 'speak', 'Hello'));
  });

  it('取消“识别中”占位：旁听留「没听清」一行，已定稿的不受影响（WB-3）', async () => {
    const { store } = await setup();
    store.draft({ id: '1', chain: 'listen', speaker: '' });
    store.final(fin('2', '你好', 'hello'));
    await tick();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(2);
    store.cancelDraft('1', 'listen');
    store.cancelDraft('2', 'listen'); // 已定稿：忽略
    await tick();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(2);
    expect(screen.getByTestId('unrecognized-mark')).toHaveTextContent(zh['overlay.unrecognized']);
    expect(screen.getByTestId('trans')).toHaveTextContent('你好');
  });

  it('perf_warning 显示后端白话并可关闭、12 秒自动撤下；追赶倍速不做提示（票 66：spec 内无该提示）', async () => {
    const { store } = await setup();
    store.setCatchup(1.3);
    await tick();
    expect(screen.queryByTestId('catchup-note')).toBeNull();

    store.setPerf('synth_slow', '合成速度偏慢');
    await tick();
    expect(screen.getByTestId('overlay-perf')).toHaveTextContent('合成速度偏慢');
    await fireEvent.click(screen.getByTestId('perf-dismiss'));
    expect(screen.queryByTestId('overlay-perf')).toBeNull();

    store.setPerf('diar_degraded', null); // 后端没给 hint：用前端兜底白话
    await tick();
    expect(screen.getByTestId('overlay-perf')).toHaveTextContent('系统有点忙');
    now = 13_000;
    store.tick();
    await tick();
    expect(screen.queryByTestId('overlay-perf')).toBeNull();
  });
});

describe('V2-04 / V2-06：说话人称呼与圆形代号（spec §5.1）', () => {
  it('未达门槛的 spk0/spk1 → “对方”，不确定加 ?，unknown → “发言人 ?”，空串不显示称呼；圆形代号字母 + 颜色区分', async () => {
    const { store } = await setup({ config: { subtitle: { show: 'both', max_lines: 4 } } });
    store.final(fin('1', '一', 'one', 'spk0'));
    store.final(fin('2', '二', 'two', 'spk1', true));
    store.final(fin('3', '三', 'three', 'unknown'));
    store.final(fin('4', '四', 'four', ''));
    await tick();
    const whos = screen.getAllByTestId('speaker-name');
    expect(whos).toHaveLength(3);
    expect(whos[0]).toHaveTextContent('对方');
    expect(whos[1]).toHaveTextContent('对方 ?');
    expect(whos[1]).toHaveTextContent('说话人不太确定'); // 读屏用的白话
    expect(whos[1]?.getAttribute('data-uncertain')).toBe('true');
    expect(whos[2]).toHaveTextContent('发言人 ?');
    expect(screen.queryByText('spk0')).toBeNull();
    // 圆形代号：字母 A/B/?，不靠色条；颜色随说话人变化
    const avatars = screen.getAllByTestId('avatar');
    expect(avatars[0]).toHaveTextContent('A');
    expect(avatars[1]).toHaveTextContent('B');
    expect((avatars[0] as HTMLElement).style.background).not.toBe((avatars[1] as HTMLElement).style.background);
    expect(screen.getAllByTestId('subtitle-row')[0]?.querySelector('.bar')).toBeNull();
  });

  it('同一人 5 句且会话 ≥2 人达到门槛后才编号；第 4 句仍「对方」', async () => {
    const { store } = await setup({ config: { subtitle: { show: 'both', max_lines: 12 } } });
    for (let i = 0; i < 5; i++) store.final(fin(`a${i}`, null, '这一句足够长', 'spk0'));
    for (let i = 0; i < 4; i++) store.final(fin(`b${i}`, null, '这一句也够长', 'spk1'));
    await tick();
    const shy = screen.getAllByTestId('speaker-name').map((el) => el.textContent?.trim());
    expect(shy).not.toContain('发言人 1');
    store.final(fin('b4', null, '这一句也够长', 'spk1'));
    await tick();
    const whos = screen.getAllByTestId('speaker-name').map((el) => el.textContent?.trim() ?? '');
    expect(whos.some((s) => s.includes('发言人 1'))).toBe(true);
  });

  it('我方消息靠右、代号固定「我」、不再重复写名字（L2-02）', async () => {
    const { store } = await setup();
    store.final({ id: '9', chain: 'speak', speaker: 'me', raw: '我说', translated: 'I said' });
    await tick();
    const row = screen.getByTestId('subtitle-row');
    expect(row.className).toContain('mine');
    expect(screen.getByTestId('avatar')).toHaveTextContent('我');
    expect(screen.queryByTestId('speaker-name')).toBeNull();
    expect(screen.getByTestId('raw')).toHaveTextContent('我说');
    expect(screen.getByTestId('trans')).toHaveTextContent('I said');
  });
});

describe('X-10 / S1 / S5：发言进度条', () => {
  it('录音中：进度条 [取消 Esc/⌃⌥C] 走 speak_cancel；离开录音后换成识别中', async () => {
    const { f } = await setup();
    chains.speak = 'capturing';
    await tick();
    expect(screen.getByTestId('speak-progress')).toHaveAttribute('data-stage', 'recording');
    expect(screen.getByTestId('speak-progress-action')).toHaveAccessibleName('取消录音');
    expect(screen.getByTestId('speak-progress-action')).toHaveTextContent('取消 Esc/⌃⌥C');
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    await waitFor(() => expect(f.api.speakCancel).toHaveBeenCalledTimes(1));
    chains.speak = 'recognizing';
    await tick();
    expect(screen.getByTestId('speak-progress')).toHaveAttribute('data-stage', 'recognizing');
  });

  it('撤回窗口：显示“将发送”+ [撤回 ⌃⌥N]（没持键），点 [撤回] 走 speak_undo 并提示已撤回；不写死“按 Esc”', async () => {
    const { f, store } = await setup();
    chains.speak = 'holding';
    store.undoWindow = { at: performance.now(), ms: 1200 };
    await tick();
    expect(screen.getByTestId('speak-progress-label')).toHaveTextContent('将发送');
    expect(screen.getByTestId('speak-progress-label').textContent).not.toContain('Esc');
    expect(screen.getByTestId('speak-progress-action')).toHaveTextContent(/^撤回 /);
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    await waitFor(() => expect(f.api.speakUndo).toHaveBeenCalledTimes(1));
    expect(await screen.findByText('已撤回，没有发出去。')).toBeInTheDocument();
    // 没持键时全局的 Esc 不撤回（01 §5：不使用全局 Esc）
    await fireEvent.keyDown(window, { key: 'Escape' });
    await tick();
    expect(f.api.speakUndo).toHaveBeenCalledTimes(1);
  });

  it('播放中给 [停止]；撤回/取消失败给一行白话，不静默', async () => {
    const { f } = await setup();
    chains.speak = 'outputting';
    await tick();
    expect(screen.getByTestId('speak-progress')).toHaveAttribute('data-stage', 'playing');
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    await waitFor(() => expect(f.api.stopPlayback).toHaveBeenCalled());
    f.api.stopPlayback.mockRejectedValueOnce(new Error('x'));
    await fireEvent.click(screen.getByTestId('speak-progress-action'));
    expect(await screen.findByTestId('speak-progress-error')).toHaveTextContent('没能停止播放，请再试一次。');
    chains.speak = 'idle';
    await tick();
    // 用户点过 [停止]：收尾说明“只送出了前半句”，不是“已发送 ✓”
    expect(screen.getByTestId('speak-progress')).toHaveAttribute('data-stage', 'stopped');
    expect(screen.getByTestId('speak-progress-label')).toHaveTextContent('只送出了前半句');
  });
});

describe('X-12：读屏播报走 announcer', () => {
  it('旁听定稿句经 LiveRegion 播报（带称呼）；草稿不播；关掉 ui.announce_subtitles 后不再播', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const { store } = await setup();
    store.draft({ id: '1', chain: 'listen', speaker: 'spk0', raw: 'hel' });
    store.final(fin('1', '你好', 'hello', 'spk0', true));
    await vi.advanceTimersByTimeAsync(400);
    expect(screen.getByTestId('subtitle-live')).toHaveTextContent('对方（说话人不太确定）：你好');
    expect(screen.getByTestId('subtitle-live')).toHaveAttribute('aria-live', 'polite');
  });

  it('配置关闭播报：LiveRegion 停用且不念', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const { store } = await setup({ config: { subtitle: { show: 'both' }, ui: { announce_subtitles: false } } });
    store.final(fin('1', '你好', 'hello'));
    await vi.advanceTimersByTimeAsync(2000);
    expect(screen.getByTestId('subtitle-live')).toHaveAttribute('aria-live', 'off');
    expect(screen.getByTestId('subtitle-live').textContent?.trim()).toBe('');
  });
});

// 2026-11-18 票 66：spec 字幕窗 §5.4/§14 明确 v1 不做行内编辑译文、不提供重试/编辑入口，
// 原 X-13 行内编辑用例整体废止（功能不在 v1 契约内）。

describe('B342 / P3-v2-14-3：系统偏好是响应式的', () => {
  function stubMedia(initial: Record<string, boolean>) {
    const flags = { ...initial };
    const listeners = new Map<string, Set<(e: { matches: boolean }) => void>>();
    vi.stubGlobal('matchMedia', (q: string) => ({
      get matches() {
        return flags[q] ?? false;
      },
      media: q,
      addEventListener: (_: string, cb: (e: { matches: boolean }) => void) => {
        const set = listeners.get(q) ?? new Set();
        set.add(cb);
        listeners.set(q, set);
      },
      removeEventListener: (_: string, cb: (e: { matches: boolean }) => void) => listeners.get(q)?.delete(cb),
    }));
    return (q: string, v: boolean) => {
      flags[q] = v;
      listeners.get(q)?.forEach((cb) => cb({ matches: v }));
    };
  }

  it('降低透明度：底板全不透明且不模糊；会议中途打开“增强对比度”立刻升到 0.95', async () => {
    const flip = stubMedia({});
    await setup();
    const style = () => (screen.getByTestId('overlay-shell').getAttribute('style') ?? '').replace(/\s+/g, '');
    expect(style()).toContain('rgba(12,18,20,0.82)');
    flip('(prefers-contrast: more)', true);
    await tick();
    expect(style()).toContain('rgba(12,18,20,0.95)');
    flip('(prefers-reduced-transparency: reduce)', true);
    await tick();
    expect(style()).toContain('background:rgb(12,18,20);'); // 不透明度 1：jsdom 规范化成 rgb()
    expect(style()).not.toContain('backdrop-filter');
  });

  it('减少动态效果：行的淡入淡出过渡时长归零', async () => {
    stubMedia({ '(prefers-reduced-motion: reduce)': true });
    const { store } = await setup();
    store.final(fin('1', '你好', 'hello'));
    await tick();
    expect(screen.getByTestId('subtitle-row').getAttribute('style')).toContain('opacity 0ms');
  });
});
