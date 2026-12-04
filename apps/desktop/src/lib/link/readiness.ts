// 票 13：云端状态与配置读取的 unknown 态，四处界面共用这一份判据与读取入口。
// 原则：显示 = 真值；读不到（尚未返回 / 命令失败 / 超时）= unknown，不冒充「可用 / 未配置 / 默认值 / 旧值」。
import type { CloudStatusDto } from '$lib/bindings';

/** 读取态：loading = 还没返回；ready = 读到真值；failed = 读失败 / 未返回。 */
export type ReadState = 'loading' | 'ready' | 'failed';

/** 云端状态是否有真值：null / undefined = unknown（后端 `cloud_status` 命令本身返回 DTO，不是 Result）。 */
export function cloudStatusKnown(status: CloudStatusDto | null | undefined): status is CloudStatusDto {
  return status !== null && status !== undefined;
}

/** 配置快照是否有真值：只有非 null 的对象才算读到；null / 非对象都不是真值。 */
export function configKnown<T extends Record<string, unknown>>(config: T | null | undefined): config is T {
  return config !== null && config !== undefined && typeof config === 'object';
}

/** 一次 `cloud_status` 读取：失败 / 未返回统一降为 null（unknown），不保留旧值。 */
export async function readCloudStatus(
  read: () => Promise<CloudStatusDto | null | undefined>,
): Promise<CloudStatusDto | null> {
  try {
    return (await read()) ?? null;
  } catch {
    return null;
  }
}

/**
 * 一次 `get_config` 读取：成功且返回对象 = ready；失败 / 未返回 = failed（配置为 null）。
 * 调用方据此决定是否渲染配置区；不得把 null 交给组件当 schema 缺省值。
 */
export async function readConfigOnce(
  read: () => Promise<Record<string, unknown> | null | undefined>,
): Promise<{ state: 'ready'; config: Record<string, unknown> } | { state: 'failed'; config: null }> {
  try {
    const config = await read();
    return configKnown(config) ? { state: 'ready', config } : { state: 'failed', config: null };
  } catch {
    return { state: 'failed', config: null };
  }
}

// ---------------------------------------------------------------------------
// 文字翻译「是否已配置」的唯一判据（P2-4 / P2-5）。
//
// 运行时按方向读 `link.<dir>.scheme`：
// - `local`  → 只读 `llm.local.primary`（空 = 系统翻译兜底），不碰云端文字路由；
// - `text`   → 只读 `llm.tasks.translate`（主 / 备任一可用）；
// - `cloud`  → 音频云腿，不使用文字后端（可用性由 `cloud_status` 单独把关）。
// 首页横幅、托盘、设置页状态点、`现在用` 行都必须复用这里的判据，禁止各写一套。
// 后端 `quick_run.rs::ai_configured` 与这里的 `aiConfigured` 同口径（F 车道同步实现）。
// ---------------------------------------------------------------------------

type ConfigLike = Record<string, unknown> | null | undefined;
type Direction = 'listen' | 'speak';

export type TextMethod = 'local' | 'text' | 'cloud';

export interface BackendFacts {
  id: string;
  kind: string;
  baseUrl: string;
  model: string;
  hasKey: boolean;
}

function node(config: ConfigLike, path: string): unknown {
  let cur: unknown = config;
  for (const key of path.split('.')) {
    if (cur === null || typeof cur !== 'object' || Array.isArray(cur)) return undefined;
    cur = (cur as Record<string, unknown>)[key];
  }
  return cur;
}

function stringAt(config: ConfigLike, path: string, fallback = ''): string {
  const v = node(config, path);
  return typeof v === 'string' ? v : fallback;
}

/** `llm.backends.<id>` 的真值；不存在返回 null。 */
export function backendFacts(config: ConfigLike, id: string): BackendFacts | null {
  if (id === '') return null;
  const raw = node(config, `llm.backends.${id}`);
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const o = raw as Record<string, unknown>;
  const str = (v: unknown): string => (typeof v === 'string' ? v : '');
  return { id, kind: str(o.kind), baseUrl: str(o.base_url), model: str(o.model), hasKey: str(o.api_key) !== '' };
}

