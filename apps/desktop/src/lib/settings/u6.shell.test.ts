// U6：隐藏 subtitle.mode 控件（W-03）、常用快捷键复用速查（B422，「快捷键」标签）。
// W-07 登录自启动已按 v3 主窗口 §4.11 从设置页移除（spec 明确不做开机自启）。
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import SettingsShell from './SettingsShell.svelte';
import { coreKeyRows } from './logic';

afterEach(cleanup);

const cfg = (over: Record<string, unknown> = {}) => ({
  preset: 'careful',
  lang: { peer: 'en', mine: 'zh' },
  subtitle: { font_size: 20, mode: 'overlay' },
  general: { autostart: false },
  llm: { tasks: { translate: { mode: 'cloud' } } },
  hotkeys: { hold: 'Ctrl+Alt+Return', toggle_overlay: 'Ctrl+Alt+S', pause_listen: 'Ctrl+Alt+P' },
  ...over,
});

describe('字幕样式（V2-10e，03 §4 D3）不再暴露（W-03 / N-1178）', () => {
  it('字幕标签不再出现“悬浮窗｜顶部字幕条”样式控件；首屏旧项 item-subtitle_style 也不再渲染', () => {
    render(SettingsShell, { props: { config: cfg(), tab: 'adv', section: 'subtitle' } });
    expect(screen.queryByTestId('item-subtitle_style')).toBeNull();
    expect(screen.queryByTestId('set-subtitle-style')).toBeNull();
  });
});

describe('B422 常用快捷键与会议页速查同源', () => {
  it('配置值用 ⌃⌥ 记法；后端给的有效键位显示串优先；读不到显示 —', () => {
    expect(coreKeyRows(cfg()).map((r) => r.value)).toEqual(['⌃⌥Return', '⌃⌥S', '⌃⌥P']);
    expect(coreKeyRows(cfg(), { hold: '⌃⌥K' })[0]?.value).toBe('⌃⌥K');
    expect(coreKeyRows(null).map((r) => r.value)).toEqual(['—', '—', '—']);
  });
});
