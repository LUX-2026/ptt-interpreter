// 热键规则：解析/规范化/录入为前端自有逻辑（同 crates/platform/src/hotkey_logic.rs 的解析规则）；
// 保留键、修饰键显示/朗读名、主键标签、是否拒绝仅 Option 由 `platform_caps.hotkey_rules` 下发，
// 前端不再按 macOS 写死（AGENTS.md 铁律 7）。保存前仍以后端命令 `hotkeys_check` 的结果为准
// （spec/ipc.md「设置子页」）。全局键清单与 apps/desktop/src-tauri/src/meeting_ux.rs 保持一致，
// 防漂移：hotkeys.settings.test.ts 会读取该 Rust 源文件逐条核对 GLOBAL_HOTKEYS。
import { isSceneRowKey, type HotkeyIssue, type KeyCombo, type SpecError } from './types';
import { activeHotkeyRules } from './rules-state.svelte';

/** 修饰键规则不通过（option_only/shift_only/no_modifier）时仍带上解析出的组合，供界面把旧键原样显示出来。 */
export type ParseResult = { ok: true; combo: KeyCombo } | { ok: false; error: SpecError; combo?: KeyCombo };

const MOD_GLYPHS = ['⌃', '⌥', '⇧', '⌘'];

function isFkey(k: string): boolean {
  const m = /^F(\d{1,3})$/.exec(k);
  const n = m?.[1] ? Number(m[1]) : NaN;
  return n >= 1 && n <= 20;
}

function canonicalKey(raw: string): string | null {
  const l = raw.toLowerCase();
  const named: Record<string, string> = {
    space: 'Space',
    spacebar: 'Space',
    enter: 'Enter',
    return: 'Enter',
    tab: 'Tab',
    esc: 'Esc',
    escape: 'Esc',
    backspace: 'Backspace',
    delete: 'Backspace',
    up: 'Up',
    arrowup: 'Up',
    down: 'Down',
    arrowdown: 'Down',
    left: 'Left',
    arrowleft: 'Left',
    right: 'Right',
    arrowright: 'Right',
  };
  const n = named[l];
  if (n) return n;
  const f = /^f(\d{1,3})$/.exec(l);
  if (f?.[1]) {
    const num = Number(f[1]);
    if (num >= 1 && num <= 20) return `F${num}`;
  }
  const chars = [...raw];
  if (chars.length === 1) {
    const ch = chars[0] ?? '';
    if (/^[A-Za-z0-9]$/.test(ch)) return ch.toUpperCase();
    if ('-=[];\',./`\\'.includes(ch)) return ch;
  }
  return null;
}

/** 解析 "Ctrl+Alt+Space"、"⌃⌥X"、"cmd+shift+f5" 等（规则同 Rust `parse_hotkey`）。 */
export function parseHotkey(spec: string): ParseResult {
  const s = spec.trim();
  if (s === '') return { ok: false, error: 'empty' };
  const combo: KeyCombo = { ctrl: false, alt: false, shift: false, cmd: false, key: '' };
  const tokens: string[] = [];
  for (const part of s.split('+')) {
    let buf = '';
    for (const ch of part.trim()) {
      if (MOD_GLYPHS.includes(ch)) {
        if (buf) tokens.push(buf);
        buf = '';
        tokens.push(ch);
      } else {
        buf += ch;
      }
    }
    if (buf) tokens.push(buf);
  }
  const keys: string[] = [];
  for (const t of tokens) {
    switch (t.toLowerCase()) {
      case 'ctrl':
      case 'control':
      case '⌃':
        combo.ctrl = true;
        break;
      case 'alt':
      case 'option':
      case 'opt':
      case '⌥':
        combo.alt = true;
        break;
      case 'shift':
      case '⇧':
        combo.shift = true;
        break;
      case 'cmd':
      case 'command':
      case 'meta':
      case 'super':
      case 'win':
      case '⌘':
        combo.cmd = true;
        break;
      default:
        keys.push(t);
    }
  }
  if (keys.length === 0) return { ok: false, error: 'no_key' };
  if (keys.length > 1) return { ok: false, error: 'multiple_keys' };
  const key = canonicalKey(keys[0] ?? '');
  if (key === null) return { ok: false, error: 'unknown_key' };
  combo.key = key;
  const fkey = isFkey(key);
  // 仅 Option 或 Option+Shift（无 Ctrl/Cmd）：macOS 15 起系统注册失败 -9868。是否拒绝由平台规则决定。
  if (combo.alt && !combo.ctrl && !combo.cmd && activeHotkeyRules().rejects_option_only) {
    return { ok: false, error: 'option_only', combo };
  }
  if (!(combo.ctrl || combo.alt || combo.cmd)) {
    if (combo.shift && !fkey) return { ok: false, error: 'shift_only', combo };
    if (!combo.shift && !fkey) return { ok: false, error: 'no_modifier', combo };
  }
  return { ok: true, combo };
}

