// 票 09：翻译方式（纯本地 / 云端文字 / 云端音到音）的配置适配层。
//
// 三种方式各有一份全局配置（听 / 说共用），听和说各自选择用哪一份；
// **切换只写 `link.<dir>.scheme`**（local | text | cloud），不改另一方向，也不改任何配置内容。
// 配置弹框保存时才写对应配置（纯本地 / 云端文字写 `llm.*`，云端音到音写 `link.cloud.*`）。
//
// 本文件是界面与配置键之间唯一的适配层：状态点、预填、校验与保存补丁都在这里，
// 后续若后端把两套文字配置拆成按方式独立存储，只改本文件，不动弹框与页面。
import type { CloudStatusDto } from '$lib/bindings';
import { sanitizeApiKey } from '$lib/wizard/logic';
import { providerById, isSystemMt, SELECTABLE_PROVIDERS, type AiProvider } from '../ai/providers';
import { backendEntry, FORM_PROBLEM_KEY, formProblem, providerForDisplay } from '../ai/logic';
import { getPath, getString } from '../logic';
import { cloudConsent, type Direction, type Provider } from '$lib/link/scheme';
import {
  cloudTextBackendUsable as cloudTextBackendFactsUsable,
  localBackendUsable as localBackendFactsUsable,
  localPrimaryId,
  localRouteBackendId,
  textRouteConfigured,
} from '$lib/link/readiness';
import type { ConfigView } from '../types';
import type { MessageKey } from '$lib/i18n';
import { layerBackends, type FailureStrategy } from './translateLayers';

export type TranslateMethod = 'local' | 'text' | 'cloud';

export interface LocalConfigDraft {
  providerId: string;
  baseUrl: string;
  model: string;
  sysmtFallback: boolean;
}

export interface TextConfigDraft {
  providerId: string;
  baseUrl: string;
  model: string;
  /** 配置里已有 Key（只知有无，读不到内容）。 */
  hasKey: boolean;
  /** 用户这次新填的 Key；空 = 不改。 */
  apiKey: string;
  failure: FailureStrategy;
  sysmtFallback: boolean;
}

export interface GeminiDraft {
  auth: 'adc' | 'api_key';
  apiKey: string;
  hasKey: boolean;
  project: string;
  location: string;
  model: string;
  mode: string;
}

export interface DoubaoDraft {
  apiKey: string;
  hasApiKey: boolean;
  appKey: string;
  hasAppKey: boolean;
  accessKey: string;
  hasAccessKey: boolean;
  mode: string;
  voice: string;
}

export interface CloudConfigDraft {
  provider: Provider;
  gemini: GeminiDraft;
  doubao: DoubaoDraft;
  consented: Record<Provider, boolean>;
}

export type DraftError = MessageKey | null;

interface StatusLike {
  available: boolean;
  reason: string | null;
}

function statusOf(status: CloudStatusDto | null | undefined, provider: Provider): StatusLike | null {
  if (!status) return null;
  return provider === 'gemini' ? status.gemini : status.doubao;
}

function backendKind(view: ConfigView | null | undefined, id: string): string {
  return backendEntry(view, id)?.kind ?? providerForDisplay(view, id).kind;
}

/** 某后端是否可当纯本地来源：系统翻译直接可用；Ollama / LM Studio 需地址与模型都填（判据在 readiness）。 */
export function localBackendUsable(view: ConfigView | null | undefined, id: string): boolean {
  return localBackendFactsUsable(view, id);
}

/** 某后端是否可当云端文字来源：云端协议 + 地址 / 模型 / Key 都有（判据在 readiness）。 */
export function cloudTextBackendUsable(view: ConfigView | null | undefined, id: string): boolean {
  return cloudTextBackendFactsUsable(view, id);
}

function anyBackend(view: ConfigView | null | undefined, predicate: (id: string, kind: string) => boolean): string | null {
  const raw = getPath(view, 'llm.backends');
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) return null;
  for (const id of Object.keys(raw as Record<string, unknown>)) {
    if (predicate(id, backendKind(view, id))) return id;
  }
  return null;
}

