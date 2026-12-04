// 票 28：翻译配置三层（每方向翻译方式 / 文字翻译来源 / 失败策略）的纯派生与补丁。
// 不新增配置键：
//   纯本地 = `link.<dir>.scheme=local` + `llm.tasks.translate.mode=local`（primary 为本机后端）；
//   云端文字 = `link.<dir>.scheme=local` + `mode=cloud` + 云端 primary；
//   云端音到音 = `link.<dir>.scheme=cloud`（+ `link.cloud.provider/mode`）。
// 例外（与路由器一致）：系统翻译 `kind=system_mt` 不是本机后端，但完全离线；
// `Mode::Local` 要求 primary `is_local()`，所以系统翻译只能走 `mode=cloud`（`Mode::Cloud` 只要求非本机）。
// 文字翻译后端两方向共用；音到音方案每方向独立。
import type { ConfigView } from '../types';
import { getPath } from '../logic';
import { readLinkConfig, type Direction } from '$lib/link/scheme';
export { textRouteCanReachCloud } from '$lib/link/scheme';
import { providerById } from '../ai/providers';
import { isWizardDraftBackend } from '../ai/logic';
import { pickMixBackends } from '../tabs/translate/route';

export type TextMethod = 'local' | 'text';
export type DirectionMethod = TextMethod | 's2s';
export type FailureStrategy = 'single' | 'cloud_primary' | 'local_primary';

export interface LayerBackend {
  id: string;
  kind: string;
  /** ollama / lmstudio：路由器 `Mode::Local` 认可的本机后端。 */
  local: boolean;
  /** system_mt：离线，但不是 `is_local()`。 */
  system: boolean;
  /** 真正依赖网络的云端后端。 */
  cloud: boolean;
}

const str = (v: unknown): string => (typeof v === 'string' ? v : '');

function backend(id: string, kind: string): LayerBackend {
  const local = kind === 'ollama' || kind === 'lmstudio';
  const system = kind === 'system_mt';
  return { id, kind, local, system, cloud: !local && !system };
}

/** `llm.backends` 的只读视图（含系统翻译；旧/自定义后端按 kind 归类）。 */
export function layerBackends(config: ConfigView | null | undefined): LayerBackend[] {
  const raw = getPath(config, 'llm.backends');
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) return [];
  return Object.entries(raw as Record<string, unknown>).flatMap(([id, v]) => {
    if (isWizardDraftBackend(id)) return [];
    if (v === null || typeof v !== 'object' || Array.isArray(v)) return [];
    return [backend(id, str((v as Record<string, unknown>).kind))];
  });
}

function backendById(config: ConfigView | null | undefined, id: string): LayerBackend | null {
  if (!id) return null;
  return layerBackends(config).find((b) => b.id === id) ?? null;
}

function textMode(config: ConfigView | null | undefined): string {
  return str(getPath(config, 'llm.tasks.translate.mode')) || 'cloud';
}

function textPrimary(config: ConfigView | null | undefined): string {
  return str(getPath(config, 'llm.tasks.translate.primary'));
}

/** 文字翻译属于纯本地还是云端文字：按正常路径（主备看主后端）；未知 primary 按云端处理。 */
export function textMethod(config: ConfigView | null | undefined): TextMethod {
  const p = backendById(config, textPrimary(config));
  if (p?.local || p?.system) return 'local';
  if (p?.cloud) return 'text';
  return textMode(config) === 'local' ? 'local' : 'text';
}

/**
 * 每方向展示的翻译方式（票 09）：`link.<dir>.scheme` 本身就是三值选择。
 * 旧配置仍是 `local`，若文字路由当前是云端，按原行为显示「云端文字」，不把已选择的旧配置误报成纯本地。
 */
export function directionMethod(config: ConfigView | null | undefined, direction: Direction): DirectionMethod {
  const link = readLinkConfig(config as Record<string, unknown> | null);
  const scheme = direction === 'listen' ? link.listenScheme : link.speakScheme;
  if (scheme === 'cloud') return 's2s';
  if (scheme === 'text') return 'text';
  return textMethod(config);
}

