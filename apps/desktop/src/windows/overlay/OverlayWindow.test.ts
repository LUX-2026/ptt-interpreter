import zh from '$lib/i18n/zh-CN.json';
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { StateEvent } from '$lib/bindings';
import { chains, type StateApi } from '$lib/stores/chains.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import OverlayWindow from './OverlayWindow.svelte';
import { DEFAULT_OVERLAY_CFG } from './config';
import type { OverlayFit } from './fit';
import { DOT_VIEW } from './statusDot';
import { OverlayStore } from './store.svelte';

let now = 0;
const mk = () => new OverlayStore({ clock: () => now });
const fin = (id: string, translated: string | null, raw: string) => ({
  id,
  chain: 'listen' as const,
  speaker: '对方 A',
  raw,
  translated,
});

beforeEach(() => {
  now = 0;
  chains.reset();
});
afterEach(cleanup);

describe('底栏展开层（UX-17）与说话条文案分界', () => {
  it('默认不出现、不占位；打开后含「未念 N 句」与显示内容切换，关掉即移除', async () => {
    const store = mk();
    store.final(fin('u1', '你好', 'hello'));
    // N 只认后端快照（`subtitle_unread` / `listen_unread_count`），前端不按行累计（票 20）。
    store.setUnread({ count: 1, firstUttId: 1, pauseReasons: [], spokenUttId: null });
    render(OverlayWindow, { store });
    await tick();
    expect(screen.queryByTestId('bottom-expand')).toBeNull();
    await fireEvent.click(screen.getByTestId('handle-display'));
    await tick();
    expect(screen.getByTestId('bottom-expand')).toContainElement(screen.getByTestId('display-popover'));
    expect(screen.getByTestId('bottom-unread')).toHaveTextContent('未念 1 句');
    await fireEvent.click(screen.getByTestId('handle-display'));
    await tick();
    expect(screen.queryByTestId('bottom-expand')).toBeNull();
  });

  it('字幕窗从不渲染「原声 →」（属说话条，WC-10）', () => {
    render(OverlayWindow, { store: mk() });
    expect(document.body.textContent).not.toContain('原声 →');
  });
});

