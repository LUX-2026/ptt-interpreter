import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import AutoOverrideField from './AutoOverrideField.svelte';

afterEach(cleanup);

const opts = [
  { value: 'A', label: 'A 档' },
  { value: 'B', label: 'B 档' },
];

describe('AutoOverrideField', () => {
  it.each([null, undefined, 'auto'] as const)('覆盖值 %s 都当自动：显示自动值与原因，无徽标', (ov) => {
    render(AutoOverrideField, { label: '档位', autoValue: 'B', autoReason: '本机 16GB', options: opts, override: ov, onChange: vi.fn() });
    expect(screen.getByTestId('auto-field-note').textContent).toContain('自动选择：B 档');
    expect(screen.getByTestId('auto-field-tip-text').textContent).toContain('本机 16GB');
    expect(screen.queryByTestId('auto-field-badge')).toBeNull();
    expect(screen.queryByTestId('auto-field-restore')).toBeNull();
  });

  it('手动覆盖：显示“已手动设置”与恢复自动，点击回调 null', async () => {
    const onChange = vi.fn();
    render(AutoOverrideField, { label: '档位', autoValue: 'B', autoReason: 'r', options: opts, override: 'A', onChange });
    expect(screen.getByTestId('auto-field-badge').textContent).toContain('已手动设置');
    expect(screen.getByTestId('auto-field-note').textContent).toContain('恢复自动后将是：B 档');
    await fireEvent.click(screen.getByTestId('auto-field-restore'));
    expect(onChange).toHaveBeenCalledWith(null);
  });

  it('下拉选值回调该值；选“自动”回调 null', async () => {
    const onChange = vi.fn();
    render(AutoOverrideField, { label: '档位', autoValue: 'B', options: opts, override: 'A', onChange });
    const sel = screen.getByTestId('auto-field-select') as HTMLSelectElement;
    await fireEvent.change(sel, { target: { value: '1' } });
    expect(onChange).toHaveBeenLastCalledWith('B');
    await fireEvent.change(sel, { target: { value: '__auto__' } });
    expect(onChange).toHaveBeenLastCalledWith(null);
  });

  it('省略 options 且为布尔：开/关两态；false 也算手动', async () => {
    const onChange = vi.fn();
    render(AutoOverrideField, { label: '克隆', autoValue: true, override: false, onChange });
    expect(screen.getByTestId('auto-field-badge')).toBeInTheDocument();
    await fireEvent.change(screen.getByTestId('auto-field-select'), { target: { value: '0' } });
    expect(onChange).toHaveBeenCalledWith(true);
  });

  it('自动值未知：显示“由程序自动决定”；disabled 时控件不可用；键盘可达（原生 select/button）', () => {
    render(AutoOverrideField, { label: '档位', options: opts, override: 'A', onChange: vi.fn(), disabled: true });
    expect(screen.getByTestId('auto-field-select')).toBeDisabled();
    expect(screen.getByTestId('auto-field-restore')).toBeDisabled();
    expect(screen.getByLabelText('档位')).toBe(screen.getByTestId('auto-field-select'));
  });

  it('自动态下未知自动值显示兜底文案', () => {
    render(AutoOverrideField, { label: '档位', options: opts, override: null, onChange: vi.fn() });
    expect(screen.getByTestId('auto-field-note').textContent).toContain('由程序自动决定');
  });
});