/** 规范字符串：Ctrl+Alt+Shift+Cmd+Key（同 Rust `format_hotkey`）。 */
export function formatHotkey(c: KeyCombo): string {
  const p: string[] = [];
  if (c.ctrl) p.push('Ctrl');
  if (c.alt) p.push('Alt');
  if (c.shift) p.push('Shift');
  if (c.cmd) p.push('Cmd');
  p.push(c.key);
  return p.join('+');
}

/** 修饰键 token（按 ⌃⌥⇧⌘ 顺序，只含按下的）。`mode='glyph'` 优先用平台符号，缺符号用文字名。 */
function modifierTokens(c: { ctrl: boolean; alt: boolean; shift: boolean; cmd: boolean }, mode: 'glyph' | 'word'): string[] {
  const r = activeHotkeyRules();
  const pick = (glyph: string, word: string) => (mode === 'glyph' && glyph ? glyph : word);
  const out: string[] = [];
  if (c.ctrl) out.push(pick(r.glyphs.ctrl, r.words.ctrl));
  if (c.alt) out.push(pick(r.glyphs.alt, r.words.alt));
  if (c.shift) out.push(pick(r.glyphs.shift, r.words.shift));
  if (c.cmd) out.push(pick(r.glyphs.cmd, r.words.cmd));
  return out;
}

/** 有平台符号时直接连写（⌃⌥K）；纯文字时用 '+' 分隔（Ctrl+Alt+K）。 */
function usesGlyphMode(): boolean {
  const r = activeHotkeyRules();
  return [r.glyphs.ctrl, r.glyphs.alt, r.glyphs.shift, r.glyphs.cmd].some((g) => g !== '');
}

function joinModifiers(tokens: string[]): string {
  return tokens.join(usesGlyphMode() ? '' : '+');
}

/** 界面显示：平台符号 + 主键标签（macOS `⌃⌥Return`；无符号平台 `Ctrl+Alt+Return`）。 */
export function formatHotkeyGlyphs(c: KeyCombo): string {
  const r = activeHotkeyRules();
  const mods = joinModifiers(modifierTokens(c, 'glyph'));
  const sep = mods && !usesGlyphMode() ? '+' : '';
  return mods + sep + (r.key_labels[c.key] ?? c.key);
}

/** 规格字符串 → 显示串；不合法则原样返回。 */
export function displayHotkey(spec: string): string {
  const r = parseHotkey(spec);
  return r.combo ? formatHotkeyGlyphs(r.combo) : spec;
}

export function sameCombo(a: KeyCombo, b: KeyCombo): boolean {
  return (
    a.ctrl === b.ctrl &&
    a.alt === b.alt &&
    a.shift === b.shift &&
    a.cmd === b.cmd &&
    a.key.toLowerCase() === b.key.toLowerCase()
  );
}

/** 两个规格是否是同一个组合（含写法不同，如 Return/Enter）。 */
export function sameSpec(a: string, b: string): boolean {
  const pa = parseHotkey(a);
  const pb = parseHotkey(b);
  return pa.ok && pb.ok && sameCombo(pa.combo, pb.combo);
}

