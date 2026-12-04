// 票 19：字幕出字节奏（逐词 / 整句）。
// 纯逻辑断言节奏快照与「整句草稿不上屏」；组件侧走真实 feed（subtitle_draft/final）驱动 OverlayWindow，
// 不 mock store 或手塞布尔：节奏只来自配置（OverlayCfg）。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { DEFAULT_OVERLAY_CFG, parseOverlayCfg, type OverlayCfg } from './config';
import { createSubtitleFeed, type FeedSource } from './feed';
import { SubtitleModel } from './model';
import { OverlayStore } from './store.svelte';

const cfg = (o: Partial<OverlayCfg> = {}): OverlayCfg => ({ ...DEFAULT_OVERLAY_CFG, ...o });
const ids = (m: SubtitleModel, now: number) => m.view(now).rows.map((r) => r.id);

let now = 0;
beforeEach(() => {
  now = 0;
});
afterEach(cleanup);

function fakeFeed() {
  const subs: Record<string, (e: { payload: unknown }) => void> = {};
  let listened = 0;
  function listen<T>(key: string) {
    return async (cb: (e: { payload: T }) => void): Promise<() => void> => {
      subs[key] = cb as (e: { payload: unknown }) => void;
      listened += 1;
      return () => {
        delete subs[key];
      };
    };
  }
  const src: FeedSource = {
    subtitleDraft: listen('draft'),
    subtitleFinal: listen('final'),
    subtitlePatch: listen('patch'),
    backlogLevel: listen('backlog'),
    langHint: listen('hint'),
  };
  const feed = createSubtitleFeed(src, { now: () => now });
  return {
    feed,
    listened: () => listened,
    emit: (key: string, payload: unknown) => subs[key]?.({ payload }),
  };
}

const draftPayload = (utt: number, translated: string, raw = `raw ${utt}`) => ({
  gen: 0,
  data: {
    stage: 'draft',
    chain: 'listen',
    utt_id: utt,
    speaker: '对方',
    speaker_uncertain: false,
    raw,
    translated,
    append: false,
    origin: 1,
    stable_len: 1,
  },
});

const finalPayload = (utt: number, translated: string, raw = `raw ${utt}`) => ({
  gen: 0,
  data: {
    chain: 'listen',
    utt_id: utt,
    speaker: '对方',
    speaker_uncertain: false,
    raw,
    translated,
    same_lang: false,
    engine: null,
    ended_ago_ms: 0,
    origin: 1,
  },
});

describe('票 19 节奏配置', () => {
  it('缺省 word＝既有逐词行为；两个方向各读自己的键，非法值回落 word', () => {
    const d = parseOverlayCfg({});
    expect(d.rhythmListen).toBe('word');
    expect(d.rhythmSpeak).toBe('word');
    const c = parseOverlayCfg({ rhythm: { listen: 'sentence', speak: 'bogus' } });
    expect(c.rhythmListen).toBe('sentence');
    expect(c.rhythmSpeak).toBe('word');
  });
});

describe('票 19 逐词模式', () => {
  it('草稿持续更新同一行；定稿原地替换同一 id，不新增行、不跳位', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好', origin: 1 }, 0);
    expect(ids(m, 0)).toEqual(['u1']);
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', translated: '你好世界', origin: 1 }, 100);
    expect(ids(m, 100)).toEqual(['u1']);
    expect(m.view(100).rows[0]?.transText).toBe('你好世界');
    m.final({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好世界' }, 200);
    expect(ids(m, 200)).toEqual(['u1']);
    expect(m.view(200).rows[0]).toMatchObject({ id: 'u1', stage: 'final', transText: '你好世界' });
  });

  it('整段快照幂等且覆盖：同一快照连发 3 次仍只有 1 行；后续快照整段替换，不追加前缀', () => {
    const m = new SubtitleModel(cfg());
    const snap = { id: 'u1', chain: 'listen' as const, speaker: '对方', raw: 'hello', translated: '你好世界', origin: 1, stableLen: 2 };
    m.draft(snap, 0);
    m.draft(snap, 10);
    m.draft(snap, 20);
    expect(ids(m, 20)).toEqual(['u1']);
    expect(m.view(20).rows[0]?.transText).toBe('你好世界');
    // 新快照是“当前完整译文”，不是增量：写成 delta 追加会得到「你好世界你好世界！」
    m.draft({ ...snap, translated: '你好世界！', stableLen: 3 }, 30);
    expect(ids(m, 30)).toEqual(['u1']);
    expect(m.view(30).rows[0]?.transText).toBe('你好世界！');
  });
});

describe('票 19 整句模式', () => {
  it('草稿全部不上屏；定稿才整行出现，id 与草稿一致（无半句先闪）', () => {
    const m = new SubtitleModel(cfg({ rhythmListen: 'sentence' }));
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hel', translated: '你', origin: 1 }, 0);
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好世界', origin: 1 }, 100);
    expect(ids(m, 100)).toEqual([]);
    m.final({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好世界' }, 200);
    expect(ids(m, 200)).toEqual(['u1']);
    expect(m.view(200).rows[0]).toMatchObject({ id: 'u1', stage: 'final', transText: '你好世界' });
  });

  it('云端腿：中间 volatile 草稿只丢弃，最后只用定稿整行', () => {
    const m = new SubtitleModel(cfg({ rhythmListen: 'sentence' }));
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'volatile 1', translated: '暂定一', origin: 1 }, 0);
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'volatile 2', translated: '暂定二', origin: 1 }, 100);
    expect(ids(m, 100)).toEqual([]);
    m.final({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'final words', translated: '最终一句' }, 200);
    expect(ids(m, 200)).toEqual(['u1']);
    expect(m.view(200).rows[0]?.transText).toBe('最终一句');
  });

  it('两个方向各用自己的设置：对方整句、我说的逐词互不影响', () => {
    const m = new SubtitleModel(cfg({ rhythmListen: 'sentence', rhythmSpeak: 'word' }));
    m.draft({ id: 'l1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好', origin: 1 }, 0);
    m.draft({ id: 's1', chain: 'speak', speaker: '', raw: '你好', translated: 'Hello' }, 0);
    expect(ids(m, 0)).toEqual(['s1']);
  });
});

