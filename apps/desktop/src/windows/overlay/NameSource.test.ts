// 票 26：字幕窗的名字来源与云端无 diarization。
// 走真实 OverlayWindow + OverlayStore + 真实 createOverlayQuick（只换 IPC/事件替身），不 mock 组件。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { SceneList, TrayState } from '$lib/quick/types';
import type { LinkStateData } from '$lib/bindings';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';
import sceneListFx from '../../../../../tests/fixtures/quick/scene_list.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick, type OverlayEvents } from './quick';
import { OverlayStore } from './store.svelte';
import type { RowOpsApi } from './rowOps';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const };
let now = 0;

const fin = (id: string, raw: string, speaker: string) => ({
  id,
  chain: 'listen' as const,
  speaker,
  uncertain: false,
  raw,
  translated: `T${id}`,
});

function fakeRowOps(known: { label: string; name: string; source: string }[]): RowOpsApi {
  return {
    asrRetry: async () => {},
    uttStoreId: async () => null,
    hotwordTerms: async () => [],
    hotwordAdd: async () => {},
    latestSessionId: async () => null,
    speakersKnown: async () => known,
    speakers: {
      speakersView: async () => ({ status: 'ok', data: { speakers: [], utterances: [] } }),
      speakersRename: async () => {
        throw new Error('unused');
      },
      speakersMerge: async () => {
        throw new Error('unused');
      },
      speakersReassign: async () => {
        throw new Error('unused');
      },
      speakersSplit: async () => {
        throw new Error('unused');
      },
      backfillUndo: async () => {
        throw new Error('unused');
      },
      backfillRecent: async () => ({ status: 'ok', data: [] }),
    },
  };
}

function fakeOverlayEvents(): { events: OverlayEvents; link: (p: LinkStateData) => void } {
  const linkCbs: ((p: LinkStateData) => void)[] = [];
  const noop = async () => () => {};
  return {
    events: {
      focusHandle: noop,
      relocated: noop,
      modeChanged: noop,
      recordChanged: noop,
      linkState: async (cb) => {
        linkCbs.push(cb);
        return () => {};
      },
    },
    link: (p) => linkCbs.forEach((f) => f(p)),
  };
}

async function setup(known: { label: string; name: string; source: string }[] = []) {
  const f = fakeQuick({ tray: meeting, scenes: sceneListFx as unknown as SceneList });
  const ov = fakeOverlayEvents();
  const quick = createOverlayQuick(f.api, f.events, ov.events, undefined, fakeRowOps(known));
  const store = new OverlayStore({ clock: () => now });
  const r = render(OverlayWindow, { store, quick });
  await waitFor(() => expect(f.api.getConfig).toHaveBeenCalled());
  await tick();
  return { f, quick, store, link: ov.link, ...r };
}

beforeEach(() => {
  now = 0;
  chains.reset();
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('票 26：字幕窗名字来源', () => {
  it('已确认的名字第一句就显示，并作为已知声纹参与编号（不再是「对方」）', async () => {
    const { store } = await setup([{ label: 'spk0', name: '王经理', source: 'user' }]);
    store.final(fin('1', 'hello there friend', 'spk0'));
    await tick();
    await waitFor(() => expect(screen.getByTestId('speaker-name')).toHaveTextContent('王经理'));
    expect(screen.getByTestId('speaker-name')).toHaveAttribute('data-name-source', 'user');
    // 用户改名的名字直接显示，不加来源小标。
    expect(screen.queryByTestId('name-source')).toBeNull();
    // 输入是真实 speakers_known 结果 → 输出是本会话的编号表：已知声纹第一句即编号。
    expect(store.view.speakerNums.get('spk0')).toBe(1);
  });

  it('声纹匹配的名字带弱「声纹」小标（来源只在需要时露出）', async () => {
    const { store } = await setup([{ label: 'spk0', name: '李总', source: 'profile' }]);
    store.final(fin('1', 'hello there friend', 'spk0'));
    await tick();
    await waitFor(() => expect(screen.getByTestId('speaker-name')).toHaveTextContent('李总'));
    expect(screen.getByTestId('speaker-name')).toHaveAttribute('data-name-source', 'profile');
    expect(screen.getByTestId('name-source')).toHaveTextContent('声纹');
  });

  it('没有已确认名字时仍按显示门槛：未达门槛是「对方」', async () => {
    const { store } = await setup([]);
    store.final(fin('1', 'hello there friend', 'spk0'));
    await tick();
    expect(screen.getByTestId('speaker-name')).toHaveTextContent('对方');
    expect(screen.getByTestId('speaker-name')).toHaveAttribute('data-name-source', 'guess');
    expect(store.view.speakerNums.get('spk0')).toBeUndefined();
  });

  it('云端方案无 diarization：显示「当前方案不区分说话人」，只写「对方」，不出现「发言人 1」', async () => {
    const { store, link } = await setup();
    link({ direction: 'listen', scheme: 'cloud', provider: 'gemini', mode: 'translate', phase: 'live' });
    await tick();
    expect(screen.getByTestId('no-diar-note')).toHaveTextContent('当前方案不区分说话人');
    // 供应商原始标识（不是 spkN）也不能被当成人名/编号。
    store.final(fin('1', 'hello there friend', 'provider-person-7'));
    await tick();
    expect(screen.getByTestId('speaker-name')).toHaveTextContent('对方');
    expect(screen.queryByText(/发言人\s*1/)).toBeNull();
    expect(store.view.speakerNums.size).toBe(0);
  });
});
