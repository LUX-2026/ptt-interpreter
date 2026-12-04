import { describe, expect, it } from 'vitest';
import { hotkeyRows } from './hotkeys';
import tray from '../../../../../tests/fixtures/quick/tray_state.meeting.json';

describe('热键速查读真实配置', () => {
  it('优先用后端给的有效键位显示串（样例 tray_state.hotkeys）', () => {
    const rows = hotkeyRows(tray.hotkeys, null);
    expect(rows.find((r) => r.id === 'hold')?.keys).toBe('⌃⌥Return');
    expect(rows.find((r) => r.id === 'scene_next')?.keys).toBe('⌃⌥G');
    expect(rows.find((r) => r.id === 'cancel')?.keys).toBe('⌃⌥C');
  });

  it('用户改键后同步：tray 不可用时用 get_config 的 hotkeys.* 转显示串', () => {
    const rows = hotkeyRows(null, { hotkeys: { hold: 'Ctrl+Alt+Space', panic: 'Ctrl+Shift+X' } });
    expect(rows.find((r) => r.id === 'hold')?.keys).toBe('⌃⌥Space');
    expect(rows.find((r) => r.id === 'panic')?.keys).toBe('⌃⇧X');
  });

  it('tray 与配置都有时以 tray 为准；都没有则为 null（界面显示“未设置”，不编造默认）', () => {
    const rows = hotkeyRows({ hold: '⌃⌥H' }, { hotkeys: { hold: 'Ctrl+Alt+Return' } });
    expect(rows.find((r) => r.id === 'hold')?.keys).toBe('⌃⌥H');
    expect(hotkeyRows(null, null).every((r) => r.keys === null)).toBe(true);
  });
});
