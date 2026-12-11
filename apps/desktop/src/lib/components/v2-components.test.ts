// V2-1B 新组件：状态 / 键盘 / aria；StatusPill 读 PillState；reduced-motion / prefers-contrast 静态守卫。真实组件，不 mock 组件本身。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import StatusPill from './StatusPill.svelte';
import ErrorCard from './ErrorCard.svelte';
import NoticeStack from './NoticeStack.svelte';
import Tabs from './Tabs.svelte';
import PipelineProgress from './PipelineProgress.svelte';
import LevelMeter from './LevelMeter.svelte';
import InlineConfirm from './InlineConfirm.svelte';
import { derivePill } from '$lib/pill/pill';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const ok = { micReady: true, micPerm: 'granted', driver: 'ok', llm: 'ok', passthrough: 'on' } as const;

describe('StatusPill（读 PillState）', () => {
  it('data-k / 文案；待命有 data-style=dashed，其余没有', () => {
    const { unmount } = render(StatusPill, { props: { state: derivePill({ ...ok }) } });
    const el = screen.getByTestId('status-pill');
    expect(el).toHaveAttribute('data-k', 'standby');
    expect(el).toHaveAttribute('data-style', 'dashed');
    expect(el).toHaveTextContent('同传箱待命（说话后确认）');
    unmount();
    render(StatusPill, { props: { state: derivePill({ ...ok, voicedRecent: true }) } });
    const o = screen.getByTestId('status-pill');
    expect(o).toHaveAttribute('data-k', 'orig');
    expect(o).not.toHaveAttribute('data-style');
    expect(o).toHaveAttribute('role', 'status');
  });

  it('「· 翻译开」后缀：翻译开才有；窄宽用 short 且不带后缀', () => {
    const { unmount } = render(StatusPill, { props: { state: derivePill({ ...ok, voicedRecent: true, speakMode: 'auto' }) } });
    expect(screen.getByTestId('status-pill')).toHaveTextContent('同传箱正送出：原声 · 翻译开');
    unmount();
    const r = render(StatusPill, { props: { state: derivePill({ ...ok, voicedRecent: true, speakMode: 'auto' }), narrow: true } });
    expect(screen.getByTestId('status-pill')).toHaveTextContent('同传箱·原声');
    expect(screen.getByTestId('status-pill')).not.toHaveTextContent('翻译开');
    r.unmount();
    render(StatusPill, { props: { state: derivePill({ ...ok, voicedRecent: true, speakMode: 'off' }) } });
    expect(screen.getByTestId('status-pill')).not.toHaveTextContent('翻译开');
  });

  it('准备中转圈；不传 state 仍走旧模型（data-status，旧调用方不变）', () => {
    const { unmount } = render(StatusPill, { props: { state: derivePill({ ...ok, preparing: { done: 1, total: 4 } }) } });
    expect(screen.getByTestId('status-pill-spinner')).toBeInTheDocument();
    unmount();
    render(StatusPill, { props: {} });
    expect(screen.getByTestId('status-pill')).toHaveAttribute('data-status');
  });
});

describe('ErrorCard', () => {
  it('bad/warn 为 role=alert，info 为 status；按钮 ≤3、至多 1 个主按钮', () => {
    const run = vi.fn();
    const { unmount } = render(ErrorCard, {
      props: {
        title: '标题',
        desc: '说明',
        actions: [
          { label: 'A', kind: 'primary', run },
          { label: 'B', kind: 'primary', run },
          { label: 'C', run },
          { label: 'D', run },
        ],
      },
    });
    expect(screen.getByRole('alert')).toBeInTheDocument();
    const btns = screen.getAllByTestId('error-card-action');
    expect(btns).toHaveLength(3);
    expect(btns.filter((b) => b.getAttribute('data-kind') === 'primary')).toHaveLength(1);
    unmount();
    render(ErrorCard, { props: { title: 'x', tone: 'info' } });
    expect(screen.getByRole('status')).toBeInTheDocument();
  });

  it('按钮 run 返回 Promise 时 pending：禁用并 aria-busy，完成后恢复；✕ 调 onclose', async () => {
    let done: () => void = () => {};
    const run = vi.fn(() => new Promise<void>((r) => (done = r)));
    const onclose = vi.fn();
    render(ErrorCard, { props: { title: 't', actions: [{ label: '重试', kind: 'primary', run }], onclose } });
    const b = screen.getByTestId('error-card-action');
    await fireEvent.click(b);
    expect(run).toHaveBeenCalledTimes(1);
    expect(b).toBeDisabled();
    expect(b).toHaveAttribute('aria-busy', 'true');
    await fireEvent.click(b);
    expect(run).toHaveBeenCalledTimes(1);
    done();
    await waitFor(() => expect(b).not.toBeDisabled());
    await fireEvent.click(screen.getByTestId('error-card-close'));
    expect(onclose).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('error-card-close')).toHaveAttribute('aria-label', '关闭');
  });
});

