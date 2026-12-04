import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import SpeakersPanel from './SpeakersPanel.svelte';
import { ME_COLOR, PEER_COLORS, UNKNOWN_COLOR, hexToRgb, letterOf, labelIndex, speakerMark, textOn, relativeLuminance } from './palette';
import {
  activeSpeakers,
  describeEntry,
  displayLabel,
  effectiveSpeakerId,
  entryBackfillCount,
  initState,
  reduce,
  resolveSpeaker,
  restoreEntries,
  speakerCounts,
  toastUndoable,
  type RecentOp,
  type SpeakerAction,
  type SpeakersState,
  type Speaker,
} from './reducer';

afterEach(cleanup);

// ---------- 色板 ----------
const srgbToLin = (v: number) => {
  const c = v / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
};
const linToSrgb = (c: number) => 255 * (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);
type M3 = [[number, number, number], [number, number, number], [number, number, number]];
// Machado 等 2009，严重度 1.0（线性 RGB）。
const CVD: Record<string, M3> = {
  protan: [[0.152286, 1.052583, -0.204868], [0.114503, 0.786281, 0.099216], [-0.003882, -0.048116, 1.051998]],
  deutan: [[0.367322, 0.860646, -0.227968], [0.280085, 0.672501, 0.047413], [-0.01182, 0.04294, 0.968881]],
  tritan: [[1.255528, -0.076749, -0.178779], [-0.078411, 0.930809, 0.147602], [0.004733, 0.691367, 0.3039]],
};
function simulate(hex: string, m: M3 | null): [number, number, number] {
  const lin = hexToRgb(hex).map(srgbToLin) as [number, number, number];
  const out = m ? (m.map((row) => row[0] * lin[0] + row[1] * lin[1] + row[2] * lin[2]) as [number, number, number]) : lin;
  return out.map((c) => Math.min(255, Math.max(0, linToSrgb(Math.min(1, Math.max(0, c)))))) as [number, number, number];
}
function toLab([r, g, b]: [number, number, number]): [number, number, number] {
  const [R, G, B] = [r, g, b].map(srgbToLin) as [number, number, number];
  const X = (0.4124564 * R + 0.3575761 * G + 0.1804375 * B) / 0.95047;
  const Y = 0.2126729 * R + 0.7151522 * G + 0.072175 * B;
  const Z = (0.0193339 * R + 0.119192 * G + 0.9503041 * B) / 1.08883;
  const f = (t: number) => (t > 216 / 24389 ? Math.cbrt(t) : (24389 / 27 * t + 16) / 116);
  return [116 * f(Y) - 16, 500 * (f(X) - f(Y)), 200 * (f(Y) - f(Z))];
}
const deltaE = (a: [number, number, number], b: [number, number, number]) =>
  Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);

