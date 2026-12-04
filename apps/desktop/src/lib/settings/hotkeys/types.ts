// 热键设置的数据形状：镜像 crates/platform/src/hotkey_logic.rs（KeyCombo/SpecError/Conflict）与
// apps/desktop/src-tauri/src/meeting_ux.rs（HotkeyIssue）。命令 `hotkeys_check` 等已由 tauri-specta 生成到 bindings；
// 这里保留收窄过的类型（`detail` 是稳定标签），由 services.ts 把 bindings 的宽类型收窄后交给界面。

export interface KeyCombo {
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  cmd: boolean;
  /** 规范主键：`A`、`1`、`F5`、`Enter`、`Esc`、`Space`、`Up`… */
  key: string;
}

/** 对应 Rust `SpecError`（`spec_error_detail` 的稳定标签）。 */
export type SpecError =
  | 'empty'
  | 'no_key'
  | 'multiple_keys'
  | 'unknown_key'
  | 'no_modifier'
  | 'shift_only'
  | 'option_only';

export type HotkeyIssue =
  | { key: string; kind: 'invalid'; detail: SpecError }
  /** 与应用内另一个热键重复；detail 为对方的配置键名。 */
  | { key: string; kind: 'app'; detail: string }
  /** 撞系统/会议软件保留键；detail 为名称。 */
  | { key: string; kind: 'reserved'; detail: string };

/** 设置页可编辑的全局热键（`hotkeys.*`；send/discard 是面板内按键，不在此列）。顺序即界面顺序。 */
export const EDITABLE_HOTKEYS = [
  'hold',
  'cancel',
  'panic',
  'toggle_overlay',
  'scene_next',
  'toggle',
  'pause_listen',
  'unlock_overlay',
  'replay',
  'read_latest',
  'confirm_send',
  'confirm_discard',
  'confirm_retranslate',
  'speak_mode',
  'focus_overlay',
  'mute',
] as const;
export type HotkeyName = (typeof EDITABLE_HOTKEYS)[number];

/** 一行的键：`hotkeys.*` 的键名，或场景热键 `scene_<场景 id>`。 */
export type RowKey = string;

/** 场景热键行的前缀（`scene_next` 不算，它是 `hotkeys.scene_next`）。 */
export const SCENE_PREFIX = 'scene_';
export function isSceneRowKey(key: string): boolean {
  return key.startsWith(SCENE_PREFIX) && key !== 'scene_next';
}
export function sceneIdOf(key: string): string {
  return key.slice(SCENE_PREFIX.length);
}

/** 分组（UI设计 §16）：会中必备（核心三键） / 场景与常用语 / 高级（默认折叠）。 */
export const HOTKEY_GROUPS = {
  essential: ['hold', 'panic', 'toggle_overlay'],
  scenes: ['scene_next'],
  advanced: [
    'cancel',
    'toggle',
    'pause_listen',
    'unlock_overlay',
    'replay',
    'read_latest',
    'confirm_send',
    'confirm_discard',
    'confirm_retranslate',
    'speak_mode',
    'focus_overlay',
    'mute',
  ],
} as const satisfies Record<string, readonly HotkeyName[]>;

/** 核心三键：首屏只讲它们（UI设计 §16）。 */
export const CORE_HOTKEYS: readonly HotkeyName[] = ['hold', 'panic', 'toggle_overlay'];

/** 默认键位（spec/config.schema.json `hotkeys.*.default`）。 */
export const HOTKEY_DEFAULTS: Record<HotkeyName, string> = {
  hold: 'Ctrl+Alt+Return',
  toggle: 'Ctrl+Alt+T',
  toggle_overlay: 'Ctrl+Alt+S',
  pause_listen: 'Ctrl+Alt+P',
  unlock_overlay: 'Ctrl+Alt+L',
  confirm_send: 'Ctrl+Alt+Y',
  confirm_discard: 'Ctrl+Alt+N',
  confirm_retranslate: 'Ctrl+Alt+R',
  replay: 'Ctrl+Alt+Z',
  panic: 'Ctrl+Alt+X',
  read_latest: 'Ctrl+Alt+V',
  scene_next: 'Ctrl+Alt+G',
  cancel: 'Ctrl+Alt+C',
  speak_mode: 'Ctrl+Alt+M',
  focus_overlay: 'Ctrl+Alt+F',
  /** 默认空串=未设置（唯一允许空串的热键；⌃⌥M 已是 speak_mode）。 */
  mute: '',
};

/** 设置页“场景热键”行的数据（来自 `scene_list().user`；内置场景只读，不在此列）。 */
export interface SceneKeyRow {
  id: string;
  name: string;
  /** 已绑定的规格；未绑定为空串。 */
  hotkey: string;
}

/** 一次批量改动：键 → 新规格（场景行空串=清除绑定）。 */
export type HotkeyChanges = Record<RowKey, string>;