describe('NoticeStack', () => {
  const items = [
    { id: 'p', kind: 'perf' as const, text: '性能' },
    { id: 'e', kind: 'error' as const, text: '出错', actions: [{ label: 'a', run: () => {} }, { label: 'b', run: () => {} }, { label: 'c', run: () => {} }] },
    { id: 'd', kind: 'degrade' as const, text: '降级' },
  ];

  it('只显示 1 条（优先级 错误>降级>…），其余折叠成 +N，按钮 ≤2', async () => {
    render(NoticeStack, { props: { items, moreLabel: (n: number) => `还有 ${n} 条` } });
    expect(screen.getAllByTestId('notice')).toHaveLength(1);
    expect(screen.getByTestId('notice')).toHaveAttribute('data-kind', 'error');
    expect(screen.getAllByTestId('error-card-action')).toHaveLength(2);
    const more = screen.getByTestId('notice-more');
    expect(more).toHaveTextContent('+2');
    expect(more).toHaveAttribute('aria-label', '还有 2 条');
    expect(more).toHaveAttribute('aria-expanded', 'false');
    await fireEvent.click(more);
    expect(screen.getAllByTestId('notice-extra').map((e) => e.getAttribute('data-kind'))).toEqual(['degrade', 'perf']);
    expect(more).toHaveAttribute('aria-expanded', 'true');
  });

  it('ttl 到点调 ondismiss；无 ttl（错误）不自动消失；空栈不渲染条目', () => {
    vi.useFakeTimers();
    const ondismiss = vi.fn();
    render(NoticeStack, { props: { items: [{ id: 'w', kind: 'degrade', text: 'w', ttl: 8000 }, { id: 'e', kind: 'error', text: 'e' }], ondismiss } });
    vi.advanceTimersByTime(7900);
    expect(ondismiss).not.toHaveBeenCalled();
    vi.advanceTimersByTime(200);
    expect(ondismiss).toHaveBeenCalledTimes(1);
    expect(ondismiss).toHaveBeenCalledWith('w');
    cleanup();
    render(NoticeStack, { props: { items: [] } });
    expect(screen.queryByTestId('notice')).toBeNull();
  });
});

