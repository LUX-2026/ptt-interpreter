// 热键设置页的纯函数（可单测，不依赖 Svelte）。
import { t, tOr, tf } from '$lib/i18n';
import { friendlyMessage } from '$lib/privacy/logic';
import { checkHotkeyConfig, displayHotkey, sameSpec } from './rules';
import {
  HOTKEY_DEFAULTS,
  isSceneRowKey,
  sceneIdOf,
  type HotkeyIssue,
  type HotkeyName,
  type RowKey,
  type SceneKeyRow,
} from './types';

/** 把键名（含 `scene_<id>`）翻成人话的函数。 */
export type NameOf = (key: string) => string;

/** 功能名（含固定的快捷短语键位）。 */
export function hotkeyLabel(name: string, scenes: readonly SceneKeyRow[] = []): string {
  if (isSceneRowKey(name)) {
    const hit = scenes.find((s) => s.id === sceneIdOf(name));
    return hit ? tf('settings.hotkeys.name.scene_item', { name: hit.name }) : t('settings.hotkeys.name.unknown');
  }
  return tOr(`settings.hotkeys.name.${name}`, 'settings.hotkeys.name.unknown');
}

/** 一条问题 → 一句白话（无错误码、无技术词）。 */
export function issueText(issue: HotkeyIssue, nameOf: NameOf = (k) => hotkeyLabel(k)): string {
  switch (issue.kind) {
    case 'invalid':
      return tOr(`settings.hotkeys.invalid.${issue.detail}`, 'settings.hotkeys.invalid.unknown_key');
    case 'app':
      return tf('settings.hotkeys.conflict_app', { name: nameOf(issue.detail) });
    case 'reserved':
      return tf('settings.hotkeys.conflict_reserved', { name: issue.detail });
  }
}

/** 这条问题是不是“旧的仅 Option 键”（升级前保存的，新版 Mac 上无效）。 */
export function isLegacyOptionOnly(issues: readonly HotkeyIssue[]): boolean {
  return issues.some((i) => i.kind === 'invalid' && i.detail === 'option_only');
}

/** 后端 `E_HOTKEY_CONFLICT` 的 detail 原因标签（见 spec/ipc.md、`meeting_ux::preflight_hotkeys`）。 */
const CONFLICT_REASONS = [
  'option_only',
  'no_modifier',
  'shift_only',
  'empty',
  'no_key',
  'multiple_keys',
  'unknown_key',
  'app',
  'reserved',
  'refused',
  'invalid',
  'register_failed',
] as const;
export type ConflictReason = (typeof CONFLICT_REASONS)[number];

/**
 * 解析 `E_HOTKEY_CONFLICT`：命令路径 `hotkey:<键名>:<原因>`；异步事件路径 `hotkey:<键名>`（无原因）。
 * 不是这个错误码、或格式不对，返回 null（调用方按普通错误处理）。
 */
export function parseConflictError(err: unknown): { key: string; reason: ConflictReason | null } | null {
  const dto = (err as { dto?: { code?: string; detail?: string | null } } | null)?.dto ?? (err as { code?: string; detail?: string | null } | null);
  if (!dto || dto.code !== 'E_HOTKEY_CONFLICT' || typeof dto.detail !== 'string') return null;
  const m = /^hotkey:(.+)$/.exec(dto.detail);
  const rest = m?.[1];
  if (!rest) return null;
  const cut = rest.lastIndexOf(':');
  if (cut > 0) {
    const tail = rest.slice(cut + 1);
    if ((CONFLICT_REASONS as readonly string[]).includes(tail)) return { key: rest.slice(0, cut), reason: tail as ConflictReason };
  }
  return { key: rest, reason: null };
}

/** 后端给的拒绝原因 → 白话（含“已被『X』使用 / 系统保留 / 规格非法 / 只用 Option”）。 */
export function reasonText(reason: ConflictReason | null): string {
  switch (reason) {
    case 'option_only':
    case 'no_modifier':
    case 'shift_only':
    case 'empty':
    case 'no_key':
    case 'multiple_keys':
    case 'unknown_key':
      return t(`settings.hotkeys.invalid.${reason}`);
    case 'app':
      return t('settings.hotkeys.reason.app');
    case 'reserved':
      return t('settings.hotkeys.reason.reserved');
    case 'invalid':
      return t('settings.hotkeys.reason.invalid');
    case 'refused':
    case 'register_failed':
      return t('settings.hotkeys.reason.refused');
    case null:
      return t('settings.hotkeys.reason.unknown');
  }
}

