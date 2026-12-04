import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import MinutesPanel from './MinutesPanel.svelte';
import LangMismatchNotice from './LangMismatchNotice.svelte';
import { ackAll, ackMark, applySnapshot, badgeCount, diffMarks, emptyView, groupItems, resolveSources } from './logic';
import { DEFAULT_MISMATCH_N, LangGuard, MISMATCH_COOLDOWN_MS, MISMATCH_IGNORE_MS, dominantScript, scriptOfLang } from './lang-guard';
import type { MinutesItem, SourceLine } from './types';

afterEach(cleanup);

const it1 = (id: number, over: Partial<MinutesItem> = {}): MinutesItem => ({
  id,
  kind: 'todo',
  text: `条目${id}`,
  state: 'open',
  src_seg_ids: [id * 10],
  ...over,
});

describe('minutes-panel 逻辑：新增/更新/完成标记', () => {
  it('diffMarks：新增、更新（文字或类别变）、完成（open→closed/frozen），未变不标', () => {
    const prev = [it1(1), it1(2), it1(3), it1(4)];
    const next = [
      it1(1),
      it1(2, { text: '改了' }),
      it1(3, { state: 'closed' }),
      it1(4, { kind: 'decision' }),
      it1(5),
    ];
    expect(diffMarks(prev, next)).toEqual({ 2: 'updated', 3: 'done', 4: 'updated', 5: 'new' });
  });

  it('同时改了文字又完成：算“完成”', () => {
    expect(diffMarks([it1(1)], [it1(1, { text: '新字', state: 'frozen' })])).toEqual({ 1: 'done' });
  });

  it('首次载入（baseline）不打标；之后的轮次才打标', () => {
    let v = applySnapshot(emptyView(), [it1(1), it1(2)], 1, { baseline: true });
    expect(badgeCount(v)).toBe(0);
    v = applySnapshot(v, [it1(1), it1(2, { text: 'x' }), it1(3)], 2);
    expect(v.marks).toEqual({ 2: 'updated', 3: 'new' });
    expect(badgeCount(v)).toBe(2);
  });

  it('标记合并：新增后又更新仍是“新”；任何标记后完成变“完成”；看过后清除', () => {
    let v = applySnapshot(emptyView(), [], 1, { baseline: true });
    v = applySnapshot(v, [it1(1)], 2);
    v = applySnapshot(v, [it1(1, { text: 'b' })], 3);
    expect(v.marks[1]).toBe('new');
    v = applySnapshot(v, [it1(1, { text: 'b', state: 'closed' })], 4);
    expect(v.marks[1]).toBe('done');
    v = ackMark(v, 1);
    expect(v.marks).toEqual({});
    expect(ackMark(v, 99)).toBe(v);
  });

  it('过期或重复轮次的快照被丢弃，不覆盖新数据', () => {
    let v = applySnapshot(emptyView(), [it1(1)], 5, { baseline: true });
    const same = applySnapshot(v, [it1(1), it1(2)], 5);
    const older = applySnapshot(v, [it1(1), it1(2)], 4);
    expect(same).toBe(v);
    expect(older).toBe(v);
    v = ackAll(v);
    expect(v.items).toHaveLength(1);
  });

  it('条目被移除时它的旧标记一并清掉', () => {
    let v = applySnapshot(emptyView(), [it1(1)], 1, { baseline: true });
    v = applySnapshot(v, [it1(1), it1(2)], 2);
    v = applySnapshot(v, [it1(1)], 3);
    expect(v.marks).toEqual({});
  });

  it('分组顺序 决定/待办/要点/问题，空组不出现', () => {
    const g = groupItems([it1(1, { kind: 'question' }), it1(2, { kind: 'decision' }), it1(3, { kind: 'question' })]);
    expect(g.map((x) => [x.kind, x.items.length])).toEqual([
      ['decision', 1],
      ['question', 2],
    ]);
  });

  it('来源句：找得到的列出，找不到的计入 missing', () => {
    const lines: SourceLine[] = [{ id: 10, speaker: '对方 A', raw: 'hi', translated: '你好' }];
    const r = resolveSources(it1(1, { src_seg_ids: [10, 11, 12] }), lines);
    expect(r.found).toHaveLength(1);
    expect(r.missing).toBe(2);
  });
});

