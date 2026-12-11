// 票 06：云端同传降级提示（`cloud-degrade`，底栏上方一行）。
// 走真实 OverlayWindow + OverlayStore + 真实 createOverlayQuick（只替换 IPC/事件的替身）：
//   - 措辞真值 `link.cloud.fallback_local`：已回本地 / 已停；
//   - 同一失败连续发生只刷新同一条（不堆叠）；点开看原因与出路；
//   - AUTH → 去填写 Key / 重新登录；OFFLINE/DROP → 重试云端（quick_run 即就地修复出口）；
//   - 只有云端重试成功（`link_state{cloud,live}`）或本场结束才收起，回本地不收起（不自动切回云端）。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { SceneList, TrayState } from '$lib/quick/types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';
import sceneListFx from '../../../../../tests/fixtures/quick/scene_list.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick } from './quick';
import { createSubtitleFeed } from './feed';
import { OverlayStore } from './store.svelte';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const };

async function setup(config: Record<string, unknown> = {}) {
  const f = fakeQuick({
    tray: meeting,
    scenes: sceneListFx as unknown as SceneList,
    config: { subtitle: { show: 'both', font_size: 20 }, ...config },
  });
  const quick = createOverlayQuick(f.api, f.events);
  const store = new OverlayStore({ clock: () => 0 });
  const r = render(OverlayWindow, { store, quick });
  await waitFor(() => expect(f.api.getConfig).toHaveBeenCalled());
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await tick();
  await tick();
  return { f, store, ...r };
}

beforeEach(() => {
  chains.reset();
});
afterEach(cleanup);

