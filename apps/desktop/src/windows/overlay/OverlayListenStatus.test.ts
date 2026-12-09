// #153 契约 v7 的 HUD 两处表面：
// S1 顶栏 fact（受限 / 只收麦克风）与 S2 常驻受限行（权限缺失句 / 麦克风兜底句 + 去授权）。
// 只读 `tray_state` 的听状态快照，不在组件里另读第二份权限信号。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { SceneList, TrayState } from '$lib/quick/types';
import trayIdle from '../../../../../tests/fixtures/quick/tray_state.idle.json';
import sceneListFx from '../../../../../tests/fixtures/quick/scene_list.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick } from './quick';
import { OverlayStore } from './store.svelte';

const base = trayIdle as unknown as TrayState;
const config = { listen: { enabled: true } };

// #134 合并后状态行是「字幕：开|关 · 相位」，不再承载在听结论；
// 本文件的托盘快照都是 idle，所以相位取 `status.idle`，用 i18n 键拼，不写死整句。
const topLine = (subtitleOn: boolean) =>
  `${subtitleOn ? zh['overlay.status.subtitle_on'] : zh['overlay.status.subtitle_off']} · ${zh['status.idle']}`;

// `toHaveTextContent(字符串)` 是子串包含，多追加一个「在听」span 也照样通过；
// 状态行必须整行相等（jest-dom 会先归一化空白）。
const exactLine = (line: string) => new RegExp(`^${line.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`);

async function setup(tray: Partial<TrayState>) {
  const f = fakeQuick({ tray: { ...base, ...tray }, config, scenes: sceneListFx as unknown as SceneList });
  const quick = createOverlayQuick(f.api, f.events);
  render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await tick();
  await tick();
  return f;
}

beforeEach(() => chains.reset());
afterEach(cleanup);

describe('#153 S1 / S2：系统音频权限缺失', () => {
  it('AUD-1：not_determined + 0 帧 → 顶栏「受限」、状态行「字幕：关 · 相位」、常驻行「听不到系统声音」+ 去授权', async () => {
    await setup({
      health: 'ok',
      permission: { system_audio: 'not_determined' },
      source: 'none',
      stream: { frames_1s: 0, silent_ms: null, silent_frames_after_ms: 60_000, last_frame_at: null, nonzero_rms_1s: 0 },
    });

    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(exactLine(topLine(false)));
    const fact = screen.getByTestId('topbar-fact');
    expect(fact).toHaveTextContent(zh['overlay.status.restricted']);
    expect(fact).toHaveAttribute('data-kind', 'unusable');

    const line = screen.getByTestId('subtitle-restricted-fact');
    expect(line).toHaveTextContent('听不到系统声音');
    expect(screen.getByTestId('subtitle-restricted-action')).toHaveTextContent('去授权');
    expect(screen.queryByText('只收麦克风')).toBeNull();
    // 状态行改版后仍不得在任何位置出现裸「在听」。
    expect(screen.queryByText(zh['overlay.status.listening'])).toBeNull();
  });

  // AUD-6：not_determined / unknown 快照不同，界面同一句 + 同一个动作。
  it('AUD-1 / AUD-6：unknown 与 not_determined 渲染同一句、同一个动作', async () => {
    await setup({ health: 'ok', permission: { system_audio: 'unknown' }, source: 'none' });
    expect(screen.getByTestId('subtitle-restricted-fact')).toHaveTextContent('听不到系统声音');
    expect(screen.getByTestId('subtitle-restricted-action')).toHaveTextContent('去授权');
    cleanup();

    await setup({ health: 'ok', permission: { system_audio: 'not_determined' }, source: 'none' });
    expect(screen.getByTestId('subtitle-restricted-fact')).toHaveTextContent('听不到系统声音');
    expect(screen.getByTestId('subtitle-restricted-action')).toHaveTextContent('去授权');
  });

  it('AUD-2：已授权 + 静音超阈值 → 受限但不出现「听不到系统声音」、不出现去授权', async () => {
    await setup({
      health: 'silent_frames',
      permission: { system_audio: 'granted' },
      source: 'system_audio',
      stream: { frames_1s: 10, silent_ms: 70_000, silent_frames_after_ms: 60_000, last_frame_at: 1, nonzero_rms_1s: 0 },
    });
    expect(screen.getByTestId('topbar-fact')).toHaveTextContent(zh['overlay.status.restricted']);
    // 静音行由既有 health 提示承载；权限行与去授权都不得出现。
    expect(screen.queryByTestId('subtitle-restricted-fact')).toBeNull();
    expect(screen.queryByText('去授权')).toBeNull();
  });
});

