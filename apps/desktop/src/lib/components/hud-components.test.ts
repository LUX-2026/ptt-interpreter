// 批 1 基础组件：状态 / 键盘 / aria（05 册 5.3、5.4）。真实组件 + FakeHudDriver，不 mock 组件本身。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import Pause from '@lucide/svelte/icons/pause';
import IconButton from './hud/IconButton.svelte';
import Segmented from './hud/Segmented.svelte';
import Slider from './hud/Slider.svelte';
import PopoverHarness from './PopoverHarness.test.svelte';
import TextField from './TextField.svelte';
import TextArea from './TextArea.svelte';
import Switch from './Switch.svelte';
import HudSurface from './HudSurface.svelte';
import ListRow from './ListRow.svelte';
import Kbd from './Kbd.svelte';
import { FakeHudDriver, setHudDriver } from '$lib/window/hud';

let fake: FakeHudDriver;
let restore: () => void;
beforeEach(() => {
  fake = new FakeHudDriver();
  restore = setHudDriver(fake);
});
afterEach(() => {
  cleanup();
  restore();
});

const text = (s: string) => createRawSnippet(() => ({ render: () => `<span>${s}</span>` }));

describe('IconButton', () => {
  it('label 同时是 aria-label；点击触发；pressed 映射 aria-pressed；HUD 皮肤带 variant 标记', async () => {
    const onclick = vi.fn();
    render(IconButton, { props: { icon: Pause, label: '暂停', pressed: true, onclick } });
    const b = screen.getByRole('button', { name: '暂停' });
    expect(b).toHaveAttribute('aria-pressed', 'true');
    expect(b).toHaveAttribute('data-variant', 'hud');
    await fireEvent.click(b);
    expect(onclick).toHaveBeenCalledTimes(1);
  });
  it('不传 pressed 就不是开关；badge 为圆点且对读屏隐藏', () => {
    render(IconButton, { props: { icon: Pause, label: '设置', badge: true } });
    expect(screen.getByRole('button', { name: '设置' })).not.toHaveAttribute('aria-pressed');
    expect(screen.getByTestId('icon-button-badge')).toHaveAttribute('aria-hidden', 'true');
  });
  it('键盘聚焦显示 tooltip（内容 = label）', async () => {
    render(IconButton, { props: { icon: Pause, label: '暂停' } });
    await fireEvent.focus(screen.getByRole('button', { name: '暂停' }));
    await waitFor(() => expect(screen.getByTestId('tooltip')).toHaveTextContent('暂停'));
  });
  it('disabled 映射到原生 disabled（浏览器不会派发点击）', () => {
    render(IconButton, { props: { icon: Pause, label: '暂停', disabled: true } });
    expect(screen.getByRole('button', { name: '暂停' })).toBeDisabled();
  });
});

describe('Segmented', () => {
  const options = [
    { value: 'both', label: '原文+译文' },
    { value: 'tr', label: '仅译文' },
    { value: 'raw', label: '仅原文' },
  ];
  it('点选切换并回调；再点已选项不会取消', async () => {
    const onchange = vi.fn();
    render(Segmented, { props: { value: 'both', options, label: '显示内容', onchange } });
    expect(screen.getByRole('group', { name: '显示内容' })).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('segmented-tr'));
    expect(onchange).toHaveBeenCalledWith('tr');
    expect(screen.getByTestId('segmented-tr')).toHaveAttribute('data-state', 'on');
    await fireEvent.click(screen.getByTestId('segmented-tr'));
    expect(screen.getByTestId('segmented-tr')).toHaveAttribute('data-state', 'on');
    expect(onchange).toHaveBeenCalledTimes(1);
  });
});

describe('Slider', () => {
  it('thumb 是 role=slider，带名称、数值与格式化文本；方向键 ±step、PageUp ±10% 量程、Home/End', async () => {
    const onchange = vi.fn();
    render(Slider, { props: { value: 80, min: 50, max: 100, step: 1, label: '透明度', format: (v: number) => `${v}%`, onchange } });
    const th = screen.getByRole('slider', { name: '透明度' });
    expect(th).toHaveAttribute('aria-valuenow', '80');
    expect(th).toHaveAttribute('aria-valuetext', '80%');
    expect(screen.getByTestId('slider-value')).toHaveTextContent('80%');
    th.focus();
    await fireEvent.keyDown(th, { key: 'ArrowRight' });
    await waitFor(() => expect(th).toHaveAttribute('aria-valuenow', '81'));
    await fireEvent.keyDown(th, { key: 'ArrowLeft' });
    await waitFor(() => expect(th).toHaveAttribute('aria-valuenow', '80'));
    await fireEvent.keyDown(th, { key: 'Home' });
    await waitFor(() => expect(th).toHaveAttribute('aria-valuenow', '50'));
    await fireEvent.keyDown(th, { key: 'End' });
    await waitFor(() => expect(th).toHaveAttribute('aria-valuenow', '100'));
    expect(onchange).toHaveBeenCalled();
  });
  it('PageDown 减 10% 量程（05 册：PageUp/Down ±10%）', async () => {
    render(Slider, { props: { value: 100, min: 0, max: 100, step: 1, label: '字号' } });
    const th = screen.getByRole('slider', { name: '字号' });
    th.focus();
    await fireEvent.keyDown(th, { key: 'PageDown' });
    await waitFor(() => expect(th).toHaveAttribute('aria-valuenow', '90'));
  });
});

