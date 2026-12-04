// 票 76③：三条一次性提示（关窗 / 自动出字幕 / 引导关窗）都必须带同一条恢复入口，
// 否则用户看到「它还在菜单栏」却不知道入口在哪。
import { describe, expect, it } from 'vitest';
import zh from './zh-CN.json';

const RECOVERY = '点菜单栏图标或 ⌃⌥L';

const HINTS = [
  ['关窗提示', 'close_hint.text'],
  ['自动出字幕提示', 'overlay.auto_caption_hint'],
  ['引导关窗提示', 'wizard.done.close_hint'],
] as const;

describe('一次性提示文案都有恢复入口', () => {
  it('三条文案都含「点菜单栏图标或 ⌃⌥L」且只出现一次', () => {
    for (const [name, key] of HINTS) {
      const text = (zh as Record<string, string>)[key] ?? '';
      expect(text, `${name} 缺文案`).toBeTruthy();
      expect(text, `${name} 缺恢复入口`).toContain(RECOVERY);
      expect(text.split(RECOVERY)).toHaveLength(2);
    }
  });
});