describe('Tabs（ARIA APG）', () => {
  const tabs = [
    { id: 'a', label: '翻译' },
    { id: 'b', label: '发言' },
    { id: 'c', label: '声音' },
    { id: 'd', label: '字幕' },
    { id: 'e', label: '快捷键' },
    { id: 'f', label: '高级' },
  ];
  const panel = createRawSnippet<[string]>((active) => ({ render: () => `<p data-testid="panel-body">面板 ${active()}</p>` }));

  it('结构：6 个 tab，仅选中者 tabindex=0，aria-selected 唯一，tabpanel 关联', () => {
    render(Tabs, { props: { tabs, value: 'a', label: '设置分类', children: panel } });
    const list = screen.getByRole('tablist', { name: '设置分类' });
    const els = screen.getAllByRole('tab');
    expect(list).toBeInTheDocument();
    expect(els).toHaveLength(6);
    expect(els.filter((e) => e.getAttribute('tabindex') === '0')).toHaveLength(1);
    expect(els.filter((e) => e.getAttribute('aria-selected') === 'true')).toHaveLength(1);
    const p = screen.getByRole('tabpanel');
    expect(p).toHaveAttribute('tabindex', '0');
    expect(p.getAttribute('aria-labelledby')).toBe(els[0]!.id);
    expect(els[0]!.getAttribute('aria-controls')).toBe(p.id);
    expect(screen.getByTestId('panel-body')).toHaveTextContent('面板 a');
  });

  it('→×6 回到起点；←循环；End 到最后；Home 到第一；切换后焦点仍在标签；↑↓ 不处理', async () => {
    const onchange = vi.fn();
    render(Tabs, { props: { tabs, value: 'a', label: 'x', onchange, children: panel } });
    const sel = () => screen.getAllByRole('tab').find((e) => e.getAttribute('aria-selected') === 'true')!;
    sel().focus();
    for (let i = 0; i < 6; i++) await fireEvent.keyDown(document.activeElement!, { key: 'ArrowRight' });
    expect(sel()).toHaveTextContent('翻译');
    expect(document.activeElement).toBe(sel());
    await fireEvent.keyDown(document.activeElement!, { key: 'ArrowLeft' });
    expect(sel()).toHaveTextContent('高级');
    await fireEvent.keyDown(document.activeElement!, { key: 'Home' });
    expect(sel()).toHaveTextContent('翻译');
    await fireEvent.keyDown(document.activeElement!, { key: 'End' });
    expect(sel()).toHaveTextContent('高级');
    const n = onchange.mock.calls.length;
    await fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' });
    expect(onchange.mock.calls.length).toBe(n);
    expect(document.activeElement).toBe(sel());
    expect(screen.getByRole('tabpanel').getAttribute('aria-labelledby')).toBe(sel().id);
  });

  it('点击激活；方向键跳过 disabled', async () => {
    const onchange = vi.fn();
    render(Tabs, {
      props: { tabs: [{ id: 'a', label: 'A' }, { id: 'b', label: 'B', disabled: true }, { id: 'c', label: 'C' }], value: 'a', label: 'x', onchange },
    });
    screen.getByRole('tab', { name: 'A' }).focus();
    await fireEvent.keyDown(document.activeElement!, { key: 'ArrowRight' });
    expect(onchange).toHaveBeenLastCalledWith('c');
    await fireEvent.click(screen.getByRole('tab', { name: 'A' }));
    expect(onchange).toHaveBeenLastCalledWith('a');
  });
});

describe('PipelineProgress', () => {
  const stages = (states: string[]) => states.map((s, i) => ({ id: `s${i}`, label: `节点${i + 1}`, state: s as never, detail: 'd' }));

  it('5 节点：进行中有 aria-current=step；通过/失败带形状字符', () => {
    render(PipelineProgress, { props: { stages: stages(['pass', 'running', 'pending', 'pending', 'pending']), summary: '正在测：节点2（2/5）' } });
    expect(screen.getAllByRole('listitem')).toHaveLength(5);
    expect(screen.getByTestId('stage-s1')).toHaveAttribute('aria-current', 'step');
    expect(screen.getByTestId('stage-s0')).toHaveTextContent('✓');
    expect(screen.getByTestId('pipeline-summary')).toHaveTextContent('正在测：节点2（2/5）');
  });

  it('结果态 compact：只有警告/失败/未确认着色并可点，通过的不逐个打勾', async () => {
    const onselect = vi.fn();
    render(PipelineProgress, { props: { stages: stages(['pass', 'warn', 'fail', 'unverified', 'pass']), compact: true, onselect } });
    expect(screen.getByTestId('stage-s0')).not.toHaveTextContent('✓');
    expect(screen.getByTestId('stage-s2')).toHaveTextContent('✕');
    await fireEvent.click(screen.getByTestId('stage-s2'));
    expect(onselect).toHaveBeenCalledWith('s2');
    expect(screen.getByTestId('stage-s0').tagName).toBe('SPAN');
  });

  it('没有阶段数据：整条不渲染（不做假进度）', () => {
    render(PipelineProgress, { props: { stages: [] } });
    expect(screen.queryByTestId('pipeline-progress')).toBeNull();
  });
});

