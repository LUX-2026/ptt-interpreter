// 「云+本地并用」的策略（N-360 A1a）：稳妥 = 本地优先、云端兜底；省钱 = 翻译用云、纪要/背景用本地。
// 不新增配置键：策略由 `llm.tasks.translate.{primary,fallback}` 与 `llm.tasks.{minutes,background}.mode`
// 的组合表达（03 §1 A1a）。这里只做纯派生与补丁构造，写配置仍走 SettingsShell 的 patch。
import { getPath } from '$lib/settings/logic';
import { isWizardDraftBackend } from '$lib/settings/ai/logic';
import type { ConfigView } from '$lib/settings/types';

export type MixStrategy = 'steady' | 'frugal';

export interface BackendRef {
  id: string;
  local: boolean;
}

const LOCAL_KINDS = new Set(['ollama', 'lmstudio']);

/** `llm.backends` 里可参与并用的后端；系统翻译（system_mt）是独立兜底，不参与主备。 */
export function backends(config: ConfigView | null | undefined): BackendRef[] {
  const raw = getPath(config, 'llm.backends');
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) return [];
  return Object.entries(raw as Record<string, unknown>).flatMap(([id, v]) => {
    if (isWizardDraftBackend(id)) return [];
    if (v === null || typeof v !== 'object' || Array.isArray(v)) return [];
    const kind = (v as { kind?: unknown }).kind;
    if (kind === 'system_mt') return [];
    return [{ id, local: typeof kind === 'string' && LOCAL_KINDS.has(kind) }];
  });
}

/** 选一组本机 / 云端后端：优先当前 primary/fallback，其次取后端表里第一个可用的。 */
export function pickMixBackends(config: ConfigView | null | undefined): { local: string; cloud: string } | null {
  const list = backends(config);
  const primary = getPath(config, 'llm.tasks.translate.primary');
  const fallback = getPath(config, 'llm.tasks.translate.fallback');
  const local =
    list.find((b) => b.local && b.id === primary) ??
    list.find((b) => b.local && b.id === fallback) ??
    list.find((b) => b.local);
  const cloud =
    list.find((b) => !b.local && b.id === primary) ??
    list.find((b) => !b.local && b.id === fallback) ??
    list.find((b) => !b.local);
  return local && cloud ? { local: local.id, cloud: cloud.id } : null;
}

/** 当前配置实际处在哪种策略；不是并用或后端对不上时返回 null。 */
export function deriveMixStrategy(config: ConfigView | null | undefined): MixStrategy | null {
  const list = backends(config);
  const primary = getPath(config, 'llm.tasks.translate.primary');
  const fallback = getPath(config, 'llm.tasks.translate.fallback');
  const isLocal = (id: unknown) => typeof id === 'string' && list.some((b) => b.id === id && b.local);
  const isCloud = (id: unknown) => typeof id === 'string' && list.some((b) => b.id === id && !b.local);
  if (isLocal(primary) && isCloud(fallback)) return 'steady';
  if (isCloud(primary) && (isLocal(fallback) || getPath(config, 'llm.tasks.minutes.mode') === 'local' || getPath(config, 'llm.tasks.background.mode') === 'local')) {
    return 'frugal';
  }
  return null;
}

/**
 * 策略 → `patch('llm', …)` 的值（JSON merge patch 内部一层，不含外层的 `llm`）。
 * 缺一组后端时返回 null，界面应禁用策略控件而不是写一个跑不起来的路由。
 */
export function mixPatch(
  config: ConfigView | null | undefined,
  strategy: MixStrategy,
): Record<string, unknown> | null {
  const picked = pickMixBackends(config);
  if (!picked) return null;
  if (strategy === 'steady') {
    return { tasks: { translate: { mode: 'primary_fallback', primary: picked.local, fallback: picked.cloud } } };
  }
  return {
    tasks: {
      translate: { mode: 'primary_fallback', primary: picked.cloud, fallback: picked.local },
      minutes: { mode: 'local' },
      background: { mode: 'local' },
    },
  };
}