describe('minutes-panel 组件', () => {
  const lines: SourceLine[] = [
    { id: 10, speaker: '对方 A', raw: 'we ship friday', translated: '周五发版' },
    { id: 20, speaker: '我', raw: '好的', translated: null },
  ];

  it('空态：关闭 / 开启但还没有条目', () => {
    render(MinutesPanel, { props: { enabled: false } });
    expect(screen.getByTestId('minutes-disabled')).toHaveTextContent('纪要关着。需要时打开上面的开关。');
    cleanup();
    render(MinutesPanel, { props: { enabled: true } });
    expect(screen.getByTestId('minutes-empty')).toBeInTheDocument();
  });

  it('新增/更新/完成条目带文字标记，并统计“纪要 +N”', async () => {
    const base = [it1(1), it1(2), it1(3)];
    const { rerender } = render(MinutesPanel, { props: { items: base, round: 1, lines } });
    expect(screen.queryAllByTestId('minutes-mark')).toHaveLength(0);
    await rerender({
      items: [it1(1, { text: '改了' }), it1(2, { state: 'closed' }), it1(3), it1(4, { kind: 'decision' })],
      round: 2,
      lines,
    });
    const marks = Object.fromEntries(
      screen.getAllByTestId('minutes-item').map((el) => [el.getAttribute('data-id'), el.getAttribute('data-mark')]),
    );
    expect(marks).toEqual({ '1': 'updated', '2': 'done', '3': '', '4': 'new' });
    expect(screen.getAllByTestId('minutes-mark').map((m) => m.textContent?.trim()).sort()).toEqual(['刚完成', '已更新', '新'].sort());
    expect(screen.getByTestId('minutes-badge')).toHaveTextContent('纪要 +3');
  });

  it('点“出处”显示来源句、清除该条标记；来源丢失给提示', async () => {
    const { rerender } = render(MinutesPanel, { props: { items: [it1(1)], round: 1, lines } });
    await rerender({ items: [it1(1), it1(2, { src_seg_ids: [10, 99] })], round: 2, lines });
    const second = screen.getAllByTestId('minutes-item').find((e) => e.getAttribute('data-id') === '2') as HTMLElement;
    expect(second.getAttribute('data-mark')).toBe('new');
    const btn = screen.getAllByTestId('minutes-source')[1] as HTMLElement;
    expect(btn).toHaveTextContent('出处（2 句）');
    await fireEvent.click(btn);
    expect(screen.getByTestId('minutes-source-line')).toHaveTextContent('对方 A：周五发版');
    expect(screen.getByTestId('minutes-source-missing')).toHaveTextContent('还有 1 句');
    expect(second.getAttribute('data-mark')).toBe('');
    expect(screen.getByTestId('minutes-badge').textContent?.trim()).toBe('');
  });

  it('复制与导出走剪贴板/下载，内容是 Markdown', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    render(MinutesPanel, { props: { items: [it1(1, { text: '写文档' })], round: 1, lines } });
    await fireEvent.click(screen.getByTestId('minutes-copy'));
    expect(writeText).toHaveBeenCalledWith('# 会议纪要\n\n## 待办\n\n- [ ] 写文档\n');
    expect(await screen.findByText('已复制。')).toBeInTheDocument();
  });
});