describe('LevelMeter', () => {
  it('有真实数据：role=meter、valuenow、读数；越界夹紧', () => {
    const { unmount } = render(LevelMeter, { props: { level: 0.42, label: '送出电平', readout: '底噪 −62 dBFS' } });
    const m = screen.getByRole('meter', { name: '送出电平' });
    expect(m).toHaveAttribute('aria-valuenow', '42');
    expect(m).toHaveAttribute('aria-valuetext', '底噪 −62 dBFS');
    expect(screen.getByTestId('level-readout')).toHaveTextContent('底噪 −62 dBFS');
    unmount();
    render(LevelMeter, { props: { level: 3, label: 'x' } });
    expect(screen.getByRole('meter')).toHaveAttribute('aria-valuenow', '100');
  });

  it('无数据（null/undefined/NaN）：整条不渲染，不占位', () => {
    for (const level of [null, undefined, Number.NaN]) {
      const { unmount } = render(LevelMeter, { props: { level, label: 'x' } });
      expect(screen.queryByTestId('level-meter')).toBeNull();
      unmount();
    }
  });
});

describe('InlineConfirm', () => {
  it('确认 / 取消 / Esc 取消；无模态（role=group）', async () => {
    const onconfirm = vi.fn();
    const oncancel = vi.fn();
    render(InlineConfirm, { props: { prompt: '放弃这段录音？', confirmLabel: '放弃', onconfirm, oncancel } });
    expect(screen.getByRole('group', { name: '放弃这段录音？' })).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).toBeNull();
    await fireEvent.click(screen.getByTestId('inline-confirm-ok'));
    expect(onconfirm).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('inline-confirm-cancel')).toHaveTextContent('取消');
    await fireEvent.keyDown(screen.getByTestId('inline-confirm'), { key: 'Escape' });
    expect(oncancel).toHaveBeenCalledTimes(1);
  });

  it('默认（非 danger）：初始焦点落在确认按钮', async () => {
    render(InlineConfirm, { props: { prompt: 'p', confirmLabel: '好', onconfirm: vi.fn(), oncancel: vi.fn() } });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('inline-confirm-ok')));
  });

  it('danger：初始焦点落在取消；requireText 必须原样输入才可确认', async () => {
    const onconfirm = vi.fn();
    const { unmount } = render(InlineConfirm, { props: { prompt: 'p', confirmLabel: '删', danger: true, onconfirm, oncancel: () => {} } });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('inline-confirm-cancel')));
    unmount();
    render(InlineConfirm, { props: { prompt: '输入“清除”确认', confirmLabel: '清除所选', requireText: '清除', onconfirm, oncancel: () => {} } });    const ok = screen.getByTestId('inline-confirm-ok');
    expect(ok).toBeDisabled();
    await fireEvent.input(screen.getByTestId('inline-confirm-input'), { target: { value: '清' } });
    expect(ok).toBeDisabled();
    await fireEvent.input(screen.getByTestId('inline-confirm-input'), { target: { value: '清除' } });
    expect(ok).not.toBeDisabled();
    await fireEvent.click(ok);
    expect(onconfirm).toHaveBeenCalledTimes(1);
  });
});

describe('prefers-reduced-motion / prefers-contrast：新组件的动画与边框都有对应样式', () => {
  const raws = import.meta.glob('./{StatusPill,ErrorCard,PipelineProgress,LevelMeter}.svelte', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;
  it('带动画的组件都声明 reduced-motion 退化', () => {
    for (const [p, src] of Object.entries(raws)) {
      if (/animation:|transition:/.test(src)) expect(src, p).toContain('@media (prefers-reduced-motion: reduce)');
    }
  });
  it('有边框的卡/节点/条在 prefers-contrast: more 下加粗', () => {
    for (const f of ['./ErrorCard.svelte', './PipelineProgress.svelte', './LevelMeter.svelte']) {
      expect(raws[f], f).toContain('@media (prefers-contrast: more)');
    }
  });
});
