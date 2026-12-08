// 总结带（字幕窗 §6.2）：条目、出处、置顶、行尾动作、刷新失败与翻译健康两条独立事实；
// 2026-11-25 起是内容区上方的一条带（默认三行、超出滚动、可整体收起），不再是整窗模式。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { MinutesItem, MinuteTopic, SourceLine } from '$lib/minutes-panel/types';
import SummaryBand from './SummaryBand.svelte';
import type { OverlayMinutesApi, OverlayMinutesSnapshot } from './minutes';
import { atBottom, bandScrollable, BAND_ROWS, formatHm, shouldRefresh, sourceLineOf } from './minutes-logic';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn() }));

afterEach(cleanup);

const item = (id: number, over: Partial<MinutesItem> = {}): MinutesItem => ({
  id,
  kind: 'point',
  text: `总结${id}`,
  state: 'open',
  src_seg_ids: [id],
  at_ms: Date.UTC(2026, 10, 15, 1, 5),
  speaker_id: null,
  pinned: false,
  user_edited: false,
  ...over,
});

const lines: SourceLine[] = [
  { id: 1, speaker: '我', raw: 'raw1', translated: '我的一句', ts: Date.UTC(2026, 10, 15, 1, 5) },
  { id: 2, speaker: '发言人 1', raw: 'raw2', translated: '对方一句' },
  { id: 3, speaker: '发言人 ?', raw: 'raw3', translated: null },
];

function fakeApi(items: MinutesItem[] = [item(1)], overrides: Partial<OverlayMinutesApi> = {}, topics: MinuteTopic[] = []) {
  const snap: OverlayMinutesSnapshot = { items, topics, round: 1, live: true, failStreak: 0, enabled: true, sessionId: 7 };
  const api: OverlayMinutesApi = {
    get: vi.fn(async () => ({ ...snap, items: [...items] })),
    sourceLines: vi.fn(async () => lines),
    refresh: vi.fn(async () => true),
    edit: vi.fn(async () => {}),
    pin: vi.fn(async () => {}),
    remove: vi.fn(async () => {}),
    ...overrides,
  };
  return api;
}

describe('minutes-logic（纯函数）', () => {
  it('出处行按历史页同一口径：我 / 发言人 N / 发言人 ?，时间用 at_ms', () => {
    const l = new Date(Date.UTC(2026, 10, 15, 1, 5));
    expect(formatHm(l.getTime())).toBe(`${String(l.getHours()).padStart(2, '0')}:${String(l.getMinutes()).padStart(2, '0')}`);
    expect(sourceLineOf(item(1), lines)).toBe(`${formatHm(item(1).at_ms)} · 我`);
    expect(sourceLineOf(item(2), lines)).toBe(`${formatHm(item(2).at_ms)} · 发言人 1`);
    expect(sourceLineOf(item(3), lines)).toBe(`${formatHm(item(3).at_ms)} · 发言人 ?`);
  });

  it('没有来源句时不编造称呼与时刻', () => {
    expect(sourceLineOf(item(9, { src_seg_ids: [], at_ms: null }), lines)).toBe('--:-- · 发言人 ?');
  });

  it('刷新阈值：3 条新字幕', () => {
    expect(shouldRefresh(2)).toBe(false);
    expect(shouldRefresh(3)).toBe(true);
    expect(shouldRefresh(4)).toBe(true);
  });

  it('总结带默认三行：恰好三行不滚，第四条起可滚', () => {
    expect(BAND_ROWS).toBe(3);
    expect(bandScrollable(0)).toBe(false);
    expect(bandScrollable(3)).toBe(false);
    expect(bandScrollable(4)).toBe(true);
  });

  it('是否在底部：留一点余量（触控板停在临界时不误判为上翻）', () => {
    expect(atBottom({ scrollHeight: 400, clientHeight: 120, scrollTop: 280 })).toBe(true);
    expect(atBottom({ scrollHeight: 400, clientHeight: 120, scrollTop: 272 })).toBe(true);
    expect(atBottom({ scrollHeight: 400, clientHeight: 120, scrollTop: 60 })).toBe(false);
    // 内容还没撑满：无需滚动，视为在底部
    expect(atBottom({ scrollHeight: 80, clientHeight: 120, scrollTop: 0 })).toBe(true);
  });
});

