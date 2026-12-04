// 字幕窗底部固定区（票 05）：松手即出、流式上屏、送出后进滚动区带小对勾、失败停住可重发/放弃、
// 失败句被新句顶替后降入滚动区且顶栏保留计数、没听清。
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
import { OverlayStore } from './store.svelte';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const };

async function setup(over: { config?: Record<string, unknown>; tray?: TrayState } = {}) {
  const f = fakeQuick({ tray: meeting, ...over });
  const quick = createOverlayQuick(f.api, f.events);
  const store = new OverlayStore({ clock: () => 0 });
  const r = render(OverlayWindow, { store, quick });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await tick();
  return { f, quick, store, ...r };
}

const draft = (id: string, over: Record<string, unknown> = {}) => ({
  id,
  chain: 'speak' as const,
  speaker: '',
  ...over,
});
const final = (id: string, over: Record<string, unknown> = {}) => ({
  id,
  chain: 'speak' as const,
  speaker: '',
  raw: '你好',
  translated: 'Hello',
  ...over,
});

beforeEach(() => chains.reset());
afterEach(cleanup);

describe('固定区：松手即出、流式更新', () => {
  it('录音中先出现固定区；原文先出、译文随增量补', async () => {
    const { store } = await setup();
    chains.speak = 'capturing';
    await tick();
    expect(screen.getByTestId('mine-fixed')).toHaveAttribute('data-status', 'recording');
    expect(screen.getByTestId('mine-status')).toHaveTextContent(zh['overlay.mine.recording']);

    store.draft(draft('21', { raw: '你' }));
    await tick();
    chains.speak = 'translating';
    store.draft(draft('21', { raw: '你好' }));
    store.draft(draft('21', { translated: 'Hel', append: true }));
    store.draft(draft('21', { translated: 'lo', append: true }));
    await tick();
    expect(screen.getByTestId('mine-raw')).toHaveTextContent('你好');
    expect(screen.getByTestId('mine-trans')).toHaveTextContent('Hello');
    expect(screen.getByTestId('mine-fixed')).toHaveAttribute('data-status', 'sending');
  });

  it('待确认相位显示「待确认」状态（按钮见确认流程用例）', async () => {
    const { store } = await setup();
    store.draft(draft('21b', { raw: '你好' }));
    chains.speak = 'await_confirm';
    await tick();
    expect(screen.getByTestId('mine-fixed')).toHaveAttribute('data-status', 'pending');
    expect(screen.getByTestId('mine-status')).toHaveTextContent(zh['overlay.mine.pending']);
  });
});

