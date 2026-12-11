// 设备状态「详情」的能力清单（票 55，主窗口 §4.8 / §2.7）：
// 说话人区分（高精度）/ 降噪 / 屏幕共享检测 / 麦克风与系统声音权限。
// 纯函数：输入既有 `capability_report`（档位）、`config`（用户值）、体检项（权限事实），
// 输出四行「已启用 / 已降级」、原因、风险与能否就地开启；不新增状态、不弹窗。
// 口径：
// - 原因句引 `device.tier_rules` 判定的档位，用「充裕 / 够用 / 吃力」说清按哪一档，界面不出现 A/B/C。
// - 只有说话人区分（高精度）与降噪可强制开启；屏幕共享检测与权限没有开启动作。
// - 强制开启写既有配置键（`perf.diarization` / `perf.denoise`），走 set_config，不另造状态。
import type { CapabilityReportDto, CheckItem } from '$lib/bindings';
import { t, tf } from '$lib/i18n';

export type CapabilityId = 'diarization' | 'denoise' | 'screen_share' | 'permission';

export type CapabilityState = 'on' | 'degraded' | 'unknown';

export interface CapabilityInput {
  /** 生效档位（`capability_report.tier`，手动覆盖优先）；只用于原因句，不要求已实测。 */
  tier?: string | null;
  /** 当前完整配置快照（`get_config`），读同一份真值。 */
  config?: Record<string, unknown> | null;
  /** 最近一次体检的检查项；权限行只读 `auth.*`。 */
  items?: readonly CheckItem[] | null;
}

export interface CapabilityRow {
  id: CapabilityId;
  title: string;
  state: CapabilityState;
  /** 已启用 / 已降级。 */
  status: string;
  reason: string;
  risk: string;
  /** 能否手动开启：给「开启」按钮时为 null；不可开启时给一句白话说明。 */
  manual: string | null;
  /** 确认后写入的配置补丁；不可开启为 null。 */
  patch: Record<string, unknown> | null;
}

/** 持续卡顿的 `perf_warning.kind`（spec/ipc/01）；T-0067 回填阈值前沿用契约里的既有种类。 */
export const STUTTER_KINDS: readonly string[] = ['latency', 'cpu'];

/** 「这台电脑有点吃力 · 调整性能设置」；只提示，不自动改任何用户选项。 */
export const STUTTER_TEXT_KEY = 'device.cap.stutter' as const;

export function isStutterKind(kind: string): boolean {
  return STUTTER_KINDS.includes(kind);
}

const TIER_NAME: Record<string, string> = {
  A: 'auto.tier.a',
  B: 'auto.tier.b',
  C: 'auto.tier.c',
};

function tierName(tier: string | null | undefined): string | null {
  if (!tier) return null;
  const key = TIER_NAME[tier];
  return key ? t(key as Parameters<typeof t>[0]) : null;
}

function str(cfg: Record<string, unknown> | null | undefined, path: readonly string[]): unknown {
  let cur: unknown = cfg;
  for (const k of path) {
    if (!cur || typeof cur !== 'object') return undefined;
    cur = (cur as Record<string, unknown>)[k];
  }
  return cur;
}

const ON = (): string => t('device.cap.on');
const DEGRADED = (): string => t('device.cap.degraded');
/** 读不到 ≠ 已降级：输入不可读时如实写「无法确认」（spec/ipc/05a:22）。 */
const UNKNOWN = (): string => t('device.state.unknown');

function diarizationRow(input: CapabilityInput): CapabilityRow {
  const value = str(input.config, ['perf', 'diarization']);
  const on = value === 'high';
  const tier = tierName(input.tier);
  // 配置读失败（null）或还没测出档位：不能写「已降级」，那是测量结论。
  const unknown = !on && (input.config == null || tier === null);
  let reason: string;
  if (on) {
    reason = t('device.cap.diar.on_reason');
  } else if (unknown) {
    reason = t('device.cap.diar.unknown_reason');
  } else {
    reason = tf('device.cap.diar.degraded_reason', { tier: tier ?? '' });
  }
  return {
    id: 'diarization',
    title: t('device.cap.diar.title'),
    state: on ? 'on' : unknown ? 'unknown' : 'degraded',
    status: on ? ON() : unknown ? UNKNOWN() : DEGRADED(),
    reason,
    risk: t('device.cap.diar.risk'),
    manual: on ? null : t('device.cap.diar.enable'),
    patch: on ? null : { perf: { diarization: 'high' } },
  };
}

function denoiseRow(input: CapabilityInput): CapabilityRow {
  const on = str(input.config, ['perf', 'denoise']) === true;
  return {
    id: 'denoise',
    title: t('device.cap.denoise.title'),
    state: on ? 'on' : 'degraded',
    status: on ? ON() : DEGRADED(),
    reason: on ? t('device.cap.denoise.on_reason') : t('device.cap.denoise.degraded_reason'),
    risk: t('device.cap.denoise.risk'),
    manual: on ? null : t('device.cap.denoise.enable'),
    patch: on ? null : { perf: { denoise: true } },
  };
}

function screenShareRow(): CapabilityRow {
  return {
    id: 'screen_share',
    title: t('device.cap.screen.title'),
    state: 'on',
    status: ON(),
    reason: t('device.cap.screen.reason'),
    risk: t('device.cap.screen.risk'),
    manual: t('device.cap.screen.manual'),
    patch: null,
  };
}

function permissionRow(input: CapabilityInput): CapabilityRow {
  const perms = (input.items ?? []).filter((i) => i.id.startsWith('auth.'));
  const denied = perms.some((i) => i.state === 'fail');
  const unknown = perms.length === 0 || perms.some((i) => i.state === 'na' || i.reason === 'not_determined');
  const on = !denied && !unknown;
  return {
    id: 'permission',
    title: t('device.cap.permission.title'),
    state: on ? 'on' : denied ? 'degraded' : 'unknown',
    status: on ? ON() : denied ? DEGRADED() : UNKNOWN(),
    reason: on
      ? t('device.cap.permission.on_reason')
      : denied
        ? t('device.cap.permission.denied_reason')
        : t('device.cap.permission.unknown_reason'),
    risk: t('device.cap.permission.risk'),
    manual: t('device.cap.permission.manual'),
    patch: null,
  };
}

/** 四行固定顺序（§4.8 表）：说话人区分 → 降噪 → 屏幕共享检测 → 权限。 */
export function deriveCapabilities(input: CapabilityInput): CapabilityRow[] {
  return [diarizationRow(input), denoiseRow(input), screenShareRow(), permissionRow(input)];
}

/** `capability_report` 不可用时的空输入：仍给四行，原因按「还没测出档位」保守写。 */
export function capabilityInput(
  report: CapabilityReportDto | null | undefined,
  config: Record<string, unknown> | null | undefined,
  items: readonly CheckItem[] | null | undefined,
): CapabilityInput {
  return { tier: report?.tier ?? null, config: config ?? null, items: items ?? null };
}
