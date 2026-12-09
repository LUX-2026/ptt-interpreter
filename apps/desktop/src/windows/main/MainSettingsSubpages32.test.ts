// 票 32：设置「更多」的四个二级页。验证进入后左栏仍在、内容区给「返回设置」、返回落到「更多」组原位置，
// 以及麦克风指引/关于页通过真实命令拿到数据（不再只是路由）。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { chains } from '$lib/stores/chains.svelte';

const invoke = vi.fn();
const listen = vi.fn(async () => () => {});
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: (...a: unknown[]) => (listen as (...x: unknown[]) => unknown)(...a), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import MainWindow from './MainWindow.svelte';
import '@testing-library/jest-dom/vitest';

const snap = { api_version: 1, state: { listen: 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 0, session_id: null, tier: null };
const loadSetup = async () => ({ onboardingGuided: true, aiConfigured: true });

let handlers: Record<string, (args: unknown) => unknown> = {};
beforeEach(() => {
  location.hash = '';
  chains.reset();
  invoke.mockReset();
  listen.mockReset();
  listen.mockImplementation(async () => () => {});
  handlers = {};
  invoke.mockImplementation(async (cmd: string, args: unknown) => {
    if (handlers[cmd]) return handlers[cmd](args);
    if (cmd === 'get_snapshot') return snap;
    if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
    if (cmd === 'get_config') return { onboarding: { done: true }, hotkeys: {}, hotwords: { peer: [], mine: [], enabled: true, pinyin: true } };
    if (cmd === 'scene_list') return { user: [], builtin: [] };
    return null;
  });
});
afterEach(cleanup);

async function open(route: string) {
  location.hash = `#/${route}`;
  render(MainWindow, { loadSetup });
}

describe('设置二级页的路由与返回（票 32）', () => {
  it('N-1179 / 票 16：旧快捷键深链跳到高级设置·快捷键分区，页标题「高级设置」并给「返回设置」', async () => {
    await open('settings/sub/shortcuts');
    expect(await screen.findByTestId('set-keys-more')).toBeInTheDocument();
    expect(screen.getByTestId('settings-adv-page')).toBeInTheDocument();
    expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('高级设置');
    expect(screen.getByTestId('nav-back-settings')).toBeInTheDocument();
    expect(screen.getByTestId('nav-settings')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('nav-back-settings'));
    expect(await screen.findByTestId('settings-page')).toBeInTheDocument();
  });

  it('术语表入口也有自己的二级页与返回，不占左栏', async () => {
    await open('settings/sub/terms');
    expect(await screen.findByTestId('terms-page')).toBeInTheDocument();
    expect(screen.getByTestId('nav-back-settings')).toBeInTheDocument();
    // spec/ipc/04a:18：二级页左栏只有一个「返回设置」，不再并列三项一级导航。
    expect(screen.queryByTestId('nav-settings')).toBeNull();
    expect(screen.getByTestId('main-sidebar').querySelectorAll('nav button')).toHaveLength(1);
  });

  it('常用方案（票 25）：从 #/settings/sub/scenes 进入，页标题与返回设置都在，左栏不新增项', async () => {
    handlers.scene_list = () => ({ user: [], builtin: [], state: { current_id: null, dirty: false } });
    await open('settings/sub/scenes');
    expect(await screen.findByTestId('scenes-page')).toBeInTheDocument();
    expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('常用方案');
    expect(screen.getByTestId('nav-back-settings')).toBeInTheDocument();
    expect(screen.queryByTestId('nav-settings')).toBeNull();
    expect(screen.getByTestId('preset-bar')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('nav-back-settings'));
    expect(await screen.findByTestId('settings-page')).toBeInTheDocument();
  });

  it('旧「更多」里的场景深链 settings/scenes 归一到常用方案二级页', async () => {
    await open('settings/scenes');
    expect(await screen.findByTestId('scenes-page')).toBeInTheDocument();
    expect(location.hash).toBe('#/settings/sub/scenes');
  });

  it('麦克风指引：已安装态读 virtual_mic_status，不出现「已接通」', async () => {
    handlers.virtual_mic_status = () => ({
      state: 'ready',
      display_name: 'BlackHole 2ch',
      device_id: 'bh',
      device_name: 'BlackHole 2ch',
      target_uid: '',
      target_name: 'BlackHole 2ch',
      acknowledged: true,
      confirmation_pending: false,
      selected_target_missing: false,
      read_only: false,
      devices: [{ id: 'bh', uid: 'bh-uid', name: 'BlackHole 2ch', transport: 'virtual', known_virtual: true }],
      suggestions: [],
      steps: [],
      needs_admin: false,
      official_url: null,
      restarts: [],
    });
    await open('settings/sub/mic-guide');
    await waitFor(() => expect(screen.getByTestId('vmic-block')).toHaveAttribute('data-state', 'ready'));
    expect(screen.getByTestId('vmic-state')).toHaveTextContent('同传箱麦克风 (BlackHole 2ch) 已可用');
    expect(screen.getByTestId('vmic-pick-hint')).toHaveTextContent(
      '在会议软件的麦克风设置里选「同传箱麦克风 (BlackHole 2ch)」',
    );
    expect(document.body.textContent).not.toContain('已接通');
  });

  it('关于页：版本号只在这里出现，并带构建短 sha', async () => {
    handlers.build_info = () => ({ version: '9.9.9', git_sha: 'abc1234', built_at: '2026-11-21T00:00:00Z' });
    await open('settings/sub/about');
    expect(await screen.findByTestId('about-version')).toHaveTextContent('版本 9.9.9 (abc1234)');
    expect(screen.getByTestId('about-privacy')).toHaveTextContent('会议里的声音只在这台电脑上处理，不上传。');
  });

  it('从术语表二级页返回设置页会重新读配置：词表投递预览显示刚补的词', async () => {
    let hotwords = [{ term: '旧词', target: 'old', on: true }];
    let reads = 0;
    handlers.get_config = () => {
      reads += 1;
      return { onboarding: { done: true }, hotkeys: {}, hotwords: { peer: hotwords, mine: [] }, link: { cloud: { provider: 'gemini', gemini: { mode: 'live' } } } };
    };
    // D3：词表投递预览在高级设置云端分区。
    await open('settings/adv/link-cloud');
    expect(await screen.findByTestId('glossary-row-0')).toHaveTextContent('旧词');
    // 高级页默认展开快捷键分区，那里也会读一次配置；这里只关心「返回设置后外壳会重读」。
    const before = reads;

    // 进二级页补译名（这里直接改后端返回值），再返回设置页。
    location.hash = '#/settings/sub/terms';
    expect(await screen.findByTestId('terms-page')).toBeInTheDocument();
    hotwords = [{ term: '新词', target: 'new', on: true }];
    await fireEvent.click(screen.getByTestId('nav-back-settings'));

    expect(await screen.findByTestId('settings-page')).toBeInTheDocument();
    await waitFor(() => expect(reads).toBeGreaterThan(before));
    location.hash = '#/settings/adv/link-cloud';
    window.dispatchEvent(new HashChangeEvent('hashchange'));
    expect(await screen.findByTestId('glossary-row-0')).toHaveTextContent('新词');
  });
});
