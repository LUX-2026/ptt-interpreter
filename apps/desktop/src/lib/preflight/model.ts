// 会前自检的展示映射（纯函数）：等级 → 颜色/形状/文字；每项的白话文案键。形状 + 文字 + 颜色三重编码。
import type { PreflightItem, PreflightLoopback } from '$lib/bindings';
import { tOr, t } from '$lib/i18n';

export type Level = 'ok' | 'warn' | 'bad' | 'unknown' | 'info';

export const LEVEL_VIEW: Record<Level, { glyph: string; tone: 'ok' | 'warn' | 'bad' | 'neutral' }> = {
  ok: { glyph: '✓', tone: 'ok' },
  warn: { glyph: '▲', tone: 'warn' },
  bad: { glyph: '✕', tone: 'bad' },
  unknown: { glyph: '?', tone: 'warn' },
  info: { glyph: 'ⓘ', tone: 'neutral' },
};

export function levelOf(i: PreflightItem): Level {
  return (['ok', 'warn', 'bad', 'unknown', 'info'] as const).find((l) => l === i.level) ?? 'unknown';
}

export function itemTitle(i: PreflightItem): string {
  return tOr(`preflight.${i.id}.title`, 'preflight.unknown_item');
}

/** 说明：优先 `preflight.<id>.<level>`，没有就用等级的通用句；探测到的设备名拼在后面。 */
export function itemText(i: PreflightItem): string {
  const base = tOr(`preflight.${i.id}.${i.level}`, `preflight.level.${levelOf(i)}` as 'preflight.level.ok');
  return i.detail ? `${base}（${i.detail}）` : base;
}

export function fixLabel(kind: string): string {
  return tOr(`preflight.fix.${kind}`, 'preflight.fix.hint');
}

/** 回环结果 → 一句话。 */
export function loopbackText(r: PreflightLoopback): string {
  return t(`preflight.loopback.${r.result}` as 'preflight.loopback.level');
}
