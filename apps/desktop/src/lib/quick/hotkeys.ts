// 主窗口“热键速查”的数据：读真实键位（用户改键后同步），不再写死默认值。
// 优先级：tray_state.hotkeys（后端给的有效键位显示串，⌃⌥ 记法）> get_config 的 hotkeys.*（经 displayHotkey 转显示串）> 空（显示“未设置”）。
import type { MessageKey } from '$lib/i18n';
import { displayHotkey } from '$lib/settings/hotkeys/rules';

export interface HotkeyRow {
  /** `hotkeys.*` 键名。 */
  id: string;
  labelKey: MessageKey;
  /** 显示串；读不到为 null。 */
  keys: string | null;
}

/** 速查表里列的键：核心四个在前，其余是本期新增/常用的三个。 */
export const CHEAT_KEYS: { id: string; labelKey: MessageKey }[] = [
  { id: 'hold', labelKey: 'meeting.hotkey.hold' },
  { id: 'panic', labelKey: 'meeting.hotkey.panic' },
  { id: 'toggle_overlay', labelKey: 'meeting.hotkey.overlay' },
  { id: 'pause_listen', labelKey: 'meeting.hotkey.pause' },
  { id: 'scene_next', labelKey: 'meeting.hotkey.scene_next' },
  { id: 'cancel', labelKey: 'meeting.hotkey.cancel' },
  { id: 'replay', labelKey: 'meeting.hotkey.replay' },
];

export function hotkeyRows(display: Record<string, string> | null | undefined, config: Record<string, unknown> | null | undefined): HotkeyRow[] {
  const cfg = (config && typeof config === 'object' ? (config as { hotkeys?: unknown }).hotkeys : null) as Record<string, unknown> | null;
  return CHEAT_KEYS.map(({ id, labelKey }) => {
    const shown = display?.[id];
    if (typeof shown === 'string' && shown !== '') return { id, labelKey, keys: shown };
    const spec = cfg && typeof cfg === 'object' ? cfg[id] : null;
    return { id, labelKey, keys: typeof spec === 'string' && spec !== '' ? displayHotkey(spec) : null };
  });
}
