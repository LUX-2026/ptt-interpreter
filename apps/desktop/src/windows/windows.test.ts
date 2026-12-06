import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';

const invoke = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn() }));

import MainWindow from './main/MainWindow.svelte';
import OverlayWindow from './overlay/OverlayWindow.svelte';
import { chains } from '$lib/stores/chains.svelte';
import { linkRebuild } from '$lib/link/rebuild.svelte';
import { platform } from '$lib/stores/platform.svelte';
import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { TrayState } from '$lib/bindings';
import trayIdle from '../../../../tests/fixtures/quick/tray_state.idle.json';

const notReady = (cmd: string) => ({ code: 'E_INTERNAL', user_message: 'x', buttons: [], retryable: false, detail: `not_ready:${cmd}` });
const snap = { api_version: 1, state: { listen: 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 0, session_id: null, tier: null };

beforeEach(() => {
  location.hash = ''; // 主窗口路由真相源是 location.hash：各用例从首页开始
  invoke.mockReset();
  chains.reset();
  linkRebuild.reset();
  platform.reset();
  invoke.mockImplementation(async (cmd: string) => {
    if (cmd === 'get_snapshot') return snap;
    if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
    // 票 13：首页 / 设置读到真配置才铺控件；null 是 unknown，不能再当 schema 缺省值。
    if (cmd === 'get_config') return {};
    if (cmd === 'session_start') throw notReady(cmd);
    return null;
  });
});
afterEach(cleanup);

describe('主窗口', () => {
  it('导航含 3 项（设备状态/历史记录/设置），当前页 aria-current', () => {
    render(MainWindow);
    const nav = screen.getByRole('navigation', { name: '主导航' });
    expect(nav.querySelectorAll('button')).toHaveLength(3);
    for (const n of ['说话人', '热词', '诊断', '声音', '设备', '状态与诊断']) expect(screen.queryByRole('button', { name: n })).toBeNull();
    expect(screen.getByRole('button', { name: '设备状态' })).toHaveAttribute('aria-current', 'page');
  });

  it('AI 引导横幅：引导已走完但 AI 未配置时出现，点击进设置（AI 配置在默认设置页）', async () => {
    const loadSetup = vi.fn().mockResolvedValue({ onboardingGuided: true, aiConfigured: false });
    const onOpenAi = vi.fn();
    render(MainWindow, { loadSetup, onOpenAi });
    const banner = await screen.findByTestId('setup-ai-banner');
    await fireEvent.click(within(banner).getByRole('button'));
    // `settings/ai` 是旧落点，navigation 把它归一到默认设置页（AI 配置就在「语言与翻译」组）。
    await waitFor(() => expect(location.hash).toBe('#/settings'));
    expect(onOpenAi).toHaveBeenCalledTimes(1);
  });

  it('已有 tray 缺项横幅时 AI 横幅让位，不并排两条「下一步」', async () => {
    const tray = {
      ...(trayIdle as unknown as TrayState),
      banner: { kind: 'vmic', text: '同传箱麦克风还没装好', action: { label: '去安装', cmd: 'cmd.window.vmic' } },
    } as TrayState;
    const q = fakeQuick({ tray });
    const controller = new QuickController(q.api, q.events);
    const loadSetup = vi.fn().mockResolvedValue({ onboardingGuided: true, aiConfigured: false });
    render(MainWindow, { loadSetup, quick: controller });
    await waitFor(() => expect(controller.state.tray?.banner).toBeTruthy());
    expect(screen.getByTestId('banner-guide')).toBeInTheDocument();
    expect(screen.queryByTestId('setup-ai-banner')).toBeNull();
  });

  it('setup 读不到：按未知处理，仍显示「引导还没走完」，不冒充 guided=true', async () => {
    const loadSetup = vi.fn().mockRejectedValue(new Error('x'));
    render(MainWindow, { loadSetup });
    await waitFor(() => expect(loadSetup).toHaveBeenCalled());
    expect(await screen.findByTestId('home-onboarding')).toBeInTheDocument();
    // AI 是否配置也未知：不显示「去配置 AI」的确定结论。
    expect(screen.queryByTestId('setup-ai-banner')).toBeNull();
  });

  it('二级页左栏收成单个「返回设置」，内容头不再重复返回按钮（spec/ipc/04a:18）', async () => {
    location.hash = '#/settings/sub/terms';
    render(MainWindow);
    expect(await screen.findByTestId('terms-page')).toBeInTheDocument();
    const nav = screen.getByRole('navigation', { name: '主导航' });
    expect(nav.querySelectorAll('button')).toHaveLength(1);
    expect(within(nav).getByRole('button', { name: '返回设置' })).toBeInTheDocument();
    expect(screen.queryByTestId('nav-home')).toBeNull();
    expect(screen.queryByTestId('nav-hist')).toBeNull();
    expect(screen.queryByTestId('nav-settings')).toBeNull();
    // 只有左栏这一个返回入口；页头不再放第二个同名按钮。
    expect(screen.getAllByTestId('nav-back-settings')).toHaveLength(1);
    await fireEvent.click(screen.getByTestId('nav-back-settings'));
    await waitFor(() => expect(location.hash).toBe('#/settings?section=more'));
    expect(await screen.findByTestId('settings-page')).toBeInTheDocument();
  });

  it('二级页 focus 应用后清掉；同一目标再次到达仍会重新应用（第二次「去下载」有效）', async () => {
    location.hash = '#/settings/sub/terms?focus=whatever';
    render(MainWindow);
    expect(await screen.findByTestId('terms-page')).toBeInTheDocument();
    await waitFor(() => expect(location.hash).toBe('#/settings/sub/terms'));
    // 再次投递同一目标的深链：清空后路由值再次变化，子页能重新定位。
    location.hash = '#/settings/sub/terms?focus=whatever';
    await waitFor(() => expect(location.hash).toBe('#/settings/sub/terms'));
  });

  it('票 16 复核 P2：旁听 / 发言同时重建失败 → 按方向各显示一条，不互相盖掉', async () => {
    render(MainWindow);
    await screen.findByTestId('home-page');
    linkRebuild.apply({ direction: 'listen', scheme: 'cloud', provider: 'gemini', mode: 'translate', phase: 'live', error: 'E_LINK_AUTH' });
    linkRebuild.apply({ direction: 'speak', scheme: 'cloud', provider: 'gemini', mode: 'translate', phase: 'reconnecting', error: 'E_LINK_DROP' });
    await tick();
    const banners = screen.getAllByTestId('link-rebuild-stale');
    expect(banners).toHaveLength(2);
    expect(banners[0]).toHaveAttribute('data-direction', 'listen');
    expect(banners[0]).toHaveTextContent('旁听：新配置没建成，仍用旧链路');
    expect(banners[1]).toHaveAttribute('data-direction', 'speak');
    expect(banners[1]).toHaveTextContent('发言：新配置没建成，仍用旧链路');
  });

  it('方向键切换页面', async () => {
    render(MainWindow);
    await fireEvent.keyDown(screen.getByRole('button', { name: '设备状态' }), { key: 'ArrowDown' });
    expect(screen.getByRole('button', { name: '历史记录' })).toHaveAttribute('aria-current', 'page');
    // 新历史页（V2-12）读不到记录时显示空状态
    expect(await screen.findByTestId('hp-empty')).toBeInTheDocument();
    await fireEvent.keyDown(screen.getByRole('button', { name: '历史记录' }), { key: 'ArrowDown' });
    expect(screen.getByRole('button', { name: '设置' })).toHaveAttribute('aria-current', 'page');
    expect(screen.getByTestId('settings-shell')).toBeInTheDocument();
    // 循环回到第一项
    await fireEvent.keyDown(screen.getByRole('button', { name: '设置' }), { key: 'ArrowDown' });
    expect(screen.getByRole('button', { name: '设备状态' })).toHaveAttribute('aria-current', 'page');
  });

  it('说话人、热词已并入设置（票 16），仍可经旧深链到达；旧诊断深链回设备状态页', async () => {
    location.hash = '#/settings/subtitle/speakers';
    const a = render(MainWindow);
    // N-335：说话人不再整页挂进设置，改为「在历史里管理说话人」入口（03 §4 B3）；旧分区落到字幕外观。
    expect(await screen.findByTestId('set-subtitle-manage-speakers')).toBeInTheDocument();
    await waitFor(() => expect(location.hash).toBe('#/settings/adv/subtitle'));
    a.unmount();
    // 旧「翻译与语言 · 热词」小节 → 术语表二级页（热词只剩这一处入口）。
    location.hash = '#/settings/translate/hotwords';
    const b = render(MainWindow);
    expect(await screen.findByTestId('terms-page')).toBeInTheDocument();
    await waitFor(() => expect(location.hash).toBe('#/settings/sub/terms'));
    b.unmount();
    // 票 24：独立体检页已删除；旧 settings/adv/diagnostics 归一到设备状态页
    location.hash = '#/settings/adv/diagnostics';
    render(MainWindow);
    expect(await screen.findByTestId('home-page')).toBeInTheDocument();
    await waitFor(() => expect(location.hash).toBe('#/home'));
    expect(screen.queryByTestId('status-page')).toBeNull();
    location.hash = '';
  });

  // 旧“会议页 开始会议/结束会议（行内确认）”随 V2-9a 退役：记录是独立开关（record_set，不是 session_start/end），
  // 开/关与回执见 lib/home/HomePage.test.ts「记录开关」；此处保留“命令失败如何提示”的两条断言，改走记录开关。

  it('纪要页默认隐藏（设置→纪要打开后才出现）', () => {
    render(MainWindow);
    expect(screen.queryByRole('button', { name: '纪要' })).toBeNull();
  });

  it('未就绪命令给出明确提示（记录开关 → record_set not_ready）', async () => {
    invoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'get_snapshot') return snap;
      if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
      if (cmd === 'get_config') return {};
      if (cmd === 'record_set') throw notReady(cmd);
      return null;
    });
    render(MainWindow);
    // 票 13：首页六组要等配置首读落定才渲染（不按缺省值闪一帧）。
    await fireEvent.click(await screen.findByTestId('record-switch'));
    expect(await screen.findByTestId('toast')).toHaveTextContent('还没准备好');
  });

  it('roving tabindex：仅当前页可 Tab', async () => {
    render(MainWindow);
    expect(screen.getByRole('button', { name: '设备状态' })).toHaveAttribute('tabindex', '0');
    expect(screen.getByRole('button', { name: '历史记录' })).toHaveAttribute('tabindex', '-1');
  });

  // 侧栏“本机性能：中等”（档位读自快照）随旧侧栏退役：02 §2.2 侧栏只有四项；性能档位的白话呈现去向 V2-13 设置·高级「这台 Mac 的能力」。

  it('命令抛异常时给出可见反馈（白话，不抛未处理异常）', async () => {
    invoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'record_set') throw new Error('boom');
      if (cmd === 'get_snapshot') return snap;
      if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
      if (cmd === 'get_config') return {};
      return null;
    });
    render(MainWindow);
    await fireEvent.click(await screen.findByTestId('record-switch'));
    expect((await screen.findByTestId('toast')).textContent).toBeTruthy();
  });

  // 首页旧 hero 胶囊随票 25 退役：状态结论改由三页常驻的 StatusBar 承载（见 status-bar.test.ts）；
  // 首页本身只留配置 + 设备状态六组。

  describe('首页听组「翻译服务还没配置」（UX-15）', () => {
    it('读取失败写「无法确认」，不冒充已配置、也不报错打扰', async () => {
      const loadSetup = vi.fn().mockRejectedValue(new Error('x'));
      render(MainWindow, { loadSetup });
      await waitFor(() => expect(loadSetup).toHaveBeenCalled());
      await waitFor(() =>
        expect(screen.getByTestId('listen-no-key')).toHaveTextContent('暂时读不到翻译配置，无法确认是否已配好'),
      );
      expect(screen.queryByRole('alert')).toBeNull();
    });

    it('AI 已配好：不显示', async () => {
      const loadSetup = vi.fn().mockResolvedValue({ onboardingGuided: true, aiConfigured: true });
      render(MainWindow, { loadSetup });
      await waitFor(() => expect(loadSetup).toHaveBeenCalled());
      await new Promise((r) => setTimeout(r, 20));
      expect(screen.queryByTestId('listen-no-key')).toBeNull();
    });

    it('没填 Key：听组就地写「翻译服务还没配置」，去设置进语言与翻译', async () => {
      const loadSetup = vi.fn().mockResolvedValue({ onboardingGuided: true, aiConfigured: false });
      render(MainWindow, { loadSetup });
      const note = await screen.findByTestId('listen-no-key');
      // setup 读到前先显示「无法确认」，读到 aiConfigured=false 后改为「翻译服务还没配置」。
      await waitFor(() => expect(note).toHaveTextContent('翻译服务还没配置'));
      await fireEvent.click(screen.getByTestId('listen-go-settings'));
      // 票 16：旧 `settings/translate` 深链归一到默认设置页（语言与翻译组就在页首）。
      await waitFor(() => expect(location.hash).toBe('#/settings'));
      // 票 13：设置外壳要等 get_config 真读回来才铺三组，不能再同步假设已经在 DOM 里。
      expect(await screen.findByTestId('settings-page')).toBeInTheDocument();
      expect(screen.queryByTestId('status-page')).toBeNull();
    });

    it('不注入 loadSetup：默认读真实配置（get_config），没 Key → 首页写「翻译服务还没配置」', async () => {
      const cfg = {
        onboarding: { done: true },
        llm: {
          backends: { deepseek: { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
          tasks: { translate: { mode: 'cloud', primary: 'deepseek', fallback: null } },
        },
      };
      invoke.mockImplementation(async (cmd: string) => {
        if (cmd === 'get_snapshot') return snap;
        if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
        if (cmd === 'get_config') return cfg;
        return null;
      });
      render(MainWindow);
      await waitFor(() => expect(screen.getByTestId('listen-no-key')).toHaveTextContent('翻译服务还没配置'));
    });
  });
});

describe('字幕窗口', () => {
  it('读屏播报走 LiveRegion（polite、定稿才念），字幕区自己不再 aria-live；有空态', () => {
    render(OverlayWindow);
    // X-12：字幕区自带 aria-live 会对每次 DOM 变化都念、不节流——改由节流/去重的 LiveRegion 播报
    expect(screen.getByTestId('subtitles')).not.toHaveAttribute('aria-live');
    expect(screen.getByTestId('subtitles')).not.toHaveAttribute('aria-hidden');
    expect(screen.getByTestId('subtitle-live')).toHaveAttribute('aria-live', 'polite');
    expect(screen.getByTestId('subtitle-empty')).toBeInTheDocument();
  });
});
