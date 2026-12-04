// 票 07 验收 P1-6：字幕事件从后端事件源经 feed 真正驱动 OverlayWindow 的 DOM（不只测 model/feed 纯函数）。
// 覆盖：3 次同快照只 1 行、定稿在同 `data-utt` 节点原地替换、K 歌在定稿后消失。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createSubtitleFeed, type FeedSource } from './feed';
import { OverlayStore } from './store.svelte';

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

const draftPayload = () => ({
  gen: 0,
  data: {
    stage: 'draft',
    chain: 'listen',
    utt_id: 1,
    speaker: '对方',
    speaker_uncertain: false,
    raw: 'hello',
    translated: '你好世界',
    append: false,
    origin: 1,
    stable_len: 2,
  },
});

const finalPayload = () => ({
  gen: 0,
  data: {
    chain: 'listen',
    utt_id: 1,
    speaker: '对方',
    speaker_uncertain: false,
    raw: 'hello',
    translated: '你好世界',
    same_lang: false,
    engine: null,
    ended_ago_ms: 0,
    origin: 1,
  },
});

describe('票 07 字幕事件驱动 OverlayWindow（验收 P1-6）', () => {
  it('同一整段草稿快照连发 3 次 → 屏上只有 1 行', async () => {
    const store = new OverlayStore({ clock: () => now });
    const { feed, listened, emit } = fakeFeed();
    render(OverlayWindow, { store, feed });
    await vi.waitFor(() => expect(listened()).toBe(5));

    emit('draft', draftPayload());
    emit('draft', draftPayload());
    emit('draft', draftPayload());
    await tick();

    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(1);
    expect(screen.getByTestId('trans')).toHaveTextContent('你好世界');
  });

  it('定稿沿用同一 `data-utt` 节点原地替换，K 歌在定稿后消失', async () => {
    const store = new OverlayStore({ clock: () => now });
    const { feed, listened, emit } = fakeFeed();
    render(OverlayWindow, { store, feed });
    await vi.waitFor(() => expect(listened()).toBe(5));

    emit('draft', draftPayload());
    await tick();
    const row = screen.getByTestId('subtitle-row');
    expect(row.getAttribute('data-utt')).toBe('1');
    expect(row.getAttribute('data-stage')).toBe('draft');
    expect(screen.getByTestId('karaoke')).toBeTruthy();

    emit('final', finalPayload());
    await tick();
    const after = screen.getByTestId('subtitle-row');
    expect(after).toBe(row); // 同一节点原地替换，不是删了重建
    expect(after.getAttribute('data-stage')).toBe('final');
    expect(screen.queryByTestId('karaoke')).toBeNull();
    expect(screen.getByTestId('trans')).toHaveTextContent('你好世界');
  });
});

// 票 11 P1（P-75）：真实事件源 → feed 的 handlers → OverlayStore.attach 的注册 → 面板 DOM，全链真实装配。
// 现有 UI 用例直调 store.speakOffPrompt() 绕过了 attach，无法发现 attach 漏注册 handler。
function fakeFeedWithOffPrompt() {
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
    speakOffPrompt: listen('off'),
  };
  const feed = createSubtitleFeed(src, { now: () => now });
  return {
    feed,
    listened: () => listened,
    emit: (key: string, payload: unknown) => subs[key]?.({ payload }),
  };
}

describe('票 11 关闭态三选一面板：真实事件链路（P1 接线）', () => {
  it('speak_off_prompt 经 feed → attach 注册的 handlers 驱动 store 与面板显示/收起', async () => {
    const store = new OverlayStore({ clock: () => now });
    const { feed, listened, emit } = fakeFeedWithOffPrompt();
    render(OverlayWindow, { store, feed });
    await vi.waitFor(() => expect(listened()).toBe(6), { timeout: 2000 });

    const ev = (show: boolean) => ({
      seq: 1,
      chain: 'speak',
      gen: 0,
      ts: 0,
      type: 'speak_off_prompt',
      data: { show },
    });
    emit('off', ev(true));
    await tick();
    expect(store.offPrompt).toBe(true);
    expect(screen.getByTestId('off-prompt')).toBeTruthy();

    emit('off', ev(false));
    await tick();
    expect(store.offPrompt).toBe(false);
    expect(screen.queryByTestId('off-prompt')).toBeNull();
  });
});
