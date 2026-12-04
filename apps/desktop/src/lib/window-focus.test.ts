// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';
import capRaw from '../../src-tauri/capabilities/default.json?raw';
import mountRaw from '../windows/mount.ts?raw';
import { installFocusGuard, isTextEntry } from './window-focus';

function mk(html: string) {
  document.body.innerHTML = html;
}
const el = (id: string) => document.getElementById(id) as HTMLElement;

describe('键盘焦点守卫（N-160）', () => {
  it('只对可输入元素生效', () => {
    mk('<input id="a" type="text"><input id="b" type="checkbox"><input id="c" disabled><button id="d">x</button><textarea id="e"></textarea>');
    expect(isTextEntry(el('a'))).toBe(true);
    expect(isTextEntry(el('b'))).toBe(false);
    expect(isTextEntry(el('c'))).toBe(false);
    expect(isTextEntry(el('d'))).toBe(false);
    expect(isTextEntry(el('e'))).toBe(true);
  });

  it('文档无焦点时点输入框请求原生窗口焦点；有焦点时不请求；卸载后不再请求', () => {
    mk('<input id="a" type="text">');
    const req = vi.fn();
    const off = installFocusGuard(req, document);
    const has = vi.spyOn(document, 'hasFocus');
    has.mockReturnValue(false);
    el('a').dispatchEvent(new Event('pointerdown', { bubbles: true }));
    expect(req).toHaveBeenCalledTimes(1);
    has.mockReturnValue(true);
    el('a').dispatchEvent(new Event('pointerdown', { bubbles: true }));
    expect(req).toHaveBeenCalledTimes(1);
    off();
    has.mockReturnValue(false);
    el('a').dispatchEvent(new Event('pointerdown', { bubbles: true }));
    expect(req).toHaveBeenCalledTimes(1);
    has.mockRestore();
  });

  it('请求失败（非 Tauri 环境）不抛错', () => {
    mk('<input id="a" type="text">');
    const off = installFocusGuard(() => Promise.reject(new Error('no tauri')), document);
    vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    expect(() => el('a').dispatchEvent(new Event('focusin', { bubbles: true }))).not.toThrow();
    off();
  });

  it('capability 授予 set-focus，且所有窗口入口经 mountApp 安装守卫', () => {
    const cap = JSON.parse(capRaw);
    expect(cap.permissions).toContain('core:window:allow-set-focus');
    expect(mountRaw).toContain('installFocusGuard()');
  });
});