/**
 * 参与冲突检测的全局热键（同 Rust `GLOBAL_HOTKEYS`，顺序一致）。
 * `phrase_1…6` 是固定的常用语键位（⌃⌥1…⌃⌥6），无配置键，列入只为让其它键撞上它们时能报冲突。
 */
export const GLOBAL_HOTKEYS: readonly (readonly [string, string])[] = [
  ['phrase_1', 'Ctrl+Alt+1'],
  ['phrase_2', 'Ctrl+Alt+2'],
  ['phrase_3', 'Ctrl+Alt+3'],
  ['phrase_4', 'Ctrl+Alt+4'],
  ['phrase_5', 'Ctrl+Alt+5'],
  ['phrase_6', 'Ctrl+Alt+6'],
  ['hold', 'Ctrl+Alt+Return'],
  ['toggle', 'Ctrl+Alt+T'],
  ['toggle_overlay', 'Ctrl+Alt+S'],
  ['pause_listen', 'Ctrl+Alt+P'],
  ['unlock_overlay', 'Ctrl+Alt+L'],
  ['confirm_send', 'Ctrl+Alt+Y'],
  ['confirm_discard', 'Ctrl+Alt+N'],
  ['confirm_retranslate', 'Ctrl+Alt+R'],
  ['replay', 'Ctrl+Alt+Z'],
  ['panic', 'Ctrl+Alt+X'],
  ['read_latest', 'Ctrl+Alt+V'],
  ['scene_next', 'Ctrl+Alt+G'],
  ['speak_mode', 'Ctrl+Alt+M'],
    ['focus_overlay', 'Ctrl+Alt+F'],
  ['cancel', 'Ctrl+Alt+C'],
  // V2 G02：发言静音键；默认空串=未设置（唯一允许空串的热键），空串不参与冲突检测。
  ['mute', ''],
];

/** `hotkeys.mute` 为空串=未设置（同 Rust `is_unset_hotkey`）。 */
export function isUnsetHotkey(name: string, spec: string): boolean {
  return name === 'mute' && spec === '';
}

/** 整套热键校验（规则同 Rust `check_hotkey_config`）。`values` 缺的键用默认值。 */
export function checkHotkeyConfig(values: Record<string, string | undefined>): HotkeyIssue[] {
  const parsed: [string, KeyCombo][] = [];
  const issues: HotkeyIssue[] = [];
  // 场景热键（`scene_<id>`，不含 `scene_next`）与全局键一起参与冲突检测（同 Rust `scene_hotkeys`）；空串=未绑定，不计。
  const sceneEntries = Object.entries(values)
    .filter((e): e is [string, string] => isSceneRowKey(e[0]) && !!e[1])
    .map(([k, v]): [string, string] => [k, v]);
  const named: [string, string][] = [
    ...GLOBAL_HOTKEYS.map(([name, def]): [string, string] => [name, values[name] ?? def]).filter(
      ([name, spec]) => !isUnsetHotkey(name, spec),
    ),
    ...sceneEntries,
  ];
  for (const [name, spec] of named) {
    const r = parseHotkey(spec);
    if (r.ok) parsed.push([name, r.combo]);
    else issues.push({ key: name, kind: 'invalid', detail: r.error });
  }
  for (const [name, combo] of parsed) {
    for (const [other, oc] of parsed) {
      if (other !== name && sameCombo(combo, oc)) issues.push({ key: name, kind: 'app', detail: other });
    }
    for (const { spec, why } of activeHotkeyRules().reserved) {
      const r = parseHotkey(spec);
      if (r.ok && sameCombo(combo, r.combo)) issues.push({ key: name, kind: 'reserved', detail: why });
    }
  }
  return issues;
}

/** 录入：浏览器键盘事件的最小字段（便于测试）。 */
export interface KeyEventLike {
  code: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
}

export type RecordResult =
  | { kind: 'pending' }
  | { kind: 'cancel' }
  /** 单独 Delete / Backspace：清除（场景行=取消绑定；其余=恢复默认）。 */
  | { kind: 'clear' }
  | { kind: 'unsupported' }
  | { kind: 'combo'; spec: string };

