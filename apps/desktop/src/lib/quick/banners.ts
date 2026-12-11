// 会议页横幅仲裁（UI 设计评审）：同时最多显示 1 条横幅，按优先级 权限 > 模型 > 虚拟麦 > 没声音 > 去设置 AI；
// 落选的收进状态卡下一行小字，不再把页面顶满。纯逻辑，便于测试。
import { t, tf, type MessageKey } from '$lib/i18n';

export type BannerKind = 'perm' | 'model' | 'storage' | 'vmic' | 'health' | 'ai';

/** 优先级从高到低（权限 > 模型 > 不保存历史 > 虚拟麦 > 没声音 > 去设置 AI）。 */
export const BANNER_ORDER: readonly BannerKind[] = ['perm', 'model', 'storage', 'vmic', 'health', 'ai'];

export interface BannerInput {
  /** 缺项引导（`tray_state.banner`，未被用户“稍后”收起的）：perm / model / storage / vmic；没有为 null。 */
  guide: 'perm' | 'model' | 'storage' | 'vmic' | null;
  /** 有“听不到声音”类提示（未被“忽略”）。 */
  health: boolean;
  /** 首页“去设置 AI”横幅该不该出现。 */
  ai: boolean;
}

export interface BannerPick {
  /** 这一条显示完整横幅；没有则 null。 */
  show: BannerKind | null;
  /** 落选的，按优先级排列。 */
  rest: BannerKind[];
}

export function pickBanner(i: BannerInput): BannerPick {
  const on: BannerKind[] = BANNER_ORDER.filter((k) => (k === 'health' ? i.health : k === 'ai' ? i.ai : k === i.guide));
  return { show: on[0] ?? null, rest: on.slice(1) };
}

const REST_LABEL: Record<BannerKind, MessageKey> = {
  perm: 'quick.banner.rest.perm',
  model: 'quick.banner.rest.model',
  storage: 'quick.banner.rest.storage',
  vmic: 'quick.banner.rest.vmic',
  health: 'quick.banner.rest.health',
  ai: 'quick.banner.rest.ai',
};

/** “另有 N 条提示：…”（没有落选项时为 null）。 */
export function restLine(rest: BannerKind[]): string | null {
  if (rest.length === 0) return null;
  return tf('quick.banner.rest', { n: String(rest.length), list: rest.map((k) => t(REST_LABEL[k])).join('、') });
}