/**
 * 纯本地状态（全局一份）：只认 `llm.local.primary`（票 14，与云端文字的 `llm.tasks.translate` 分开）。
 * - 主后端非空：可用 = 已配置，否则未配置；
 * - 主后端为空：运行时会落到系统翻译（`localRouteBackendId`），是否可用取决于语言包状态：
 *   `true` = 已装 → 已配置；`false` = 未装 / 不支持 → 未配置；`null` = 还没读到 → unknown（不冒充未配置）。
 */
export function localMethodState(
  view: ConfigView | null | undefined,
  systemMtUsable: boolean | null,
): 'configured' | 'unconfigured' | 'unknown' {
  if (localPrimaryId(view) !== '') return localBackendUsable(view, localPrimaryId(view)) ? 'configured' : 'unconfigured';
  if (systemMtUsable === true) return 'configured';
  if (systemMtUsable === false) return 'unconfigured';
  return 'unknown';
}

/** 纯本地是否已配置；不传语言包状态时按「未显式配置」处理（首装不误报可用）。 */
export function localConfigured(
  view: ConfigView | null | undefined,
  systemMtUsable: boolean | null = false,
): boolean {
  return localMethodState(view, systemMtUsable) === 'configured';
}

/** 云端文字是否已配置（全局一份）：读 `llm.tasks.translate` 的主 / 备后端。 */
export function textConfigured(view: ConfigView | null | undefined): boolean {
  return textRouteConfigured(view);
}

/**
 * 云端音到音是否已配置：只认 `cloud_status`。
 * 票 13：状态还没读到 / 读失败 = unknown，不按结构判断冒充「已配置」，也不写「未配置」（调用方按 unknown 展示）。
 */
export function cloudConfigured(view: ConfigView | null | undefined, status: CloudStatusDto | null | undefined): boolean {
  const provider = getString(view, 'link.cloud.provider', 'gemini') === 'doubao' ? 'doubao' : 'gemini';
  // 没确认过音频上云告知 = 没配置好：按钮点进去就是补告知与凭据，不在默认页悄悄可用。
  if (cloudConsent(view as Record<string, unknown> | null)[provider] !== true) return false;
  const st = statusOf(status, provider);
  return st?.available === true;
}

export function methodConfigured(
  view: ConfigView | null | undefined,
  method: TranslateMethod,
  status: CloudStatusDto | null | undefined,
): boolean {
  if (method === 'local') return localConfigured(view);
  if (method === 'text') return textConfigured(view);
  return cloudConfigured(view, status);
}

/**
 * 每方向的当前方式：只认配置里的三值 scheme（票 09）。
 * 缺失 / 旧布尔值一律按 schema 默认的 `local`，**不按别的配置猜**——否则会出现
 * 「界面显示云端文字、实际 scheme 是 local」的静默切换。未配置就显示未配置提示，让用户自己选。
 */
export function methodOf(view: ConfigView | null | undefined, direction: Direction): TranslateMethod {
  const scheme = getString(view, `link.${direction}.scheme`, 'local');
  if (scheme === 'cloud') return 'cloud';
  if (scheme === 'text') return 'text';
  return 'local';
}

function defaultLocalId(view: ConfigView | null | undefined): string {
  const primary = localPrimaryId(view);
  if (primary !== '') return localBackendUsable(view, primary) ? primary : localRouteBackendId(view);
  // 空主后端 = 运行时系统翻译兜底：弹框预填与真值同源，不要再从已有 Ollama 后端里猜一个。
  const sys = anyBackend(view, (id, kind) => kind === 'system_mt' && backendEntry(view, id) !== null);
  return sys ?? localRouteBackendId(view);
}

