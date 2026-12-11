// 总结带接入字幕窗（字幕窗 §4 / §6.2 / §8）：打开「总结」只在内容区上方多一条带，
// 不再整窗替换；翻译字幕被强制按开显示，关总结后回落到用户此前的手动意愿。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { TrayState } from '$lib/quick/types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick } from './quick';
import { OverlayStore } from './store.svelte';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const, speak_mode: 'off' as const };

const baseConfig = {
  subtitle: { show: 'both', font_size: 20 },
  listen: { enabled: false, voice: false },
  llm: { tasks: { minutes: { enabled: true } } },
};

async function setup(config: Record<string, unknown> = baseConfig) {
  const f = fakeQuick({ tray: meeting, config });
  const quick = createOverlayQuick(f.api, f.events);
  const store = new OverlayStore({ clock: () => 0 });
  const r = render(OverlayWindow, { store, quick });
  await waitFor(() => expect(f.api.getConfig).toHaveBeenCalled());
  await tick();
  await tick();
  return { f, quick, store, ...r };
}

const checked = (name: string) => screen.getByRole('switch', { name }).getAttribute('aria-checked');

beforeEach(() => chains.reset());
afterEach(cleanup);

describe('总结带：不整窗替换，字幕照常可见', () => {
  it('打开总结时内容区上方出现总结带，消息区仍在它下面', async () => {
    const { store } = await setup();
    await waitFor(() => expect(screen.queryByTestId('summary-band')).not.toBeNull());
    store.final({ id: 'u1', chain: 'listen', speaker: '对方 A', raw: 'hello', translated: '你好' });
    await tick();
    const band = screen.getByTestId('summary-band');
    const subs = screen.getByTestId('subtitles');
    expect(screen.getByTestId('subtitle-row')).toBeTruthy();
    expect(band.compareDocumentPosition(subs) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // 不再有整窗总结模式
    expect(screen.queryByTestId('minutes-mode')).toBeNull();
    expect(screen.getByTestId('subtitle-title')).toHaveTextContent(zh['overlay.region']);
    expect(screen.getByTestId('handle-display')).not.toBeDisabled();
  });

  it('默认（配置未开总结）不占位，字幕区不受影响', async () => {
    const { store } = await setup({ subtitle: { show: 'both' }, listen: { enabled: true, voice: false } });
    store.final({ id: 'u1', chain: 'listen', speaker: '对方 A', raw: 'hello', translated: '你好' });
    await tick();
    expect(screen.queryByTestId('summary-band')).toBeNull();
    expect(screen.getByTestId('subtitle-row')).toBeTruthy();
  });
});

describe('总结与翻译字幕的强制 / 回落', () => {
  it('总结打开 ⇒ 翻译字幕按开显示、状态行写「字幕：开」；关总结 ⇒ 回落手动意愿（关）', async () => {
    const { f } = await setup();
    await waitFor(() => expect(checked(zh['overlay.switch.translate'])).toBe('true'));
    expect(checked(zh['overlay.switch.minutes'])).toBe('true');
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_on']);
    expect(screen.getByTestId('subtitle-top-status')).not.toHaveTextContent(zh['overlay.switch.minutes']);

    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.minutes'] }));
    await waitFor(() => expect(screen.queryByTestId('summary-band')).toBeNull());
    expect(checked(zh['overlay.switch.minutes'])).toBe('false');
    // 不误留为开：没有写回 listen.enabled，翻译字幕回到用户的手动意愿（关）
    expect(checked(zh['overlay.switch.translate'])).toBe('false');
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_off']);
    const patches = vi.mocked(f.api.setConfig).mock.calls.map(([p]) => p);
    expect(patches.every((p) => (p as { listen?: unknown }).listen === undefined)).toBe(true);
  });
});
