// N-832 页面套件：SelectField / HelpTip / SettingGroup / PageSection / SettingRow(help)
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import SelectField from './SelectField.svelte';
import HelpTip from './HelpTip.svelte';
import PageSection from './PageSection.svelte';
import SettingGroup from '../settings/SettingGroup.svelte';
import SettingRow from '../settings/SettingRow.svelte';
import { chooseOption, selectedLabel } from '../test/select';

afterEach(cleanup);
const body = createRawSnippet(() => ({ render: () => '<p data-testid="kid">内容</p>' }));

describe('SelectField', () => {
  it('仍是原生 <select>：testid/aria 落在 select 上，chooseOption 触发 change', async () => {
    const onchange = vi.fn();
    render(SelectField, {
      props: {
        value: 'a',
        'data-testid': 'sel',
        'aria-label': '模式',
        onchange,
        options: [
          { value: 'a', label: '甲' },
          { value: 'b', label: '乙' },
        ],
      },
    });
    const sel = screen.getByTestId('sel');
    expect(sel.tagName).toBe('SELECT');
    expect(screen.getByRole('combobox', { name: '模式' })).toBe(sel);
    expect(selectedLabel(sel)).toBe('甲');
    await chooseOption(sel, 'b');
    expect(onchange).toHaveBeenCalled();
    expect(selectedLabel(sel)).toBe('乙');
  });

  it('键盘行为由原生 select 承担：上下 / Home / End / Esc / Enter 不被组件拦截', async () => {
    render(SelectField, {
      props: {
        value: 'a',
        'aria-label': '模式',
        options: [
          { value: 'a', label: '甲' },
          { value: 'b', label: '乙' },
        ],
      },
    });
    const sel = screen.getByRole<HTMLSelectElement>('combobox', { name: '模式' });
    for (const key of ['ArrowDown', 'ArrowUp', 'Home', 'End', 'Escape', 'Enter']) {
      // dispatchEvent 返回 false = 被 preventDefault；原生 select 的走位/展开/收起不能被组件抢走。
      expect(await fireEvent.keyDown(sel, { key })).toBe(true);
    }
    expect(sel.value).toBe('a');
  });

  it('可访问性透传：aria-invalid / aria-describedby 落在 select 上；禁用真的禁用', () => {
    render(SelectField, {
      props: {
        value: 'a',
        'aria-label': '模式',
        'aria-invalid': 'true',
        'aria-describedby': 'mode-hint',
        disabled: true,
        options: [{ value: 'a', label: '甲' }],
      },
    });
    const sel = screen.getByRole('combobox', { name: '模式' });
    expect(sel.tagName).toBe('SELECT');
    expect(sel).toHaveAttribute('aria-invalid', 'true');
    expect(sel).toHaveAttribute('aria-describedby', 'mode-hint');
    expect(sel).toBeDisabled();
  });

  it('改选后焦点仍在控件上（原生下拉不丢焦点）', async () => {
    render(SelectField, {
      props: {
        value: 'a',
        'aria-label': '模式',
        options: [
          { value: 'a', label: '甲' },
          { value: 'b', label: '乙' },
        ],
      },
    });
    const sel = screen.getByRole<HTMLSelectElement>('combobox', { name: '模式' });
    sel.focus();
    expect(document.activeElement).toBe(sel);
    await fireEvent.change(sel, { target: { value: 'b' } });
    expect(sel.value).toBe('b');
    expect(document.activeElement).toBe(sel);
  });

  it('size 变体透传到 select 与外壳（仍是同一个组件）', () => {
    const { container } = render(SelectField, {
      props: { value: 'a', size: 'sm', 'aria-label': '模式', options: [{ value: 'a', label: '甲' }] },
    });
    expect(screen.getByRole('combobox', { name: '模式' })).toHaveAttribute('data-size', 'sm');
    expect(container.querySelector('[data-slot="native-select-wrapper"]')).toHaveAttribute('data-size', 'sm');
  });
});

describe('HelpTip', () => {
  it('问号按钮有读屏名；聚焦后出说明', async () => {
    render(HelpTip, { props: { text: '一句白话说明', label: '关于它' } });
    const b = screen.getByRole('button', { name: '关于它' });
    // 读屏：说明正文始终在 DOM 里，问号按钮（未展开时）用 aria-describedby 指向它（N-805）
    expect(b.getAttribute('aria-describedby')).toBe(screen.getByTestId('help-tip-text').id);
    b.focus();
    await fireEvent.focus(b);
    expect(await screen.findByTestId('help-tip-content', {}, { timeout: 2000 })).toHaveTextContent('一句白话说明');
    expect(screen.getByTestId('help-tip-text')).toHaveTextContent('一句白话说明');
  });
});

describe('PageSection / SettingGroup / SettingRow', () => {
  it('PageSection：h2 标题 + 说明 + 内容，区块以标题命名', () => {
    render(PageSection, { props: { title: '小节', description: '说明', id: 'sec', children: body } });
    expect(screen.getByRole('heading', { level: 2, name: '小节' })).toBeInTheDocument();
    expect(screen.getByRole('region', { name: '小节' })).toBeInTheDocument();
    expect(screen.getByTestId('kid')).toBeInTheDocument();
  });

  it('SettingGroup：卡片标题 + 子内容', () => {
    render(SettingGroup, { props: { title: '分组', testid: 'grp', children: body } });
    expect(screen.getByTestId('grp')).toHaveTextContent('分组');
    expect(screen.getByTestId('kid')).toBeInTheDocument();
  });

  it('SettingRow：testid/标题 id 不变；给 help 才出问号', () => {
    render(SettingRow, { props: { title: '标题', testid: 'set-x-y', help: '补充', children: body } });
    expect(screen.getByTestId('set-x-y')).toBeInTheDocument();
    expect(document.getElementById('lbl-set-x-y')).toHaveTextContent('标题');
    expect(screen.getByTestId('help-set-x-y')).toBeInTheDocument();
    cleanup();
    render(SettingRow, { props: { title: '标题', testid: 'set-x-z', children: body } });
    expect(screen.queryByTestId('help-set-x-z')).toBeNull();
  });
});
