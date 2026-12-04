import { getPath } from '../logic';
import type { ConfigView } from '../types';
import type { AutoDevices, TierLetter } from './types';

/** 档位覆盖：`auto` / 缺省 / null 都是自动；只有 A/B/C 才是手动。 */
export function tierOverride(config: ConfigView | null): TierLetter | null {
  const v = getPath(config, 'perf.tier_override');
  return v === 'A' || v === 'B' || v === 'C' ? v : null;
}

/** 启动时实际探测到的档位（`device.detected_tier`）；`auto`、缺省或非法值 = 尚未探测。 */
export function detectedTier(config: ConfigView | null): TierLetter | null {
  const v = getPath(config, 'device.detected_tier');
  return v === 'A' || v === 'B' || v === 'C' ? v : null;
}

/** 恢复自动：只清档位覆盖（写 `auto`），不动其他设置；与“恢复推荐设置”（保留覆盖）是两个动作。 */
export const tierRestorePatch = (): Record<string, unknown> => ({ perf: { tier_override: 'auto' } });

export const PERF_KEYS = ['diarization', 'denoise', 'draft_asr'] as const;
export type PerfKey = (typeof PERF_KEYS)[number];

/** `tier_defaults.<档>.<键>`；缺失返回 undefined。 */
export function tierDefault(config: ConfigView | null, tier: TierLetter, key: PerfKey): boolean | string | undefined {
  const v = getPath(config, `tier_defaults.${tier}.${key}`);
  return typeof v === 'boolean' || typeof v === 'string' ? v : undefined;
}

export function perfValue(config: ConfigView | null, key: PerfKey): boolean | string | undefined {
  const v = getPath(config, `perf.${key}`);
  return typeof v === 'boolean' || typeof v === 'string' ? v : undefined;
}

/** 生效档位：手动覆盖优先，否则取自动判到的档位；都没有则未知（null）。 */
export function effectiveTier(config: ConfigView | null, auto: TierLetter | null): TierLetter | null {
  return tierOverride(config) ?? auto;
}

/** 该项与所在档的推荐值不同 = “已手动设置”；相同则视为按档（override=null）。 */
export function perfOverride(config: ConfigView | null, tier: TierLetter | null, key: PerfKey): boolean | string | null {
  if (!tier) return null;
  const cur = perfValue(config, key);
  const def = tierDefault(config, tier, key);
  if (cur === undefined || def === undefined || cur === def) return null;
  return cur;
}

/** 单项恢复按档 / 手动设值（next=null 即写回该档推荐值）。 */
export function perfPatch(config: ConfigView | null, tier: TierLetter, key: PerfKey, next: boolean | string | null): Record<string, unknown> | null {
  const value = next === null ? tierDefault(config, tier, key) : next;
  return value === undefined ? null : { perf: { [key]: value } };
}

/** 旁听输出设备覆盖：null/空串 = 自动。 */
export function ttsOutOverride(config: ConfigView | null): string | null {
  const v = getPath(config, 'devices.tts_out');
  return typeof v === 'string' && v !== '' ? v : null;
}

/** 恢复自动：名称置回 null、UID 清空（两者一起，避免 UID 残留继续优先）。 */
export const ttsOutRestorePatch = (): Record<string, unknown> => ({ devices: { tts_out: null, tts_out_uid: '' } });

/** 旁听输出下拉项（值 = 设备名，与配置 `devices.tts_out` 一致）；当前覆盖的设备不在列表里（拔掉了）也补上，保证下拉能显示。 */
export function deviceOptions(devices: AutoDevices | null, current: string | null): { value: string; label: string }[] {
  const list = (devices?.outputs ?? []).map((d) => ({ value: d.name, label: d.name }));
  if (current !== null && !list.some((o) => o.value === current)) list.push({ value: current, label: current });
  return list;
}

/** 手动选定设备：名称与 UID 一起写（UID 优先匹配，避免同名设备串台）；设备不在列表里则只写名称并清掉旧 UID。 */
export function ttsOutPatch(devices: AutoDevices | null, name: string): Record<string, unknown> {
  const uid = devices?.outputs.find((d) => d.name === name)?.uid ?? '';
  return { devices: { tts_out: name, tts_out_uid: uid } };
}

/** 被拒设备的一行白话说明。 */
export const rejectedLine = (r: { name: string; reason: string }): string => `${r.name}：${r.reason}`;

/** 事件里的后端就是配置的主后端 = 已经回到主后端（含自动恢复），不再显示“已临时切到”。 */
export function isOnPrimary(config: ConfigView | null, backend: string): boolean {
  const p = getPath(config, 'llm.tasks.translate.primary');
  return typeof p === 'string' && p === backend;
}

/** schema `minutes.session_token_cap` 默认值；等于默认即“自动”。 */
export const TOKEN_CAP_DEFAULT = 200000;
export const TOKEN_CAP_CHOICES = [100000, 500000, 1000000, 2000000] as const;

export function tokenCap(config: ConfigView | null): number {
  const v = getPath(config, 'minutes.session_token_cap');
  return typeof v === 'number' ? v : TOKEN_CAP_DEFAULT;
}

export function tokenCapOverride(config: ConfigView | null): number | null {
  const v = tokenCap(config);
  return v === TOKEN_CAP_DEFAULT ? null : v;
}

export const formatTokens = (n: number): string => (n >= 10000 ? `${n / 10000} 万` : String(n));

/** 选项里补上当前值（可能是用户在配置文件里手写的非预设值），保证下拉能显示。 */
export function capOptions(current: number | null): { value: number; label: string }[] {
  const list: number[] = [...TOKEN_CAP_CHOICES];
  if (current !== null && !list.includes(current)) list.push(current);
  return list.sort((a, b) => a - b).map((v) => ({ value: v, label: formatTokens(v) }));
}
