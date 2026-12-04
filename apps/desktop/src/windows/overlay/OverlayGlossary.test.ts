// 票 22 / U-19：字幕选词加入热词。入口只在字幕正文有选区时出现在底栏；取消选区立即消失；
// 两个方向分别落 hotwords.peer / hotwords.mine（v1 兼容写路径 hotword_add）；加入不改字幕正文。
import zh from '$lib/i18n/zh-CN.json';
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
import { OverlayStore } from './store.svelte';
import type { RowOpsApi } from './rowOps';

const meeting = {
  ...(trayMeeting as unknown as TrayState),
  health: 'ok' as const,
  output_locked: false,
  speak: { phase: 'idle', muted: false },
} as TrayState;

function fakeRowOps() {
  const have: string[] = [];
  const api = {
    asrRetry: vi.fn(async () => {}),
    uttStoreId: vi.fn(async () => null),
    hotwordTerms: vi.fn(async () => [...have]),
    hotwordAdd: vi.fn(async (term: string) => {
      have.push(term);
    }),
    latestSessionId: vi.fn(async () => null),
    speakers: {
      speakersView: vi.fn(),
      speakersRename: vi.fn(),
      speakersMerge: vi.fn(),
      speakersReassign: vi.fn(),
      speakersSplit: vi.fn(),
      backfillUndo: vi.fn(),
    },
  } as unknown as RowOpsApi;
  return { api, have };
}

async function setup() {
  const f = fakeQuick({ tray: meeting, scenes: sceneListFx as unknown as SceneList });
  const rows = fakeRowOps();
  const quick = createOverlayQuick(f.api, f.events, undefined, undefined, rows.api);
  const store = new OverlayStore({ clock: () => 0 });
  store.final({ id: 'u1', chain: 'listen', speaker: '对方 A', raw: 'Zephyr is here', translated: 'Zephyr 来了' });
  render(OverlayWindow, { store, quick });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await tick();
  await tick();
  return { f, rows, quick, store };
}

/** 带上 `link.*` 的配置视图；settings.link 是异步读回的，调用方按需 waitFor。 */
async function setupLink(link: Record<string, unknown>, expectedListen: 'local' | 'cloud') {
  const f = fakeQuick({
    tray: meeting,
    scenes: sceneListFx as unknown as SceneList,
    config: { subtitle: { show: 'both', font_size: 20 }, link },
  });
  const rows = fakeRowOps();
  const quick = createOverlayQuick(f.api, f.events, undefined, undefined, rows.api);
  const store = new OverlayStore({ clock: () => 0 });
  store.final({ id: 'u1', chain: 'listen', speaker: '对方 A', raw: 'Zephyr is here', translated: 'Zephyr 来了' });
  render(OverlayWindow, { store, quick });
  await waitFor(() => expect(quick.settings.link.listenScheme).toBe(expectedListen));
  await tick();
  await tick();
  return { f, rows, quick };
}

function selectIn(el: Element) {
  const range = document.createRange();
  range.selectNodeContents(el);
  const sel = window.getSelection();
  sel?.removeAllRanges();
  sel?.addRange(range);
  document.dispatchEvent(new Event('selectionchange'));
}

function collapseSelection() {
  window.getSelection()?.removeAllRanges();
  document.dispatchEvent(new Event('selectionchange'));
}

beforeEach(() => chains.reset());
afterEach(() => {
  collapseSelection();
  cleanup();
});

