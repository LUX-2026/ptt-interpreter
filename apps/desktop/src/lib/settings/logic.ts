import { t, tOr, tf } from '$lib/i18n';
import { hotkeyRows } from '$lib/quick/hotkeys';
import { SUBTITLE_RANGES, TRANSLATE_RANGES } from './ranges';
import type {
  ConfigView,
  ImportOutcome,
  PresetChange,
  PresetId,
  PresetState,
} from './types';

export const PRESET_IDS: readonly PresetId[] = ['subtitle_only', 'listen_voice', 'careful', 'fast'];

/** 字幕大小范围（spec/config.schema.json subtitle.font_size；经生成表取，N-1283）。 */
export const FONT_SIZE_MIN = SUBTITLE_RANGES.fontSize.minimum;
export const FONT_SIZE_MAX = SUBTITLE_RANGES.fontSize.maximum;

/** 首屏“核心三键”：说话、显示/隐藏字幕、暂停旁听（键名见 schema hotkeys.*）。 */
export const CORE_KEYS = ['hold', 'toggle_overlay', 'pause_listen'] as const;

/** 预设提示里最多列几项差异（功能设计 §17）。 */
export const MAX_DIFF_LINES = 3;

/** 点分路径取值。 */
export function getPath(config: ConfigView | null | undefined, path: string): unknown {
  let cur: unknown = config;
  for (const k of path.split('.')) {
    if (cur === null || typeof cur !== 'object') return undefined;
    cur = (cur as Record<string, unknown>)[k];
  }
  return cur;
}

export function getString(config: ConfigView | null | undefined, path: string, fallback = ''): string {
  const v = getPath(config, path);
  return typeof v === 'string' ? v : fallback;
}

/** 当前预设；`preset` 缺失/未知一律按“自定义”。 */
export function currentPreset(config: ConfigView | null | undefined): PresetState {
  const v = getPath(config, 'preset');
  return typeof v === 'string' && (PRESET_IDS as readonly string[]).includes(v) ? (v as PresetId) : 'custom';
}

export type AiSource = 'cloud' | 'local' | 'both' | 'unknown';

/** AI 来源摘要：读翻译任务的模式（llm.tasks.translate.mode）。只读，修改在 AI 服务页。 */
export function aiSource(config: ConfigView | null | undefined): AiSource {
  switch (getPath(config, 'llm.tasks.translate.mode')) {
    case 'cloud':
      return 'cloud';
    case 'local':
      return 'local';
    case 'primary_fallback':
      return 'both';
    default:
      return 'unknown';
  }
}

export function aiSourceText(config: ConfigView | null | undefined): string {
  return t(`settings.ai.${aiSource(config)}` as const);
}

/** 核心三键摘要：[{id, label, value}]。 */
export function coreKeyRows(config: ConfigView | null | undefined, display?: Record<string, string> | null) {
  // B422：复用会议页速查的 `hotkeyRows`（同一套取值与 ⌃⌥ 显示），不再各写一份；读不到显示“—”。
  const rows = new Map(hotkeyRows(display, config).map((r) => [r.id, r.keys]));
  return CORE_KEYS.map((id) => ({
    id,
    label: t(`settings.corekey.${id}` as const),
    value: rows.get(id) ?? '—',
  }));
}

export function clampFontSize(n: number): number {
  if (!Number.isFinite(n)) return FONT_SIZE_MIN;
  return Math.min(FONT_SIZE_MAX, Math.max(FONT_SIZE_MIN, Math.round(n)));
}

/**
 * 自动上下文字符预算：每轮约 150 字，钳到 schema 的 100–4000。
 * 与 Rust `ptt_core::config::derive_context_chars` 同一条规则；存储值等于它即「自动」。
 */
export function deriveContextChars(turns: number): number {
  const n = Number.isFinite(turns) ? Math.round(turns) : 0;
  const { minimum, maximum } = TRANSLATE_RANGES.ctxMaxChars;
  return Math.min(maximum, Math.max(minimum, n * 150));
}

/** 取值的白话标签（找不到文案则原样显示）。 */
export function valueLabel(v: unknown): string {
  if (typeof v === 'boolean') return t(v ? 'settings.val.true' : 'settings.val.false');
  if (typeof v === 'string') return (tOrRaw(`settings.val.${v}`) ?? v);
  return v === null || v === undefined ? '—' : String(v);
}

function tOrRaw(key: string): string | undefined {
  const r = tOr(key, 'settings.val.unknown');
  return r === t('settings.val.unknown') ? undefined : r;
}

/** 一项差异的一行白话：`发送前确认：关 → 开`。 */
export function changeText(c: PresetChange): string {
  const label = tOrRaw(`settings.diff.${c.key}`) ?? c.key;
  return `${label}：${valueLabel(c.before)} → ${valueLabel(c.after)}`;
}

export interface PresetToast {
  /** 一句提示。 */
  message: string;
  /** 前 3 项差异。 */
  lines: string[];
  /** 超出显示的项数。 */
  more: number;
}

export function presetToast(id: PresetId, changes: PresetChange[]): PresetToast {
  const name = t(`settings.preset.${id}` as const);
  if (changes.length === 0) {
    return { message: tf('settings.preset.no_change', { name }), lines: [], more: 0 };
  }
  return {
    message: tf('settings.preset.toast', { name }),
    lines: changes.slice(0, MAX_DIFF_LINES).map(changeText),
    more: Math.max(0, changes.length - MAX_DIFF_LINES),
  };
}

/** 导入结果 → 成功时的提示行（失败走 issues 列表）。 */
export function importNotes(o: Extract<ImportOutcome, { kind: 'applied' }>): string[] {
  const notes = [t('settings.backup.import_ok')];
  if (o.migrated_from !== null) notes.push(t('settings.backup.import_migrated'));
  if (o.secrets_ignored) notes.push(t('settings.backup.import_secrets'));
  if (o.needs_key.length > 0) {
    notes.push(tf('settings.backup.import_needs_key', { names: o.needs_key.join('、') }));
  }
  return notes;
}

/** 异常 → 一句白话（后端的 not_ready 与其他错误都不暴露错误码）。 */
export function friendlyError(e: unknown, fallback: string): string {
  const detail = e instanceof Error ? e.message : typeof e === 'string' ? e : '';
  return detail.includes('not_ready') ? t('common.not_ready') : fallback;
}