describe('cloud-degrade：措辞与出路', () => {
  it('fallback_local=true：写「已回本地」；点开看原因；AUTH 走「去填写 Key」深链', async () => {
    const { f, store } = await setup({ link: { cloud: { fallback_local: true, gemini: { auth: 'api_key' } } } });
    store.setCloudDegraded('E_LINK_AUTH');
    await tick();
    const line = screen.getByTestId('cloud-degrade-line');
    expect(line).toHaveTextContent('云端同传已回本地');
    // 点开前不显示原因/出路
    expect(screen.queryByTestId('cloud-degrade-reason')).toBeNull();
    await fireEvent.click(line);
    expect(screen.getByTestId('cloud-degrade-reason')).toHaveTextContent('云端同传登录失效或未配置');
    await fireEvent.click(screen.getByTestId('cloud-degrade-fix'));
    await waitFor(() => expect(f.api.quickRun).toHaveBeenCalledWith('cmd.window.cloud', undefined));
  });

  it('fallback_local=false：写「已停」；OFFLINE 点开是「重试云端」+「回本地」', async () => {
    const { f, store } = await setup({ link: { cloud: { fallback_local: false } } });
    store.setCloudDegraded('E_LINK_OFFLINE');
    await tick();
    expect(screen.getByTestId('cloud-degrade-line')).toHaveTextContent('云端同传已停');
    await fireEvent.click(screen.getByTestId('cloud-degrade-line'));
    expect(screen.getByTestId('cloud-degrade-reason')).toHaveTextContent('连不上云端同传');
    await fireEvent.click(screen.getByTestId('cloud-degrade-retry'));
    await waitFor(() => expect(f.api.quickRun).toHaveBeenCalledWith('cmd.link.retry', undefined));
    // spec/errors.md：不自动回本地时必须给「回本地」出口（写本方向 scheme=local）。
    await fireEvent.click(screen.getByTestId('cloud-degrade-to-local'));
    await waitFor(() => expect(f.api.setConfig).toHaveBeenCalledWith({ link: { listen: { scheme: 'local' } } }));
  });

  it('fallback_local=true 时不给「回本地」（链路已自动回了本地）', async () => {
    const { store } = await setup({ link: { cloud: { fallback_local: true } } });
    store.setCloudDegraded('E_LINK_DROP');
    await tick();
    await fireEvent.click(screen.getByTestId('cloud-degrade-line'));
    expect(screen.queryByTestId('cloud-degrade-to-local')).toBeNull();
  });

  it('E_LINK_AUDIO 的出口是设备状态页，不是重试云端（spec/errors.md）', async () => {
    const { f, store } = await setup();
    store.setCloudDegraded('E_LINK_AUDIO');
    await tick();
    await fireEvent.click(screen.getByTestId('cloud-degrade-line'));
    expect(screen.getByTestId('cloud-degrade-reason')).toHaveTextContent('云端同传音频出错');
    await fireEvent.click(screen.getByTestId('cloud-degrade-devices'));
    await waitFor(() => expect(f.api.quickRun).toHaveBeenCalledWith('cmd.window.main', undefined));
    expect(screen.queryByTestId('cloud-degrade-retry')).toBeNull();
  });

  it('同一失败连续发生只刷新同一条，并保留已展开状态', async () => {
    const { store } = await setup();
    store.setCloudDegraded('E_LINK_DROP');
    await tick();
    await fireEvent.click(screen.getByTestId('cloud-degrade-line'));
    expect(screen.getByTestId('cloud-degrade-reason')).toBeInTheDocument();
    store.setCloudDegraded('E_LINK_DROP');
    await tick();
    expect(screen.getAllByTestId('cloud-degrade')).toHaveLength(1);
    expect(screen.getByTestId('cloud-degrade-reason')).toBeInTheDocument();
  });

  it('回本地不收起；云端重试成功（cloud+live）或本场结束才收起', async () => {
    const { store } = await setup();
    store.setCloudDegraded('E_LINK_RATE');
    await tick();
    expect(screen.queryByTestId('cloud-degrade')).not.toBeNull();
    store.cloudLinkState('local', 'live');
    await tick();
    expect(screen.queryByTestId('cloud-degrade')).not.toBeNull();
    store.cloudLinkState('cloud', 'live');
    await tick();
    expect(screen.queryByTestId('cloud-degrade')).toBeNull();
  });

  it('发言方向的降级不被旁听方向的恢复误收（票 79）', async () => {
    const { store } = await setup();
    store.setCloudDegraded('E_LINK_DROP', 'speak');
    await tick();
    expect(screen.queryByTestId('cloud-degrade')).not.toBeNull();
    store.cloudLinkState('cloud', 'live', 'listen');
    await tick();
    expect(screen.queryByTestId('cloud-degrade')).not.toBeNull();
    store.cloudLinkState('cloud', 'live', 'speak');
    await tick();
    expect(screen.queryByTestId('cloud-degrade')).toBeNull();
  });

  it('两个方向同时降级各占一行（旁听在上），旁听恢复只收旁听那行（票 06）', async () => {
    const { store } = await setup();
    store.setCloudDegraded('E_LINK_OFFLINE', 'listen', 'reason=dns');
    store.setCloudDegraded('E_LINK_AUDIO', 'speak', 'reason=vmic');
    await tick();
    const rows = screen.getAllByTestId('cloud-degrade');
    expect(rows).toHaveLength(2);
    expect(rows.map((r) => r.getAttribute('data-direction'))).toEqual(['listen', 'speak']);
    // 两行都能展开；旁听恢复不得收起发言那行（反例：改回单槽 → 只剩一行 / 发言行消失）。
    const lines = screen.getAllByTestId('cloud-degrade-line');
    expect(lines).toHaveLength(2);
    await fireEvent.click(lines[0]!);
    await fireEvent.click(lines[1]!);
    expect(screen.getAllByTestId('cloud-degrade-reason')).toHaveLength(2);
    store.cloudLinkState('cloud', 'live', 'listen');
    await tick();
    const left = screen.getAllByTestId('cloud-degrade');
    expect(left).toHaveLength(1);
    expect(left[0]!.getAttribute('data-direction')).toBe('speak');
    expect(screen.getAllByTestId('cloud-degrade-reason')).toHaveLength(1);
    expect(screen.getByTestId('cloud-degrade-line')).toHaveTextContent('云端译音送不进虚拟麦克风');
  });

  it('E_LINK_AUDIO 按方向写设备措辞；fallback_local=false 给「回本地」（票 06）', async () => {
    const { f, store } = await setup({ link: { cloud: { fallback_local: false } } });
    store.setCloudDegraded('E_LINK_AUDIO', 'speak', 'reason=vmic');
    await tick();
    expect(screen.getByTestId('cloud-degrade-line')).toHaveTextContent('云端译音送不进虚拟麦克风');
    await fireEvent.click(screen.getByTestId('cloud-degrade-line'));
    await fireEvent.click(screen.getByTestId('cloud-degrade-devices'));
    await waitFor(() => expect(f.api.quickRun).toHaveBeenCalledWith('cmd.window.main', undefined));
    await fireEvent.click(screen.getByTestId('cloud-degrade-to-local'));
    await waitFor(() => expect(f.api.setConfig).toHaveBeenCalledWith({ link: { speak: { scheme: 'local' } } }));
  });

  it('豆包 AUTH 只给「去填写 Key」，绝不弹 gcloud 重登提示（票 06）', async () => {
    // provider=doubao + 残留 gemini.auth=adc：按 provider 分派，豆包不得显示 Gemini 的 ADC 提示。
    const { store } = await setup({ link: { cloud: { provider: 'doubao', gemini: { auth: 'adc' } } } });
    store.setCloudDegraded('E_LINK_AUTH', 'speak');
    await tick();
    await fireEvent.click(screen.getByTestId('cloud-degrade-line'));
    expect(screen.getByTestId('cloud-degrade-fix')).toHaveTextContent('去填写 Key');
    expect(screen.queryByTestId('cloud-degrade-adc-hint')).toBeNull();
    expect(screen.queryByTestId('cloud-degrade-retry')).toBeNull();
  });
});