describe('字幕选词加入热词（票 22 / U-19）', () => {
  it('无选区不出现、不占位；有选区出现「加入热词」；取消选区立即消失', async () => {
    await setup();
    expect(screen.queryByTestId('glossary-bar')).toBeNull();

    selectIn(screen.getByTestId('trans'));
    await tick();
    expect(screen.getByTestId('glossary-bar')).toBeInTheDocument();
    expect(screen.getByTestId('glossary-add')).toHaveTextContent(zh['glossary.selection.add']);
    // 未点「加入热词」前不展开方向
    expect(screen.queryByTestId('glossary-peer')).toBeNull();

    collapseSelection();
    await tick();
    expect(screen.queryByTestId('glossary-bar')).toBeNull();
  });

  it('字幕区域外的选区不算：不出现入口', async () => {
    await setup();
    const outside = document.createElement('p');
    outside.textContent = '标题文字';
    document.body.appendChild(outside);
    selectIn(outside);
    await tick();
    expect(screen.queryByTestId('glossary-bar')).toBeNull();
    outside.remove();
  });

  it('两个方向分别落 peer / mine；加入不修改字幕正文', async () => {
    const { rows } = await setup();
    const trans = screen.getByTestId('trans');
    const before = trans.textContent;

    selectIn(trans);
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-add'));
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-peer'));
    await tick();
    expect(rows.api.hotwordAdd).toHaveBeenLastCalledWith('Zephyr 来了', 'peer');

    rows.have.length = 0; // 换方向：另一侧是另一张默认表，不共享去重
    selectIn(trans);
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-add'));
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-mine'));
    await tick();
    expect(rows.api.hotwordAdd).toHaveBeenLastCalledWith('Zephyr 来了', 'mine');

    expect(trans.textContent).toBe(before);
    expect(trans.getAttribute('contenteditable')).toBeNull();
  });

  it('同词已在表里：前端不再发写请求（幂等）', async () => {
    const { rows } = await setup();
    rows.api.hotwordTerms = vi.fn(async () => ['Zephyr 来了']);

    selectIn(screen.getByTestId('trans'));
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-add'));
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-peer'));
    await tick();
    expect(rows.api.hotwordAdd).not.toHaveBeenCalled();
    expect(screen.getByText(zh['settings.hot.exists'])).toBeInTheDocument();
  });

  it('术语表已满 200 条：就地说明上限与出口，不静默丢弃', async () => {
    const { rows } = await setup();
    rows.api.hotwordAdd = vi.fn(async () => {
      throw { dto: { detail: 'rejected:glossary_full' } };
    });

    selectIn(screen.getByTestId('trans'));
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-add'));
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-peer'));
    await tick();
    await waitFor(() =>
      expect(screen.getByText(zh['glossary.selection.full'])).toBeInTheDocument(),
    );
    expect(screen.queryByText(zh['glossary.selection.failed'])).not.toBeInTheDocument();
  });

  it('选区超过 40 字：不发请求，给白话', async () => {
    const { rows } = await setup();
    const trans = screen.getByTestId('trans');
    trans.textContent = '字'.repeat(41);
    await tick();

    selectIn(trans);
    await tick();
    expect(screen.getByTestId('glossary-too-long')).toHaveTextContent(zh['glossary.selection.too_long']);
    expect(screen.queryByTestId('glossary-add')).toBeNull();
    expect(rows.api.hotwordAdd).not.toHaveBeenCalled();
  });
});

// 票 10：云端腿词表随 `hotwords.*` 热重建，回执两面都写「下一句起生效」；
// 缺目标译名对 Gemini 静默无效的问题在浮条方向菜单按预览同一口径明说。
describe('字幕选词加入热词 · 云腿回执与缺译名（path-review-1201/07）', () => {
  const geminiCloud = {
    listen: { scheme: 'cloud' },
    speak: { scheme: 'local' },
    cloud: { provider: 'gemini', gemini: { mode: 'live', auth: 'adc' } },
  };

  async function openMenu() {
    selectIn(screen.getByTestId('trans'));
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-add'));
    await tick();
  }

  it('加到云端方向：票 10 词表热重建，回执「下一句起生效」', async () => {
    const { rows } = await setupLink(geminiCloud, 'cloud');
    await openMenu();
    await fireEvent.click(screen.getByTestId('glossary-peer'));
    await tick();
    expect(rows.api.hotwordAdd).toHaveBeenLastCalledWith('Zephyr 来了', 'peer');
    await waitFor(() => expect(screen.getByText(zh['settings.hot.added'])).toBeInTheDocument());
  });

  it('加到本地方向：回执同样是「下一句起生效」', async () => {
    const { rows } = await setupLink(geminiCloud, 'cloud');
    await openMenu();
    await fireEvent.click(screen.getByTestId('glossary-mine'));
    await tick();
    expect(rows.api.hotwordAdd).toHaveBeenLastCalledWith('Zephyr 来了', 'mine');
    await waitFor(() => expect(screen.getByText(zh['settings.hot.added'])).toBeInTheDocument());
  });

  it('云端 Gemini 方案：方向菜单明说缺目标译名的行不会发送（与词表投递预览同口径）', async () => {
    await setupLink(geminiCloud, 'cloud');
    await openMenu();
    expect(screen.getByTestId('glossary-cloud-hint')).toHaveTextContent(zh['glossary.proj.hint']);
  });

  it('两方向都本地：不显示云端口径的缺译名提示', async () => {
    await setupLink(
      { listen: { scheme: 'local' }, speak: { scheme: 'local' }, cloud: { provider: 'gemini', gemini: { mode: 'live' } } },
      'local',
    );
    await openMenu();
    expect(screen.queryByTestId('glossary-cloud-hint')).toBeNull();
  });
});

