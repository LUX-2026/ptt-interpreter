// 原声直通（spec/audio-pipeline.md §14）的纯展示逻辑：状态 → 文案键/色调。不做平台判断，不碰 IPC。
import type { MessageKey } from '$lib/i18n';

export type PassMode = 'auto' | 'on' | 'off';
export type PassTone = 'ok' | 'speak' | 'warn' | 'neutral';

/** 与后端 `passthrough_state` 事件 data 同形（bindings 的 PassthroughStateData）。 */
export interface PassView {
  state: string;
  reason: string | null;
}

export const PASS_OFF: PassView = { state: 'off', reason: null };

export function modeOf(cfg: unknown): PassMode {
  const v = (cfg as { speak?: { passthrough?: unknown } } | null)?.speak?.passthrough;
  return v === 'on' || v === 'off' ? v : 'auto';
}

export function stateLabelKey(v: PassView): MessageKey {
  switch (v.state) {
    case 'passing':
      return 'passthrough.state.passing';
    case 'translating':
      return 'passthrough.state.translating';
    case 'paused':
      return 'passthrough.state.paused';
    default:
      return 'passthrough.state.off';
  }
}

const KNOWN_REASONS = new Set(['live', 'muted', 'panic', 'speaker_output', 'self_loop', 'rehearsal', 'no_vmic', 'no_mic', 'config_off']);

/** 暂停/关闭原因的白话键；没有原因或未知原因返回 null（不显示括号）。 */
export function reasonKey(v: PassView): MessageKey | null {
  return v.reason && KNOWN_REASONS.has(v.reason) ? (`passthrough.reason.${v.reason}` as MessageKey) : null;
}

export function toneOf(v: PassView): PassTone {
  switch (v.state) {
    case 'passing':
      return 'ok';
    case 'translating':
      return 'speak';
    case 'paused':
      return 'warn';
    default:
      return 'neutral';
  }
}

/** 一键关闭：只在“还没手动关”时有意义。 */
export const canQuickOff = (mode: PassMode): boolean => mode !== 'off';

// ───────── 虚拟麦克风通路状态行（N-210）：只用已有的 passthrough_state + preflight_run 条目，不新增通路 ─────────

export const VMIC_NAME = 'BlackHole 2ch';

/** 与后端 `preflight_run` 条目同形（只取用到的字段）。 */
export interface RouteItem {
  id: string;
  level: string;
  detail: string | null;
}

export interface RouteView {
  /** BlackHole 是否被系统识别：true / false / null（探测不到，不假装）。 */
  vmicFound: boolean | null;
  vmicName: string;
  /** 系统默认输出（旁听朗读/自己耳机监听的落点）。 */
  output: string | null;
  /** 系统默认输出被设成了虚拟声卡：会议声音回灌进虚拟麦造成回声。 */
  outputVirtual: boolean;
  input: string | null;
}

export function routeOf(items: RouteItem[] | null): RouteView {
  const get = (id: string) => items?.find((i) => i.id === id);
  const vm = get('virtual_mic');
  const out = get('output_device');
  return {
    vmicFound: !vm || vm.level === 'unknown' ? null : vm.level === 'ok',
    vmicName: vm?.detail || VMIC_NAME,
    output: out?.detail ?? null,
    // 后端只在“默认输出是虚拟声卡”时给 bad 且带设备名；其余 bad（没有输出设备）detail 为空。
    outputVirtual: out?.level === 'bad' && !!out.detail,
    input: get('input_device')?.detail ?? null,
  };
}

/** 直通“不工作/暂停”的下一步白话键；工作中返回 null。 */
export function nextStepKey(v: PassView): MessageKey | null {
  if (v.state === 'passing' || v.state === 'translating') return null;
  return v.reason && KNOWN_REASONS.has(v.reason) ? (`passthrough.next.${v.reason}` as MessageKey) : null;
}
