// 票 20：字幕行内「未念 ▶」的位置与清除口径（与面板同一个 N）。
// 位置：贴当前可见文字行行尾——有译文贴译文，仅原文时贴原文；
// 清除：只有后端 `subtitle_unread.spoken_utt_id`（该句实际播放成功）才清，点击/回放都不清。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import SubtitleRow from './SubtitleRow.svelte';
import type { RowView } from './model';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { OverlayStore } from './store.svelte';

beforeEach(() => {
  chains.reset();
});
afterEach(cleanup);

const row = (over: Partial<RowView> = {}): RowView => ({
  id: '5',
  chain: 'listen',
  speaker: 'spk0',
  uncertain: false,
  editable: false,
  fullTrans: '你好',
  stage: 'final',
  transText: '你好',
  transState: 'text',
  rawText: 'hello',
  fullRaw: 'hello',
  slotLines: 1,
  pageIndex: 0,
  pageTotal: 1,
  old: false,
  edited: false,
  unspoken: true,
  late: false,
  backfill: false,
  asr: 'none',
  unrecognized: false,
  sameLang: false,
  engine: null,
  karaokeStable: null,
  fresh: false,
  ...over,
});

describe('未念 ▶ 的位置（票 20）', () => {
  it('有译文时贴在译文行尾，不在原文行里', () => {
    render(SubtitleRow, { props: { row: row(), show: 'both' } });
    expect(screen.getByTestId('trans')).toContainElement(screen.getByTestId('unspoken-btn'));
    expect(screen.getByTestId('raw')).not.toContainElement(screen.getByTestId('unspoken-btn'));
  });

  it('「仅原文」时贴原文行尾', () => {
    render(SubtitleRow, { props: { row: row(), show: 'orig' } });
    expect(screen.queryByTestId('trans')).toBeNull();
    expect(screen.getByTestId('raw')).toContainElement(screen.getByTestId('unspoken-btn'));
  });

  it('译文失败（还没文字）时也贴在原文行尾，不悬空', () => {
    render(SubtitleRow, {
      props: { row: row({ transText: '', transState: 'failed' }), show: 'both' },
    });
    expect(screen.getByTestId('raw')).toContainElement(screen.getByTestId('unspoken-btn'));
  });

  it('可键盘聚焦（原生 button）', () => {
    render(SubtitleRow, { props: { row: row(), show: 'both' } });
    const btn = screen.getByTestId('unspoken-btn');
    expect(btn.tagName).toBe('BUTTON');
    btn.focus();
    expect(btn).toHaveFocus();
  });

  it('点击只发起补读，不清标记（等播放成功）', async () => {
    const onreplay = vi.fn();
    render(SubtitleRow, { props: { row: row(), show: 'both', onreplay } });
    await fireEvent.click(screen.getByTestId('unspoken-btn'));
    expect(onreplay).toHaveBeenCalledWith('5');
    expect(screen.getByTestId('unspoken-btn')).toBeInTheDocument();
  });
});

describe('未念标记的存在条件（票 20）', () => {
  it('该句不未念时不渲染', () => {
    render(SubtitleRow, { props: { row: row({ unspoken: false }), show: 'both' } });
    expect(screen.queryByTestId('unspoken-btn')).toBeNull();
  });
});

// 2026-11-22：每一条有译文的句子都能点「▶ 听」，只自听（不重发、不写虚拟麦）。
describe('行内「▶ 听」', () => {
  it('有译文且已念过：显示可点的「▶ 听」，点击发起自听', async () => {
    const onreplay = vi.fn();
    render(SubtitleRow, { props: { row: row({ unspoken: false }), show: 'both', onreplay } });
    expect(screen.queryByTestId('unspoken-btn')).toBeNull();
    const btn = screen.getByTestId('listen-btn');
    expect(btn).toBeEnabled();
    await fireEvent.click(btn);
    expect(onreplay).toHaveBeenCalledWith('5');
  });

  it('未念句只显示「未念 ▶」这一处控制器，不重复出现「▶ 听」', () => {
    render(SubtitleRow, { props: { row: row({ unspoken: true }), show: 'both' } });
    expect(screen.getByTestId('unspoken-btn')).toBeInTheDocument();
    expect(screen.queryByTestId('listen-btn')).toBeNull();
  });

  it('没有译文（这句没翻成）：按钮不可用并说明原因', () => {
    render(SubtitleRow, {
      props: { row: row({ unspoken: false, transText: '', transState: 'failed' }), show: 'both' },
    });
    const btn = screen.getByTestId('listen-btn');
    expect(btn).toBeDisabled();
    expect(btn).toHaveAttribute('title', '这句没翻成，不能听');
  });

  it('同一语言句：按钮不可用并说明原因', () => {
    render(SubtitleRow, {
      props: {
        row: row({ unspoken: false, transText: '', transState: 'pending', sameLang: true }),
        show: 'both',
      },
    });
    const btn = screen.getByTestId('listen-btn');
    expect(btn).toBeDisabled();
    expect(btn).toHaveAttribute('title', '同一语言，不用翻译');
  });

  it('识别为空的句子不出现「▶ 听」', () => {
    render(SubtitleRow, {
      props: { row: row({ unspoken: false, unrecognized: true, transText: '' }), show: 'both' },
    });
    expect(screen.queryByTestId('listen-btn')).toBeNull();
  });
});

// 2026-11-18 票 66：spec 字幕窗只由「显示内容」决定每条显示哪些行；
// 旧「窄窗自动隐藏原文」不在契约内，已随 SubtitleRow 重建删除。

describe('面板「未念 N 句」的定位（票 20）', () => {
  it('按最早未念句把视口滚到该行，不自动播放', async () => {
    const scroll = vi.fn();
    Element.prototype.scrollIntoView = scroll;
    const store = new OverlayStore({ clock: () => 0 });
    store.final({
      id: '7',
      chain: 'listen',
      speaker: 'spk0',
      raw: 'hello',
      translated: '你好',
    });
    render(OverlayWindow, { store });
    store.setUnread({ count: 1, firstUttId: 7, pauseReasons: [], spokenUttId: null });
    await tick();
    await tick();
    expect(scroll).toHaveBeenCalledWith({ block: 'nearest' });
    expect(store.unread.count).toBe(1);
  });
});