/** 只要任一方向是本地音频，就需要文字翻译配置。 */
export function hasLocalLeg(config: ConfigView | null | undefined): boolean {
  const link = readLinkConfig(config as Record<string, unknown> | null);
  return link.listenScheme === 'local' || link.speakScheme === 'local';
}

interface TextLayerPatch {
  llm: Record<string, unknown>;
}

function openAiFallbackEntry(): Record<string, unknown> {
  const p = providerById('openai');
  return { kind: 'openai_compat', base_url: p?.baseUrl ?? '', model: p?.model ?? '' };
}

/**
 * 切文字翻译方式。只写既有键；本地方式优先沿用当前/已存在的本机后端，
 * 没有本机后端时落到系统翻译（并补 `llm.backends.system_mt`，否则路由器不认这个 primary）。
 * 云端方式同理，没有云端后端时补 OpenAI 兼容默认后端。
 */
export function textLayerPatch(config: ConfigView | null | undefined, method: TextMethod): TextLayerPatch {
  const backends = layerBackends(config);
  const current = backendById(config, textPrimary(config));
  if (method === 'local') {
    const offline =
      current?.local || current?.system
        ? current
        : (backends.find((b) => b.local) ?? backends.find((b) => b.system));
    const chosen = offline ?? { id: 'system_mt', kind: 'system_mt' };
    const llm: Record<string, unknown> = {
      tasks: {
        translate: {
          mode: chosen.kind === 'system_mt' ? 'cloud' : 'local',
          primary: chosen.id,
          fallback: null,
        },
      },
    };
    if (!offline && chosen.id === 'system_mt') {
      llm.backends = { system_mt: { kind: 'system_mt' } };
    }
    return { llm };
  }
  const cloud = current?.cloud ? current : backends.find((b) => b.cloud);
  const chosen = cloud ?? { id: 'openai', kind: 'openai_compat' };
  const llm: Record<string, unknown> = {
    tasks: { translate: { mode: 'cloud', primary: chosen.id, fallback: null } },
  };
  if (!cloud) llm.backends = { openai: openAiFallbackEntry() };
  return { llm };
}

/** 非主备一律显示「单用一个」；主备按主/备类型识别，认不出的返回 null（不冒充选中态）。 */
export function failureStrategy(config: ConfigView | null | undefined): FailureStrategy | null {
  if (textMode(config) !== 'primary_fallback') return 'single';
  const p = backendById(config, textPrimary(config));
  const f = backendById(config, str(getPath(config, 'llm.tasks.translate.fallback')));
  if (p?.cloud && f?.local) return 'cloud_primary';
  if (p?.local && f?.cloud) return 'local_primary';
  return null;
}

/**
 * 失败策略补丁（`patch('llm', value)`）：只写 `llm.tasks.translate.{mode,primary,fallback}`。
 * 不走旧「省钱」策略，不顺手改纪要 / 会议背景；system_mt 不参与主备配对。
 */
export function failurePatch(
  config: ConfigView | null | undefined,
  strategy: FailureStrategy,
): Record<string, unknown> | null {
  if (strategy === 'single') {
    const primary = textPrimary(config);
    if (!primary) return null;
    const p = backendById(config, primary);
    return {
      tasks: {
        translate: { mode: p?.local ? 'local' : 'cloud', primary, fallback: null },
      },
    };
  }
  const picked = pickMixBackends(config);
  if (!picked) return null;
  const primary = strategy === 'cloud_primary' ? picked.cloud : picked.local;
  const fallback = strategy === 'cloud_primary' ? picked.local : picked.cloud;
  return {
    tasks: { translate: { mode: 'primary_fallback', primary, fallback } },
  };
}

/** 服务商下拉按层过滤：纯本地只列本机 + 系统翻译；云端文字只列云端；当前项始终保留避免空白。 */
export function layerProviderOptions(
  method: TextMethod,
  currentId: string,
  options: readonly { value: string; label: string }[],
): { value: string; label: string }[] {
  const allowed = options.filter((o) => {
    const p = providerById(o.value);
    if (!p) return false;
    const offline = p.local || p.kind === 'system_mt';
    return method === 'local' ? offline : !offline;
  });
  if (currentId && !allowed.some((o) => o.value === currentId)) {
    const current = options.find((o) => o.value === currentId);
    if (current) allowed.push(current);
  }
  return allowed;
}
