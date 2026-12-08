// 首页「最近一句」预览卡只存数据、没有渲染位：回填通道的失败终态（逃生口句最终无译文）
// 不写正文，也不会把「待补」留死——这里没有 pending 状态可清，预览行保持无译文。
import { describe, expect, it, vi } from 'vitest';
import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import { HomeStore } from './home.svelte';
import { fakeHome } from './testkit';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

describe('首页最近一句预览：回填通道的失败终态', () => {
  it('failed patch 不写正文，预览行保持无译文', async () => {
    const q = fakeQuick();
    const controller = new QuickController(q.api, q.events);
    const h = fakeHome();
    const home = new HomeStore(h.api, controller);
    const off = await home.attach();
    h.emit.final({
      chain: 'listen',
      utt_id: 3,
      speaker: 'spk1',
      speaker_uncertain: false,
      raw: 'hello',
      translated: null,
      same_lang: false,
      ts: 0,
      ended_ago_ms: 0,
      translation_pending: true,
    });
    expect(home.preview).toHaveLength(1);
    expect(home.preview[0]?.translated).toBeNull();

    h.emit.patch({ utt_id: 3, field: 'translated', text: '', status: 'failed' });
    expect(home.preview).toHaveLength(1);
    expect(home.preview[0]).toEqual({
      id: 3,
      speaker: 'spk1',
      uncertain: false,
      raw: 'hello',
      translated: null,
    });
    off();
  });
});