describe('minutes-panel 语种不符提示（连续 3 句才提示，不自动切换）', () => {
  it('默认 N=3：前两句不提示，第三句提示一次，之后不重复', () => {
    expect(DEFAULT_MISMATCH_N).toBe(3);
    const g = new LangGuard('zh');
    expect(g.observe('let us ship it on friday')).toBe(false);
    expect(g.observe('the budget looks fine')).toBe(false);
    expect(g.observe('we need another review')).toBe(true);
    expect(g.observe('and one more sentence here')).toBe(false);
  });

  it('冷却：10 分钟内最多提示一次，期满后仍不符则再提示', () => {
    let now = 0;
    const g = new LangGuard('zh', 2, { clock: () => now });
    const en = (i: number) => `english sentence number ${i}`;
    expect(g.observe(en(1))).toBe(false);
    expect(g.observe(en(2))).toBe(true);
    g.observe('好的我们继续讨论下一项'); // 恢复一致，清掉 warned
    now = MISMATCH_COOLDOWN_MS - 1;
    expect(g.observe(en(3))).toBe(false);
    expect(g.observe(en(4))).toBe(false); // 达到 N 但仍在冷却内
    now = MISMATCH_COOLDOWN_MS;
    expect(g.observe(en(5))).toBe(true); // 冷却期满，连续不符仍在继续
  });

  it('忽略 30 分钟：期间不提示，期满后可提示；改语言取消忽略', () => {
    let now = 0;
    const g = new LangGuard('zh', 2, { clock: () => now });
    g.ignore();
    now = 5000;
    expect(g.observe('english sentence one')).toBe(false);
    expect(g.observe('english sentence two')).toBe(false);
    now = MISMATCH_IGNORE_MS - 1;
    expect(g.observe('english sentence three')).toBe(false);
    now = MISMATCH_IGNORE_MS;
    expect(g.observe('english sentence four')).toBe(true);

    const h = new LangGuard('zh', 2, { clock: () => now });
    h.ignore();
    h.setExpected('en');
    h.setExpected('zh');
    h.observe('english sentence one');
    expect(h.observe('english sentence two')).toBe(true);
  });

  it('中间出现一句符合预期语言就重新计数，恢复后可再次提示', () => {
    const g = new LangGuard('zh', 3);
    g.observe('good morning everyone here');
    g.observe('the budget looks fine');
    expect(g.observe('好的我们继续讨论下一项')).toBe(false);
    expect(g.observe('the budget looks fine')).toBe(false);
    expect(g.observe('another english sentence')).toBe(false);
    expect(g.observe('and a third english one')).toBe(true);
  });

  it('太短、纯数字符号的句子不计数也不打断', () => {
    const g = new LangGuard('en', 2);
    expect(g.observe('你好大家早上好')).toBe(false);
    expect(g.observe('ok')).toBe(false);
    expect(g.observe('12345 !!!')).toBe(false);
    expect(g.observe('今天我们讨论预算')).toBe(true);
  });

  it('改语言设置后按新语言重新计数；N 非法时回退默认；文字系判断', () => {
    const g = new LangGuard('en', 2);
    g.observe('你好大家早上好');
    g.setExpected('zh');
    expect(g.observe('你好大家早上好')).toBe(false);
    expect(new LangGuard('zh', Number.NaN).observe('a long english sentence')).toBe(false);
    expect(scriptOfLang('zh-CN')).toBe('cjk');
    expect(scriptOfLang('fr')).toBe('latin');
    expect(dominantScript('abc')).toBeNull();
    expect(dominantScript('こんにちは世界')).toBe('cjk');
  });

  it('提示组件：只在 visible 时出现，只提示、只有“去设置/知道了”，没有切换语言的按钮', async () => {
    const onDismiss = vi.fn();
    const onOpenSettings = vi.fn();
    const { rerender } = render(LangMismatchNotice, { props: { visible: false, onDismiss, onOpenSettings } });
    expect(screen.queryByTestId('lang-mismatch')).toBeNull();
    await rerender({ visible: true, onDismiss, onOpenSettings });
    expect(screen.getByTestId('lang-mismatch')).toHaveTextContent('不会自动切换');
    expect(screen.getAllByRole('button')).toHaveLength(2);
    await fireEvent.click(screen.getByTestId('lang-mismatch-dismiss'));
    expect(onDismiss).toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('lang-mismatch-settings'));
    expect(onOpenSettings).toHaveBeenCalled();
  });
});

describe('minutes-panel 组件：基线与会话切换', () => {
  it('先空挂载再收到带条目的首个快照：作基线，不标“新”、徽标为空', async () => {
    const { rerender } = render(MinutesPanel, { props: { items: [], round: 0 } });
    await rerender({ items: [it1(1), it1(2), it1(3)], round: 1 });
    expect(screen.getAllByTestId('minutes-item')).toHaveLength(3);
    expect(screen.queryAllByTestId('minutes-mark')).toHaveLength(0);
    expect(screen.getByTestId('minutes-badge').textContent?.trim()).toBe('');
    await rerender({ items: [it1(1), it1(2), it1(3), it1(4)], round: 2 });
    expect(screen.getByTestId('minutes-badge')).toHaveTextContent('纪要 +1');
  });

  it('切换会话后新会话从 round 1 起的快照不会被旧会话的轮次丢弃', async () => {
    const { rerender } = render(MinutesPanel, { props: { items: [it1(1)], round: 7, sessionId: 'a' } });
    expect(screen.getAllByTestId('minutes-item')).toHaveLength(1);
    await rerender({ items: [it1(5, { text: '新会话条目' })], round: 1, sessionId: 'b' });
    const rows = screen.getAllByTestId('minutes-item');
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveTextContent('新会话条目');
    expect(screen.queryAllByTestId('minutes-mark')).toHaveLength(0);
  });
});