/** 某方向当前方式；缺失 / 旧值一律按默认 `local`（与运行时分派一致）。 */
export function textMethodOf(config: ConfigLike, direction: Direction): TextMethod {
  const scheme = stringAt(config, `link.${direction}.scheme`, 'local');
  if (scheme === 'cloud') return 'cloud';
  if (scheme === 'text') return 'text';
  return 'local';
}

/** 显式配置的纯本地主后端；空 = 没有显式选择（运行时落到系统翻译）。 */
export function localPrimaryId(config: ConfigLike): string {
  return stringAt(config, 'llm.local.primary').trim();
}

/** 纯本地方向运行时实际会用的后端：显式主后端，空则系统翻译。 */
export function localRouteBackendId(config: ConfigLike): string {
  return localPrimaryId(config) || 'system_mt';
}

/** 某后端是否可作为纯本地来源：系统翻译内置可用；Ollama / LM Studio 需地址与模型都填。 */
export function localBackendUsable(config: ConfigLike, id: string): boolean {
  if (id === '') return false;
  const f = backendFacts(config, id);
  if (!f) return id === 'system_mt';
  if (f.kind === 'system_mt') return true;
  if (f.kind === 'ollama' || f.kind === 'lmstudio') return f.baseUrl.trim() !== '' && f.model.trim() !== '';
  return false;
}

/** 某后端是否可作为云端文字来源：云端协议 + 地址 / 模型 / 已存 Key 都有。 */
export function cloudTextBackendUsable(config: ConfigLike, id: string): boolean {
  const f = backendFacts(config, id);
  if (!f) return false;
  if (f.kind === 'ollama' || f.kind === 'lmstudio' || f.kind === 'system_mt') return false;
  return f.baseUrl.trim() !== '' && f.model.trim() !== '' && f.hasKey;
}

/** 纯本地方向是否已显式配置好（空主后端不算「用户已配置」，运行时兜底见 `localRouteBackendId`）。 */
export function localRouteConfigured(config: ConfigLike): boolean {
  return localBackendUsable(config, localPrimaryId(config));
}

/** 云端文字方向是否已配置好：主 / 备任一可用即可。 */
export function textRouteConfigured(config: ConfigLike): boolean {
  const primary = stringAt(config, 'llm.tasks.translate.primary');
  if (primary !== '' && cloudTextBackendUsable(config, primary)) return true;
  const fallback = stringAt(config, 'llm.tasks.translate.fallback');
  return fallback !== '' && cloudTextBackendUsable(config, fallback);
}

function directionTextConfigured(config: ConfigLike, direction: Direction): boolean {
  const method = textMethodOf(config, direction);
  if (method === 'cloud') return true; // 云端音到音由 cloud_status 单独判可用性
  if (method === 'text') return textRouteConfigured(config);
  return localRouteConfigured(config);
}

/**
 * AI 是否已配置（首页「去设置 AI」横幅、托盘 `ai_unconfigured` 的共同判据）：
 * 每个不走云端音到音的方向，其 `scheme` 对应的文字后端都已配置。
 * 纯本地空 `llm.local.primary` = 运行时系统翻译兜底，但用户没有显式配置 → 不算「已配置」，
 * 避免首装无 Key 被误报可用；设置页有语言包状态，可按 `localMethodState` 显示「已配置 / 无法确认」。
 */
export function aiConfigured(config: ConfigLike): boolean {
  if (!configKnown(config)) return false;
  return directionTextConfigured(config, 'listen') && directionTextConfigured(config, 'speak');
}

/**
 * 「现在用」应显示的文字后端：优先非云端方向；双方向都云端时沿用旧文字主后端（只作信息展示）。
 * 纯本地方向空主后端时返回 `system_mt`，与运行时一致。
 */
export function primaryTextBackendId(config: ConfigLike): string {
  for (const direction of ['listen', 'speak'] as const) {
    const method = textMethodOf(config, direction);
    if (method === 'local') return localRouteBackendId(config);
    if (method === 'text') return stringAt(config, 'llm.tasks.translate.primary');
  }
  return stringAt(config, 'llm.tasks.translate.primary');
}
