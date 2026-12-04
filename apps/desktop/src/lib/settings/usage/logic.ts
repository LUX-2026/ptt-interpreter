// 设置→用量与预算（W-08）的纯逻辑：金额/令牌格式化、预算进度、配置键路径。无 IO，便于单测。
import { t, tf, tOr } from '$lib/i18n';
import type { UsageLine, UsageRangeArg, UsageUpdateData } from '$lib/bindings';
import { getPath } from '../logic';
import type { ConfigView } from '../types';

export const RANGES: readonly UsageRangeArg[] = ['session', 'day', 'month'];

export const PATH = {
  showUsage: 'cost.show_usage',
  dailyCap: 'llm.budget.daily_cap',
  monthlyCap: 'llm.budget.monthly_cap',
  onCap: 'llm.budget.on_cap',
} as const;

export const ON_CAP_VALUES = ['continue', 'source_only', 'stop'] as const;
export type OnCap = (typeof ON_CAP_VALUES)[number];

export interface UsageServices {
  loadConfig(): Promise<ConfigView>;
  patch(path: string, value: unknown): Promise<ConfigView>;
  usage(range: UsageRangeArg): Promise<UsageLine[]>;
  clear(): Promise<void>;
  /** 订阅 `usage_update`；返回取消订阅函数。 */
  onUpdate(cb: (u: UsageUpdateData) => void): () => void;
}

/** 估算金额（元）：`null`/未知显示“—”（没有价格表的后端不估算，不假装是 0）。 */
export function formatCost(v: number | null | undefined): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return '—';
  return `¥${v.toFixed(v < 1 ? 3 : 2)}`;
}

export function formatTokens(n: number): string {
  if (!Number.isFinite(n)) return '0';
  return n >= 10_000 ? `${(n / 1000).toFixed(1)}k` : String(Math.round(n));
}

export interface UsageTotals {
  inTokens: number;
  outTokens: number;
  /** 有估算金额的行之和；全部都没有估算 → `null`。 */
  cost: number | null;
}

export function totals(lines: readonly UsageLine[]): UsageTotals {
  let cost: number | null = null;
  for (const l of lines) if (l.cost_est !== null) cost = (cost ?? 0) + l.cost_est;
  return {
    inTokens: lines.reduce((a, l) => a + l.in_tokens, 0),
    outTokens: lines.reduce((a, l) => a + l.out_tokens, 0),
    cost,
  };
}

/** 后端任务名 → 白话（找不到原样显示）。 */
export function taskLabel(task: string): string {
  return tOr(`usage.task.${task}`, 'usage.task.other');
}

export interface BudgetRow {
  id: 'day' | 'month';
  used: number | null;
  cap: number | null;
  /** 0..1+（超过 1 表示超上限）；无上限/无用量 = `null`。 */
  ratio: number | null;
}

/** 日/月预算进度：上限来自配置 `llm.budget.*`，已用来自最近一次 `usage_update`。 */
export function budgetRows(config: ConfigView | null, u: UsageUpdateData | null): BudgetRow[] {
  const cap = (p: string): number | null => {
    const v = getPath(config, p);
    return typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : null;
  };
  const mk = (id: 'day' | 'month', used: number | null | undefined, c: number | null): BudgetRow => ({
    id,
    used: used ?? null,
    cap: c,
    ratio: c !== null && used !== null && used !== undefined ? used / c : null,
  });
  return [mk('day', u?.day_cost_est, cap(PATH.dailyCap)), mk('month', u?.month_cost_est, cap(PATH.monthlyCap))];
}

export function budgetText(r: BudgetRow): string {
  const label = t(r.id === 'day' ? 'usage.budget.day' : 'usage.budget.month');
  if (r.cap === null) return `${label}：${formatCost(r.used)}（${t('usage.budget.no_cap')}）`;
  const pct = r.ratio === null ? '—' : `${Math.round(r.ratio * 100)}%`;
  return tf('usage.budget.line', { label, used: formatCost(r.used), cap: formatCost(r.cap), pct });
}

/** `usage_update.level`（ok/warn/cap）→ 提示文案键；ok 不提示。 */
export function levelNotice(level: string | undefined): string | null {
  if (level === 'warn') return t('usage.level.warn');
  if (level === 'cap') return t('usage.level.cap');
  return null;
}

/** 输入框文本 → 上限（元）：空 = 不限（`null`）；非正数/非数字 = `undefined`（拒绝，回显原值）。 */
export function parseCap(raw: string): number | null | undefined {
  const s = raw.trim();
  if (s === '') return null;
  const n = Number(s);
  return Number.isFinite(n) && n > 0 ? Math.round(n * 100) / 100 : undefined;
}

export function onCapValue(config: ConfigView | null): OnCap {
  const v = getPath(config, PATH.onCap);
  return (ON_CAP_VALUES as readonly unknown[]).includes(v) ? (v as OnCap) : 'continue';
}

export function showUsage(config: ConfigView | null): boolean {
  return getPath(config, PATH.showUsage) !== false;
}
