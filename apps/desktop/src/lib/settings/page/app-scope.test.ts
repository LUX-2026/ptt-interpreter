// 票 A6：设置 · 更多 · 只翻译这些应用（主窗口 §4.5.2）。
// 断言：平台能力门、默认「全部应用（本应用除外）」、展开只读列表、勾选/取消写 `link.listen.apps`、
// 已选但没在出声仍显示且可删、读不到给重试、全部应用清空。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';

const { systemAudioApps } = vi.hoisted(() => ({ systemAudioApps: vi.fn() }));
vi.mock('$lib/bindings', async (importOriginal) => {
  const actual = await importOriginal<typeof import('$lib/bindings')>();
  return {
    ...actual,
    commands: { ...actual.commands, systemAudioApps: (...a: unknown[]) => systemAudioApps(...a) },
  };
});

import SettingsShell from '../SettingsShell.svelte';
import { platform } from '$lib/stores/platform.svelte';
import type { ConfigView } from '../types';

afterEach(() => {
  cleanup();
  platform.reset();
  vi.clearAllMocks();
});

const LIVE = [
  { name: 'Zoom', bundle_id: 'us.zoom.xos' },
  { name: 'Google Chrome', bundle_id: 'com.google.Chrome' },
];

function cfg(apps: string[] = []): ConfigView {
  return {
    preset: 'careful',
    lang: { peer: 'en', mine: 'zh' },
    llm: { tasks: { translate: { mode: 'cloud', primary: 'deepseek' } } },
    link: { listen: { source: 'system', room_mic: null, apps } },
  };
}

/** 与 SettingsShell 的保存语义一致：onPatch 返回新配置，壳层用它刷新视图。 */
function patcher(base: ConfigView) {
  return vi.fn(async (path: string, value: unknown) => {
    const next = structuredClone(base) as Record<string, unknown>;
    let cur = next;
    const keys = path.split('.');
    for (const k of keys.slice(0, -1)) cur = cur[k] as Record<string, unknown>;
    cur[keys.at(-1) as string] = value;
    base = next;
    return next;
  });
}

async function withCaps(can: boolean) {
  await platform.load(async () => ({
    status: 'ok',
    data: { can_per_app_audio: can } as never,
  }));
}

beforeEach(async () => {
  systemAudioApps.mockResolvedValue({
    status: 'ok',
    data: { readable: true, apps: LIVE },
  });
  await withCaps(true);
});

describe('只翻译这些应用（按应用采集系统音频）', () => {
  it('平台不支持按应用采集：整行不显示', async () => {
    await withCaps(false);
    render(SettingsShell, { props: { config: cfg(), languages: [], onPatch: vi.fn() } });
    expect(screen.queryByTestId('set-more-apps')).toBeNull();
  });

  it('默认显示「全部应用（本应用除外）」；展开只读一次列表', async () => {
    render(SettingsShell, { props: { config: cfg(), languages: [], onPatch: vi.fn() } });
    const row = screen.getByTestId('set-more-apps');
    expect(within(row).getByTestId('set-more-apps-summary')).toHaveTextContent('全部应用（本应用除外）');
    expect(systemAudioApps).not.toHaveBeenCalled(); // 不轮询、不预读
    await fireEvent.click(within(row).getByTestId('set-more-apps-pick'));
    const panel = await screen.findByTestId('set-more-apps-panel');
    expect(systemAudioApps).toHaveBeenCalledTimes(1);
    expect(within(panel).getByText('只翻译选中的应用；全部不选 = 全部应用')).toBeInTheDocument();
    expect(within(panel).getByText('Zoom')).toBeInTheDocument();
    expect(within(panel).getByText('us.zoom.xos')).toBeInTheDocument();
  });

  it('勾选写 link.listen.apps；摘要变为已选 n 个；全部应用清空并收起', async () => {
    const base = cfg();
    const onPatch = patcher(base);
    render(SettingsShell, { props: { config: base, languages: [], onPatch } });
    const row = screen.getByTestId('set-more-apps');
    await fireEvent.click(within(row).getByTestId('set-more-apps-pick'));
    await fireEvent.click(await screen.findByTestId('set-more-apps-item-us.zoom.xos'));
    await waitFor(() =>
      expect(onPatch).toHaveBeenCalledWith('link.listen.apps', ['us.zoom.xos'], 'set-more-apps'),
    );
    await waitFor(() =>
      expect(within(screen.getByTestId('set-more-apps')).getByTestId('set-more-apps-summary')).toHaveTextContent(
        '已选 1 个应用',
      ),
    );
    await fireEvent.click(screen.getByTestId('set-more-apps-all'));
    await waitFor(() => expect(onPatch).toHaveBeenLastCalledWith('link.listen.apps', [], 'set-more-apps'));
    await waitFor(() => expect(screen.queryByTestId('set-more-apps-panel')).toBeNull());
  });

  it('已选但当前没在出声：置顶显示「现在没在出声」，不自动删除，可取消勾选', async () => {
    const base = cfg(['com.example.podcast']);
    const onPatch = patcher(base);
    render(SettingsShell, { props: { config: base, languages: [], onPatch } });
    await fireEvent.click(screen.getByTestId('set-more-apps-pick'));
    const quiet = await screen.findByTestId('set-more-apps-quiet');
    expect(within(quiet).getByText('com.example.podcast')).toBeInTheDocument();
    expect(within(quiet).getByText('现在没在出声')).toBeInTheDocument();
    // 保存的选择不受列表刷新影响：重新读列表后仍在
    await fireEvent.click(screen.getByTestId('set-more-apps-refresh'));
    await waitFor(() => expect(systemAudioApps).toHaveBeenCalledTimes(2));
    expect(screen.getByTestId('set-more-apps-quiet')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('set-more-apps-quiet-com.example.podcast'));
    await waitFor(() =>
      expect(onPatch).toHaveBeenCalledWith('link.listen.apps', [], 'set-more-apps'),
    );
  });

  it('列表读不到：行内说明 + 重试；已保存选择仍显示', async () => {
    systemAudioApps.mockResolvedValue({ status: 'ok', data: { readable: false, apps: [] } });
    const base = cfg(['com.example.podcast']);
    render(SettingsShell, { props: { config: base, languages: [], onPatch: vi.fn() } });
    await fireEvent.click(screen.getByTestId('set-more-apps-pick'));
    expect(await screen.findByTestId('set-more-apps-unreadable')).toHaveTextContent('现在读不到正在出声的应用');
    expect(screen.getByTestId('set-more-apps-quiet')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('set-more-apps-retry'));
    await waitFor(() => expect(systemAudioApps).toHaveBeenCalledTimes(2));
  });

  it('没有应用在出声：如实说「现在没有应用在出声」', async () => {
    systemAudioApps.mockResolvedValue({ status: 'ok', data: { readable: true, apps: [] } });
    render(SettingsShell, { props: { config: cfg(), languages: [], onPatch: vi.fn() } });
    await fireEvent.click(screen.getByTestId('set-more-apps-pick'));
    expect(await screen.findByTestId('set-more-apps-empty')).toHaveTextContent('现在没有应用在出声');
  });

  // 票 20：行尾「选择应用」恢复描边次级按钮（L4-02r），命中区 ≥28。
  it('「选择应用」是描边次级按钮', async () => {
    render(SettingsShell, { props: { config: cfg(), languages: [], onPatch: vi.fn() } });
    const pick = await screen.findByTestId('set-more-apps-pick');
    expect(pick.className).toContain('border-[var(--line-strong)]');
    expect(pick.className).toContain('h-7');
  });
});
