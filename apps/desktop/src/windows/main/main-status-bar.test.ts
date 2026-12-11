// 票 24：三页常驻同一条全局状态条——同值、结论只取最严重一条、共享为次级事实、检查未跑完显示「正在检查」。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import '@testing-library/jest-dom/vitest';
import { chains } from '$lib/stores/chains.svelte';
import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import { HomeStore } from '$lib/home/home.svelte';
import { fakeHome } from '$lib/home/testkit';
import { SelfTestStore } from '$lib/selftest/store.svelte';
import { checkItem, fakeSelfTest, result } from '$lib/selftest/testkit';
import type { TrayState } from '$lib/quick/types';
import trayIdle from '../../../../../tests/fixtures/quick/tray_state.idle.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import MainWindow from './MainWindow.svelte';

const baseTray = { ...(trayIdle as unknown as TrayState), ai_unconfigured: false, banner: null } as TrayState;
const loadSetup = async () => ({ onboardingGuided: true, aiConfigured: true });
const nav = (name: string) => screen.getByRole('button', { name });

async function mount(opts: { tray?: TrayState; last?: ReturnType<typeof result> | null } = {}) {
  const f = fakeQuick({ tray: opts.tray ?? baseTray });
  const quick = new QuickController(f.api, f.events);
  const h = fakeHome();
  const home = new HomeStore(h.api, quick);
  const st = fakeSelfTest({ last: opts.last === undefined ? result() : opts.last });
  const selftest = new SelfTestStore(st.api);
  render(MainWindow, { quick, home, selftest, loadSetup });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await waitFor(() => expect(selftest.loaded).toBe(true));
  await tick();
  await tick();
  return { f, quick, home, selftest };
}

beforeEach(() => {
  location.hash = '';
  chains.reset();
});
afterEach(cleanup);

describe('首页与设置页全局状态条', () => {
  it('切首页与设置页状态条都在且结论相同，切历史页不渲染', async () => {
    await mount();
    const seen: string[] = [];
    for (const name of ['设备状态', '设置']) {
      await fireEvent.click(nav(name));
      await tick();
      expect(screen.getByTestId('global-status-bar')).toHaveAttribute('data-compact', 'true');
      seen.push(screen.getByTestId('status-bar-text').textContent ?? '');
    }
    expect(seen).toEqual(['可以开会了', '可以开会了']);
    await fireEvent.click(nav('历史记录'));
    await tick();
    expect(screen.queryByTestId('global-status-bar')).toBeNull();
  });

  it('多问题：首页与设置页展开并只显示最严重一条 +「还有 N 项」，历史页不渲染', async () => {
    await mount({
      last: result({
        verdict: 'fail',
        items: [
          checkItem('setup.translate', { state: 'need_you', reason: 'unset' }),
          checkItem('auth.microphone', { state: 'fail', reason: 'denied' }),
          checkItem('env.translate', { state: 'fail', reason: 'key_invalid' }),
        ],
      }),
    });
    for (const name of ['设备状态', '设置']) {
      await fireEvent.click(nav(name));
      await tick();
      expect(screen.getByTestId('global-status-bar')).toHaveAttribute('data-compact', 'false');
      expect(screen.getByTestId('status-bar-text')).toHaveTextContent('受限');
      expect(screen.getByTestId('status-bar-extra')).toHaveTextContent('还有 2 项');
      expect(screen.getAllByTestId('global-status-bar')).toHaveLength(1);
    }
    await fireEvent.click(nav('历史记录'));
    await tick();
    expect(screen.queryByTestId('global-status-bar')).toBeNull();
  });

  it('共享屏幕：首页与设置页在结论下方追加次级事实，历史页不渲染', async () => {
    await mount({ tray: { ...baseTray, health: 'sharing_hidden' } as TrayState });
    for (const name of ['设备状态', '设置']) {
      await fireEvent.click(nav(name));
      await tick();
      expect(screen.getByTestId('status-bar-text')).toHaveTextContent('可以开会了');
      expect(screen.getByTestId('status-bar-sharing')).toHaveTextContent('共享中 · 字幕先不显示，听和译照常');
      expect(screen.queryByTestId('status-bar-fix')).toBeNull();
    }
    await fireEvent.click(nav('历史记录'));
    await tick();
    expect(screen.queryByTestId('global-status-bar')).toBeNull();
  });

  it('检查未跑完：只显示「正在检查」，不提前显示「可以开会了」', async () => {
    await mount({ last: null });
    expect(screen.getByTestId('status-bar-text')).toHaveTextContent('正在检查');
    expect(screen.getByTestId('status-bar-text')).not.toHaveTextContent('可以开会了');
  });
});

