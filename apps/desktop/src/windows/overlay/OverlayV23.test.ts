// 字幕窗淡出（D33）：整窗不再降到 50%，只淡底板、不低于 70%；有提示/回看时不在整窗上再压 opacity。
// 2026-11-18 票 66：行菜单 / 说话人弹层 / 行内编辑 / 重新识别按 spec 字幕窗 §5.1/§14（v1 不做）删除，
// 本文件只保留仍然成立的淡出断言。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { OverlayStore } from './store.svelte';
import { DEFAULT_OVERLAY_CFG } from './config';

let now = 0;
const fin = (id: string, raw: string, translated: string | null) => ({
  id,
  chain: 'listen' as const,
  speaker: 'spk0',
  uncertain: false,
  raw,
  translated,
});

beforeEach(() => {
  now = 0;
  chains.reset();
});
afterEach(() => cleanup());

describe('淡出（D33）：只淡底板、不低于 70%；整窗不淡', () => {
  const bgAlpha = () => {
    const st = screen.getByTestId('overlay-shell').getAttribute('style') ?? '';
    const m = /background:\s*rgba\(\d+,\s*\d+,\s*\d+,\s*([\d.]+)\)/.exec(st);
    return m ? Number(m[1]) : 1;
  };

  it('8 秒无新字幕：底板淡到 max(0.70, opacity−0.15)，shell 自身不透明度恒 1（状态区不淡）', async () => {
    const store = new OverlayStore({ clock: () => now });
    render(OverlayWindow, { store, cfg: { ...DEFAULT_OVERLAY_CFG, opacity: 1, autoFade: true } });
    store.final(fin('101', 'hello', '你好'));
    await tick();
    const before = bgAlpha();
    expect(before).toBe(1);
    now = 9_000;
    store.tick();
    await tick();
    const after = bgAlpha();
    expect(after).toBe(0.85);
    expect(after).toBeGreaterThanOrEqual(0.7);
    expect(screen.getByTestId('overlay-shell').style.opacity).toBe('');
  });
});