describe('#153 S1 / S2：麦克风兜底（both）', () => {
  it('AUD-4：顶栏「只收麦克风」、状态行「字幕：开 · 相位」、常驻行「系统声音没在录，现在只收麦克风」+ 去授权，且不出现「受限」', async () => {
    await setup({
      health: 'ok',
      permission: { system_audio: 'denied' },
      source: 'microphone',
      stream: { frames_1s: 5, silent_ms: 1_000, silent_frames_after_ms: 60_000, last_frame_at: 2, nonzero_rms_1s: 0.2 },
    });

    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(exactLine(topLine(true)));
    const fact = screen.getByTestId('topbar-fact');
    expect(fact).toHaveTextContent('只收麦克风');
    expect(fact).toHaveAttribute('data-kind', 'mic_only');
    // 与受限互斥：顶栏只能有一个 fact。
    expect(screen.getAllByTestId('topbar-fact')).toHaveLength(1);
    expect(screen.queryByText(zh['overlay.status.restricted'])).toBeNull();
    // fact 槽只有兜底事实，没有权限项；整屏也不出现裸「在听」。
    expect(screen.queryByText('听不到系统声音')).toBeNull();
    expect(screen.queryByText(zh['overlay.status.listening'])).toBeNull();

    expect(screen.getByTestId('subtitle-restricted-fact')).toHaveTextContent('系统声音没在录，现在只收麦克风');
    expect(screen.getByTestId('subtitle-restricted-action')).toHaveTextContent('去授权');
  });

  // AUD-3：系统声音权限掉线（perm_lost）不得改写兜底：仍是在听 + 只收麦克风，不置受限。
  it('AUD-3：perm_lost + 兜底腿在收 → 状态行「字幕：开 · 相位」，仍是「只收麦克风」，不出现「受限」', async () => {
    await setup({
      health: 'perm_lost',
      permission: { system_audio: 'denied' },
      source: 'microphone',
      stream: { frames_1s: 5, silent_ms: 500, silent_frames_after_ms: 60_000, last_frame_at: 4, nonzero_rms_1s: 0.2 },
    });

    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(exactLine(topLine(true)));
    const fact = screen.getByTestId('topbar-fact');
    expect(fact).toHaveTextContent('只收麦克风');
    expect(fact).toHaveAttribute('data-kind', 'mic_only');
    expect(screen.queryByText(zh['overlay.status.restricted'])).toBeNull();
    expect(screen.queryByText('听不到系统声音')).toBeNull();
    expect(screen.queryByText(zh['overlay.status.listening'])).toBeNull();
    expect(screen.getByTestId('subtitle-restricted-fact')).toHaveTextContent('系统声音没在录，现在只收麦克风');
    expect(screen.getByTestId('subtitle-restricted-action')).toHaveTextContent('去授权');
  });

  it('AUD-4：兜底时来源腿自己静音超阈值 → 状态行「字幕：关 · 相位」，回到「没在听 + 受限」，兜底行让位给受限', async () => {
    await setup({
      health: 'silent_frames',
      permission: { system_audio: 'denied' },
      source: 'microphone',
      stream: { frames_1s: 5, silent_ms: 70_000, silent_frames_after_ms: 60_000, last_frame_at: 3, nonzero_rms_1s: 0 },
    });
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(exactLine(topLine(false)));
    expect(screen.getByTestId('topbar-fact')).toHaveTextContent(zh['overlay.status.restricted']);
    expect(screen.queryByText('只收麦克风')).toBeNull();
    expect(screen.queryByText(zh['overlay.status.listening'])).toBeNull();
  });
});

describe('#153 AUD-4：room 听源', () => {
  // 用户自己选了麦克风：权限字段固定 not_applicable，既不算权限缺失也不算兜底，
  // 因此不能出现权限行、兜底行或「去授权」——否则会把一个不需要的授权要求摆到用户面前。
  it('AUD-4：not_applicable + 麦克风在收 → 状态行「字幕：开 · 相位」，且不出现权限行、兜底行与去授权', async () => {
    await setup({
      health: 'ok',
      permission: { system_audio: 'not_applicable' },
      source: 'microphone',
      stream: { frames_1s: 5, silent_ms: 1_000, silent_frames_after_ms: 60_000, last_frame_at: 2, nonzero_rms_1s: 0.2 },
    });

    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(exactLine(topLine(true)));
    expect(screen.queryByTestId('topbar-fact')).toBeNull();
    expect(screen.queryByTestId('subtitle-restricted-fact')).toBeNull();
    expect(screen.queryByTestId('subtitle-restricted-action')).toBeNull();
    expect(screen.queryByText('听不到系统声音')).toBeNull();
    expect(screen.queryByText('只收麦克风')).toBeNull();
    expect(screen.queryByText(zh['overlay.status.listening'])).toBeNull();
  });
});
