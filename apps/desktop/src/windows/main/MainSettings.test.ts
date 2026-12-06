// 设置接真（T-0052a，票 31 起单页三组）：进入设置页后读真实配置，语言在「语言与翻译」、热键自动开运行在「说话方式」；写入走 set_config；读取失败有重试。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { chains } from '$lib/stores/chains.svelte';

const invoke = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import MainWindow from './MainWindow.svelte';
import '@testing-library/jest-dom/vitest';

const config = {
  preset: 'careful',
  lang: { peer: 'en', mine: 'zh' },
  subtitle: { font_size: 22, mode: 'overlay' },
  hotkeys: { speak: 'Ctrl+Alt+K' },
  llm: { tasks: { translate: { primary: 'deepseek' } }, backends: { deepseek: { kind: 'deepseek', api_key: '********' } } },
  onboarding: { done: true },
};

const snap = { api_version: 1, state: { listen: 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 0, session_id: null, tier: null };
const loadSetup = async () => ({ onboardingGuided: true, aiConfigured: true });

let getConfigFails = false;
beforeEach(() => {
  location.hash = ''; // 主窗口路由真相源是 location.hash：各用例从首页开始
  chains.reset();
  getConfigFails = false;
  invoke.mockReset();
  invoke.mockImplementation(async (cmd: string) => {
    if (cmd === 'get_snapshot') return snap;
    if (cmd === 'get_config') {
      if (getConfigFails) throw { code: 'E_INTERNAL', user_message: '读取失败', buttons: [], retryable: true, detail: null };
      return config;
    }
    if (cmd === 'set_config') return { ...config, subtitle: { font_size: 22, mode: 'bar' } };
    if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
    return null;
  });
});
afterEach(cleanup);

async function openSettings(hash = '#/settings') {
  location.hash = hash;
  render(MainWindow, { loadSetup });
}

describe('设置接真', () => {
  it('读到配置：语言下拉有选项且选中当前值，热键自动开运行可用，不再显示“还没准备好”', async () => {
    await openSettings();
    await waitFor(() => expect(screen.queryByTestId('settings-notready')).not.toBeInTheDocument());
    const peer = (await screen.findByLabelText('对方说')) as HTMLSelectElement;
    await waitFor(() => expect(peer.value).toBe('en'));
    expect(peer.options.length).toBeGreaterThanOrEqual(2);
    await waitFor(() => expect(screen.getByLabelText('热键自动开运行')).not.toBeDisabled());
  });

  it('打开热键自动开运行 → set_config 带嵌套补丁（票 31）', async () => {
    await openSettings();
    const sw = await screen.findByLabelText('热键自动开运行');
    await waitFor(() => expect(sw).not.toBeDisabled());
    await fireEvent.click(sw);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith('set_config', { patch: { hotkeys: { auto_open_run: true } } }));
  });

  it('读取配置失败：提示并给重试，重试成功后恢复', async () => {
    getConfigFails = true;
    await openSettings();
    expect(await screen.findByTestId('settings-load-failed')).toBeInTheDocument();
    getConfigFails = false;
    // 标签内每个读配置的小组件都有自己的“重试”；壳里的那个排在最前
    await fireEvent.click((await screen.findAllByRole('button', { name: '重试' }))[0]!);
    await waitFor(() => expect(screen.queryByTestId('settings-load-failed')).not.toBeInTheDocument());
    await waitFor(() => expect(screen.getByLabelText('对方说')).not.toBeDisabled());
  });
});