function defaultTextId(view: ConfigView | null | undefined): string {
  const primary = getString(view, 'llm.tasks.translate.primary');
  const primaryKind = primary !== '' ? backendKind(view, primary) : '';
  if (primary !== '' && !['', 'ollama', 'lmstudio', 'system_mt'].includes(primaryKind)) return primary;
  const withKey = anyBackend(view, (id) => cloudTextBackendUsable(view, id));
  if (withKey) return withKey;
  const anyCloud = anyBackend(view, (id, kind) => !['ollama', 'lmstudio', 'system_mt'].includes(kind));
  return anyCloud ?? 'openai';
}

export function localDraft(view: ConfigView | null | undefined): LocalConfigDraft {
  const providerId = defaultLocalId(view);
  const provider = providerForDisplay(view, providerId);
  const form = backendEntry(view, providerId);
  return {
    providerId,
    baseUrl: form?.baseUrl ?? provider.baseUrl,
    model: form?.model ?? provider.model,
    sysmtFallback: getPath(view, 'llm.local.system_mt_fallback') !== false,
  };
}

export function textDraft(view: ConfigView | null | undefined): TextConfigDraft {
  const providerId = defaultTextId(view);
  const form = backendEntry(view, providerId);
  const provider = providerForDisplay(view, providerId);
  return {
    providerId,
    baseUrl: form?.baseUrl ?? provider.baseUrl,
    model: form?.model ?? provider.model,
    hasKey: form?.hasKey ?? false,
    apiKey: '',
    failure: failureStrategyOf(view),
    sysmtFallback: getPath(view, 'llm.fallback.system_mt') !== false,
  };
}

export function cloudDraft(view: ConfigView | null | undefined): CloudConfigDraft {
  return {
    provider: getString(view, 'link.cloud.provider', 'gemini') === 'doubao' ? 'doubao' : 'gemini',
    gemini: {
      auth: getString(view, 'link.cloud.gemini.auth', 'adc') === 'api_key' ? 'api_key' : 'adc',
      apiKey: '',
      hasKey: getString(view, 'link.cloud.gemini.api_key') !== '',
      project: getString(view, 'link.cloud.gemini.project'),
      location: getString(view, 'link.cloud.gemini.location', 'global'),
      model: getString(view, 'link.cloud.gemini.model'),
      mode: getString(view, 'link.cloud.gemini.mode', 'translate'),
    },
    doubao: {
      apiKey: '',
      hasApiKey: getString(view, 'link.cloud.doubao.api_key') !== '',
      appKey: '',
      hasAppKey: getString(view, 'link.cloud.doubao.app_key') !== '',
      accessKey: '',
      hasAccessKey: getString(view, 'link.cloud.doubao.access_key') !== '',
      mode: getString(view, 'link.cloud.doubao.mode', 's2s'),
      voice: getString(view, 'link.cloud.doubao.voice'),
    },
    consented: cloudConsent(view as Record<string, unknown> | null),
  };
}

function failureStrategyOf(view: ConfigView | null | undefined): FailureStrategy {
  const mode = getString(view, 'llm.tasks.translate.mode', 'cloud');
  if (mode !== 'primary_fallback') return 'single';
  const primary = getString(view, 'llm.tasks.translate.primary');
  const fallback = getString(view, 'llm.tasks.translate.fallback');
  const primaryLocal = localBackendUsable(view, primary);
  const fallbackLocal = localBackendUsable(view, fallback);
  if (!primaryLocal && fallbackLocal) return 'cloud_primary';
  if (primaryLocal && !fallbackLocal && fallback !== '') return 'local_primary';
  return 'single';
}

export function localProviderOptions(currentId: string): { value: string; label: string }[] {
  const base = SELECTABLE_PROVIDERS.filter((p) => p.local || isSystemMt(p)).map((p) => ({ value: p.id, label: p.display }));
  if (currentId !== '' && !base.some((o) => o.value === currentId)) {
    const current = providerById(currentId);
    if (current) base.push({ value: current.id, label: current.display });
  }
  return base;
}