// path-review-1201/10：浮条打开期间新草稿/定稿淘汰被选行时，行、选区、浮条都要留住；
// 未划词时不改变既有滚动淘汰。组件测试用真实 SubtitleModel + OverlayWindow，只替换 IPC 边界。
describe('字幕选词加入热词 · 新草稿不销毁浮条（path-review-1201/10）', () => {
  /** 键盘选区：Selection API 直接设 range（不经过鼠标悬停）。 */
  function selectRange(node: Node, start: number, end: number) {
    const range = document.createRange();
    range.setStart(node, start);
    range.setEnd(node, end);
    const sel = window.getSelection();
    sel?.removeAllRanges();
    sel?.addRange(range);
    document.dispatchEvent(new Event('selectionchange'));
  }
  /** 译文经 DiffText 拆成段落 span，取第一个非空白文本节点作为选区锚点。 */
  function firstTextNode(root: Node): Text {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    let n = walker.nextNode();
    while (n !== null && (n as Text).data.trim() === '') n = walker.nextNode();
    return n as Text;
  }

  it('键盘选区 + 新草稿到达：被选行不被淘汰，选区与浮条保留，仍可加入热词', async () => {
    const { rows, store } = await setup();
    store.final({ id: 'u2', chain: 'listen', speaker: '对方 B', raw: 'Second', translated: '第二句' });
    await tick();
    await tick();
    expect(store.view.rows.map((r) => r.id)).toEqual(['u1', 'u2']);

    const trans1 = document.querySelector('[data-utt="u1"] [data-testid="trans"]');
    expect(trans1).not.toBeNull();
    const anchor = firstTextNode(trans1!);
    selectRange(anchor, 0, Math.min(6, anchor.data.length));
    await tick();
    expect(screen.getByTestId('glossary-bar')).toBeInTheDocument();

    // 新草稿到达：屏满 2 行；旧行为会无条件淘汰最旧定稿 u1（正是被选行）。
    store.draft({ id: 'u3', chain: 'listen', speaker: '对方 A', raw: 'Third', translated: '第三句' });
    await tick();
    await tick();
    document.dispatchEvent(new Event('selectionchange'));
    await tick();

    expect(store.view.rows.map((r) => r.id)).toEqual(['u1', 'u3']);
    expect(document.querySelector('[data-utt="u1"]')).not.toBeNull();
    expect(window.getSelection()?.toString()).toBe('Zephyr');
    expect(screen.getByTestId('glossary-bar')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('glossary-add'));
    await tick();
    await fireEvent.click(screen.getByTestId('glossary-peer'));
    await tick();
    expect(rows.api.hotwordAdd).toHaveBeenLastCalledWith('Zephyr', 'peer');
  });

  it('未划词时滚动淘汰行为不变：新草稿照常淘汰最旧定稿', async () => {
    const { store } = await setup();
    store.final({ id: 'u2', chain: 'listen', speaker: '对方 B', raw: 'Second', translated: '第二句' });
    await tick();
    await tick();
    expect(store.view.rows.map((r) => r.id)).toEqual(['u1', 'u2']);
    store.draft({ id: 'u3', chain: 'listen', speaker: '对方 A', raw: 'Third', translated: '第三句' });
    await tick();
    expect(store.view.rows.map((r) => r.id)).toEqual(['u2', 'u3']);
  });
});