describe('SummaryBand（总结带）', () => {
  it('每条 = 一句总结 + 一行出处，新条目（更大的 id）排在底部', async () => {
    const api = fakeApi([item(1), item(2, { text: '总结2' })]);
    render(SummaryBand, { props: { api } });
    const rows = await screen.findAllByTestId('minutes-live-item');
    expect(rows.map((r) => r.getAttribute('data-id'))).toEqual(['1', '2']);
    expect(rows[0]).toHaveTextContent('总结1');
    // 出处句是第二次异步读取；等到称呼落到行上再断言。
    await waitFor(() => expect(rows[0]).toHaveTextContent('· 我'));
    await waitFor(() => expect(rows[1]).toHaveTextContent('· 发言人 1'));
  });

  it('置顶条目恒在最上，其余保持原顺序', async () => {
    const api = fakeApi([item(1), item(2, { pinned: true }), item(3)]);
    render(SummaryBand, { props: { api } });
    const rows = await screen.findAllByTestId('minutes-live-item');
    expect(rows.map((r) => r.getAttribute('data-id'))).toEqual(['2', '1', '3']);
  });

  it('行尾动作在行内；删除走单行就地确认（删除这条？/删除/取消）', async () => {
    const api = fakeApi();
    render(SummaryBand, { props: { api } });
    await screen.findByTestId('minutes-live-item');
    await fireEvent.click(screen.getByTestId('minutes-live-delete'));
    expect(screen.getByTestId('minutes-live-delete-prompt')).toHaveTextContent('删除这条？');
    await fireEvent.click(screen.getByTestId('minutes-live-delete-no'));
    expect(screen.queryByTestId('minutes-live-delete-prompt')).toBeNull();
    expect(api.remove).not.toHaveBeenCalled();

    await fireEvent.click(screen.getByTestId('minutes-live-delete'));
    await fireEvent.click(screen.getByTestId('minutes-live-delete-yes'));
    await waitFor(() => expect(api.remove).toHaveBeenCalledWith(1));
    expect(screen.queryByTestId('minutes-live-item')).toBeNull();
  });

  it('置顶与改字写到后端（行内改字可保存）', async () => {
    const api = fakeApi();
    render(SummaryBand, { props: { api } });
    await screen.findByTestId('minutes-live-item');
    await fireEvent.click(screen.getByTestId('minutes-live-pin'));
    await waitFor(() => expect(api.pin).toHaveBeenCalledWith(1, true));

    await fireEvent.click(screen.getByTestId('minutes-live-edit'));
    const input = screen.getByTestId('minutes-live-edit-input');
    await fireEvent.input(input, { target: { value: '改过的总结' } });
    await fireEvent.click(screen.getByTestId('minutes-live-edit-save'));
    await waitFor(() => expect(api.edit).toHaveBeenCalledWith(1, '改过的总结'));
    expect(await screen.findByTestId('minutes-live-text')).toHaveTextContent('改过的总结');
  });

  it('更新失败：已有条目不动，顶栏「总结更新断了 · 重试」，点它重试', async () => {
    const api = fakeApi([item(1), item(2)]);
    vi.mocked(api.refresh).mockRejectedValueOnce(new Error('boom'));
    const { rerender } = render(SummaryBand, { props: { api, finalCount: 0 } });
    await screen.findAllByTestId('minutes-live-item');
    // 3 条新字幕的真实触发点；刷新失败不得清掉已有条目。
    await rerender({ api, finalCount: 3 });
    const retry = await screen.findByTestId('minutes-live-retry');
    expect(retry).toHaveTextContent('总结更新断了 · 重试');
    expect(screen.getAllByTestId('minutes-live-item')).toHaveLength(2);
    await fireEvent.click(retry);
    await waitFor(() => expect(api.refresh).toHaveBeenCalledTimes(2));
  });

  it('翻译健康与总结更新是两条独立事实：总结断时仍显示「翻译服务好像断了」', async () => {
    const api = fakeApi([], { refresh: vi.fn(async () => { throw new Error('down'); }) });
    const first = render(SummaryBand, { props: { api, translateBroken: true, finalCount: 3 } });
    expect(await screen.findByTestId('minutes-live-retry')).toBeInTheDocument();
    expect(screen.getByTestId('minutes-translate-broken')).toHaveTextContent('翻译服务好像断了');
    first.unmount();

    render(SummaryBand, { props: { api: fakeApi([], { refresh: vi.fn(async () => { throw new Error('down'); }) }), translateBroken: false, finalCount: 3 } });
    expect(await screen.findByTestId('minutes-live-retry')).toBeInTheDocument();
    expect(screen.queryByTestId('minutes-translate-broken')).toBeNull();
  });

  it('每 3 条新字幕触发一次刷新；不到 3 条不刷新', async () => {
    const api = fakeApi();
    const { rerender } = render(SummaryBand, { props: { api, finalCount: 0 } });
    await screen.findByTestId('minutes-live-item');
    await rerender({ api, finalCount: 2 });
    expect(api.refresh).not.toHaveBeenCalled();
    await rerender({ api, finalCount: 3 });
    await waitFor(() => expect(api.refresh).toHaveBeenCalledTimes(1));
  });

  it('每 30 秒自动刷新（用短周期验证同一条定时分支）', async () => {
    const api = fakeApi();
    render(SummaryBand, { props: { api, pollMs: 10_000, refreshMs: 20 } });
    await waitFor(() => expect(api.refresh).toHaveBeenCalled());
  });

  it('点出处可展开原句', async () => {
    const api = fakeApi();
    render(SummaryBand, { props: { api } });
    await screen.findByTestId('minutes-live-item');
    await fireEvent.click(screen.getByTestId('minutes-live-source'));
    expect(await screen.findByTestId('minutes-live-source-lines')).toHaveTextContent('我的一句');
  });
});

