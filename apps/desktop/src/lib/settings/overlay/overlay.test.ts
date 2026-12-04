// 设置→字幕浮层（X-11/X-12）：读配置、共享隐藏、读屏播报、说话人样式；写失败回到原值并说一句白话。
import { describe, expect, it, vi } from 'vitest';
import { MediaFlag } from '$lib/a11y/mediaFlag.svelte';
import { announceSubtitles, hideWhenSharing, speakerStyle } from './logic';
import { SUBPAGES } from '../types';
import { parseRoute } from '$lib/quick/navigation';

describe('设置→字幕浮层：逻辑', () => {
  it('缺省值与 schema 一致；非法值回落缺省', () => {
    expect(hideWhenSharing(null)).toBe(false);
    expect(announceSubtitles(null)).toBe(true);
    expect(speakerStyle(null)).toBe('color+letter');
    expect(speakerStyle({ subtitle: { speaker_style: 'letter' } })).toBe('letter');
  });
  it('已登记为设置子页，旧深链落到高级设置 · 字幕外观分区（票 16）', () => {
    expect(SUBPAGES).toContain('overlay');
    expect(parseRoute('settings/overlay')).toEqual({ page: 'settings', sub: null, tab: 'adv', section: 'subtitle', session: null, subpage: null, focus: null });
  });
});

describe('MediaFlag：系统偏好随时变化（P3-v2-14-3）', () => {
  it('挂载时求值，change 事件后更新，dispose 后不再响应；没有 matchMedia 时恒为 false', () => {
    const listeners: ((e: { matches: boolean }) => void)[] = [];
    let matches = true;
    vi.stubGlobal('matchMedia', () => ({
      get matches() {
        return matches;
      },
      addEventListener: (_: string, cb: (e: { matches: boolean }) => void) => listeners.push(cb),
      removeEventListener: (_: string, cb: (e: { matches: boolean }) => void) => listeners.splice(listeners.indexOf(cb), 1),
    }));
    const f = new MediaFlag('(prefers-contrast: more)');
    expect(f.current).toBe(true);
    matches = false;
    listeners.forEach((l) => l({ matches: false }));
    expect(f.current).toBe(false);
    f.dispose();
    expect(listeners).toHaveLength(0);
    vi.unstubAllGlobals();
    vi.stubGlobal('matchMedia', undefined);
    expect(new MediaFlag('x').current).toBe(false);
    vi.unstubAllGlobals();
  });
});
