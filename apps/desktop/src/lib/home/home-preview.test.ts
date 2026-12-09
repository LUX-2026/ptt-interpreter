// 首页「最近一句」预览（AC-03）：说话人晚到只补称呼与不确定标记，原文/译文/行数不动。
import { describe, expect, it, vi } from 'vitest';
import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import { HomeStore } from './home.svelte';
import { fakeHome } from './testkit';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

async function setup() {
  const q = fakeQuick();
  const controller = new QuickController(q.api, q.events);
  const f = fakeHome();
  const home = new HomeStore(f.api, controller);
  await home.attach();
  return { f, home };
}

const final = (over: Record<string, unknown> = {}) => ({
  chain: 'listen',
  utt_id: 7,
  speaker: 'spk1',
  speaker_uncertain: false,
  raw: 'Hello there',
  translated: '你好',
  same_lang: false,
  ts: 1,
  ended_ago_ms: 0,
  engine: null,
  interrupted: false,
  ...over,
});

describe('首页预览的说话人晚到（AC-03）', () => {
  it('speaker patch 只改称呼与不确定标记，原文/译文不动', async () => {
    const { f, home } = await setup();
    f.emit.final(final());
    expect(home.preview).toHaveLength(1);
    expect(home.preview[0]).toMatchObject({ id: 7, speaker: 'spk1', uncertain: false, raw: 'Hello there', translated: '你好' });

    f.emit.patch({ utt_id: 7, field: 'speaker', text: 'Alice', speaker_uncertain: true, status: 'done' });
    expect(home.preview).toHaveLength(1);
    expect(home.preview[0]).toMatchObject({ id: 7, speaker: 'Alice', uncertain: true, raw: 'Hello there', translated: '你好' });
  });

  it('未知 utt 或非旁听行的 patch 不补造、不改行', async () => {
    const { f, home } = await setup();
    f.emit.final(final());
    f.emit.patch({ utt_id: 99, field: 'speaker', text: 'Bob', speaker_uncertain: false, status: 'done' });
    expect(home.preview).toEqual([expect.objectContaining({ id: 7, speaker: 'spk1' })]);
    f.emit.final(final({ chain: 'speak', utt_id: 8 }));
    f.emit.patch({ utt_id: 8, field: 'speaker', text: 'Bob', speaker_uncertain: false, status: 'done' });
    expect(home.preview.map((r) => r.id)).toEqual([7]);
  });
});