/** jsdom 没有布局：手动给滚动容器一组可判定的尺寸。 */
function metrics(el: HTMLElement, m: { scrollHeight: number; clientHeight: number; scrollTop: number }): void {
  Object.defineProperty(el, 'scrollHeight', { configurable: true, value: m.scrollHeight });
  Object.defineProperty(el, 'clientHeight', { configurable: true, value: m.clientHeight });
  el.scrollTop = m.scrollTop;
}

const snapOf = (n: number): OverlayMinutesSnapshot => ({
  items: Array.from({ length: n }, (_, i) => item(i + 1)),
  topics: [],
  round: 1,
  live: true,
  failStreak: 0,
  enabled: true,
  sessionId: 7,
});

const slow = { pollMs: 1e9, refreshMs: 1e9 } as const;

describe('总结带 · 三行 / 滚动 / 收起（字幕窗 §6.2）', () => {
  it('默认三行：超过三条标为可滚动，不多于三条不滚', async () => {
    const api = fakeApi([item(1), item(2), item(3), item(4)]);
    const { unmount } = render(SummaryBand, { props: { api, ...slow } });
    await screen.findAllByTestId('minutes-live-item');
    const band = screen.getByTestId('summary-band');
    expect(band).toHaveAttribute('data-rows', '3');
    expect(band).toHaveAttribute('data-scrollable', 'true');
    unmount();

    const few = fakeApi([item(1), item(2), item(3)]);
    render(SummaryBand, { props: { api: few, ...slow } });
    await screen.findAllByTestId('minutes-live-item');
    expect(screen.getByTestId('summary-band')).toHaveAttribute('data-scrollable', 'false');
    expect(screen.queryByTestId('summary-fade')).toBeNull();
  });

  it('可整体收起并恢复，收起后条目不占位', async () => {
    const api = fakeApi([item(1), item(2), item(3), item(4)]);
    render(SummaryBand, { props: { api, ...slow } });
    await screen.findAllByTestId('minutes-live-item');
    const toggle = screen.getByTestId('summary-collapse');
    expect(toggle).toHaveTextContent('收起');
    await fireEvent.click(toggle);
    expect(screen.getByTestId('summary-band')).toHaveAttribute('data-collapsed', 'true');
    expect(screen.queryByTestId('minutes-live-list')).toBeNull();
    expect(screen.getByTestId('summary-collapse')).toHaveTextContent('展开');
    await fireEvent.click(screen.getByTestId('summary-collapse'));
    expect(await screen.findByTestId('minutes-live-list')).toBeTruthy();
    expect(screen.getByTestId('summary-band')).toHaveAttribute('data-collapsed', 'false');
  });

  it('在底部时新条目到达跟随到底；用户上翻后不打断，并显示淡出提示', async () => {
    const api = fakeApi([item(1), item(2), item(3), item(4), item(5)]);
    const r = render(SummaryBand, { props: { api, ...slow, finalCount: 0 } });
    await screen.findAllByTestId('minutes-live-item');
    const list = screen.getByTestId('minutes-live-list') as HTMLElement;

    // 默认视为在底部；新条目到达后滚到底
    metrics(list, { scrollHeight: 400, clientHeight: 120, scrollTop: 280 });
    await fireEvent.scroll(list);
    expect(screen.getByTestId('summary-band')).toHaveAttribute('data-follow', 'true');
    vi.mocked(api.get).mockResolvedValue(snapOf(6));
    await r.rerender({ api, ...slow, finalCount: 3 });
    await waitFor(() => expect(screen.getAllByTestId('minutes-live-item')).toHaveLength(6));
    expect(list.scrollTop).toBe(400);

    // 上翻：不打断，淡出提示说明下面还有内容
    metrics(list, { scrollHeight: 400, clientHeight: 120, scrollTop: 60 });
    await fireEvent.scroll(list);
    expect(screen.getByTestId('summary-band')).toHaveAttribute('data-follow', 'false');
    expect(screen.getByTestId('summary-fade')).toBeTruthy();
    vi.mocked(api.get).mockResolvedValue(snapOf(7));
    await r.rerender({ api, ...slow, finalCount: 6 });
    await waitFor(() => expect(screen.getAllByTestId('minutes-live-item')).toHaveLength(7));
    expect(list.scrollTop).toBe(60);
    expect(screen.getByTestId('summary-fade')).toBeTruthy();
  });

  it('滚回底部后恢复跟随', async () => {
    const api = fakeApi([item(1), item(2), item(3), item(4)]);
    render(SummaryBand, { props: { api, ...slow } });
    await screen.findAllByTestId('minutes-live-item');
    const list = screen.getByTestId('minutes-live-list') as HTMLElement;
    metrics(list, { scrollHeight: 400, clientHeight: 120, scrollTop: 20 });
    await fireEvent.scroll(list);
    expect(screen.getByTestId('summary-band')).toHaveAttribute('data-follow', 'false');
    metrics(list, { scrollHeight: 400, clientHeight: 120, scrollTop: 280 });
    await fireEvent.scroll(list);
    expect(screen.getByTestId('summary-band')).toHaveAttribute('data-follow', 'true');
    expect(screen.queryByTestId('summary-fade')).toBeNull();
  });
});

