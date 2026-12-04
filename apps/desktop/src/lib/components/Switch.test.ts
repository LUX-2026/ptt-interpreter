// 开关开 / 关对比（2026-11-18 用户反馈）：
// 关态 = 浅灰轨道 + 浅色滑块；开态 = accent-primary 实心轨道 + 深色滑块（16.1:1）；
// onColor 传语义色时，滑块仍用 --on-accent-primary 保对比。
import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it } from 'vitest';
import Switch from './Switch.svelte';

afterEach(cleanup);

describe('Switch 开 / 关对比', () => {
  it('关：switch-track 轨道 + switch-thumb 滑块', () => {
    render(Switch, { label: '测试开关', checked: false });
    const el = screen.getByRole('switch', { name: '测试开关' });
    expect(el.getAttribute('style')).toContain('--switch-track');
    expect(el.getAttribute('style')).toContain('--panel-switch-thumb: var(--switch-thumb)');
    expect(el.className).toContain('bg-[var(--panel-switch-thumb)]');
  });

  it('开：accent-primary 实心轨道 + on-accent-primary 深色滑块', () => {
    render(Switch, { label: '测试开关', checked: true });
    const el = screen.getByRole('switch', { name: '测试开关' });
    expect(el.getAttribute('style')).toContain('--accent-primary');
    expect(el.getAttribute('style')).toContain('--panel-switch-thumb: var(--on-accent-primary)');
    expect(el.className).toContain('bg-[var(--panel-switch-thumb)]');
  });

  it('语义色轨道（如 --tr）滑块仍是 on-accent-primary', () => {
    render(Switch, { label: '测试开关', checked: true, onColor: 'var(--tr)' });
    const el = screen.getByRole('switch', { name: '测试开关' });
    expect(el.getAttribute('style')).toContain('background: var(--tr)');
    expect(el.getAttribute('style')).toContain('--panel-switch-thumb: var(--on-accent-primary)');
  });
});
