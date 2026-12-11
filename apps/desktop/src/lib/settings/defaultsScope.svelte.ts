// “已改”标记与恢复默认（N-837B/N-922）：标签挂一个作用域，SettingRow 按自己的 path 看当前值是否偏离 schema 默认。
// 只有挂了作用域的标签（字幕/其他）才显示“已改”，其余标签不受影响。
import { getContext, setContext } from 'svelte';
// 由 scripts/gen-settings-defaults.py 从 spec/config.schema.json 生成（check-contracts 校验一致）
import defaultsTree from './defaults.generated.json';
import { getPath } from './logic';
import type { ConfigView } from './types';

const KEY = Symbol('settings-defaults-scope');

type DefaultsTree = { [key: string]: string | number | boolean | null | DefaultsTree };

function flatten(tree: DefaultsTree, prefix = '', out: Record<string, string | number | boolean | null> = {}) {
  for (const [k, v] of Object.entries(tree)) {
    if (v !== null && typeof v === 'object') flatten(v, `${prefix}${k}.`, out);
    else out[`${prefix}${k}`] = v;
  }
  return out;
}
/** 点号路径 → schema 默认值（只含标量叶子）。 */
export const SETTING_DEFAULTS: Readonly<Record<string, string | number | boolean | null>> = flatten(defaultsTree as DefaultsTree);

export interface DefaultsScope {
  /** path 可是逗号分隔的多键；任一键偏离默认即为“已改”。无默认值表项的键不算。 */
  changed(path: string | undefined): boolean;
}

function same(a: unknown, b: unknown): boolean {
  if (typeof a === 'number' && typeof b === 'number') return Math.abs(a - b) < 1e-9;
  return a === b;
}

/** 当前视图里偏离默认值的键（只看给定的键）。键缺省 = 走默认值，不算已改。 */
export function changedKeys(view: ConfigView | null, keys: readonly string[]): string[] {
  if (!view) return [];
  return keys.filter((k) => {
    if (!(k in SETTING_DEFAULTS)) return false;
    const cur = getPath(view, k);
    return cur !== undefined && !same(cur, SETTING_DEFAULTS[k]);
  });
}

export function provideDefaultsScope(getView: () => ConfigView | null): void {
  setContext<DefaultsScope>(KEY, {
    changed(path) {
      if (!path) return false;
      return changedKeys(getView(), path.split(',').map((s) => s.trim())).length > 0;
    },
  });
}
export function useDefaultsScope(): DefaultsScope | undefined {
  return getContext<DefaultsScope | undefined>(KEY);
}
