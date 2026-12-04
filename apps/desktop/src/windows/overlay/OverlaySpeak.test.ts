// 字幕窗：错误事件的“原因 + 下一步”、订阅失败的可见降级（F3）。（打字入口已随票 17 / speak-inline 08 退役）
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { TrayState } from '$lib/quick/types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick } from './quick';
import { OverlayStore, type SubtitleFeed } from './store.svelte';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const };

async function setup(config: Record<string, unknown> = { subtitle: { show: 'both', font_size: 20 } }, feed?: SubtitleFeed) {
  const f = fakeQuick({ tray: meeting, config });
  const quick = createOverlayQuick(f.api, f.events);
  const r = render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick, ...(feed ? { feed } : {}) });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await tick();
  return { f, quick, ...r };
}

beforeEach(() => chains.reset());
afterEach(cleanup);

describe('错误事件的原因 + 下一步（字幕窗）', () => {
  it('缺模型：显示后端白话 + [去修复模型]（→设置/模型）+ [知道了]；不再只有“出错”', async () => {
    const { f } = await setup();
    f.emit.error({ code: 'E_MODEL_MISSING', user_message: '语音模型不完整', buttons: ['修复'], retryable: false, detail: null });
    await tick();
    expect(screen.getByTestId('health-notice')).toHaveTextContent('语音模型不完整');
    const btns = screen.getAllByTestId('health-action');
    expect(btns.map((b) => b.textContent)).toEqual([zh['quick.err.btn.models'], zh['quick.err.btn.dismiss']]);
    await fireEvent.click(btns[0]!);
    expect(f.api.openMain).toHaveBeenCalledWith('settings/models');
    await fireEvent.click(screen.getAllByTestId('health-action')[1]!);
    expect(screen.queryByTestId('health-notice')).toBeNull();
  });

  it('确认快捷键被占用：提示真实键位 + [去改键]（→设置/快捷键），不落通用诊断（票 01）', async () => {
    const { f, quick } = await setup();
    // 真实 tray_state.hotkeys 已含 confirm_send；这里显式给「被占用」的那个键位。
    quick.controller.state.applyTray({ ...meeting, hotkeys: { ...meeting.hotkeys, confirm_send: '⌃⌥Y' } });
    f.emit.error({
      code: 'E_HOTKEY_CONFLICT',
      user_message: '该快捷键已被占用，换一个',
      buttons: [],
      retryable: false,
      detail: 'hotkey:confirm_send:register_failed',
    });
    await tick();
    expect(screen.getByTestId('health-notice')).toHaveTextContent('⌃⌥Y 被占用：请点『发送』，或去设置改键');
    const btns = screen.getAllByTestId('health-action');
    expect(btns.map((b) => b.textContent)).toEqual([zh['quick.err.btn.keys'], zh['quick.err.btn.dismiss']]);
    await fireEvent.click(btns[0]!);
    expect(f.api.openMain).toHaveBeenCalledWith('settings/keys');
  });

  it('设备失败 → [去检查设备] 打开向导；其他 → [导出诊断包] 到设置/诊断', async () => {
    const { f } = await setup();
    f.emit.error({ code: 'E_NO_INPUT_DEVICE', user_message: '找不到可用的麦克风', buttons: [], retryable: false, detail: null });
    await tick();
    await fireEvent.click(screen.getAllByTestId('health-action')[0]!);
    expect(f.api.openWizard).toHaveBeenCalledTimes(1);
    f.emit.error({ code: 'E_DB', user_message: '', buttons: [], retryable: false, detail: null });
    await tick();
    expect(screen.getByTestId('health-notice')).toHaveTextContent(zh['quick.err.generic']);
    await fireEvent.click(screen.getAllByTestId('health-action')[0]!);
    expect(f.api.openMain).toHaveBeenCalledWith('settings/diagnostics');
  });
});

describe('订阅失败的可见降级', () => {
  it('字幕通道订阅失败：不抛未处理异常，字幕窗给一行白话', async () => {
    const feed: SubtitleFeed = {
      subscribe: async () => {
        throw new Error('listen failed');
      },
    };
    await setup(undefined, feed);
    expect(await screen.findByTestId('overlay-degraded')).toHaveTextContent(zh['overlay.feed_failed']);
  });
});