describe('票 19 切换只影响下一句（当前句按进入时的节奏走完）', () => {
  it('逐词→整句：当前草稿继续顶屏到定稿；下一句草稿隐藏、定稿才出现', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好', origin: 1 }, 0);
    expect(ids(m, 0)).toEqual(['u1']);
    m.setCfg(cfg({ rhythmListen: 'sentence' }));
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', translated: '你好世界', origin: 1 }, 100);
    expect(ids(m, 100)).toEqual(['u1']);
    expect(m.view(100).rows[0]?.transText).toBe('你好世界');
    m.final({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好世界' }, 200);
    expect(ids(m, 200)).toEqual(['u1']);

    m.draft({ id: 'u2', chain: 'listen', speaker: '对方', raw: 'next', translated: '下一句', origin: 2 }, 300);
    expect(ids(m, 300)).toEqual(['u1']);
    m.final({ id: 'u2', chain: 'listen', speaker: '对方', raw: 'next', translated: '下一句' }, 400);
    expect(ids(m, 400)).toEqual(['u1', 'u2']);
  });

  it('整句→逐词：当前句仍不显示草稿；下一句草稿正常顶屏', () => {
    const m = new SubtitleModel(cfg({ rhythmListen: 'sentence' }));
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好', origin: 1 }, 0);
    m.setCfg(cfg({ rhythmListen: 'word' }));
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', translated: '你好世界', origin: 1 }, 100);
    expect(ids(m, 100)).toEqual([]);
    m.final({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好世界' }, 200);
    expect(ids(m, 200)).toEqual(['u1']);

    m.draft({ id: 'u2', chain: 'listen', speaker: '对方', raw: 'next', translated: '下一句', origin: 2 }, 300);
    expect(ids(m, 300)).toEqual(['u1', 'u2']);
  });
});

describe('票 19 真实事件序列驱动 OverlayWindow', () => {
  it('整句模式：draft 不上屏，final 到达才出现一行（同一 utt）', async () => {
    const store = new OverlayStore({ clock: () => now });
    const { feed, listened, emit } = fakeFeed();
    render(OverlayWindow, { store, feed, cfg: cfg({ rhythmListen: 'sentence' }) });
    await vi.waitFor(() => expect(listened()).toBe(5));

    emit('draft', draftPayload(1, '暂定一'));
    emit('draft', draftPayload(1, '暂定二'));
    await tick();
    expect(screen.queryAllByTestId('subtitle-row')).toHaveLength(0);
    expect(document.body.textContent).not.toContain('暂定二');

    emit('final', finalPayload(1, '最终一句'));
    await tick();
    const rows = screen.getAllByTestId('subtitle-row');
    expect(rows).toHaveLength(1);
    expect(rows[0]?.getAttribute('data-utt')).toBe('1');
    expect(document.body.textContent).toContain('最终一句');
  });

  it('逐词模式：同一 id 的草稿更新与定稿替换都落在同一个 DOM 节点', async () => {
    const store = new OverlayStore({ clock: () => now });
    const { feed, listened, emit } = fakeFeed();
    render(OverlayWindow, { store, feed, cfg: cfg({ rhythmListen: 'word' }) });
    await vi.waitFor(() => expect(listened()).toBe(5));

    emit('draft', draftPayload(1, '你好'));
    await tick();
    const node = screen.getByTestId('subtitle-row');
    expect(node.getAttribute('data-utt')).toBe('1');
    expect(document.body.textContent).toContain('你好');

    emit('draft', draftPayload(1, '你好世界'));
    await tick();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(1);
    expect(screen.getByTestId('subtitle-row')).toBe(node);

    emit('final', finalPayload(1, '你好世界，定稿'));
    await tick();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(1);
    expect(screen.getByTestId('subtitle-row')).toBe(node);
    expect(document.body.textContent).toContain('你好世界，定稿');
  });

  it('句中切换：当前句继续按进入时节奏，下一句采用新节奏', async () => {
    const store = new OverlayStore({ clock: () => now });
    const { feed, listened, emit } = fakeFeed();
    render(OverlayWindow, { store, feed, cfg: cfg({ rhythmListen: 'word' }) });
    await vi.waitFor(() => expect(listened()).toBe(5));

    emit('draft', draftPayload(1, '你好'));
    await tick();
    const node = screen.getByTestId('subtitle-row');

    store.setCfg(cfg({ rhythmListen: 'sentence' }));
    emit('draft', draftPayload(1, '你好世界'));
    await tick();
    expect(screen.getByTestId('subtitle-row')).toBe(node);
    expect(document.body.textContent).toContain('你好世界');

    emit('final', finalPayload(1, '你好世界'));
    await tick();
    expect(screen.getByTestId('subtitle-row')).toBe(node);

    emit('draft', draftPayload(2, '下一句草稿'));
    await tick();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(1);
    expect(document.body.textContent).not.toContain('下一句草稿');

    emit('final', finalPayload(2, '下一句定稿'));
    await tick();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(2);
    expect(document.body.textContent).toContain('下一句定稿');
  });
});