const MODIFIER_CODES = /^(Control|Alt|Shift|Meta)(Left|Right)$/;
const PUNCT_CODES: Record<string, string> = {
  Minus: '-',
  Equal: '=',
  BracketLeft: '[',
  BracketRight: ']',
  Semicolon: ';',
  Quote: "'",
  Comma: ',',
  Period: '.',
  Slash: '/',
  Backquote: '`',
  Backslash: '\\',
  Space: 'Space',
  Enter: 'Enter',
  NumpadEnter: 'Enter',
  Tab: 'Tab',
  Backspace: 'Backspace',
  Delete: 'Backspace',
  ArrowUp: 'Up',
  ArrowDown: 'Down',
  ArrowLeft: 'Left',
  ArrowRight: 'Right',
};

/** 键盘事件 → 主键；用 `code`（按物理键位），因为 Option 组合下 `key` 会变成特殊字符。 */
export function codeToKey(code: string): string | null {
  const letter = /^Key([A-Z])$/.exec(code);
  if (letter?.[1]) return letter[1];
  const digit = /^Digit(\d)$/.exec(code);
  if (digit?.[1]) return digit[1];
  if (/^F\d{1,2}$/.test(code) && isFkey(code)) return code;
  if (code === 'Escape') return 'Esc';
  return PUNCT_CODES[code] ?? null;
}

/** 录入中按住的修饰键（平台记法），以及仅凭这些修饰键就已经能确定的问题（实时提示用）。 */
export function liveModifiers(ev: Pick<KeyEventLike, 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey'>): {
  glyphs: string;
  warn: 'option_only' | 'shift_only' | null;
} {
  const r = activeHotkeyRules();
  const tokens = modifierTokens(
    { ctrl: ev.ctrlKey, alt: ev.altKey, shift: ev.shiftKey, cmd: ev.metaKey },
    'glyph',
  );
  const glyphs = joinModifiers(tokens);
  let warn: 'option_only' | 'shift_only' | null = null;
  if (r.rejects_option_only && ev.altKey && !ev.ctrlKey && !ev.metaKey) warn = 'option_only';
  else if (ev.shiftKey && !ev.ctrlKey && !ev.altKey && !ev.metaKey) warn = 'shift_only';
  return { glyphs, warn };
}

/** VoiceOver 友好的全称：`Ctrl+Alt+G` → `Control Option G`。不合法返回空串。 */
export function spokenHotkey(spec: string): string {
  const c = parseHotkey(spec).combo;
  if (!c) return '';
  const r = activeHotkeyRules();
  return [...modifierTokens(c, 'word'), r.spoken_keys[c.key] ?? c.key].join(' ');
}

/** 规格 → 键帽序列（每个修饰键一个，主键最后）：`Ctrl+Alt+G` → `['⌃','⌥','G']`；不合法返回 []。 */
export function keycaps(spec: string): string[] {
  const r = parseHotkey(spec).combo;
  if (!r) return [];
  return [...modifierTokens(r, 'glyph'), activeHotkeyRules().key_labels[r.key] ?? r.key];
}

/**
 * 录入一次按键。只按下修饰键 → pending（继续等）；单独 Esc → 取消录入；
 * 其余映射成规范规格串（不保证合法，调用方再走 `checkHotkeyConfig`）。
 */
export function recordCombo(ev: KeyEventLike): RecordResult {
  if (MODIFIER_CODES.test(ev.code)) return { kind: 'pending' };
  const hasMod = ev.ctrlKey || ev.altKey || ev.shiftKey || ev.metaKey;
  if (ev.code === 'Escape' && !hasMod) return { kind: 'cancel' };
  if ((ev.code === 'Backspace' || ev.code === 'Delete') && !hasMod) return { kind: 'clear' };
  const key = codeToKey(ev.code);
  if (key === null) return { kind: 'unsupported' };
  return {
    kind: 'combo',
    spec: formatHotkey({ ctrl: ev.ctrlKey, alt: ev.altKey, shift: ev.shiftKey, cmd: ev.metaKey, key }),
  };
}
