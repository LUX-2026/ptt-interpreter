// 结论级别、优先级与文案的唯一真源（票 02「前端显示真值表」）。
//
// 起因：同一个结论体系被写成两套——主窗口状态条（`lib/status-bar/conclusion.ts`）与
// 跨窗口派生（`lib/stores/shared-derived.ts`）各自维护一份级别排序和文案键；新增问题类别
// （例如 N-1298 的云端方案分支）时必须同时改两处，漏一处就是「三处边界不一致」。
//
// 收敛口径：级别词与文案只在这里定义；分面只允许提供**自己的优先级顺序**
// （主窗口把「翻译断了」排在「权限无法确认」之前，面板相反——这是两处刻意的产品口径差异）。
// `Record<ProblemLevel, number>` 保证新增级别时两侧优先级表都编译不过，单测再穷举一次。
import { t, type MessageKey } from '$lib/i18n';

/** 四个「待修」问题级别（共享不是待修项，`ready` 不是问题）。 */
export const PROBLEM_LEVELS = ['restricted', 'permission_unknown', 'translate_down', 'setup_incomplete'] as const;

export type ProblemLevel = (typeof PROBLEM_LEVELS)[number];

/** 结论级别：四个问题 + 共享（面板最高优先）+ 就绪。 */
export type ConclusionLevel = ProblemLevel | 'sharing' | 'ready';

const TEXT_KEY: Record<ConclusionLevel, MessageKey> = {
  sharing: 'conclusion.sharing',
  restricted: 'conclusion.restricted',
  permission_unknown: 'conclusion.permission_unknown',
  translate_down: 'conclusion.translate_down',
  setup_incomplete: 'conclusion.setup_incomplete',
  ready: 'conclusion.ready',
};

/** 结论级别 → 逐字文案（状态条与面板同一句，不各写一份表）。 */
export function conclusionText(level: ConclusionLevel): string {
  return t(TEXT_KEY[level]);
}

/** 面板 / 胶囊 / 菜单栏优先级（大 = 更严重）：共享最高，其次是受限、权限无法确认、翻译断了、还差一步。 */
export const PANEL_PRIORITY: Record<ConclusionLevel, number> = {
  sharing: 6,
  restricted: 5,
  permission_unknown: 4,
  translate_down: 3,
  setup_incomplete: 2,
  ready: 1,
};

/** 主窗口状态条优先级（主窗口 §1.5）：受限 > 翻译断了 > 权限无法确认 > 还差一步。 */
export const STATUS_BAR_PRIORITY: Record<ProblemLevel, number> = {
  restricted: 4,
  translate_down: 3,
  permission_unknown: 2,
  setup_incomplete: 1,
};
