// 票 16：旧 6 标签 / 旧 14 子页 / 旧高级分区深链一律归一到最接近的有效页，不 404。
// 旧「下载与连接 / 热词 / 诊断 / 卸载」页不再挂载（源层不做或已迁移）；对应组件仍有各自的单元测试，
// 这里只验证主窗口把旧地址带到哪里，以及启动订阅失败的可见降级。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { chains } from '$lib/stores/chains.svelte';

const invoke = vi.fn();
const listen = vi.fn(async () => () => {});
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: (...a: unknown[]) => (listen as (...x: unknown[]) => unknown)(...a), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import MainWindow from './MainWindow.svelte';
import '@testing-library/jest-dom/vitest';

const snap = { api_version: 1, state: { listen: 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 0, session_id: null, tier: null };
const loadSetup = async () => ({ onboardingGuided: true, aiConfigured: true });

beforeEach(() => {
  location.hash = '';
  chains.reset();
  invoke.mockReset();
  listen.mockReset();
  listen.mockImplementation(async () => () => {});
  invoke.mockImplementation(async (cmd: string) => {
    if (cmd === 'get_snapshot') return snap;
    if (cmd === 'get_config') return { onboarding: { done: true }, hotkeys: {}, hotwords: { peer: [], mine: [], enabled: true, pinyin: true } };
    if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
    return null;
  });
});
afterEach(cleanup);

const page = () => screen.getByTestId('route').getAttribute('data-route');
async function open(route: string) {
  location.hash = `#/${route}`;
  render(MainWindow, { loadSetup });
}

describe('旧深链归一到最接近的有效页（票 16）', () => {
  it('模型下载 → 模型二级页；能力清单 / 诊断 → 设备状态页（模型与能力在那里看）', async () => {
    for (const old of ['settings/adv/downloads', 'settings/adv/capability', 'settings/adv/diagnostics', 'settings/diagnostics']) {
      cleanup();
      location.hash = `#/${old}`;
      render(MainWindow, { loadSetup });
      await waitFor(() => expect(location.hash, old).toBe('#/home'));
      expect(page(), old).toBe('home');
    }
    cleanup();
    location.hash = '#/settings/models';
    render(MainWindow, { loadSetup });
    await waitFor(() => expect(location.hash).toBe('#/settings/sub/models'));
    expect(page()).toBe('settings/sub/models');
    expect(await screen.findByTestId('models-page')).toBeInTheDocument();
  });

  it('旧热词子页 → 术语表二级页（词表只剩这一处）', async () => {
    await open('settings/translate/hotwords');
    await waitFor(() => expect(location.hash).toBe('#/settings/sub/terms'));
    expect(page()).toBe('settings/sub/terms');
    expect(await screen.findByTestId('terms-page')).toBeInTheDocument();
  });

  it('旧「管理场景」深链 → 常用方案二级页（票 25 恢复）', async () => {
    await open('settings/scenes');
    await waitFor(() => expect(location.hash).toBe('#/settings/sub/scenes'));
    expect(page()).toBe('settings/sub/scenes');
    expect(await screen.findByTestId('scenes-page')).toBeInTheDocument();
  });

  it('卸载 / 用量 / AI 服务等源层不做的页 → 默认设置页', async () => {
    for (const old of ['settings/adv/uninstall', 'settings/adv/backup', 'settings/adv/privacy', 'settings/usage', 'settings/ai']) {
      cleanup();
      location.hash = `#/${old}`;
      render(MainWindow, { loadSetup });
      await waitFor(() => expect(location.hash, old).toBe('#/settings'));
      expect(page(), old).toBe('settings');
      // 票 13：配置读取是异步的，读到真值前设置外壳只显示 unknown；等真配置到位再断言页面内容。
      expect(await screen.findByTestId('settings-page'), old).toBeInTheDocument();
    }
  });
});

describe('启动订阅失败的可见降级', () => {
  it('状态事件订阅失败 → 显示提示，不抛未处理异常', async () => {
    listen.mockRejectedValue(new Error('no channel'));
    render(MainWindow, { loadSetup });
    expect(await screen.findByTestId('live-degraded')).toHaveTextContent('实时状态没有连上');
  });
});