export function textProviderOptions(currentId: string): { value: string; label: string }[] {
  const base = SELECTABLE_PROVIDERS.filter((p) => !p.local && !isSystemMt(p)).map((p) => ({ value: p.id, label: p.display }));
  if (currentId !== '' && !base.some((o) => o.value === currentId)) {
    const current = providerById(currentId);
    if (current) base.push({ value: current.id, label: `${current.display}（已保存 · 仅保留）` });
  }
  return base;
}

function keyProblem(p: AiProvider, hasKey: boolean, apiKey: string): MessageKey | null {
  if (!p.local && !isSystemMt(p) && !hasKey && sanitizeApiKey(apiKey) === '') return 'settings.v3.key.missing';
  return null;
}

export function validateLocalDraft(draft: LocalConfigDraft): DraftError {
  const p = providerById(draft.providerId);
  if (!p || (!p.local && !isSystemMt(p))) return 'settings.v3.methods.need_configure';
  const problem = formProblem(p, draft);
  return problem ? (FORM_PROBLEM_KEY[problem] as MessageKey) : null;
}

export function validateTextDraft(
  view: ConfigView | null | undefined,
  draft: TextConfigDraft,
): DraftError {
  const p = providerForDisplay(view, draft.providerId);
  const known = providerById(draft.providerId) ?? p;
  if (known.local || isSystemMt(known)) return 'settings.v3.methods.need_configure';
  const problem = formProblem(known, draft);
  if (problem) return FORM_PROBLEM_KEY[problem] as MessageKey;
  const key = keyProblem(known, draft.hasKey, draft.apiKey);
  if (key) return key;
  if (draft.failure !== 'single' && localBackendId(view) === null) return 'settings.v3.fail.missing';
  return null;
}

function localBackendId(view: ConfigView | null | undefined): string | null {
  return layerBackends(view).find((b) => b.local && localBackendUsable(view, b.id))?.id ?? null;
}

export function validateCloudDraft(draft: CloudConfigDraft): DraftError {
  if (!draft.consented[draft.provider]) return 'settings.v3.dialog.consent_required';
  if (draft.provider === 'doubao') {
    const d = draft.doubao;
    const one = d.hasApiKey || sanitizeApiKey(d.apiKey) !== '';
    const pair =
      (d.hasAppKey || sanitizeApiKey(d.appKey) !== '') && (d.hasAccessKey || sanitizeApiKey(d.accessKey) !== '');
    if (!one && !pair) return 'settings.v3.key.missing';
    return null;
  }
  const g = draft.gemini;
  if (g.location !== 'global') return 'scheme.reason.location';
  if (g.auth === 'adc') {
    if (g.project.trim() === '') return 'scheme.reason.project';
  } else {
    if (!g.hasKey && sanitizeApiKey(g.apiKey) === '') return 'settings.v3.key.missing';
    if (g.project.trim() === '') return 'scheme.reason.project';
  }
  if (g.mode === 'live' && g.model.trim() === '') return 'scheme.reason.model';
  return null;
}

/**
 * 纯本地保存：只写 `llm.local.*` 与本机后端条目；不碰云端文字的 `llm.tasks.translate` / Key / 失败策略。
 * 两个弹框的补丁键因此互不重叠（后端条目按各自服务商 id 写，纯本地只可能写本机后端）。
 */
export function localSavePatch(draft: LocalConfigDraft): { path: string; value: Record<string, unknown> } {
  const p = providerById(draft.providerId) ?? providerForDisplay(null, draft.providerId);
  const entry =
    p.kind === 'system_mt'
      ? { kind: p.kind }
      : { kind: p.kind, base_url: draft.baseUrl.trim(), model: draft.model.trim() };
  return {
    path: 'llm',
    value: {
      backends: { [p.id]: entry },
      local: { primary: p.id, system_mt_fallback: draft.sysmtFallback },
    },
  };
}

