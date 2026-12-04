// AI 服务设置页的纯函数（可单测，不依赖 Svelte）。配置读写只走 get_config/set_config，不新增配置键。
// 密钥规则：前端永不持有明文——读回来的 `api_key` 要么是空串（没填），要么是后端脱敏占位；只有用户刚敲的新 Key
// 会出现在一次 `set_config` 补丁里（保存成功后立即从内存丢弃）。
import { sanitizeApiKey } from '../../wizard/logic';
import { asProvider, providerLabel, readLinkConfig, translateCoverage, type TranslateCoverage } from '../../link/scheme';
import {
  aiConfigured as sharedAiConfigured,
  localRouteConfigured,
  primaryTextBackendId,
  textMethodOf,
  textRouteConfigured,
} from '../../link/readiness';
import { getPath } from '../logic';
import type { ConfigView } from '../types';
import { t, tf, type MessageKey } from '$lib/i18n';
import { DEFAULT_PROVIDER_ID, isSystemMt, providerById, SELECTABLE_PROVIDER_IDS, type AiProvider, type BackendKind } from './providers';

/** 后端 `get_config` 回传的密钥占位（见 src-tauri `config_svc::SECRET_MASK`）。 */
export const SECRET_MASK = '********';

/**
 * 首次引导自动测试专用的草稿后端（票 15 P2-4）。
 * 配置补丁没有删除语义，测试完只能清空内容、条目仍在；它不是用户后端，
 * 任何后端枚举（设置页/方式列表）都必须过滤，避免出现可选中的幽灵后端。
 */
export const WIZARD_DRAFT_BACKEND = '__wizard_draft';

export function isWizardDraftBackend(id: string): boolean {
  return id === WIZARD_DRAFT_BACKEND;
}

export interface BackendEntry {
  kind: string;
  baseUrl: string;
  model: string;
  /** 后端是否已保存了 Key（只知道有没有，读不到内容）。 */
  hasKey: boolean;
}

function str(v: unknown): string {
  return typeof v === 'string' ? v : '';
}