describe('确认流程（票 06）：放弃 / 发送 / 无倒计时 / 顶替 / 键盘', () => {
  const ask = (store: OverlayStore, id = '30', over: Record<string, unknown> = {}) => {
    store.confirmRequest({ id, raw: '你好', translated: 'Hello', forced: false, ...over });
  };

  it('待确认行显示放弃、发送（票 11：没有倒计时）；点发送走 confirm_send 并撤掉按钮', async () => {
    const { f, store } = await setup();
    chains.speak = 'await_confirm';
    ask(store);
    await tick();
    expect(screen.getByTestId('confirm-send')).toHaveTextContent(zh['overlay.mine.send']);
    expect(screen.getByTestId('confirm-discard')).toHaveTextContent(zh['overlay.mine.abandon']);
    expect(screen.queryByTestId('confirm-countdown')).toBeNull();
    await fireEvent.click(screen.getByTestId('confirm-send'));
    expect(f.api.confirmSend).toHaveBeenCalledWith(30, 'Hello');
    await tick();
    expect(screen.queryByTestId('confirm-send')).toBeNull();
    expect(store.confirm).toBeNull();
  });

  it('按钮尾随真实全局键位，改键后随 tray_state 更新（票 01）', async () => {
    const { f, store } = await setup();
    chains.speak = 'await_confirm';
    ask(store, '38');
    await tick();
    const send = screen.getByTestId('confirm-send');
    const discard = screen.getByTestId('confirm-discard');
    expect(send.textContent?.trim()).toBe('发送⌃⌥Y');
    expect(send).toHaveAccessibleName('发送（⌃⌥Y）');
    expect(discard.textContent?.trim()).toBe('放弃⌃⌥N');
    expect(discard).toHaveAccessibleName('放弃（⌃⌥N）');

    f.emit.tray({ ...meeting, hotkeys: { ...meeting.hotkeys, confirm_send: '⌃⌥K', confirm_discard: '⌃⌥J' } });
    await tick();
    expect(send.textContent?.trim()).toBe('发送⌃⌥K');
    expect(discard.textContent?.trim()).toBe('放弃⌃⌥J');
  });

  it('键位缺失时只写动作文字，不编造默认键位（票 01）', async () => {
    const hotkeys = { ...meeting.hotkeys };
    delete hotkeys.confirm_send;
    delete hotkeys.confirm_discard;
    const { store } = await setup({ tray: { ...meeting, hotkeys } });
    chains.speak = 'await_confirm';
    ask(store, '39');
    await tick();
    const send = screen.getByTestId('confirm-send');
    const discard = screen.getByTestId('confirm-discard');
    expect(send.textContent?.trim()).toBe('发送');
    expect(discard.textContent?.trim()).toBe('放弃');
    expect(send.querySelector('kbd')).toBeNull();
    expect(send).not.toHaveAttribute('aria-label');
  });

  it('点放弃走 confirm_discard：这一句从界面消失', async () => {
    const { f, store } = await setup();
    chains.speak = 'await_confirm';
    ask(store, '31');
    await tick();
    await fireEvent.click(screen.getByTestId('confirm-discard'));
    expect(f.api.confirmDiscard).toHaveBeenCalledWith(31);
    chains.speak = 'idle';
    await tick();
    expect(screen.queryByTestId('mine-fixed')).toBeNull();
  });

  it('强制确认与普通确认一样只等用户处理，仍可发送', async () => {
    const { store } = await setup();
    chains.speak = 'await_confirm';
    ask(store, '32', { forced: true });
    await tick();
    expect(screen.queryByTestId('confirm-countdown')).toBeNull();
    expect(screen.getByTestId('confirm-send')).toBeInTheDocument();
  });

  it('新句顶掉旧句：固定区只剩最新一句，并提示「上一句已丢弃」', async () => {
    const { store } = await setup();
    chains.speak = 'await_confirm';
    ask(store, '33');
    await tick();
    store.draft(draft('34', { raw: '下一句' }));
    chains.speak = 'capturing';
    await tick();
    expect(screen.queryByTestId('confirm-send')).toBeNull();
    expect(screen.getByTestId('mine-fixed')).toHaveTextContent('下一句');
    expect(screen.getByTestId('mine-notice')).toHaveTextContent(zh['overlay.mine.superseded']);
  });

  it('处理中再按说话：固定区提示「上一句还在处理」，不换句', async () => {
    const { store } = await setup();
    store.draft(draft('35', { raw: '正在发' }));
    chains.speak = 'translating';
    store.setBusy('processing');
    await tick();
    expect(screen.getByTestId('mine-fixed')).toHaveTextContent('正在发');
    expect(screen.getByTestId('mine-notice')).toHaveTextContent(zh['overlay.mine.busy_processing']);
  });

  it('字幕窗聚焦时 Enter 发送、Esc 放弃；带 Ctrl/Alt 的按键不触发', async () => {
    const { f, store } = await setup();
    chains.speak = 'await_confirm';
    ask(store, '36');
    await tick();
    fireEvent.keyDown(window, { key: 'Enter', ctrlKey: true, altKey: true });
    expect(f.api.confirmSend).not.toHaveBeenCalled();
    fireEvent.keyDown(window, { key: 'Enter' });
    await waitFor(() => expect(f.api.confirmSend).toHaveBeenCalledWith(36, 'Hello'));
    ask(store, '37');
    await tick();
    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() => expect(f.api.confirmDiscard).toHaveBeenCalledWith(37));
  });
});

describe('送出成功：进入滚动区，「我」旁带小对勾', () => {
  it('定稿后固定区消失，滚动行显示 sent-check，不单独占行', async () => {
    const { store } = await setup();
    store.draft(draft('22', { raw: '你好' }));
    chains.speak = 'outputting';
    await tick();
    // 固定区与滚动区不重复：这句只在固定区
    expect(screen.getByTestId('mine-fixed')).toHaveTextContent('你好');
    expect(screen.queryByTestId('subtitle-row')).toBeNull();

    store.final(final('22'));
    chains.speak = 'idle';
    await tick();
    expect(screen.queryByTestId('mine-fixed')).toBeNull();
    const row = screen.getByTestId('subtitle-row');
    expect(row).toHaveAttribute('data-utt', '22');
    const check = screen.getByTestId('sent-check');
    expect(check).toHaveAccessibleName(zh['overlay.mine.sent']);
  });
});

