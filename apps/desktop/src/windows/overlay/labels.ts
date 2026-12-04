// 手柄条/解锁条的按钮文案：把 05 里带 `{key}` 的 tooltip 填上真实键位；没有键位（用户清空了该热键）时去掉末尾的“（…）”括注，
// 不留“（）”。键位显示串来自 `tray_state.hotkeys`（⌃⌥ 记法，后端给的有效键位）。
import { tf, type MessageKey } from '$lib/i18n';

export function withKey(key: MessageKey, hotkey: string | undefined | null): string {
  const text = tf(key, { key: hotkey ?? '' });
  return hotkey ? text : text.replace(/\s*（\s*[^（）]*?）\s*$/, '');
}
