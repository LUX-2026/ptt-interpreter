// 票 22：设置页订阅 `config://changed` + 获焦兜底重读。别处（面板 / 字幕窗）改了服务商后回到设置页，
// 不能停在旧值，也不能出现「认证状态新、服务商旧」的半新半旧。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { chains } from '$lib/stores/chains.svelte';

const h = vi.hoisted(() => ({
  listeners: {} as Record<string, ((e: { payload: unknown }) => void)[]>,
}));

const invoke = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
    (h.listeners[name] ??= []).push(cb);
    return () => {};
  }),
  emit: vi.fn(),
  once: vi.fn(),
  emitTo: vi.fn(),
}));

import MainWindow from './MainWindow.svelte';
import '@testing-library/jest-dom/vitest';

const snap = { api_version: 1, state: { listen: 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 0, session_id: null, tier: null };
const loadSetup = async () => ({ onboardingGuided: true, aiConfigured: true });

let config: Record<string, unknown>;

beforeEach(() => {
  location.hash = '';
  chains.reset();
  h.listeners = {};
  config = { lang: { peer: 'en', mine: 'zh' }, link: { cloud: { provider: 'gemini' } } };
  invoke.mockReset();
  invoke.mockImplementation(async (cmd: string) => {
    if (cmd === 'get_snapshot') return snap;
    if (cmd === 'get_config') return config;
    if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
    return null;
  });
});
afterEach(cleanup);

async function openSettings() {
  // D3：云端技术项在高级设置云端分区；跨窗口配置变化仍要反映到这一处。
  location.hash = '#/settings/adv/link-cloud';
  render(MainWindow, { loadSetup });
  await waitFor(() => expect(screen.getByTestId('set-cloud-provider-select')).toBeInTheDocument());
  await waitFor(() => expect((screen.getByTestId('set-cloud-provider-select') as HTMLSelectElement).value).toBe('gemini'));
}

const emitConfigChanged = (paths: string[]) => {
  for (const cb of h.listeners['config://changed'] ?? []) cb({ payload: { paths } });
};

describe('设置页跨窗口配置变化（票 22）', () => {
  it('收到 config://changed 就重读：别处换了服务商，设置页跟着变', async () => {
    await openSettings();
    config = { lang: { peer: 'en', mine: 'zh' }, link: { cloud: { provider: 'doubao' } } };
    emitConfigChanged(['link.cloud.provider']);
    await waitFor(() =>
      expect((screen.getByTestId('set-cloud-provider-select') as HTMLSelectElement).value).toBe('doubao'),
    );
  });

  it('获焦兜底重读：失焦期间漏掉广播也能追上', async () => {
    await openSettings();
    config = { lang: { peer: 'en', mine: 'zh' }, link: { cloud: { provider: 'doubao' } } };
    window.dispatchEvent(new Event('focus'));
    await waitFor(() =>
      expect((screen.getByTestId('set-cloud-provider-select') as HTMLSelectElement).value).toBe('doubao'),
    );
  });
});