describe('Popover', () => {
  it('点触发打开；Esc 关闭并把焦点还给触发按钮', async () => {
    render(PopoverHarness);
    const trg = screen.getByRole('button', { name: '显示设置' });
    trg.focus(); // 真实点击会先聚焦按钮
    await fireEvent.click(trg);
    await waitFor(() => expect(screen.getByTestId('popover')).toBeInTheDocument());
    expect(screen.getByRole('dialog', { name: '显示设置' })).toBeInTheDocument();
    await fireEvent.keyDown(screen.getByTestId('popover'), { key: 'Escape' });
    await waitFor(() => expect(screen.queryByTestId('popover')).toBeNull());
    await waitFor(() => expect(trg).toHaveFocus());
  });
});

describe('TextField / TextArea', () => {
  it('label 关联控件；错误态 aria-invalid + 文字（不只靠颜色）', () => {
    render(TextField, { props: { label: '名称', error: '不能为空' } });
    const input = screen.getByLabelText('名称');
    expect(input).toHaveAttribute('aria-invalid', 'true');
    expect(screen.getByRole('alert')).toHaveTextContent('不能为空');
  });
  it('hudKey：pointerdown 取键；取键失败走 onFail（可进兜底）', async () => {
    const onFail = vi.fn();
    fake.keyResult = { key: false, reason: 'timeout' };
    render(TextArea, { props: { label: '键入', hudKey: { label: 'overlay', onFail } } });
    const ta = screen.getByLabelText('键入');
    expect(ta).toHaveAttribute('data-wants-key');
    await fireEvent.pointerDown(ta);
    await waitFor(() => expect(onFail).toHaveBeenCalledWith('timeout'));
    expect(fake.calls[0]).toEqual({ op: 'requestKey', arg: 'overlay' });
  });
  it('没给 hudKey 就不取键、没有 data-wants-key 的申请', async () => {
    render(TextField, { props: { label: '名称' } });
    await fireEvent.pointerDown(screen.getByLabelText('名称'));
    expect(fake.count('requestKey')).toBe(0);
  });
  it('TextArea 给 maxlength 显示计数', async () => {
    render(TextArea, { props: { label: '备注', value: '你好', maxlength: 10 } });
    expect(screen.getByTestId('text-area-count')).toHaveTextContent('2/10');
  });
});

describe('Switch（bits-ui）', () => {
  it('非受控：点击翻转并回调', async () => {
    const onchange = vi.fn();
    render(Switch, { props: { label: '开关', onchange } });
    const sw = screen.getByRole('switch', { name: '开关' });
    expect(sw).toHaveAttribute('aria-checked', 'false');
    await fireEvent.click(sw);
    expect(sw).toHaveAttribute('aria-checked', 'true');
    expect(onchange).toHaveBeenCalledWith(true);
  });
  it('受控：点击只通知，父组件不回写则停在原位', async () => {
    const onchange = vi.fn();
    render(Switch, { props: { label: '开关', checked: false, controlled: true, onchange } });
    const sw = screen.getByRole('switch', { name: '开关' });
    await fireEvent.click(sw);
    expect(onchange).toHaveBeenCalledWith(true);
    expect(sw).toHaveAttribute('aria-checked', 'false');
  });
  it('键盘空格可切换', async () => {
    render(Switch, { props: { label: '开关' } });
    const sw = screen.getByRole('switch', { name: '开关' });
    sw.focus();
    await fireEvent.keyDown(sw, { key: ' ' });
    await fireEvent.keyUp(sw, { key: ' ' });
    await waitFor(() => expect(sw).toHaveAttribute('aria-checked', 'true'));
  });
});

describe('HudSurface / ListRow / Kbd', () => {
  it('HudSurface：opacity 只覆盖背景 alpha（并夹到 0–1）；pill 为胶囊', () => {
    render(HudSurface, { props: { opacity: 0.7, pill: true, children: text('x') } });
    const el = screen.getByTestId('hud-surface');
    expect(el.getAttribute('style')).toContain('rgba(12, 18, 20, 0.7)');
    expect(el).toHaveClass('hud-pill');
  });
  it('ListRow：无 onclick 是 div；有 onclick 整行是按钮', async () => {
    const onclick = vi.fn();
    const { unmount } = render(ListRow, { props: { title: '透明度', description: '字幕背景' } });
    expect(screen.getByTestId('list-row').tagName).toBe('DIV');
    unmount();
    render(ListRow, { props: { title: '透明度', onclick } });
    await fireEvent.click(screen.getByRole('button', { name: /透明度/ }));
    expect(onclick).toHaveBeenCalled();
  });
  it('Kbd 渲染 kbd 元素', () => {
    render(Kbd, { props: { children: text('⌃⌥S') } });
    expect(screen.getByTestId('kbd').tagName).toBe('KBD');
  });
});

describe('TextArea hudKey 参数更新（N-833 复核）', () => {
  it('hudKey 参数变化不重建 action：data-wants-key 保持、新 label 生效', async () => {
    const { rerender } = render(TextArea, { props: { label: '键入', hudKey: { label: 'a' } } });
    const ta = screen.getByLabelText('键入');
    expect(ta).toHaveAttribute('data-wants-key');
    await rerender({ label: '键入', hudKey: { label: 'b' } });
    expect(ta).toHaveAttribute('data-wants-key');
    await fireEvent.pointerDown(ta);
    await waitFor(() => expect(fake.calls.some((c) => c.op === 'requestKey' && c.arg === 'b')).toBe(true));
  });
  it('卸载后移除 data-wants-key', async () => {
    const { unmount } = render(TextArea, { props: { label: '键入', hudKey: 'overlay' } });
    const ta = screen.getByLabelText('键入');
    expect(ta).toHaveAttribute('data-wants-key');
    unmount();
    expect(ta).not.toHaveAttribute('data-wants-key');
  });
});