describe('总结带 · 当前话题（SPEC-MT-01）', () => {
  const topicOf = (over: Partial<MinuteTopic> = {}): MinuteTopic => ({
    id: 1,
    title: '预算评审',
    status: 'current',
    summary: '',
    item_ids: [],
    started_at: 70_000,
    user_edited: false,
    ...over,
  });

  it('顶行 = 状态点 + 「当前话题 · 标题」，标题原样显示', async () => {
    const api = fakeApi([], {}, [topicOf()]);
    render(SummaryBand, { props: { api, ...slow } });
    const text = await screen.findByTestId('summary-topic-text');
    expect(text).toHaveTextContent('当前话题 · 预算评审');
    expect(screen.getByTestId('summary-topic')).toHaveAttribute('data-status', 'current');
    // 话题行是常驻播报区：标题变化（含「整理中」→ 标题）由读屏整行播一次。
    expect(screen.getByTestId('summary-topic')).toHaveAttribute('aria-live', 'polite');
    expect(screen.getByTestId('summary-topic')).toHaveAttribute('aria-atomic', 'true');
    // 状态点永远与文字成对出现，不做只显示点的状态。
    expect(screen.getByTestId('summary-topic-dot')).toBeTruthy();
  });

  it('长标题不截断数据：完整标题进可访问名与文本，单行省略交给 CSS', async () => {
    const long = '👨‍👩‍👧‍👦一二三四五六七八九十一二三';
    const api = fakeApi([], {}, [topicOf({ title: long })]);
    render(SummaryBand, { props: { api, ...slow } });
    const text = await screen.findByTestId('summary-topic-text');
    expect(text).toHaveAttribute('aria-label', `当前话题 · ${long}`);
    expect(text.textContent).toBe(`当前话题 · ${long}`);
  });

  it('标题出现前显示「正在整理话题…」，同样带状态点', async () => {
    const api = fakeApi([], {}, []);
    render(SummaryBand, { props: { api, ...slow } });
    expect(await screen.findByTestId('summary-topic-pending')).toHaveTextContent('正在整理话题…');
    expect(screen.getByTestId('summary-topic')).toHaveAttribute('data-status', 'pending');
    expect(screen.getByTestId('summary-topic')).toHaveAttribute('aria-live', 'polite');
    expect(screen.getByTestId('summary-topic')).toHaveAttribute('aria-atomic', 'true');
    expect(screen.getByTestId('summary-topic-dot')).toBeTruthy();
  });

  it('总结没在跑（未 live）时不出现话题行', async () => {
    const api = fakeApi([], {
      get: vi.fn(async () => ({ items: [], topics: [], round: 0, live: false, failStreak: 0, enabled: true, sessionId: 7 })),
    });
    render(SummaryBand, { props: { api, ...slow } });
    await waitFor(() => expect(api.get).toHaveBeenCalled());
    expect(screen.queryByTestId('summary-topic')).toBeNull();
    expect(screen.queryByTestId('summary-topic-pending')).toBeNull();
  });

  it('样式：单行省略号、命中区 ≥28、减少动效时不淡入', () => {
    const src = import.meta.glob('./SummaryBand.svelte', { query: '?raw', import: 'default', eager: true })[
      './SummaryBand.svelte'
    ] as string;
    expect(src).toContain('text-overflow: ellipsis');
    expect(src).toContain('white-space: nowrap');
    expect(src).toContain('min-height: 28px');
    expect(src).toContain('@media (prefers-reduced-motion: reduce)');
    expect(src).toMatch(/@media \(prefers-reduced-motion: reduce\)\s*\{[^@]*\.topic-text\s*\{[^}]*animation: none/s);
  });
});

describe('收起/展开按钮类名（ui-refresh 01：不与 Tailwind .collapse 撞名）', () => {
  // Tailwind 的 .collapse = visibility: collapse；撞名会让按钮被全局样式藏起来。
  // jsdom 不加载全局样式，这里锁定渲染出的类名做回归防线。
  it('按钮不挂 Tailwind 的 collapse 工具类，可 Tab 聚焦，点击切换收起', async () => {
    const api = fakeApi();
    render(SummaryBand, { props: { api, ...slow } });
    await screen.findByTestId('minutes-live-item');
    const toggle = screen.getByTestId('summary-collapse') as HTMLButtonElement;
    expect(toggle.classList.contains('collapse')).toBe(false);
    expect(toggle.classList.contains('collapse-btn')).toBe(true);
    expect(toggle.tabIndex).toBe(0);
    toggle.focus();
    expect(document.activeElement).toBe(toggle);
    await fireEvent.click(toggle);
    expect(screen.getByTestId('summary-band')).toHaveAttribute('data-collapsed', 'true');
  });
});