/** 云端文字保存：一次补丁写后端、Key（仅新填时）与失败策略。 */
export function textSavePatch(
  view: ConfigView | null | undefined,
  draft: TextConfigDraft,
): { path: string; value: Record<string, unknown> } {
  const p = providerForDisplay(view, draft.providerId);
  const entry: Record<string, unknown> = {
    kind: p.kind,
    base_url: draft.baseUrl.trim(),
    model: draft.model.trim(),
  };
  const key = sanitizeApiKey(draft.apiKey);
  if (key !== '') entry.api_key = key;
  const localId = localBackendId(view);
  const translate: Record<string, unknown> =
    draft.failure === 'cloud_primary' && localId !== null
      ? { mode: 'primary_fallback', primary: p.id, fallback: localId }
      : draft.failure === 'local_primary' && localId !== null
        ? { mode: 'primary_fallback', primary: localId, fallback: p.id }
        : { mode: 'cloud', primary: p.id, fallback: null };
  return {
    path: 'llm',
    value: {
      backends: { [p.id]: entry },
      tasks: { translate },
      fallback: { system_mt: draft.sysmtFallback },
    },
  };
}

/** 云端音到音保存：一次补丁写 `link.cloud.*`，只含用户新填的凭据。 */
export function cloudSavePatch(draft: CloudConfigDraft): { path: string; value: Record<string, unknown> } {
  const gemini: Record<string, unknown> = {
    auth: draft.gemini.auth,
    project: draft.gemini.project.trim(),
    location: draft.gemini.location,
    model: draft.gemini.model.trim(),
    mode: draft.gemini.mode,
  };
  const gKey = sanitizeApiKey(draft.gemini.apiKey);
  if (gKey !== '') gemini.api_key = gKey;

  const doubao: Record<string, unknown> = { mode: draft.doubao.mode, voice: draft.doubao.voice };
  const dKey = sanitizeApiKey(draft.doubao.apiKey);
  const dApp = sanitizeApiKey(draft.doubao.appKey);
  const dAccess = sanitizeApiKey(draft.doubao.accessKey);
  if (dKey !== '') doubao.api_key = dKey;
  if (dApp !== '') doubao.app_key = dApp;
  if (dAccess !== '') doubao.access_key = dAccess;

  const consent: Record<string, boolean> = {};
  if (draft.consented[draft.provider]) consent[draft.provider] = true;
  return {
    path: 'link',
    value: {
      cloud: {
        provider: draft.provider,
        consent,
        gemini,
        doubao,
      },
    },
  };
}

/** 切换只写本方向 scheme；另一方向与所有配置内容都不出现在补丁里。 */
export function selectMethodPatch(direction: Direction, method: TranslateMethod): { path: string; value: TranslateMethod } {
  return { path: `link.${direction}.scheme`, value: method };
}

export interface TranslateSettings {
  method(direction: Direction): TranslateMethod;
  configured(method: TranslateMethod): boolean;
  localDraft(): LocalConfigDraft;
  textDraft(): TextConfigDraft;
  cloudDraft(): CloudConfigDraft;
}

/** 绑定一份配置快照的适配器；`view` / `status` 变化时由 Svelte `$derived` 重建。 */
export function createTranslateSettings(
  view: ConfigView | null | undefined,
  status: CloudStatusDto | null | undefined,
): TranslateSettings {
  return {
    method: (direction) => methodOf(view, direction),
    configured: (method) => methodConfigured(view, method, status),
    localDraft: () => localDraft(view),
    textDraft: () => textDraft(view),
    cloudDraft: () => cloudDraft(view),
  };
}

/** 测试与调用方需要知道某个后端是不是本机后端。 */
export function backendIsLocal(view: ConfigView | null | undefined, id: string): boolean {
  const kind = backendKind(view, id);
  return kind === 'ollama' || kind === 'lmstudio' || kind === 'system_mt';
}

/** `layerBackends` 的薄封装，供弹框判断主备选项是否可用。 */
export function hasTextBackends(view: ConfigView | null | undefined): boolean {
  return layerBackends(view).length > 0;
}