/** `llm.backends.<id>`；不存在返回 null。 */
export function backendEntry(config: ConfigView | null | undefined, id: string): BackendEntry | null {
  const raw = getPath(config, `llm.backends.${id}`);
  if (raw === null || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  return { kind: str(o.kind), baseUrl: str(o.base_url), model: str(o.model), hasKey: str(o.api_key) !== '' };
}

/** 表单初值：已保存的后端用它自己的值，否则用服务商清单的默认值。 */
export function formFor(config: ConfigView | null | undefined, p: AiProvider): { baseUrl: string; model: string } {
  const e = backendEntry(config, p.id);
  return e ? { baseUrl: e.baseUrl, model: e.model } : { baseUrl: p.baseUrl, model: p.model };
}

export function translatePrimary(config: ConfigView | null | undefined): string {
  return str(getPath(config, 'llm.tasks.translate.primary'));
}

export function isDefaultTranslate(config: ConfigView | null | undefined, id: string): boolean {
  return translatePrimary(config) === id;
}

/**
 * 初始选中的服务商：翻译主后端对应的那家。
 * - 可选清单里的直接返回；
 * - 历史项只有**已保存 Key**时才作为「已保存 · 仅保留」继续显示（不丢 Key）；
 * - 其余历史项（含 schema 默认的 deepseek、无 Key 的旧项）统一落到唯一的「OpenAI 兼容」出口；
 * - **不在已知清单里的自定义/未知后端保留原 id**（不回退默认商，避免「显示 DeepSeek、实际走原 provider」）。
 */
export function initialProviderId(config: ConfigView | null | undefined): string {
  const name = translatePrimary(config);
  const e = name ? backendEntry(config, name) : null;
  if (!name || !e) return DEFAULT_PROVIDER_ID;
  const known = providerById(name);
  if (!known) return name;
  if ((SELECTABLE_PROVIDER_IDS as readonly string[]).includes(known.id)) return known.id;
  return e.hasKey ? known.id : DEFAULT_PROVIDER_ID;
}

/**
 * 界面显示用的服务商：已知项原样返回；未知/自定义后端构造一个只读展示项，
 * 保留原 id 与后端协议，显示「自定义（{id}）」，绝不回退成默认商。
 */
export function providerForDisplay(config: ConfigView | null | undefined, id: string): AiProvider {
  const known = providerById(id);
  if (known) return known;
  const e = backendEntry(config, id);
  return {
    id,
    kind: (e?.kind || 'openai_compat') as BackendKind,
    display: tf('translate.custom', { provider: id }),
    baseUrl: e?.baseUrl ?? '',
    model: e?.model ?? '',
    local: false,
    keyHost: null,
  };
}

/**
 * AI 是否“已配好”（首页“去设置 AI”横幅、首页“没填 Key”、托盘 `ai_unconfigured` 的共同判据）。
 * 唯一真源：`lib/link/readiness.ts::aiConfigured`——按每个方向的 `link.<dir>.scheme` 取对应主后端：
 * 纯本地读 `llm.local.primary`，云端文字读 `llm.tasks.translate`，云端音到音不要求文字后端。
 */
export function aiConfigured(config: ConfigView | null | undefined): boolean {
  return sharedAiConfigured(config);
}

export type UrlProblem = 'invalid' | 'not_loopback';

const LOOPBACK_HOSTS = new Set(['127.0.0.1', 'localhost', '[::1]', '::1']);

/**
 * 表单校验问题（设置页与引导同一套）：地址空 / 地址格式 / 本地非回环 / 模型名为空。
 * 自定义（OpenAI 兼容）的地址与模型名都是必填；预置厂商地址有默认值。
 */
export type FormProblem = 'url_required' | 'url_invalid' | 'url_not_loopback' | 'model_required';

export function formProblem(p: AiProvider, form: { baseUrl: string; model: string }): FormProblem | null {
  if (isSystemMt(p)) return null;
  if (form.baseUrl.trim() === '') return 'url_required';
  const u = urlProblem(form.baseUrl, p.local);
  if (u === 'invalid') return 'url_invalid';
  if (u === 'not_loopback') return 'url_not_loopback';
  if (form.model.trim() === '') return 'model_required';
  return null;
}

/** 校验问题 → 文案键（逐字文案以组件与测试为准；设置页与引导共用）。 */
export const FORM_PROBLEM_KEY: Record<FormProblem, string> = {
  url_required: 'settings.ai.url.required',
  url_invalid: 'settings.ai.url.invalid',
  url_not_loopback: 'settings.ai.url.not_loopback',
  model_required: 'settings.ai.model.required',
};

/** 地址校验：必须是 http(s)；本地后端只允许回环地址（与后端 `ptt_translate::local::is_loopback` 同口径）。 */
export function urlProblem(raw: string, local: boolean): UrlProblem | null {
  let u: URL;
  try {
    u = new URL(raw.trim());
  } catch {
    return 'invalid';
  }
  if (u.protocol !== 'http:' && u.protocol !== 'https:') return 'invalid';
  if (u.hostname === '') return 'invalid';
  if (local && !LOOPBACK_HOSTS.has(u.hostname)) return 'not_loopback';
  return null;
}

/** 保存补丁（merge patch）：`newKey` 为 null/空 = 不改 Key（补丁里不出现 `api_key`）。 */
export function buildSavePatch(
  p: AiProvider,
  form: { baseUrl: string; model: string },
  newKey: string | null,
): Record<string, unknown> {
  if (isSystemMt(p)) return { llm: { backends: { [p.id]: { kind: p.kind } } } };
  const entry: Record<string, unknown> = { kind: p.kind, base_url: form.baseUrl.trim(), model: form.model.trim() };
  const key = newKey === null ? '' : sanitizeApiKey(newKey);
  if (!p.local && key !== '') entry.api_key = key;
  return { llm: { backends: { [p.id]: entry } } };
}

/** 清除 Key：写空串（占位值才是“不改”，空串是“清空”）。 */
export function buildClearKeyPatch(p: AiProvider): Record<string, unknown> {
  return { llm: { backends: { [p.id]: { api_key: '' } } } };
}

/** 设为默认翻译后端：只写已有的 `llm.tasks.translate.{mode,primary,fallback}`；本地后端必须配 mode=local，否则路由器拒绝构建。 */
export function buildDefaultPatch(p: AiProvider): Record<string, unknown> {
  return { llm: { tasks: { translate: { mode: p.local ? 'local' : 'cloud', primary: p.id, fallback: null } } } };
}

/**
 * 把界面实际显示的服务商落成真值（票 03）：只写 mode/primary，不动用户已配的 fallback。
 * 用于首次加载对齐——界面已回落显示 OpenAI 兼容，真值却还是无 Key 的旧后端时，填了 Key 也必须命中新后端。
 */
export function buildPrimaryPatch(p: AiProvider): Record<string, unknown> {
  return { llm: { tasks: { translate: { mode: p.local ? 'local' : 'cloud', primary: p.id } } } };
}

/** 界面显示的服务商与真值不一致时返回要对齐的服务商；一致返回 null。 */
export function primaryAlignment(config: ConfigView | null | undefined): AiProvider | null {
  if (!config) return null;
  const id = initialProviderId(config);
  if (id === translatePrimary(config)) return null;
  return providerById(id) ?? null;
}

/** 测试连接失败的分类（只决定给用户哪句白话；错误码本身不上界面）。 */
export type TestFailKind =
  | 'auth'
  | 'net'
  | 'timeout'
  | 'model'
  | 'rate'
  | 'quota'
  | 'server'
  | 'unconfigured'
  | 'local_down'
  | 'other';

const TEST_FAIL_KEY: Record<TestFailKind, MessageKey> = {
  auth: 'settings.v3.test.auth',
  net: 'settings.v3.test.net',
  timeout: 'settings.v3.test.timeout',
  model: 'settings.v3.test.model',
  rate: 'settings.v3.test.rate',
  quota: 'settings.v3.test.quota',
  server: 'settings.v3.test.server',
  unconfigured: 'settings.v3.test.unconfigured',
  local_down: 'settings.v3.test.local_down',
  other: 'settings.v3.test.fail',
};

/** 后端错误码 → 测试连接失败分类（逐字文案以组件与测试为准）。 */
export function testFailKind(code: string | null | undefined): TestFailKind {
  switch (code) {
    case 'E_TR_AUTH':
      return 'auth';
    case 'E_TR_NET':
      return 'net';
    case 'E_TR_TIMEOUT':
      return 'timeout';
    case 'E_TR_BAD':
      return 'model';
    case 'E_TR_RATE':
      return 'rate';
    case 'E_TR_QUOTA':
      return 'quota';
    case 'E_TR_SERVER':
      return 'server';
    case 'E_TR_UNCONFIGURED':
      return 'unconfigured';
    case 'E_TR_LOCAL_DOWN':
      return 'local_down';
    default:
      return 'other';
  }
}

/** 测试连接失败文案键。 */
export function testFailKey(code: string | null | undefined): MessageKey {
  return TEST_FAIL_KEY[testFailKind(code)];
}

/** 毫秒 → 一位小数秒（不足 0.1 秒显示 0.1）。 */
export function formatSeconds(ms: number): string {
  return Math.max(0.1, Math.round(ms / 100) / 10).toFixed(1);
}

/** 服务商展示名（找不到则原样显示 id）。 */
export const providerName = (id: string): string => providerById(id)?.display ?? id;

/**
 * 当前翻译服务商（按方向 scheme 选出的文字主后端，且可用）；未配置返回 null。
 * 与 `aiConfigured` 同一判据，保证界面说的「当前翻译」和后端实际能否翻译一致。
 */
export function currentTranslateProvider(config: ConfigView | null | undefined): AiProvider | null {
  if (!aiConfigured(config)) return null;
  const name = primaryTextBackendId(config);
  // 双方向云端音到音时文字后端只是信息展示；没有文字主后端返回 null。
  if (name === '') return null;
  // 未知/自定义后端保留原 id（显示「自定义（{id}）」），不按协议回退成默认商。
  return providerForDisplay(config, name);
}

/** 当前翻译服务商显示名；未配置返回 null。 */
export function currentTranslateName(config: ConfigView | null | undefined): string | null {
  return currentTranslateProvider(config)?.display ?? null;
}

/**
 * 当前实际使用的翻译方式显示名（完成页 / 概览；票 15 P2-5）。
 * 与设置页同源：只读配置里的 `link.<dir>.scheme` 与 `link.cloud.provider`。
 * 云端音到音时显示「{供应商} 实时同传」，不能沿用文字后端名冒充当前方式。
 */
export function currentTranslateMethodName(config: ConfigView | null | undefined): string | null {
  if (!config) return null;
  const link = readLinkConfig(config as Record<string, unknown>);
  if (link.listenScheme === 'cloud' || link.speakScheme === 'cloud') {
    return tf('wizard.tr.realtime_name', { provider: providerLabel(link.provider) });
  }
  return currentTranslateName(config);
}

export function scopedProvider(p: AiProvider): string {
  if (p.kind === 'system_mt') return p.display;
  const name = p.display.replace('（本机）', '');
  return p.local ? tf('translate.now.local', { name }) : tf('translate.now.cloud', { name });
}

/**
 * 常驻「现在用：X」（03 §1 A1d，票 74）：读 primary/fallback 与 never_cloud_fallback。
 * 无切换时也显示；未配置写「现在用：还没设置」。
 * `primaryOverride` 供设置页在用户刚换服务商、父级配置尚未回来时保持即时真值（票 29）。
 */
export function nowUsingLine(config: ConfigView | null | undefined, primaryOverride?: string | null): string {
  const override = typeof primaryOverride === 'string' && primaryOverride !== '' ? primaryOverride : null;
  const p = override ? providerForDisplay(config, override) : currentTranslateProvider(config);
  if (!p) return t('translate.now.unset');
  if (override) {
    // 与 `aiConfigured` 同口径：本机 / 系统翻译免 Key；云端必须有已保存 Key；未知后端不冒充可用。
    const usable = p.local || p.kind === 'system_mt' || (backendEntry(config, override)?.hasKey ?? false);
    if (!usable) return t('translate.now.unset');
  }
  const fbRaw = getPath(config, 'llm.tasks.translate.fallback');
  const fb = typeof fbRaw === 'string' && fbRaw !== '' ? providerForDisplay(config, fbRaw) : null;
  const primary = scopedProvider(p);
  let line = fb
    ? tf('translate.now.with_fallback', { primary, fallback: scopedProvider(fb) })
    : tf('translate.now', { provider: primary });
  if (getPath(config, 'llm.never_cloud_fallback') === true) line += t('translate.now.no_cloud');
  return line;
}

/** 标准句「现在用：{服务商}」（全角冒号）；未配置统一写「现在用：还没设置」（票 76：与设置/设备同一句话）。 */
export function translateLine(name: string | null | undefined): string {
  return name ? tf('translate.now', { provider: name }) : t('translate.now.unset');
}


/** 翻译服务行的内联真值（票 76）：三态互斥——还没填 Key / 没用通 / 现在用：{模型}。 */
export type TranslateInlineState = { kind: 'missing_key' | 'unusable' | 'in_use'; text: string };

/** 某个服务商当前配置的模型名；没有配置返回空串（不猜默认值）。 */
export function providerModel(config: ConfigView | null | undefined, id: string): string {
  return backendEntry(config, id)?.model ?? providerById(id)?.model ?? '';
}

/** 配置快照是否已携带 `llm` 段（区分 `null` / 局部替身「尚未加载」与真实配置「已加载但未填 Key」）。 */
export function hasTranslateConfig(config: ConfigView | null | undefined): boolean {
  if (!config) return false;
  const llm = config.llm;
  return llm !== null && typeof llm === 'object';
}

/** 自测项里翻译相关项是否明确失败（供全局状态条与设备状态页共用同一判据）。 */
export function isTranslateCheckFailed(
  items: readonly { id: string; state: string }[] | null | undefined,
): boolean {
  return (items ?? []).some(
    (i) => (i.id === 'env.translate' || i.id === 'setup.translate') && i.state === 'fail',
  );
}

/** 方案覆盖 → 云端分支文案；两方向都本地返回 null（沿用本地腿的真值文案）。 */
function cloudCoverageText(config: ConfigView | null | undefined): { coverage: TranslateCoverage; text: string | null } {
  const coverage = translateCoverage(readLinkConfig(config ?? null));
  const text =
    coverage === 'both_cloud'
      ? t('translate.inline.cloud_all')
      : coverage === 'listen_cloud'
        ? t('translate.inline.cloud_listen')
        : coverage === 'speak_cloud'
          ? t('translate.inline.cloud_speak')
          : null;
  return { coverage, text };
}

/**
 * 翻译服务行的唯一真值。`failed` 来自本轮检查（设备状态 / 首页），未知时按可用处理。
 * 配置尚未加载（`null` 或不含 `llm` 段）返回 `null`；已加载但未配置或云服务商没填 Key → 还没填 Key；
 * 已配置但检查失败 → 没用通；否则 → 现在用：{模型}。
 *
 * 方案维度（N-1298）：双方向云端实时 → 本地 LLM 不是必设项，固定 in_use 且不判 missing_key；
 * 单方向云端 → 本地腿（另一方向）仍按真实状态判 kind，文案带方向（不冒充「现在用」）。
 * 本地腿的状态仍决定结论级别，避免「云端旁听 + 发言没配」被误报成可以开会。
 */
export function translateInlineState(
  config: ConfigView | null | undefined,
  failed = false,
): TranslateInlineState | null {
  if (!hasTranslateConfig(config)) return null;
  const { coverage, text: cloudText } = cloudCoverageText(config);
  if (coverage === 'both_cloud') return { kind: 'in_use', text: cloudText ?? t('translate.inline.cloud_all') };
  const withCloud = (kind: TranslateInlineState['kind'], text: string): TranslateInlineState => ({
    kind,
    text: cloudText ?? text,
  });
  // 文字腿按非云端方向的 scheme 取主后端：纯本地读 `llm.local.primary`，不再借云端文字路由（P2-4）。
  const primary = primaryTextBackendId(config);
  const method = textMethodOf(config, 'listen') === 'cloud' ? textMethodOf(config, 'speak') : textMethodOf(config, 'listen');
  const textUsable = method === 'local' ? localRouteConfigured(config) : method === 'text' ? textRouteConfigured(config) : true;
  const p = currentTranslateProvider(config);
  if (!primary || !p || !textUsable) return withCloud('missing_key', t('translate.inline.missing_key'));
  const e = backendEntry(config, primary);
  const local = p.local || p.kind === 'system_mt';
  if (!local && e && !e.hasKey) return withCloud('missing_key', t('translate.inline.missing_key'));
  if (!e && p.kind !== 'system_mt') return withCloud('unusable', t('translate.inline.unusable'));
  if (failed) return withCloud('unusable', t('translate.inline.unusable'));
  if (local) return withCloud('in_use', tf('translate.inline.in_use_provider', { provider: p.display }));
  const model = e?.model || p.model;
  return withCloud(
    'in_use',
    model ? tf('translate.inline.in_use', { model }) : tf('translate.inline.in_use_provider', { provider: p.display }),
  );
}

/** 从实时配置 + 最近自测项派生翻译服务实时状态；配置尚未加载时返回 `null`（主窗口状态条与设备状态页共用）。 */
export function deriveTranslateRealtime(
  config: ConfigView | null | undefined,
  items: readonly { id: string; state: string }[] | null | undefined,
): TranslateInlineState | null {
  return translateInlineState(config, isTranslateCheckFailed(items));
}

/**
 * 结构化三态 → 展示问题（主窗口状态条与设备状态页共用，票 02）。
 * 这是「实时配置说法」唯一的映射入口：新增方案分支（如云端实时不需要本地 Key，N-1298）
 * 只改这里与 `translateInlineState`，不允许状态条/设备页各写一份。
 */
export function translateInlineProblem(
  kind: TranslateInlineState['kind'] | null | undefined,
): 'missing_key' | 'unusable' | null {
  if (kind === 'missing_key') return 'missing_key';
  if (kind === 'unusable') return 'unusable';
  return null;
}

/** 实时配置已可用（`in_use`）：旧自测的「没填 Key / 未配置」结论不再作数（状态条与设备页共用）。 */
export function translateRealtimeInUse(kind: TranslateInlineState['kind'] | null | undefined): boolean {
  return kind === 'in_use';
}

/** 检查项是否属于「翻译未配置 / 没 Key」（旧自测结论；实时可用时要跳过）。 */
export function isTranslateUnsetItem(
  item: { id: string; reason?: string | null } | null | undefined,
): boolean {
  return (
    (item?.id === 'env.translate' && item.reason === 'no_key') ||
    (item?.id === 'setup.translate' && item.reason === 'unset')
  );
}

/** 一组检查项里是否有「翻译未配置 / 没 Key」。 */
export function hasTranslateUnset(items: readonly { id: string; reason?: string | null }[]): boolean {
  return items.some((i) => isTranslateUnsetItem(i));
}

/** 引导里的服务商选择 → 显示名（云端/本机/系统翻译都按所选服务商 id；未选/稍后为 null）。 */
export function wizardTranslateName(
  choice: 'cloud' | 'local' | 'system_mt' | 'realtime' | 'later' | null,
  providerId?: string,
): string | null {
  if (choice === 'cloud') return providerById(providerId ?? DEFAULT_PROVIDER_ID)?.display ?? null;
  if (choice === 'local') return providerById(providerId ?? 'ollama')?.display ?? null;
  if (choice === 'system_mt') return providerById('system_mt')?.display ?? null;
  if (choice === 'realtime') {
    return tf('wizard.tr.realtime_name', { provider: providerLabel(asProvider(providerId)) });
  }
  return null;
}
