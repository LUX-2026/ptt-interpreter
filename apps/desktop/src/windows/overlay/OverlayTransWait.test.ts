// 票 57：译文等待 60 秒不催翻、不清空；真实翻译失败与等待中可区分。
// 用户路径：对方一句原文先上屏 → 译文迟迟不来（fake timer 推到 60 秒）→ 仍是等待态；
// 第 61 秒译文到达原地替换；同一句若管道明确失败，则显示「这句没翻成」。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';

import OverlayWindow from './OverlayWindow.svelte';
import { OverlayStore } from './store.svelte';

let now = 0;

beforeEach(() => {
  now = 0;
});

afterEach(() => {
  cleanup();
});

const fin = (id: string, raw: string, translated: string | null, speaker = 'spk1') => ({
  id,
  chain: 'listen' as const,
  speaker,
  raw,
  translated,
});

async function setup(store = new OverlayStore({ clock: () => now })) {
  const r = render(OverlayWindow, { store });
  await tick();
  return { store, ...r };
}

/** 把时钟推到 ms 并驱动组件的 250ms tick（不真等）。 */
async function advance(store: OverlayStore, ms: number) {
  now = ms;
  store.tick();
  await tick();
}

describe('票 57：译文等待 60 秒', () => {
  it('等待 60 秒仍是「翻译中」+ 等待光标，不出现失败标记 / 重试 / 催翻 / 倒计时', async () => {
    const { store } = await setup();
    store.draft({ id: '1', chain: 'listen', speaker: 'spk1', raw: 'hello, can you hear me' });
    await tick();

    await advance(store, 60_000);

    const row = screen.getByTestId('subtitle-row');
    expect(row).toBeTruthy();
    const trans = screen.getByTestId('trans');
    expect(trans.getAttribute('data-state')).toBe('pending');
    expect(trans.textContent).toContain(zh['overlay.trans_pending']);
    expect(screen.getByTestId('pending-caret')).toBeTruthy();
    expect(screen.queryByTestId('failed-mark')).toBeNull();
    expect(within(row).queryByRole('alert')).toBeNull();
    expect(within(row).queryByText('重试')).toBeNull();
    expect(within(row).queryByText(/催/)).toBeNull();
    expect(within(row).queryByText(/\d+\s*秒/)).toBeNull();
    expect(within(row).queryByRole('progressbar')).toBeNull();
  });

  it('第 61 秒译文到达：原地替换等待态上屏，其它已显示消息内容 / 顺序 / 透明度不变', async () => {
    const { store } = await setup();
    store.final(fin('1', 'earlier sentence', '前一句译文'));
    await tick();
    store.draft({ id: '2', chain: 'listen', speaker: 'spk1', raw: 'late translation' });
    await tick();

    const before = screen.getAllByTestId('subtitle-row');
    expect(before).toHaveLength(2);
    const oldBefore = { id: before[0]?.getAttribute('data-utt'), text: before[0]?.textContent, style: before[0]?.getAttribute('style') };

    await advance(store, 60_000);
    now = 61_000;
    store.final({ ...fin('2', 'late translation', '迟到的译文'), endedAtMs: 61_000 });
    await tick();

    const rows = screen.getAllByTestId('subtitle-row');
    expect(rows).toHaveLength(2);
    expect(rows[0]?.getAttribute('data-utt')).toBe(oldBefore.id);
    expect(rows[0]?.textContent).toBe(oldBefore.text);
    expect(rows[0]?.getAttribute('style')).toBe(oldBefore.style);
    expect(rows[1]?.querySelector('[data-testid="trans"]')).toHaveTextContent('迟到的译文');
  });

  it('真实翻译失败（非等待超时）显示「这句没翻成」，与等待中可区分；不给重试', async () => {
    const { store } = await setup();
    store.final(fin('1', 'this one failed', null));
    await tick();

    const trans = screen.getByTestId('trans');
    expect(trans.getAttribute('data-state')).toBe('failed');
    expect(trans).toHaveTextContent(zh['overlay.trans_failed']);
    expect(screen.getByTestId('failed-mark')).toBeTruthy();
    expect(screen.queryByTestId('pending-caret')).toBeNull();
    const row = screen.getByTestId('subtitle-row');
    expect(within(row).queryByText('重试')).toBeNull();
    expect(within(row).queryByRole('alert')).toBeNull();
  });

  it('对话停顿 60 秒：已有消息不变淡、不消失、不清空', async () => {
    const { store } = await setup();
    store.final(fin('1', 'kept sentence', '保留的译文'));
    await tick();
    const row = screen.getByTestId('subtitle-row');
    const text = row.textContent;

    for (const t of [8_000, 20_000, 60_000]) await advance(store, t);

    expect(store.view.idle).toBe('live');
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(1);
    expect(screen.getByTestId('subtitle-row')).toBe(row);
    expect(screen.getByTestId('subtitle-row').textContent).toBe(text);
    expect(screen.getByTestId('subtitle-row').getAttribute('style')).not.toContain('opacity: 0.7');
  });
});