describe('失败：停在固定区，红点可重发、可放弃', () => {
  it('红点调用 speak_retry（带原文/译文）', async () => {
    const { f, store } = await setup();
    store.draft(draft('23', { raw: '你好', translated: 'Hello' }));
    store.speakFailed('23', true);
    store.final(final('23', { translated: 'Hello' }));
    chains.speak = 'idle';
    await tick();
    expect(screen.getByTestId('mine-fixed')).toHaveAttribute('data-status', 'failed');
    expect(screen.getByTestId('mine-status')).toHaveTextContent(zh['overlay.mine.failed']);

    await fireEvent.click(screen.getByTestId('retry-dot'));
    expect(f.api.speakRetry).toHaveBeenCalledWith(23, '你好', 'Hello');
  });

  it('retryable=false 只留放弃，不出重发', async () => {
    const { store } = await setup();
    store.draft(draft('24', { raw: '你好' }));
    store.speakFailed('24', false);
    await tick();
    expect(screen.queryByTestId('retry-dot')).toBeNull();
    expect(screen.getByTestId('mine-abandon')).toBeInTheDocument();
  });

  it('放弃：固定区与滚动行都消失', async () => {
    const { store } = await setup();
    store.draft(draft('25', { raw: '你好' }));
    store.speakFailed('25', true);
    store.final(final('25', { translated: null }));
    await tick();
    await fireEvent.click(screen.getByTestId('mine-abandon'));
    await tick();
    expect(screen.queryByTestId('mine-fixed')).toBeNull();
    expect(screen.queryByTestId('subtitle-row')).toBeNull();
  });
});

describe('失败句被新句顶替：降入滚动区，顶栏保留计数', () => {
  it('新句接管固定区；旧失败句在滚动区保留红点与「点此重发」；顶栏显示 N 条未送出', async () => {
    const { f, store } = await setup();
    store.draft(draft('26', { raw: '第一句' }));
    store.speakFailed('26', true);
    store.final(final('26', { raw: '第一句', translated: null }));
    await tick();
    store.draft(draft('27', { raw: '第二句' }));
    chains.speak = 'translating';
    await tick();

    expect(screen.getByTestId('mine-fixed')).toHaveTextContent('第二句');
    const count = screen.getByTestId('mine-failed-count');
    expect(count).toHaveTextContent('1 条未送出');
    const retry = screen.getByTestId('row-retry');
    expect(retry).toHaveTextContent(zh['overlay.mine.retry_row']);

    await fireEvent.click(retry);
    expect(f.api.speakRetry).toHaveBeenCalledWith(26, '第一句', null);
    await tick();
    // 重发后这句回到固定区，计数消失
    expect(screen.getByTestId('mine-fixed')).toHaveTextContent('第一句');
    expect(screen.queryByTestId('mine-failed-count')).toBeNull();
  });
});

describe('没听清', () => {
  it('识别为空时固定区显示「没听清、重说」', async () => {
    const { store } = await setup();
    store.cancelDraft('28', 'speak');
    await tick();
    expect(screen.getByTestId('mine-fixed')).toHaveAttribute('data-status', 'unrecognized');
    expect(screen.getByTestId('mine-status')).toHaveTextContent(zh['overlay.mine.unrecognized']);
  });
});