/** 保存失败的一句话：是热键冲突就讲原因，否则走通用友好文案。 */
export function saveFailureText(err: unknown): string {
  const c = parseConflictError(err);
  return c ? reasonText(c.reason) : friendlyMessage(err);
}

/** 当前取值（缺的用默认值）；场景键按原样带上（空串=未绑定）。 */
export function effectiveValues(values: Partial<Record<string, string>>): Record<string, string> {
  const out: Record<string, string> = { ...HOTKEY_DEFAULTS };
  for (const [k, v] of Object.entries(values)) {
    if (v) out[k] = v;
    else if (isSceneRowKey(k)) out[k] = '';
  }
  return out;
}

/** 某个键当前的问题（只含它自己那一侧）。 */
export function issuesFor(values: Partial<Record<string, string>>, name: RowKey): HotkeyIssue[] {
  return checkHotkeyConfig(effectiveValues(values)).filter((i) => i.key === name);
}

export type TryResult = { ok: true; spec: string } | { ok: false; issues: HotkeyIssue[] };

/** 本地规则试一个候选：有任何问题就不写入（红字提示，换一个）。后端 `hotkeys_check` 的结果优先于它。 */
export function tryAssign(values: Partial<Record<string, string>>, name: RowKey, spec: string): TryResult {
  const issues = issuesFor({ ...values, [name]: spec }, name);
  return issues.length === 0 ? { ok: true, spec } : { ok: false, issues };
}

/** 该行的默认规格：`hotkeys.*` 为默认键位，场景行为空（未绑定）。 */
export function defaultSpec(name: RowKey): string {
  return isSceneRowKey(name) ? '' : (HOTKEY_DEFAULTS[name as HotkeyName] ?? '');
}

export function isDefault(values: Partial<Record<string, string>>, name: RowKey): boolean {
  const v = values[name];
  const d = defaultSpec(name);
  if (d === '') return !v;
  return v === undefined || sameSpec(v, d);
}

/** 录入弹层里的“常用组合”候选（S13）：都是不与系统/默认键冲突的 ⌃⌥+字母/空格组合。 */
export const COMMON_COMBOS: readonly string[] = [
  'Ctrl+Alt+Space',
  'Ctrl+Alt+K',
  'Ctrl+Alt+J',
  'Ctrl+Alt+M',
  'Ctrl+Alt+D',
  'Ctrl+Alt+H',
];

/** 给某行推荐的常用组合：去掉已被任何行占用的（含自己当前的）与本地规则不通过的，最多 `limit` 个。 */
export function commonCombos(values: Partial<Record<string, string>>, name: RowKey, limit = 4): string[] {
  const used = Object.values(effectiveValues(values)).filter(Boolean);
  return COMMON_COMBOS.filter((c) => !used.some((u) => sameSpec(u, c)) && tryAssign(values, name, c).ok).slice(0, limit);
}

/** 显示用：⌃⌥X 形式；场景行未绑定显示空串。 */
export function shownKey(values: Partial<Record<string, string>>, name: RowKey): string {
  const spec = values[name] ?? defaultSpec(name);
  return spec ? displayHotkey(spec) : '';
}

/** [测试] 的结果文案：收到 ✓；没收到 → 可能被其他应用占用或被安全键盘输入拦截。 */
export function testResultText(received: boolean): string {
  return received ? t('settings.hotkeys.test_ok') : t('settings.hotkeys.test_lost');
}

/**
 * 保存前的判定：后端 `hotkeys_check` 为准，与本地镜像不一致时听后端的；后端不可用（未就绪/出错）才退回本地规则。
 * 只看这个键自己那一侧的问题（对方那侧会在它自己的行上标出）。
 */
export async function verdict(
  values: Partial<Record<string, string>>,
  name: RowKey,
  spec: string,
  check?: (map: Record<string, string>) => Promise<HotkeyIssue[]>,
): Promise<HotkeyIssue[]> {
  if (check) {
    try {
      return (await check({ [name]: spec })).filter((i) => i.key === name);
    } catch {
      /* 后端不可用：退回本地规则 */
    }
  }
  const r = tryAssign(values, name, spec);
  return r.ok ? [] : r.issues;
}
