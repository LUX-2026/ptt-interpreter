// 卸载与清理的纯函数。确认词与“不可恢复”规则与 T-0038 的清除数据一致（`lib/privacy` 的 CONFIRM_WORD）。
import { t, tf } from '$lib/i18n';
import { CONFIRM_WORD } from '$lib/privacy/types';
import { formatBytes } from '$lib/settings/models/logic';
import {
  UNINSTALL_IRREVERSIBLE,
  UNINSTALL_ITEMS,
  type UninstallItemId,
  type UninstallPlanItem,
} from './types';

/** 按界面顺序排好；未知项（后端新增）排在最后，不丢。 */
export function orderPlan(plan: readonly UninstallPlanItem[]): UninstallPlanItem[] {
  const rank = (i: UninstallItemId) => {
    const r = UNINSTALL_ITEMS.indexOf(i);
    return r < 0 ? UNINSTALL_ITEMS.length : r;
  };
  return [...plan].sort((a, b) => rank(a.item) - rank(b.item));
}

/** 默认勾选集合（按后端 `default_checked`）。 */
export function defaultSelection(plan: readonly UninstallPlanItem[]): UninstallItemId[] {
  return orderPlan(plan)
    .filter((p) => p.default_checked)
    .map((p) => p.item);
}

export function hasIrreversible(selected: Iterable<UninstallItemId>): boolean {
  return [...selected].some((i) => UNINSTALL_IRREVERSIBLE.includes(i));
}

/** 能否点“确认卸载”：至少选一项；含不可恢复项时确认词必须一致。 */
export function canUninstall(selected: Iterable<UninstallItemId>, confirmText: string): boolean {
  const items = [...selected];
  if (items.length === 0) return false;
  return !hasIrreversible(items) || confirmText.trim() === CONFIRM_WORD;
}

/** 勾选项合计大小（未知的不计）；全部未知返回 null。 */
export function totalSize(plan: readonly UninstallPlanItem[], selected: readonly UninstallItemId[]): number | null {
  const sizes = plan.filter((p) => selected.includes(p.item) && p.size !== null).map((p) => p.size as number);
  return sizes.length === 0 ? null : sizes.reduce((a, b) => a + b, 0);
}

export function itemLabel(i: UninstallItemId): string {
  return t(`settings.uninstall.item.${i}` as const);
}

export function itemNote(i: UninstallItemId): string {
  return t(`settings.uninstall.note.${i}` as const);
}

/** 第二次确认的一句话：将删除哪些，多大。 */
export function confirmSentence(plan: readonly UninstallPlanItem[], selected: readonly UninstallItemId[]): string {
  const names = UNINSTALL_ITEMS.filter((i) => selected.includes(i)).map(itemLabel).join('、');
  const size = totalSize(plan, selected);
  return tf('settings.uninstall.confirm_sentence', { items: names, size: size === null ? t('settings.models.size_unknown') : formatBytes(size) });
}

/** 执行后的收尾指引：到系统设置移除授权（程序无法代为移除）。 */
export function afterGuide(): string {
  return t('settings.uninstall.after_guide');
}