describe('feed：degraded / link_state / final 字段映射', () => {
  const source = () => {
    const offs: Array<(e: { payload: unknown }) => void> = [];
    const mk = () => (cb: (e: { payload: unknown }) => void) => {
      offs.push(cb);
      return Promise.resolve(() => {});
    };
    const src = {
      subtitleDraft: mk(),
      subtitleFinal: mk(),
      subtitlePatch: mk(),
      backlogLevel: mk(),
      langHint: mk(),
      degraded: mk(),
      linkState: mk(),
    };
    return { src, emit: (i: number, payload: unknown) => offs[i]?.({ payload }) };
  };

  it('degraded 带 code；link_state 带 scheme/phase；两个方向都放行并带 direction（票 79）', async () => {
    const { src, emit } = source();
    const feed = createSubtitleFeed(src as never, { baseGen: async () => 0 });
    const codes: string[] = [];
    const phases: string[] = [];
    await feed.subscribe({
      onDraft: () => {},
      onFinal: () => {},
      onTranslation: () => {},
      onBacklog: () => {},
      onUnspoken: () => {},
      onDegraded: (e) => codes.push(`${e.direction}:${e.code}`),
      onLinkState: (e) => phases.push(`${e.direction}:${e.scheme}:${e.phase}`),
    });
    // 下标 5 = degraded，6 = linkState（与 FeedSource 字段顺序一致）
    emit(5, { gen: 0, data: { direction: 'speak', code: 'E_LINK_AUTH', from: 'cloud', to: 'local' } });
    emit(5, { gen: 0, data: { direction: 'listen', code: 'E_LINK_OFFLINE', from: 'cloud', to: 'local' } });
    emit(6, { gen: 0, data: { direction: 'speak', scheme: 'cloud', phase: 'degraded' } });
    emit(6, { gen: 1, data: { direction: 'listen', scheme: 'cloud', phase: 'live' } });
    // 破坏性自检：把 feed.ts 的 `e.data.direction !== 'listen'` 过滤恢复 → 发言两条必丢、这里变红。
    expect(codes).toEqual(['speak:E_LINK_AUTH', 'listen:E_LINK_OFFLINE']);
    expect(phases).toEqual(['speak:cloud:degraded', 'listen:cloud:live']);
  });

  it('degraded detail 原样透传（reason=… / attempt=…；缺省为 null，票 06）', async () => {
    const { src, emit } = source();
    const feed = createSubtitleFeed(src as never, { baseGen: async () => 0 });
    const details: Array<string | null> = [];
    await feed.subscribe({
      onDraft: () => {},
      onFinal: () => {},
      onTranslation: () => {},
      onBacklog: () => {},
      onUnspoken: () => {},
      onDegraded: (e) => details.push(e.detail),
      onLinkState: () => {},
    });
    emit(5, { gen: 0, data: { direction: 'listen', code: 'E_LINK_DROP', from: 'cloud', to: 'local', detail: 'reason=closed' } });
    emit(5, { gen: 0, data: { direction: 'speak', code: 'E_LINK_RATE', from: 'cloud', to: 'cloud', detail: 'attempt=3' } });
    emit(5, { gen: 0, data: { direction: 'listen', code: 'E_LINK_AUTH', from: 'cloud', to: 'cloud' } });
    // 破坏性自检：把 feed.ts 的 `detail: e.data.detail ?? null` 改成不传 → 前两条变 undefined、这里变红。
    expect(details).toEqual(['reason=closed', 'attempt=3', null]);
  });

  it('final 透传 scheme/interrupted（spec/ipc/19；缺省不造值，票 06）', async () => {
    const { src, emit } = source();
    const feed = createSubtitleFeed(src as never, { baseGen: async () => 0 });
    const got: Array<{ scheme?: string; interrupted?: boolean }> = [];
    const base = {
      chain: 'listen',
      speaker: '对方',
      speaker_uncertain: false,
      raw: '你好',
      translated: null,
      same_lang: false,
      engine: null,
      ended_ago_ms: 0,
    };
    await feed.subscribe({
      onDraft: () => {},
      onFinal: (e) => got.push({ scheme: e.scheme, interrupted: e.interrupted }),
      onTranslation: () => {},
      onBacklog: () => {},
      onUnspoken: () => {},
      onDegraded: () => {},
      onLinkState: () => {},
    });
    emit(1, { gen: 0, data: { ...base, utt_id: 1, scheme: 'cloud', interrupted: true } });
    emit(1, { gen: 0, data: { ...base, utt_id: 2 } });
    // 破坏性自检：删掉 feed.ts 的 `scheme: ext.scheme` / `interrupted: ext.interrupted` → 首条变 undefined、这里变红。
    expect(got).toEqual([
      { scheme: 'cloud', interrupted: true },
      { scheme: undefined, interrupted: undefined },
    ]);
  });
});