describe('启动期只读横幅（主窗口 §1.6，migration-truth/03）', () => {
  it('数据来自更新版本：内容区顶部一条逐字横幅', async () => {
    await mount({ tray: { ...baseTray, read_only: { reason: 'newer_version', found: 99 } } as TrayState });
    const banner = screen.getByTestId('read-only-banner');
    expect(banner.getAttribute('data-reason')).toBe('newer_version');
    expect(banner).toHaveTextContent('这份数据由更新版本的应用写入，当前只能查看；请使用更新版本');
  });

  it('迁移失败：另一条逐字横幅，两种原因不合并', async () => {
    await mount({ tray: { ...baseTray, read_only: { reason: 'migration_failed', found: 13 } } as TrayState });
    const banner = screen.getByTestId('read-only-banner');
    expect(banner.getAttribute('data-reason')).toBe('migration_failed');
    expect(banner).toHaveTextContent('数据未能升级，已保留原文件与备份；当前只能查看');
    expect(banner).not.toHaveTextContent('更新版本');
  });

  it('没有只读状态：不出横幅', async () => {
    await mount();
    expect(screen.queryByTestId('read-only-banner')).toBeNull();
  });
});

describe('「去修」落到设备状态页并聚焦第一处问题行', () => {
  it('从设置页点「去修」：回设备状态页，焦点落到第一处问题行', async () => {
    await mount({
      last: result({
        verdict: 'fail',
        items: [checkItem('auth.microphone', { state: 'fail', reason: 'denied' }), checkItem('setup.translate', { state: 'need_you', reason: 'unset' })],
      }),
    });
    await fireEvent.click(nav('设置'));
    await tick();
    // 票 26：设备状态页已有真实检查行；权限是三合一聚合行，聚焦落到 permission 行。
    await fireEvent.click(screen.getByTestId('status-bar-fix'));
    await waitFor(() => expect(screen.getByTestId('route').getAttribute('data-route')).toBe('home'));
    await waitFor(() => expect(document.activeElement?.getAttribute('data-status-row')).toBe('permission'));
  });

  it('自测通过后清空 API Key：状态条即时降为「还差一步」，与设备状态页一致且点「去修」聚焦翻译行', async () => {
    const { home } = await mount({
      last: result({
        verdict: 'ok',
        items: [
          checkItem('env.capture_path', { state: 'pass', reason: 'loopback_ok', proof: 'probe' }),
          checkItem('env.translate', { state: 'pass', reason: 'reachable', proof: 'probe' }),
          checkItem('setup.translate', { state: 'pass', reason: 'set' }),
        ],
      }),
    });
    home.config = {
      // P2-4：两方向都走云端文字，tasks 里的 Key 才参与「能不能开会」判定。
      link: { listen: { scheme: 'text' }, speak: { scheme: 'text' } },
      llm: {
        backends: { openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' } },
        tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
      },
    };
    await tick();
    expect(screen.getByTestId('status-bar-text')).toHaveTextContent('可以开会了');

    home.config = {
      link: { listen: { scheme: 'text' }, speak: { scheme: 'text' } },
      llm: {
        backends: { openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
        tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
      },
    };
    await tick();
    expect(screen.getByTestId('status-bar-text')).toHaveTextContent('还差一步');
    await fireEvent.click(screen.getByTestId('status-bar-fix'));
    await waitFor(() => expect(document.activeElement?.getAttribute('data-status-row')).toBe('translate'));
  });

  it('N-1298：双方向云端实时 + 旧 no_key 自测 → 状态条可以开会了，翻译行写云端实时', async () => {
    const { home } = await mount({
      last: result({
        verdict: 'fail',
        items: [
          checkItem('env.capture_path', { state: 'pass', reason: 'loopback_ok', proof: 'probe' }),
          checkItem('env.translate', { state: 'na', reason: 'no_key' }),
          checkItem('setup.translate', { state: 'need_you', reason: 'unset' }),
        ],
      }),
    });
    expect(screen.getByTestId('status-bar-text')).toHaveTextContent('还差一步');
    home.config = {
      link: { listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' } },
      llm: {
        backends: { deepseek: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
        tasks: { translate: { mode: 'cloud', primary: 'deepseek', fallback: null } },
      },
    };
    await tick();
    expect(screen.getByTestId('status-bar-text')).toHaveTextContent('可以开会了');
    await fireEvent.click(nav('设备状态'));
    await tick();
    expect(screen.getByTestId('check-fact-translate')).toHaveTextContent('云端实时 · 不需要本地翻译服务');
    expect(screen.queryByTestId('check-fix-translate')).toBeNull();
  });

  it('旧自测为 no_key 时重填 Key：手动重测前状态条不再卡在「还差一步」', async () => {
    const { home } = await mount({
      last: result({
        verdict: 'fail',
        items: [
          checkItem('env.capture_path', { state: 'pass', reason: 'loopback_ok', proof: 'probe' }),
          checkItem('env.translate', { state: 'na', reason: 'no_key' }),
          checkItem('setup.translate', { state: 'need_you', reason: 'unset' }),
        ],
      }),
    });
    expect(screen.getByTestId('status-bar-text')).toHaveTextContent('还差一步');

    home.config = {
      // P2-4：旧自测 no_key 之后重填 Key，同样要把两方向显式设为云端文字。
      link: { listen: { scheme: 'text' }, speak: { scheme: 'text' } },
      llm: {
        backends: { openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' } },
        tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
      },
    };
    await tick();
    expect(screen.getByTestId('status-bar-text')).toHaveTextContent('可以开会了');
  });
});