describe('一直说失败句（票 07）：红点可重发、顶替后仍在滚动区', () => {
  it('翻译失败：固定区停住带红点；定稿译文缺失也不标已送出', async () => {
    const { f, store } = await setup();
    store.draft(draft('41', { raw: '第一句' }));
    chains.speak = 'translating';
    store.speakMicFailed('41', '第一句', '');
    store.final(final('41', { raw: '第一句', translated: null }));
    await tick();
    expect(screen.getByTestId('mine-fixed')).toHaveAttribute('data-status', 'failed');
    expect(screen.getByTestId('retry-dot')).toBeInTheDocument();
    expect(screen.queryByTestId('sent-check')).toBeNull();
    await fireEvent.click(screen.getByTestId('retry-dot'));
    expect(f.api.speakRetry).toHaveBeenCalledWith(41, '第一句', null);
  });

  it('失败句被新句顶替：降入滚动区仍带红点，顶栏计数保留', async () => {
    const { f, store } = await setup();
    store.draft(draft('42', { raw: '第一句' }));
    store.speakMicFailed('42', '第一句', '');
    store.final(final('42', { raw: '第一句', translated: null }));
    await tick();
    store.draft(draft('43', { raw: '第二句' }));
    chains.speak = 'translating';
    await tick();
    expect(screen.getByTestId('mine-fixed')).toHaveTextContent('第二句');
    expect(screen.getByTestId('mine-failed-count')).toHaveTextContent('1 条未送出');
    await fireEvent.click(screen.getByTestId('row-retry'));
    expect(f.api.speakRetry).toHaveBeenCalledWith(42, '第一句', null);
  });

  it('翻译字幕关闭时，「我说的」定稿仍进字幕并带小对勾', async () => {
    const { quick, store } = await setup({ config: { listen: { enabled: false }, subtitle: { show: 'both' } } });
    await waitFor(() => expect(quick.settings.listenEnabled).toBe(false));
    store.final(final('44', { raw: '我说的', translated: 'What I said' }));
    chains.speak = 'outputting';
    await tick();
    store.final(final('44', { raw: '我说的', translated: 'What I said' }));
    await tick();
    const row = screen.getByTestId('subtitle-row');
    expect(row).toHaveAttribute('data-utt', '44');
    expect(screen.getByTestId('sent-check')).toBeInTheDocument();
  });
});

describe('关闭态一次性三选一（票 11）', () => {
  it('面板显示三个选择；选「仅此一次」走 speak_off_choice 并收起', async () => {
    const { f, store } = await setup();
    store.speakOffPrompt(true);
    await tick();
    expect(screen.getByTestId('off-once')).toHaveTextContent(zh['overlay.off_prompt.once']);
    expect(screen.getByTestId('off-always')).toHaveTextContent(zh['overlay.off_prompt.always']);
    expect(screen.getByTestId('off-keep')).toHaveTextContent(zh['overlay.off_prompt.keep']);
    await fireEvent.click(screen.getByTestId('off-once'));
    expect(f.api.speakOffChoice).toHaveBeenCalledWith('once');
    await tick();
    expect(screen.queryByTestId('off-prompt')).toBeNull();
  });

  it('「以后都翻译」与「保持关闭」走同一命令的不同值', async () => {
    const { f, store } = await setup();
    store.speakOffPrompt(true);
    await tick();
    await fireEvent.click(screen.getByTestId('off-always'));
    expect(f.api.speakOffChoice).toHaveBeenCalledWith('always');
    store.speakOffPrompt(true);
    await tick();
    await fireEvent.click(screen.getByTestId('off-keep'));
    expect(f.api.speakOffChoice).toHaveBeenCalledWith('keep');
  });

  it('后端事件收起面板（选完由后端广播 show=false）', async () => {
    const { store } = await setup();
    store.speakOffPrompt(true);
    await tick();
    store.speakOffPrompt(false);
    await tick();
    expect(screen.queryByTestId('off-prompt')).toBeNull();
  });
});

describe('底栏「自动发送」看得见状态（票 11）', () => {
  it('勾上后显示「自动发送中 · 点此关闭」，再点关掉', async () => {
    const { f, store } = await setup({
      tray: { ...meeting, speak_mode: 'hold' },
      config: { subtitle: { show: 'both', font_size: 20 }, speak: { confirm: true } },
    });
    void store;
    await tick();
    const box = screen.getByTestId('auto-send');
    expect(box).toHaveTextContent(zh['overlay.bottom.auto_send']);
    const input = box.querySelector('input') as HTMLInputElement;
    await fireEvent.click(input);
    await tick();
    await waitFor(() => expect(screen.getByTestId('auto-send')).toHaveTextContent(zh['overlay.bottom.auto_send_on']));
    expect(f.api.setConfig).toHaveBeenCalledWith({ speak: { confirm: false } });
    await fireEvent.click(screen.getByTestId('auto-send').querySelector('input') as HTMLInputElement);
    await tick();
    await waitFor(() => expect(screen.getByTestId('auto-send')).toHaveTextContent(zh['overlay.bottom.auto_send']));
  });
});
