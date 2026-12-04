import zhCN from './zh-CN.json';

export type MessageKey = keyof typeof zhCN;

const dict = zhCN as Record<string, string>;

/** 取界面文案（v1 仅 zh-CN）。文案统一进 zh-CN.json，组件内不写死中文。
 *  键缺失（类型系统拦不住的动态键/漏提交的文案）时返回键名本身，界面上宁可显示键名也不显示 `undefined`（P3-v2-14-2）。 */
export function t(key: MessageKey): string {
  return dict[key] ?? key;
}

/** 动态键：键存在则取文案，否则返回 fallback（用于按后端种类/任务名拼出的键）。 */
export function tOr(key: string, fallback: MessageKey): string {
  return dict[key] ?? t(fallback);
}

/** 带 `{name}` 占位符的文案。 */
export function tf(key: MessageKey, params: Record<string, string>): string {
  return t(key).replace(/\{(\w+)\}/g, (_, k: string) => params[k] ?? '');
}