describe('speakers 色板（Okabe-Ito + 字母）', () => {
  it('对方 A–F 颜色互不相同，且都不是“我”的琥珀与未知灰', () => {
    expect(new Set(PEER_COLORS).size).toBe(6);
    expect(PEER_COLORS).not.toContain(ME_COLOR);
    expect(PEER_COLORS).not.toContain(UNKNOWN_COLOR);
    for (const c of PEER_COLORS) expect(c).toMatch(/^#[0-9A-F]{6}$/);
  });

  it('色觉缺陷模拟下任意两种说话人颜色仍可分辨（ΔE76 ≥ 12）', () => {
    const all = [...PEER_COLORS, ME_COLOR];
    for (const [name, m] of Object.entries(CVD)) {
      let min = Infinity;
      for (let i = 0; i < all.length; i++)
        for (let j = i + 1; j < all.length; j++) {
          const d = deltaE(toLab(simulate(all[i] as string, m)), toLab(simulate(all[j] as string, m)));
          min = Math.min(min, d);
        }
      expect(min, `${name} 最小色差`).toBeGreaterThanOrEqual(12);
    }
  });

  it('色块上的文字（黑或白）对比度 ≥ 4.5:1', () => {
    for (const c of [...PEER_COLORS, ME_COLOR, UNKNOWN_COLOR]) {
      const l = relativeLuminance(c);
      const fg = textOn(c) === '#000000' ? 0 : 1;
      const hi = Math.max(l, fg);
      const lo = Math.min(l, fg);
      expect((hi + 0.05) / (lo + 0.05), c).toBeGreaterThanOrEqual(4.5);
    }
  });

  it('字母标记：spk0→A … spk5→F，me→我，unknown→?，第 7 位字母继续、颜色循环', () => {
    expect([0, 1, 2, 3, 4, 5].map((i) => speakerMark(`spk${i}`).letter)).toEqual(['A', 'B', 'C', 'D', 'E', 'F']);
    expect(speakerMark('me')).toEqual({ color: ME_COLOR, letter: '我' });
    expect(speakerMark('unknown')).toEqual({ color: UNKNOWN_COLOR, letter: '?' });
    expect(speakerMark('spk6').letter).toBe('G');
    expect(speakerMark('spk6').color).toBe(speakerMark('spk0').color);
    expect(letterOf(26)).toBe('A');
    expect(labelIndex('spkx')).toBeNull();
  });

  it('样式开关：只颜色 / 只字母 / 关闭颜色时仍保留字母，绝不什么标记都没有', () => {
    expect(speakerMark('spk1', 'color').letter).toBeNull();
    expect(speakerMark('spk1', 'color').color).not.toBeNull();
    expect(speakerMark('spk1', 'letter').color).toBeNull();
    expect(speakerMark('spk1', 'letter').letter).toBe('B');
    const off = speakerMark('spk1', 'color', 'off');
    expect(off.color).toBeNull();
    expect(off.letter).toBe('B');
    const offBoth = speakerMark('spk1', 'color+letter', 'off');
    expect(offBoth).toEqual({ color: null, letter: 'B' });
  });
});

// ---------- reducer ----------
const SPK: Speaker[] = [
  { id: 1, label: 'spk0', displayName: null, mergedInto: null },
  { id: 2, label: 'spk1', displayName: null, mergedInto: null },
  { id: 3, label: 'spk2', displayName: null, mergedInto: null },
  { id: 4, label: 'me', displayName: null, mergedInto: null },
  { id: 5, label: 'unknown', displayName: null, mergedInto: null },
];
const UTT = [
  { id: 10, speakerId: 1 },
  { id: 11, speakerId: 2 },
  { id: 12, speakerId: 2 },
  { id: 13, speakerId: 3 },
  { id: 14, speakerId: 4 },
  { id: 15, speakerId: 5 },
];
const fresh = (): SpeakersState => initState(SPK, UTT);
const run = (s: SpeakersState, a: SpeakerAction) => {
  const r = reduce(s, a);
  expect(r.error, JSON.stringify(a)).toBeUndefined();
  return r.state;
};

describe('speakers reducer：改名', () => {
  it('默认称呼：对方 A / 对方 B / 我 / ?', () => {
    const s = fresh();
    expect([1, 2, 4, 5].map((i) => displayLabel(s, i))).toEqual(['对方 A', '对方 B', '我', '?']);
  });

  it('改名去首尾空白并折叠空白；留空恢复默认称呼；可撤销', () => {
    let s = run(fresh(), { type: 'rename', id: 1, name: '  王   经理 ', ts: 1 });
    expect(displayLabel(s, 1)).toBe('王 经理');
    s = run(s, { type: 'rename', id: 1, name: '   ', ts: 2 });
    expect(displayLabel(s, 1)).toBe('对方 A');
    s = run(s, { type: 'undo' });
    expect(displayLabel(s, 1)).toBe('王 经理');
  });

  it('拒绝：过长、同名、没变化、“?”不可改名、不存在、已并入', () => {
    const s = fresh();
    expect(reduce(s, { type: 'rename', id: 1, name: '一'.repeat(21), ts: 1 }).error).toBe('too_long');
    expect(reduce(s, { type: 'rename', id: 1, name: '一'.repeat(20), ts: 1 }).error).toBeUndefined();
    expect(reduce(s, { type: 'rename', id: 1, name: '对方 B', ts: 1 }).error).toBe('duplicate');
    expect(reduce(s, { type: 'rename', id: 1, name: '', ts: 1 }).error).toBe('unchanged');
    expect(reduce(s, { type: 'rename', id: 5, name: '谁', ts: 1 }).error).toBe('not_renamable');
    expect(reduce(s, { type: 'rename', id: 99, name: '谁', ts: 1 }).error).toBe('not_found');
    const merged = run(s, { type: 'merge', from: 2, into: 1, ts: 1 });
    expect(reduce(merged, { type: 'rename', id: 2, name: '谁', ts: 2 }).error).toBe('merged');
  });

  it('出错时状态原样返回（引用不变），不写日志', () => {
    const s = fresh();
    const r = reduce(s, { type: 'rename', id: 99, name: 'x', ts: 1 });
    expect(r.state).toBe(s);
    expect(r.state.done).toHaveLength(0);
  });
});

describe('speakers reducer：合并 / 回改', () => {
  it('合并后句数并入目标，回执数=被并入者的句数', () => {
    const r = reduce(fresh(), { type: 'merge', from: 2, into: 1, ts: 5 });
    expect(r.entry && entryBackfillCount(r.entry)).toBe(2);
    expect(speakerCounts(r.state)).toEqual({ 1: 3, 3: 1, 4: 1, 5: 1 });
    expect(activeSpeakers(r.state).map((s) => s.id)).toEqual([1, 3, 4, 5]);
    expect(effectiveSpeakerId(r.state, 11)).toBe(1);
    expect(displayLabel(r.state, 2)).toBe('对方 A');
  });

  it('链式合并（C→B→A）解析到根；撤销按栈逆序回到原状', () => {
    const s0 = fresh();
    let s = run(s0, { type: 'merge', from: 3, into: 2, ts: 1 });
    s = run(s, { type: 'merge', from: 2, into: 1, ts: 2 });
    expect(resolveSpeaker(s, 3)).toBe(1);
    expect(speakerCounts(s)[1]).toBe(4);
    s = run(s, { type: 'undo' });
    expect(resolveSpeaker(s, 3)).toBe(2);
    s = run(s, { type: 'undo' });
    expect(s.speakers).toEqual(s0.speakers);
    expect(s.utts).toEqual(s0.utts);
    expect(s.done).toHaveLength(0);
    expect(s.undone).toHaveLength(2);
  });

  it('拒绝：并自己、并入已被合并者、“我”/“?”参与合并', () => {
    const s = run(fresh(), { type: 'merge', from: 2, into: 1, ts: 1 });
    expect(reduce(s, { type: 'merge', from: 1, into: 1, ts: 2 }).error).toBe('same');
    expect(reduce(s, { type: 'merge', from: 3, into: 2, ts: 2 }).error).toBe('target_merged');
    expect(reduce(s, { type: 'merge', from: 2, into: 3, ts: 2 }).error).toBe('merged');
    expect(reduce(s, { type: 'merge', from: 4, into: 1, ts: 2 }).error).toBe('not_mergeable');
    expect(reduce(s, { type: 'merge', from: 3, into: 5, ts: 2 }).error).toBe('not_mergeable');
    expect(reduce(s, { type: 'merge', from: 99, into: 1, ts: 2 }).error).toBe('not_found');
  });

  it('新操作会清空“恢复”栈；撤销/恢复往返一致', () => {
    let s = run(fresh(), { type: 'rename', id: 1, name: '甲', ts: 1 });
    s = run(s, { type: 'undo' });
    expect(s.undone).toHaveLength(1);
    s = run(s, { type: 'redo' });
    expect(displayLabel(s, 1)).toBe('甲');
    s = run(s, { type: 'undo' });
    s = run(s, { type: 'rename', id: 1, name: '乙', ts: 3 });
    expect(s.undone).toHaveLength(0);
    expect(reduce(s, { type: 'redo' }).error).toBe('nothing_to_redo');
    expect(reduce(fresh(), { type: 'undo' }).error).toBe('nothing_to_undo');
  });

  it('撤销提示 10 秒内有效', () => {
    const s = run(fresh(), { type: 'merge', from: 2, into: 1, ts: 1000 });
    expect(toastUndoable(s, 1000 + 10_000)).toBe(true);
    expect(toastUndoable(s, 1000 + 10_001)).toBe(false);
    expect(toastUndoable(fresh(), 0)).toBe(false);
  });

  it('日志白话：含回填数与名称', () => {
    const r = reduce(fresh(), { type: 'merge', from: 2, into: 1, ts: 1 });
    expect(r.entry && describeEntry(r.entry)).toBe('把「对方 B」的 2 句并入「对方 A」');
    const rn = reduce(fresh(), { type: 'rename', id: 1, name: '王经理', ts: 1 });
    expect(rn.entry && describeEntry(rn.entry)).toBe('把「对方 A」改名为「王经理」');
  });
});

describe('speakers reducer：改归属（仅这句 / 同类全部）', () => {
  it('仅这句：只动一句，并可逐句还原', () => {
    const s0 = fresh();
    let s = run(s0, { type: 'reassign', uttId: 11, to: 1, scope: 'one', ts: 1 });
    expect(effectiveSpeakerId(s, 11)).toBe(1);
    expect(effectiveSpeakerId(s, 12)).toBe(2);
    s = run(s, { type: 'undo' });
    expect(s.utts).toEqual(s0.utts);
  });

  it('同类全部：把该句当前归属下的所有句子都改过去（含“?”→指定人）', () => {
    let s = run(fresh(), { type: 'reassign', uttId: 11, to: 3, scope: 'all_same', ts: 1 });
    expect([11, 12, 13].map((i) => effectiveSpeakerId(s, i))).toEqual([3, 3, 3]);
    expect(effectiveSpeakerId(s, 10)).toBe(1);
    s = run(s, { type: 'reassign', uttId: 15, to: 1, scope: 'one', ts: 2 });
    expect(effectiveSpeakerId(s, 15)).toBe(1);
  });

  it('拒绝：同一人、目标是“我”/“?”、改“我”的句子、不存在', () => {
    const s = fresh();
    expect(reduce(s, { type: 'reassign', uttId: 10, to: 1, scope: 'one', ts: 1 }).error).toBe('unchanged');
    expect(reduce(s, { type: 'reassign', uttId: 10, to: 4, scope: 'one', ts: 1 }).error).toBe('not_mergeable');
    expect(reduce(s, { type: 'reassign', uttId: 10, to: 5, scope: 'one', ts: 1 }).error).toBe('not_mergeable');
    expect(reduce(s, { type: 'reassign', uttId: 14, to: 1, scope: 'one', ts: 1 }).error).toBe('not_mergeable');
    expect(reduce(s, { type: 'reassign', uttId: 99, to: 1, scope: 'one', ts: 1 }).error).toBe('not_found');
  });
});

describe('speakers reducer：拆分（V2-05）', () => {
  it('把几句拆给后端新建的说话人：新行出现、句子换归属；撤销拿掉新行并还原；重做回来', () => {
    const s0 = fresh();
    const r = reduce(s0, { type: 'split', uttIds: [12, 13], newId: 9, label: 'spk7', name: ' 小  李 ', ts: 1 });
    expect(r.error).toBeUndefined();
    let s = r.state;
    expect(s.speakers[9]).toMatchObject({ label: 'spk7', displayName: '小 李', mergedInto: null });
    expect([12, 13].map((i) => effectiveSpeakerId(s, i))).toEqual([9, 9]);
    expect(effectiveSpeakerId(s, 11)).toBe(2);
    expect(entryBackfillCount(r.entry as never)).toBe(2);
    expect(describeEntry(r.entry as never)).toContain('小 李');
    s = run(s, { type: 'undo' });
    expect(s.speakers[9]).toBeUndefined();
    expect(s.order).not.toContain(9);
    expect(s.utts).toEqual(s0.utts);
    s = run(s, { type: 'redo' });
    expect(s.speakers[9]?.displayName).toBe('小 李');
    expect([12, 13].map((i) => effectiveSpeakerId(s, i))).toEqual([9, 9]);
  });

  it('不给名字 = 默认称呼“对方 H”；拒绝：没选句子、拆“我”/“?”的句子、名字过长、不存在的句子', () => {
    const s = fresh();
    const r = reduce(s, { type: 'split', uttIds: [11], newId: 9, label: 'spk7', name: null, ts: 1 });
    expect(displayLabel(r.state, 9)).toBe('对方 H');
    expect(reduce(s, { type: 'split', uttIds: [], newId: 9, label: 'spk7', name: null, ts: 1 }).error).toBe('split_none');
    expect(reduce(s, { type: 'split', uttIds: [14], newId: 9, label: 'spk7', name: null, ts: 1 }).error).toBe('split_invalid');
    expect(reduce(s, { type: 'split', uttIds: [15], newId: 9, label: 'spk7', name: null, ts: 1 }).error).toBe('split_invalid');
    expect(reduce(s, { type: 'split', uttIds: [11], newId: 9, label: 'spk7', name: 'x'.repeat(21), ts: 1 }).error).toBe('too_long');
    expect(reduce(s, { type: 'split', uttIds: [99], newId: 9, label: 'spk7', name: null, ts: 1 }).error).toBe('not_found');
  });
});

describe('speakers reducer：跨重启重建撤销栈（restoreEntries）', () => {
  const spk = (id: number, label: string): Speaker => ({ id, label, displayName: null, mergedInto: null });

  it('拆分新建的说话人已不在视图（空行被 speakers_view 隐藏）时仍保留这条撤销项', () => {
    // 后端最近操作（新→旧）：拆分把 12 句拆给 9；随后改归属又把 12 句改回 2，9 成了空行、视图里没有它。
    const recent: RecentOp[] = [
      { opId: 2, kind: 'reassign', moved: [{ uttId: 12, prev: 9 }] },
      { opId: 1, kind: 'split', newSpeakerId: 9, newLabel: 'spk2', moved: [{ uttId: 12, prev: 2 }] },
    ];
    const restored = restoreEntries(recent, [spk(1, 'spk0'), spk(2, 'spk1')], [{ id: 12, speakerId: 2 }]);
    // 拆分项不能因为说话人不在视图里被丢掉。
    expect(restored.map((e) => e.kind)).toEqual(['split', 'reassign']);
    expect(restored[0]).toMatchObject({ kind: 'split', newId: 9, label: 'spk2', moved: [{ uttId: 12, prev: 2 }] });

    // 两条都能撤：先撤改归属回空行，再撤拆分回原说话人。
    let s = initState(
      [spk(1, 'spk0'), spk(2, 'spk1')],
      [{ id: 12, speakerId: 2 }],
      restored,
    );
    let r = reduce(s, { type: 'undo' });
    expect(r.state.utts[12]).toBe(9);
    r = reduce(r.state, { type: 'undo' });
    s = r.state;
    expect(s.utts[12]).toBe(2);
    expect(s.done).toEqual([]);
  });

  it('拆分与更早的改归属混合：更早那条的 to 按拆分前的归属计算，不落在拆分后的新说话人上', () => {
    // 历史（旧→新）：改归属把 12 句改给 2；拆分又把 12 句拆给新说话人 9。
    const recent: RecentOp[] = [
      { opId: 2, kind: 'split', newSpeakerId: 9, newLabel: 'spk2', moved: [{ uttId: 12, prev: 2 }] },
      { opId: 1, kind: 'reassign', moved: [{ uttId: 12, prev: 1 }] },
    ];
    const restored = restoreEntries(
      recent,
      [spk(1, 'spk0'), spk(2, 'spk1'), spk(9, 'spk2')],
      [{ id: 12, speakerId: 9 }],
    );
    const reassign = restored.find((e) => e.kind === 'reassign');
    // 拆分项必须回退它改过的句子归属。
    expect(reassign).toMatchObject({ kind: 'reassign', to: 2 });
    expect(restored.map((e) => e.kind)).toEqual(['reassign', 'split']);
  });
});

// ---------- 组件 ----------
const panelUtts = [
  { id: 10, speakerId: 1, raw: 'hello there' },
  { id: 11, speakerId: 2, raw: 'budget is fine' },
  { id: 12, speakerId: 2, raw: 'ship on friday' },
];
const panelSpk: Speaker[] = [
  { id: 1, label: 'spk0', displayName: null, mergedInto: null },
  { id: 2, label: 'spk1', displayName: null, mergedInto: null },
];

describe('speakers 面板', () => {
  it('空状态给一句白话', () => {
    render(SpeakersPanel);
    expect(screen.getByTestId('spk-empty')).toHaveTextContent('开始会议后，这里会列出识别到的说话人。');
  });

  it('行内改名：点名字→输入→回车，调用回调并更新显示', async () => {
    const onRename = vi.fn();
    render(SpeakersPanel, { props: { speakers: panelSpk, utterances: panelUtts, onRename } });
    const names = screen.getAllByTestId('spk-name');
    await fireEvent.click(names[0] as HTMLElement);
    const input = screen.getByTestId('spk-rename-input');
    await fireEvent.input(input, { target: { value: '王经理' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(screen.getAllByTestId('spk-name')[0]).toHaveTextContent('王经理'));
    expect(onRename).toHaveBeenCalledWith(1, '王经理', expect.any(Number));
  });

  it('同名改名被拒并提示，名字不变', async () => {
    render(SpeakersPanel, { props: { speakers: panelSpk, utterances: panelUtts } });
    await fireEvent.click(screen.getAllByTestId('spk-name')[0] as HTMLElement);
    const input = screen.getByTestId('spk-rename-input');
    await fireEvent.input(input, { target: { value: '对方 B' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    expect(await screen.findByTestId('spk-error')).toHaveTextContent('已经有同名的说话人了');
    await fireEvent.keyDown(screen.getByTestId('spk-rename-input'), { key: 'Escape' });
    expect(screen.getAllByTestId('spk-name')[0]).toHaveTextContent('对方 A');
  });

  it('合并：确认框写明句数，确定后并入并出现“已回填 N 条”与撤销；撤销后恢复', async () => {
    const onMerge = vi.fn();
    const onUndo = vi.fn();
    render(SpeakersPanel, { props: { speakers: panelSpk, utterances: panelUtts, onMerge, onUndo } });
    await fireEvent.click(screen.getAllByTestId('spk-merge-open')[1] as HTMLElement);
    expect(screen.getByTestId('spk-merge-confirm-text')).toHaveTextContent('把「对方 B」合并到「对方 A」？历史和字幕里的名字会一起更新。');
    await fireEvent.click(screen.getByTestId('spk-merge-ok'));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(1));
    expect(onMerge).toHaveBeenCalledWith(2, 1, expect.any(Number));
    expect(screen.getByTestId('spk-toast')).toHaveTextContent('已回填 2 条历史');
    expect(screen.getByTestId('spk-count')).toHaveTextContent('3 句');
    await fireEvent.click(screen.getByTestId('spk-toast-undo'));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(2));
    expect(onUndo).toHaveBeenCalledTimes(1);
  });

  it('后端回调失败（还没准备好）时回滚并提示一句白话', async () => {
    const onMerge = vi.fn().mockRejectedValue({ detail: 'not_ready:speakers_merge', user_message: 'x' });
    render(SpeakersPanel, { props: { speakers: panelSpk, utterances: panelUtts, onMerge } });
    await fireEvent.click(screen.getAllByTestId('spk-merge-open')[1] as HTMLElement);
    await fireEvent.click(screen.getByTestId('spk-merge-ok'));
    expect(await screen.findByTestId('spk-error')).toHaveTextContent('这个功能还没准备好');
    expect(screen.getAllByTestId('spk-row')).toHaveLength(2);
  });

  it('徽标含字母，读屏名称是称呼；颜色关闭时仍有字母', () => {
    render(SpeakersPanel, { props: { speakers: panelSpk, utterances: panelUtts, colors: 'off' } });
    const badges = screen.getAllByTestId('speaker-badge');
    expect(badges.map((b) => b.textContent?.trim())).toEqual(['A', 'B']);
    expect(badges[0]).toHaveAttribute('aria-label', '对方 A');
  });

  it('说话人区分关闭时整页灰显并说明', () => {
    render(SpeakersPanel, { props: { enabled: false } });
    expect(screen.getByTestId('spk-disabled')).toBeInTheDocument();
  });

  it('改归属：仅这句', async () => {
    const onReassign = vi.fn();
    render(SpeakersPanel, { props: { speakers: panelSpk, utterances: panelUtts, onReassign } });
    await fireEvent.click(screen.getAllByTestId('spk-lines-toggle')[1] as HTMLElement);
    const sel = screen.getAllByTestId('spk-reassign-select')[0] as HTMLSelectElement;
    await fireEvent.change(sel, { target: { value: '1' } });
    await fireEvent.click(await screen.findByTestId('spk-reassign-one'));
    await waitFor(() => expect(onReassign).toHaveBeenCalledWith([11], 1, 'one', expect.any(Number)));
  });
});

describe('speakers 面板：拆分', () => {
  const utts = [
    { id: 10, speakerId: 1, raw: 'hello there' },
    { id: 11, speakerId: 2, raw: 'budget is fine' },
    { id: 12, speakerId: 2, raw: 'ship on friday' },
    { id: 13, speakerId: 2, raw: 'see you' },
  ];
  const openSplit = async () => {
    await fireEvent.click(screen.getAllByTestId('spk-split-open')[1] as HTMLElement);
    return screen.getAllByTestId('spk-split-line');
  };

  it('勾选句子 → 填名字 → 拆出：后端拿到句子与名字，界面多出一位说话人，并给撤销', async () => {
    const onSplit = vi.fn(async () => ({ newId: 9, label: 'spk2' }));
    const onUndo = vi.fn();
    render(SpeakersPanel, { props: { speakers: panelSpk, utterances: utts, onSplit, onUndo } });
    const boxes = await openSplit();
    expect(boxes).toHaveLength(3);
    await fireEvent.click(boxes[2] as HTMLElement);
    await fireEvent.input(screen.getByTestId('spk-split-name'), { target: { value: '小李' } });
    await fireEvent.click(screen.getByTestId('spk-split-ok'));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(3));
    expect(onSplit).toHaveBeenCalledWith([13], '小李', expect.any(Number));
    expect(screen.getAllByTestId('spk-name').map((e) => e.textContent)).toContain('小李');
    expect(screen.getByTestId('spk-toast')).toHaveTextContent('已拆出 1 句');
    await fireEvent.click(screen.getByTestId('spk-toast-undo'));
    await waitFor(() => expect(onUndo).toHaveBeenCalled());
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(2));
  });

  it('没勾选 / 全勾上：给白话提示且不调后端；后端说“会议还在进行”→ 白话原因，界面不变', async () => {
    const onSplit = vi.fn(async () => {
      throw { dto: { detail: 'rejected:running' } };
    });
    render(SpeakersPanel, { props: { speakers: panelSpk, utterances: utts, onSplit } });
    const boxes = await openSplit();
    await fireEvent.click(screen.getByTestId('spk-split-ok'));
    expect(await screen.findByTestId('spk-error')).toHaveTextContent('先勾选至少一句');
    for (const b of boxes) await fireEvent.click(b);
    await fireEvent.click(screen.getByTestId('spk-split-ok'));
    expect(await screen.findByTestId('spk-error')).toHaveTextContent('留下至少一句');
    expect(onSplit).not.toHaveBeenCalled();
    await fireEvent.click(boxes[0] as HTMLElement);
    await fireEvent.click(screen.getByTestId('spk-split-ok'));
    expect(await screen.findByTestId('spk-error')).toHaveTextContent('这一场还在进行，会后再整理说话人。');
    expect(screen.getAllByTestId('spk-row')).toHaveLength(2);
  });

  it('只有一句的说话人不能拆（按钮灰显）', () => {
    render(SpeakersPanel, { props: { speakers: panelSpk, utterances: utts } });
    expect(screen.getAllByTestId('spk-split-open')[0]).toBeDisabled();
    expect(screen.getAllByTestId('spk-split-open')[1]).not.toBeDisabled();
  });
});

describe('speakers 面板：重置与回滚', () => {
  const copyUtts = () => panelUtts.map((u) => ({ ...u }));
  const copySpk = () => panelSpk.map((s) => ({ ...s }));

  async function renameFirst(name: string) {
    await fireEvent.click(screen.getAllByTestId('spk-name')[0] as HTMLElement);
    const input = screen.getByTestId('spk-rename-input');
    await fireEvent.input(input, { target: { value: name } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(screen.getAllByTestId('spk-name')[0]).toHaveTextContent(name));
  }

  it('同一来源下 props 引用变化（内容相同）不丢撤销栈', async () => {
    const { rerender } = render(SpeakersPanel, { props: { speakers: copySpk(), utterances: copyUtts(), sourceId: 's1' } });
    await renameFirst('王经理');
    expect(screen.getByTestId('spk-undo')).not.toBeDisabled();
    await rerender({ speakers: copySpk(), utterances: copyUtts(), sourceId: 's1' });
    expect(screen.getByTestId('spk-undo')).not.toBeDisabled();
    expect(screen.getAllByTestId('spk-name')[0]).toHaveTextContent('王经理');
  });

  it('来源 id 变化才重置：新数据生效、撤销栈清空', async () => {
    const { rerender } = render(SpeakersPanel, { props: { speakers: copySpk(), utterances: copyUtts(), sourceId: 's1' } });
    await renameFirst('王经理');
    await rerender({ speakers: copySpk(), utterances: copyUtts(), sourceId: 's2' });
    expect(screen.getAllByTestId('spk-name')[0]).toHaveTextContent('对方 A');
    expect(screen.getByTestId('spk-undo')).toBeDisabled();
  });

  it('还没有任何操作时，数据更新直接生效（先空后到数据）', async () => {
    const { rerender } = render(SpeakersPanel, { props: { speakers: [], utterances: [] } });
    expect(screen.getByTestId('spk-empty')).toBeInTheDocument();
    await rerender({ speakers: copySpk(), utterances: copyUtts() });
    expect(screen.getAllByTestId('spk-row')).toHaveLength(2);
  });

  it('回调失败回滚时，期间已换成新数据则不覆盖新数据', async () => {
    let reject!: (e: unknown) => void;
    const onMerge = vi.fn(() => new Promise<void>((_, rj) => (reject = rj)));
    const { rerender } = render(SpeakersPanel, { props: { speakers: copySpk(), utterances: copyUtts(), onMerge, sourceId: 's1' } });
    await fireEvent.click(screen.getAllByTestId('spk-merge-open')[1] as HTMLElement);
    await fireEvent.click(screen.getByTestId('spk-merge-ok'));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(1)); // 乐观并入
    const fresh: Speaker[] = [
      { id: 1, label: 'spk0', displayName: null, mergedInto: null },
      { id: 2, label: 'spk1', displayName: null, mergedInto: null },
      { id: 3, label: 'spk2', displayName: null, mergedInto: null },
    ];
    await rerender({ speakers: fresh, utterances: copyUtts(), onMerge, sourceId: 's2' });
    expect(screen.getAllByTestId('spk-row')).toHaveLength(3);
    reject({ detail: 'not_ready:speakers_merge', user_message: 'x' });
    expect(await screen.findByTestId('spk-error')).toBeInTheDocument();
    expect(screen.getAllByTestId('spk-row')).toHaveLength(3); // 没被回滚成旧的 2 个
  });

  it('回调未返回前不并发处理下一个操作', async () => {
    const onRename = vi.fn(() => new Promise<void>(() => {}));
    render(SpeakersPanel, { props: { speakers: copySpk(), utterances: copyUtts(), onRename } });
    await fireEvent.click(screen.getAllByTestId('spk-name')[0] as HTMLElement);
    const input = screen.getByTestId('spk-rename-input');
    await fireEvent.input(input, { target: { value: '甲' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    // 第 1 行仍在编辑态（回调未返回），剩下的 spk-name 只有第 2 行
    await fireEvent.click(screen.getAllByTestId('spk-name')[0] as HTMLElement);
    const input2 = screen.getAllByTestId('spk-rename-input').at(-1) as HTMLElement;
    await fireEvent.input(input2, { target: { value: '乙' } });
    await fireEvent.keyDown(input2, { key: 'Enter' });
    expect(onRename).toHaveBeenCalledTimes(1);
  });
});

describe('speakers 文案', () => {
  it('speakers.* 文案不含错误码与术语表外词', () => {
    const banned = /E_[A-Z0-9_]+|穿透|ON AIR|档位\s*[ABC]|token/i;
    for (const [k, v] of Object.entries(zh)) {
      if (/^(speakers|minutes|export|history|a11y|lang)\./.test(k)) expect(v, k).not.toMatch(banned);
    }
  });
});