describe('顶栏闲置自动隐藏（票 07）', () => {
  it('闲置 1.5s 后只有四个开关淡出，标题/在听状态/收起仍可见；鼠标移动即恢复', async () => {
    vi.useFakeTimers();
    try {
      const store = mk();
      store.final(fin('u1', '你好', 'hello'));
      render(OverlayWindow, { store });
      await tick();
      const switches = screen.getByTestId('topbar-switches');
      expect(switches.classList.contains('idle')).toBe(false);
      vi.advanceTimersByTime(1500);
      await tick();
      expect(switches.classList.contains('idle')).toBe(true);
      // 验收 P1-2：淡出层只包四个开关；标题 / 状态 / 失败计数 / 收起都不能落在任何 idle 容器里
      const faded = (el: Element) => {
        for (let p: Element | null = el; p; p = p.parentElement) if (p.classList.contains('idle')) return true;
        return false;
      };
      expect(faded(switches)).toBe(true);
      for (const id of ['subtitle-title', 'subtitle-top-status', 'collapse-button']) {
        const el = screen.getByTestId(id);
        expect(el.classList.contains('idle')).toBe(false);
        expect(faded(el)).toBe(false);
      }
      await fireEvent.pointerMove(screen.getByTestId('overlay-shell'));
      await tick();
      expect(switches.classList.contains('idle')).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it('空态（尚无任何字幕行）强制可见：闲置 1.5s 也不淡出', async () => {
    vi.useFakeTimers();
    try {
      render(OverlayWindow, { store: mk() });
      await tick();
      vi.advanceTimersByTime(3000);
      await tick();
      expect(screen.getByTestId('topbar-switches').classList.contains('idle')).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it('发言链路进行中时强制可见（不淡出）', async () => {
    let emit: (e: StateEvent) => void = () => {};
    const api: StateApi = {
      getSnapshot: async () => ({
        status: 'ok',
        data: { api_version: 1, state: { listen: 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 1, session_id: null, tier: null },
      }),
      onState: async (cb) => {
        emit = cb;
        return () => {};
      },
    };
    vi.useFakeTimers();
    try {
      render(OverlayWindow, { store: mk() });
      await chains.init(api);
      emit({ seq: 2, chain: 'speak', gen: 1, ts: 0, type: 'state', data: { chain: 'speak', state: 'capturing' } } as StateEvent);
      await tick();
      vi.advanceTimersByTime(3000);
      await tick();
      expect(screen.getByTestId('topbar-switches').classList.contains('idle')).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('overlay OverlayWindow 版式', () => {
  it('空态显示两行引导：怎么看对方、怎么说话', () => {
    render(OverlayWindow, { store: mk() });
    const empty = screen.getByTestId('subtitle-empty');
    expect(empty).toHaveTextContent(zh['overlay.empty.guide_listen']);
    expect(screen.getByTestId('subtitle-empty-action-keys')).toHaveTextContent(
      zh['overlay.empty.guide_speak'].replace('{hold}', '⌃⌥↩'),
    );
    expect(screen.queryByTestId('subtitle-row')).toBeNull();
  });

  it('空态两句都是动作：点「怎么说话」打开设置 · 快捷键', async () => {
    render(OverlayWindow, { store: mk() });
    expect(screen.getByTestId('subtitle-empty-action-listen').tagName).toBe('BUTTON');
    await fireEvent.click(screen.getByTestId('subtitle-empty-action-keys'));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith('quick_open_main', { route: 'settings/keys' }),
    );
  });

  it('显示内容：有可见标签「显示内容」，顺序固定为 原文+译文 / 仅原文 / 仅译文', async () => {
    render(OverlayWindow, { store: mk() });
    await fireEvent.click(screen.getByTestId('handle-display'));
    const pop = screen.getByTestId('display-popover');
    expect(pop.textContent).toContain('显示内容');
    const both = screen.getByTestId('segmented-both');
    const orig = screen.getByTestId('segmented-orig');
    const trans = screen.getByTestId('segmented-trans');
    expect(both.compareDocumentPosition(orig) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(orig.compareDocumentPosition(trans) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('双语排版：原文在上、译文在下（spec §5.2）；译文区最多 2 行', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    store.final(fin('u1', '字'.repeat(80), 'hello world'));
    await tick();
    const trans = screen.getByTestId('trans');
    const raw = screen.getByTestId('raw');
    // 原文（source-text）在前，译文（target-text）在后
    expect(raw.compareDocumentPosition(trans) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect((trans.textContent ?? '').trim().split('\n').length).toBeLessThanOrEqual(2);
    expect(raw).toHaveTextContent('hello world');
  });

  it('字号各自落到 CSS 变量：译文 --sub-fs、原文 --sub-fs-raw（2026-11-25）', async () => {
    render(OverlayWindow, { store: mk(), cfg: { ...DEFAULT_OVERLAY_CFG, fontSize: 26, fontSizeRaw: 17 } });
    const style = screen.getByTestId('overlay-shell').getAttribute('style') ?? '';
    expect(style).toContain('--sub-fs: 26px');
    expect(style).toContain('--sub-fs-raw: 17px');
  });

  it('Aa 弹层：临时切换显示内容（不改配置）；行尾不再有 ⋯ 菜单 / 行内复制（spec §14）', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    store.final(fin('u1', '你好', 'hello'));
    await tick();
    await fireEvent.click(screen.getByTestId('handle-display'));
    expect(screen.getByTestId('segmented-both')).toHaveAttribute('data-state', 'on');
    await fireEvent.click(screen.getByTestId('segmented-trans'));
    expect(screen.queryByTestId('raw')).toBeNull();
    expect(screen.getByTestId('segmented-trans')).toHaveAttribute('data-state', 'on');
    await fireEvent.click(screen.getByTestId('segmented-orig'));
    expect(screen.queryByTestId('trans')).toBeNull();
    await fireEvent.click(screen.getByTestId('segmented-both'));
    expect(screen.queryByTestId('row-more')).toBeNull();
    expect(screen.queryByTestId('row-copy-trans')).toBeNull();
  });

  it('字幕显示选项：仅译文 / 仅原文', async () => {
    const store = mk();
    const { unmount } = render(OverlayWindow, { store, cfg: { ...DEFAULT_OVERLAY_CFG, show: 'trans' } });
    store.final(fin('u1', '你好', 'hello'));
    await tick();
    expect(screen.queryByTestId('raw')).toBeNull();
    expect(screen.getByTestId('trans')).toHaveTextContent('你好');
    unmount();
    const s2 = mk();
    render(OverlayWindow, { store: s2, cfg: { ...DEFAULT_OVERLAY_CFG, show: 'orig' } });
    s2.final(fin('u1', '你好', 'hello'));
    await tick();
    expect(screen.queryByTestId('trans')).toBeNull();
    expect(screen.getByTestId('raw')).toHaveTextContent('hello');
  });

  it('草稿行对读屏隐藏，定稿后恢复', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    store.draft({ id: 'u1', chain: 'listen', speaker: '对方 A', raw: 'hel' });
    await tick();
    expect(screen.getByTestId('subtitle-row').getAttribute('aria-hidden')).toBe('true');
    store.final(fin('u1', '你好', 'hello'));
    await tick();
    expect(screen.getByTestId('subtitle-row').getAttribute('aria-hidden')).toBeNull();
  });
});

describe('overlay OverlayWindow 草稿→定稿只重绘差异段', () => {
  it('同一行/段落节点沿用，公共前缀内的文本节点没有任何变动', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    store.draft({ id: 'u1', chain: 'listen', speaker: '对方 A', raw: 'Hello wor' });
    await tick();
    const row = screen.getByTestId('subtitle-row');
    const rawP = screen.getByTestId('raw');
    const firstSeg = rawP.querySelector('span[data-seg]') as HTMLElement;
    expect(firstSeg.textContent).toBe('Hello wor');

    const records: MutationRecord[] = [];
    const ob = new MutationObserver((r) => records.push(...r));
    ob.observe(firstSeg, { subtree: true, childList: true, characterData: true, attributes: true });
    store.final(fin('u1', '你好，世界', 'Hello world'));
    await tick();
    records.push(...ob.takeRecords());
    ob.disconnect();

    expect(screen.getByTestId('subtitle-row')).toBe(row); // 同一行节点
    expect(screen.getByTestId('raw')).toBe(rawP); // 同一段落节点
    expect(rawP.querySelector('span[data-seg]')).toBe(firstSeg); // 稳定块节点沿用
    expect(records).toHaveLength(0); // 稳定前缀内没有重绘
    expect(rawP.textContent).toBe('Hello world');
    expect(row.getAttribute('data-stage')).toBe('final');
  });
});

describe('overlay OverlayWindow 译文占位行高不变', () => {
  it('定稿无译文（真实失败）→ 补译到达：行与译文段落节点不变、预留行数不变', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    store.final(fin('u1', null, 'Hello'));
    await tick();
    const row = screen.getByTestId('subtitle-row');
    const trans = screen.getByTestId('trans');
    const before = row.getAttribute('data-slot-lines');
    const minBefore = getComputedStyle(trans).minHeight;
    expect(trans.getAttribute('data-state')).toBe('failed');
    expect(trans.querySelector('[data-testid="failed-mark"]')).toHaveTextContent('这句没翻成');

    now = 900;
    store.translation('u1', '你好');
    await tick();
    expect(screen.getByTestId('trans')).toBe(trans);
    expect(trans.getAttribute('data-state')).toBe('text');
    expect(trans).toHaveTextContent('你好');
    expect(row.getAttribute('data-slot-lines')).toBe(before);
    expect(getComputedStyle(trans).minHeight).toBe(minBefore);
  });

  it('等待 60 秒不显示“译文待补”：仍是「翻译中」+ 等待光标', async () => {
    const store = mk();
    render(OverlayWindow, { store, tickMs: 20 });
    store.draft({ id: 'u1', chain: 'listen', speaker: 'spk0', raw: 'Hello' });
    await tick();
    now = 60_000;
    store.tick();
    await tick();
    const trans = screen.getByTestId('trans');
    expect(trans.getAttribute('data-state')).toBe('pending');
    expect(trans).toHaveTextContent('翻译中');
    expect(screen.getByTestId('pending-caret')).toBeTruthy();
    expect(trans).not.toHaveTextContent('译文待补');
  });

  it('逃生口定稿（translation_pending）→「翻译中」；补译到达后切正文、不再待补', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    store.final({
      id: 'u1',
      chain: 'listen',
      speaker: '对方 A',
      raw: 'Hello',
      translated: null,
      translationPending: true,
    });
    await tick();
    const trans = screen.getByTestId('trans');
    expect(trans.getAttribute('data-state')).toBe('pending');
    expect(trans).toHaveTextContent('翻译中');
    expect(trans.querySelector('[data-testid="failed-mark"]')).toBeNull();
    expect(trans).not.toHaveTextContent('这句没翻成');

    now = 1_700;
    store.translation('u1', '你好');
    await tick();
    expect(trans.getAttribute('data-state')).toBe('text');
    expect(trans).toHaveTextContent('你好');
    expect(trans).not.toHaveTextContent('翻译中');
    expect(screen.queryByTestId('pending-caret')).toBeNull();
  });

  it('逃生口句最终失败（patch failed）→「这句没翻成」、不再「翻译中」、无 pending 光标', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    store.final({
      id: 'u1',
      chain: 'listen',
      speaker: '对方 A',
      raw: 'Hello',
      translated: null,
      translationPending: true,
    });
    await tick();
    const trans = screen.getByTestId('trans');
    expect(trans.getAttribute('data-state')).toBe('pending');
    expect(screen.getByTestId('pending-caret')).toBeTruthy();

    now = 1_700;
    store.translationFailed('u1');
    await tick();
    expect(trans.getAttribute('data-state')).toBe('failed');
    expect(trans.querySelector('[data-testid="failed-mark"]')).toHaveTextContent('这句没翻成');
    expect(trans).not.toHaveTextContent('翻译中');
    expect(screen.queryByTestId('pending-caret')).toBeNull();
  });

  it('明确失败（translation_pending=false）仍显示「这句没翻成」', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    store.final({
      id: 'u1',
      chain: 'listen',
      speaker: '对方 A',
      raw: 'Hello',
      translated: null,
      translationPending: false,
    });
    await tick();
    const trans = screen.getByTestId('trans');
    expect(trans.getAttribute('data-state')).toBe('failed');
    expect(trans.querySelector('[data-testid="failed-mark"]')).toHaveTextContent('这句没翻成');
    expect(trans).not.toHaveTextContent('翻译中');
  });
});

describe('overlay 订阅生命周期', () => {
  const deferredFeed = () => {
    let resolve!: (u: () => void) => void;
    const unsub = vi.fn();
    const feed = { subscribe: vi.fn(() => new Promise<() => void>((r) => (resolve = r))) };
    return { feed, unsub, finish: () => resolve(unsub) };
  };

  it('订阅完成前就 detach：订阅返回后立即取消，不泄漏监听', async () => {
    const store = mk();
    const { feed, unsub, finish } = deferredFeed();
    const p = store.attach(feed);
    store.detach();
    finish();
    await p;
    expect(unsub).toHaveBeenCalledTimes(1);
  });

  it('正常 attach 后 detach 只取消一次；重复 attach 取消上一个订阅', async () => {
    const store = mk();
    const u1 = vi.fn();
    const u2 = vi.fn();
    await store.attach({ subscribe: async () => u1 });
    await store.attach({ subscribe: async () => u2 });
    expect(u1).toHaveBeenCalledTimes(1);
    expect(u2).not.toHaveBeenCalled();
    store.detach();
    expect(u2).toHaveBeenCalledTimes(1);
    store.detach();
    expect(u2).toHaveBeenCalledTimes(1);
  });

  it('组件在订阅完成前卸载：订阅函数仍被取消', async () => {
    const store = mk();
    const { feed, unsub, finish } = deferredFeed();
    const { unmount } = render(OverlayWindow, { store, feed });
    await tick();
    unmount();
    finish();
    await Promise.resolve();
    await Promise.resolve();
    expect(unsub).toHaveBeenCalledTimes(1);
  });
});

describe('overlay OverlayWindow 未朗读 / 滞后 / 回看', () => {
  it('“未朗读 ▶”点击触发补读回调', async () => {
    const store = mk();
    const replay = vi.fn();
    store.onReplay = replay;
    render(OverlayWindow, { store });
    store.final(fin('u1', '你好', 'hi'));
    await tick();
    expect(screen.queryByTestId('unspoken-btn')).toBeNull();
    store.unspoken('u1');
    await tick();
    const btn = screen.getByTestId('unspoken-btn');
    expect(btn).toHaveTextContent('未念 ▶');
    await fireEvent.click(btn);
    expect(replay).toHaveBeenCalledWith('u1');
  });

  it('字幕落后时不出现任何落后提示（Q65）；超过 auto_jump_s 仍自动跳', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    const two = '字'.repeat(40);
    store.final({ ...fin('u1', two, 'a'), endedAtMs: 0 });
    store.final({ ...fin('u2', two, 'b'), endedAtMs: 0 });
    store.final({ ...fin('u3', two, 'c'), endedAtMs: 0 });
    now = 8000;
    store.tick();
    await tick();
    expect(screen.queryByTestId('lag-hint')).toBeNull();
    expect(screen.queryByTestId('jump-latest')).toBeNull();
    expect(screen.queryByTestId('lag-why')).toBeNull();
    expect(screen.queryByTestId('backlog-note')).toBeNull();

    store.backlog('L4', 0);
    await tick();
    expect(screen.queryByTestId('backlog-note')).toBeNull();

    now = 16000;
    store.tick();
    await tick();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(1);
    expect(screen.getByTestId('subtitle-row').getAttribute('data-utt')).toBe('u3');
  });

  it('悬停进入回看，新字幕计数，点“回到最新”恢复', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    const two = '字'.repeat(40);
    for (let i = 1; i <= 3; i++) {
      store.final(fin(`u${i}`, two, `r${i}`));
      now += 6000;
      store.tick();
    }
    await tick();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(1);
    await fireEvent.mouseEnter(screen.getByTestId('overlay-shell'));
    expect(screen.getByTestId('review-hint')).toHaveTextContent('回看中');
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(3);
    store.final(fin('u4', two, 'r4'));
    await tick();
    // 票 66：spec 内没有「有 N 条新字幕」提示；回看中新句直接进列表、不抢滚动（§12）。
    expect(screen.queryByTestId('review-new')).toBeNull();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(4);
    await fireEvent.click(screen.getByTestId('back-latest'));
    expect(screen.queryByTestId('review-hint')).toBeNull();
    expect(screen.getAllByTestId('subtitle-row').length).toBeLessThanOrEqual(2);
  });

  it('滚轮进入回看', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    const two = '字'.repeat(40);
    for (let i = 1; i <= 2; i++) {
      store.final(fin(`u${i}`, two, `r${i}`));
      now += 6000;
      store.tick();
    }
    await tick();
    await fireEvent.wheel(screen.getByTestId('subtitles'));
    expect(screen.getByTestId('subtitles').getAttribute('data-reviewing')).toBe('true');
  });

  it('回看滚动区从顶部排起（验收 P1-3：起始侧能滚到）；实时仍是底部对齐', async () => {
    // vitest 的 jsdom 不注入组件 <style>（无样式表），布局只能查源码规则；DOM 状态仍走真实渲染。
    const src = readFileSync('src/windows/overlay/OverlayWindow.svelte', 'utf8');
    expect(src).toMatch(/\.subs:not\(\.empty\)\s*\{[^}]*justify-content:\s*flex-end/);
    expect(src).toMatch(/\.subs\.review\s*\{[^}]*justify-content:\s*flex-start/);

    const store = mk();
    render(OverlayWindow, { store });
    const two = '字'.repeat(40);
    for (let i = 1; i <= 2; i++) {
      store.final(fin(`u${i}`, two, `r${i}`));
      now += 6000;
      store.tick();
    }
    await tick();
    const subs = screen.getByTestId('subtitles');
    expect(subs.classList.contains('review')).toBe(false);
    await fireEvent.mouseEnter(screen.getByTestId('overlay-shell'));
    await tick();
    expect(subs.classList.contains('review')).toBe(true);
  });
});

describe('票 07 窗口宽度按 border-box 测量（验收 P2-2）', () => {
  it('ResizeObserver 只给 contentRect 时补回 px-4 的 32px：默认宽 = 设置字号', async () => {
    // jsdom 默认没有 ResizeObserver；替换成只回报 content-box 宽度的桩，模拟旧口径缺口。
    let cb: ResizeObserverCallback = () => {};
    class RO {
      constructor(c: ResizeObserverCallback) {
        cb = c;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal('ResizeObserver', RO);
    try {
      render(OverlayWindow, { store: mk(), cfg: { ...DEFAULT_OVERLAY_CFG, fontSize: 20 } });
      await tick();
      cb([{ contentRect: { width: 688 } } as ResizeObserverEntry], {} as ResizeObserver);
      await tick();
      const style = screen.getByTestId('overlay-shell').getAttribute('style') ?? '';
      expect(style).toContain('--sub-fs: 20px');
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('显示字号绑的是随宽度算出的值，不是配置原值（1440 宽 → 40px / 设置 20）', async () => {
    let cb: ResizeObserverCallback = () => {};
    class RO {
      constructor(c: ResizeObserverCallback) {
        cb = c;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal('ResizeObserver', RO);
    try {
      render(OverlayWindow, { store: mk(), cfg: { ...DEFAULT_OVERLAY_CFG, fontSize: 20 } });
      await tick();
      cb([{ borderBoxSize: { inlineSize: 1440 } } as unknown as ResizeObserverEntry], {} as ResizeObserver);
      await tick();
      await tick();
      const style = screen.getByTestId('overlay-shell').getAttribute('style') ?? '';
      expect(style).toContain('--sub-fs: 40px');
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('票 07 宽度决定每行字数（验收 P1-4）', () => {
  it('窗宽变大 → 每行字数变多 → 同一句话占的译文行数变少', async () => {
    let cb: ResizeObserverCallback = () => {};
    class RO {
      constructor(c: ResizeObserverCallback) {
        cb = c;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal('ResizeObserver', RO);
    try {
      const narrowStore = mk();
      const r1 = render(OverlayWindow, { store: narrowStore });
      await tick();
      narrowStore.final({ ...fin('u1', '字'.repeat(40), 'r1'), endedAtMs: 0 });
      await tick();
      expect(screen.getByTestId('subtitle-row').getAttribute('data-slot-lines')).toBe('2');
      r1.unmount();

      // 7200 宽 → 字号撞 48、每行 60 字：同一句只占 1 行
      const wideStore = mk();
      const r2 = render(OverlayWindow, { store: wideStore });
      await tick();
      cb([{ borderBoxSize: { inlineSize: 7200 } } as unknown as ResizeObserverEntry], {} as ResizeObserver);
      await tick();
      await tick();
      wideStore.final({ ...fin('u1', '字'.repeat(40), 'r1'), endedAtMs: 0 });
      await tick();
      expect(screen.getByTestId('subtitle-row').getAttribute('data-slot-lines')).toBe('1');
      r2.unmount();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('窗高 <200px 时底栏切为 compact 图标态，>=200px 恢复文字标签', async () => {
    let cb: ResizeObserverCallback = () => {};
    class RO {
      constructor(c: ResizeObserverCallback) {
        cb = c;
      }
      observe() {}
      disconnect() {}
    }
    vi.stubGlobal('ResizeObserver', RO);
    try {
      const store = mk();
      const { unmount } = render(OverlayWindow, { store });
      await tick();

      // height=0 (initial unmeasured): not compact
      const bar = screen.getByTestId('bottom-bar');
      expect(bar.hasAttribute('data-compact')).toBe(false);

      // height=160 (< 200, array borderBoxSize like production): compact icon mode with aria-label and svg icon
      cb([{ borderBoxSize: [{ inlineSize: 360, blockSize: 160 }] } as unknown as ResizeObserverEntry], {} as ResizeObserver);
      await tick();
      expect(bar.getAttribute('data-compact')).toBe('true');
      for (const id of ['speak-mode-off', 'speak-mode-hold', 'speak-mode-auto']) {
        const btn = screen.getByTestId(id);
        expect(btn.getAttribute('aria-label')).toBeTruthy();
        expect(btn.querySelector('svg')).not.toBeNull();
      }

      // height=200 (boundary >= 200): not compact, restores text labels
      cb([{ borderBoxSize: [{ inlineSize: 360, blockSize: 200 }] } as unknown as ResizeObserverEntry], {} as ResizeObserver);
      await tick();
      expect(bar.hasAttribute('data-compact')).toBe(false);
      for (const id of ['speak-mode-off', 'speak-mode-hold', 'speak-mode-auto']) {
        const btn = screen.getByTestId(id);
        expect(btn.querySelector('svg')).toBeNull();
        expect((btn.textContent ?? '').trim().length).toBeGreaterThan(0);
      }

      // height=240 (>= 200): not compact, renders text labels
      cb([{ borderBoxSize: { inlineSize: 360, blockSize: 240 } } as unknown as ResizeObserverEntry], {} as ResizeObserver);
      await tick();
      expect(bar.hasAttribute('data-compact')).toBe(false);
      for (const id of ['speak-mode-off', 'speak-mode-hold', 'speak-mode-auto']) {
        const btn = screen.getByTestId(id);
        expect(btn.querySelector('svg')).toBeNull();
        expect((btn.textContent ?? '').trim().length).toBeGreaterThan(0);
      }
      unmount();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('票 07 顶部渐隐跟随字号（验收 P2-1）', () => {
  it('遮罩高度用 calc(var(--sub-fs) * 1.4)，不是固定 1.4em', () => {
    const src = readFileSync('src/windows/overlay/OverlayWindow.svelte', 'utf8');
    expect(src).toMatch(/mask-image:\s*linear-gradient\([\s\S]*?calc\(var\(--sub-fs\)\s*\*\s*1\.4\)/);
  });
});

describe('票 07 窗口高度自适应（验收 P1-4）', () => {
  it('需要的高度随字幕内容与字号增长（宽窗 48px 不被裁切）', async () => {
    const heights: number[] = [];
    const fit = {
      request: async (h: number) => {
        heights.push(h);
      },
      release: async () => {},
    } as unknown as OverlayFit;
    const settle = async () => {
      await tick();
      await Promise.resolve();
      await tick();
    };

    const s1 = mk();
    const { unmount } = render(OverlayWindow, { store: s1, fit, cfg: { ...DEFAULT_OVERLAY_CFG, fontSize: 20 } });
    await settle();
    const empty = heights.at(-1) ?? 0;
    s1.final({ ...fin('u1', '字'.repeat(80), 'a\nb'), endedAtMs: 0 });
    await settle();
    const text = heights.at(-1) ?? 0;
    unmount();

    const s2 = mk();
    const r2 = render(OverlayWindow, { store: s2, fit, cfg: { ...DEFAULT_OVERLAY_CFG, fontSize: 48 } });
    s2.final({ ...fin('u1', '字'.repeat(80), 'a\nb'), endedAtMs: 0 });
    await settle();
    const big = heights.at(-1) ?? 0;
    r2.unmount();

    expect(empty).toBeGreaterThan(0);
    expect(text).toBeGreaterThan(empty);
    expect(big).toBeGreaterThan(text);
  });
});

describe('overlay OverlayWindow 状态灯与文案', () => {
  it('状态灯带形状 + 文字，四种状态形状互不相同', () => {
    const glyphs = Object.values(DOT_VIEW).map((v) => v.glyph);
    const labels = Object.values(DOT_VIEW).map((v) => zh[v.labelKey]);
    expect(new Set(glyphs).size).toBe(4);
    expect(new Set(labels).size).toBe(4);
    for (const g of glyphs) expect(g.trim()).not.toBe('');
  });

  it('初始状态：顶栏只有只读常驻位「没在听」；胶囊与旧状态灯元素都已退役', () => {
    render(OverlayWindow, { store: mk() });
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_off']);
    expect(screen.queryByTestId('status-pill')).toBeNull();
    expect(screen.queryByTestId('status-dot')).toBeNull();
  });

  it('发言链路状态不上顶栏：outputting 仍是「没在听」，不出现七态/发言态词', async () => {
    let emit: (e: StateEvent) => void = () => {};
    const api: StateApi = {
      getSnapshot: async () => ({
        status: 'ok',
        data: { api_version: 1, state: { listen: 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 1, session_id: null, tier: null },
      }),
      onState: async (cb) => {
        emit = cb;
        return () => {};
      },
    };
    render(OverlayWindow, { store: mk() });
    await chains.init(api);
    await tick();
    emit({ seq: 2, chain: 'speak', gen: 1, ts: 0, type: 'state', data: { chain: 'speak', state: 'outputting' } } as StateEvent);
    await tick();
    const text = screen.getByTestId('subtitle-top-status').textContent ?? '';
    expect(text).toContain(zh['overlay.status.subtitle_off']);
    expect(text).not.toContain(zh['status.pill.sending_tr']);
    expect(text).not.toContain('待命');
  });

  it('文案不承诺他人看不到，也不出现术语表外词（扫描全部 overlay.* 文案）', async () => {
    const texts = Object.entries(zh as Record<string, string>).filter(([k]) => k.startsWith('overlay.'));
    expect(texts.length).toBeGreaterThan(0);
    for (const [, v] of texts) {
      expect(v).not.toMatch(/看不到|不可见|隐身|无法被/);
      expect(v).not.toMatch(/穿透|ON AIR|档位|E_[A-Z]/);
    }
    const store = mk();
    const { container } = render(OverlayWindow, { store });
    store.final(fin('u1', '你好', 'hi'));
    store.unspoken('u1');
    await tick();
    expect(container.textContent).not.toMatch(/看不到|不可见|隐身|穿透/);
  });

  it('点击穿透已彻底移除：默认配置整窗可点，没有穿透档位提示元素', () => {
    render(OverlayWindow, { store: mk() });
    expect(screen.queryByTestId('through-mode')).toBeNull();
    expect('clickThrough' in DEFAULT_OVERLAY_CFG).toBe(false);
  });

  it('外观：默认 0.82 底色、模糊与描边写进面板样式', () => {
    render(OverlayWindow, { store: mk() });
    const style = screen.getByTestId('overlay-shell').getAttribute('style') ?? '';
    expect(style).toContain('rgba(12, 18, 20, 0.82)');
    expect(style).toContain('text-shadow');
  });
});

describe('overlay 语种不符提示（后端 lang_hint）', () => {
  it('收到提示后显示，点“忽略”清掉；不自动切换语言', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    expect(screen.queryByTestId('lang-mismatch')).toBeNull();
    store.langHint = { expected: 'en', detected: 'zh' };
    await tick();
    expect(screen.getByTestId('lang-mismatch')).toHaveTextContent('不会自动切换');
    await fireEvent.click(screen.getByTestId('lang-mismatch-dismiss'));
    expect(screen.queryByTestId('lang-mismatch')).toBeNull();
    expect(store.langHint).toBeNull();
  });

  it('swap 提示（发言链路设置可能设反）：显示 [互换]，点后走通用 set_config 并收起（N-200）', async () => {
    const store = mk();
    render(OverlayWindow, { store });
    store.langHint = { expected: 'zh', detected: 'en', swap: true };
    await tick();
    expect(screen.getByTestId('lang-mismatch')).toHaveTextContent('语言可能设反');
    vi.mocked(invoke).mockImplementation(async (cmd: string) => (cmd === 'get_config' ? { lang: { mine: 'zh', peer: 'en' } } : null));
    await fireEvent.click(screen.getByTestId('lang-mismatch-swap'));
    await vi.waitFor(() => expect(store.langHint).toBeNull());
    expect(vi.mocked(invoke)).toHaveBeenCalledWith('set_config', {
      patch: { lang: { mine: 'en', peer: 'zh', per_sentence: false } },
    });
  });
});
