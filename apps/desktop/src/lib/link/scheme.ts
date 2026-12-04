// 双同传方案（ADR-0020 / 票 05）的只读派生：两方向方案、服务商 / 模式、可用性原因、字幕窗方案标识。
// 只读同一份 `link.*` 配置；运行中方向以 `link_state` 为准（降级回本地后显示本地）。
import type { CloudStatusDto, LinkStateData } from '$lib/bindings';
import { t, tf, type MessageKey } from '$lib/i18n';
import { directionWired } from './capabilities';

export type Direction = 'listen' | 'speak';
/** 音频是否上云。`text` 是 2026-12-03 起的第三种翻译方式（音频本地、文字云端），对云腿判定等同 `local`。 */
export type Scheme = 'local' | 'cloud';
/** `link.<dir>.scheme` 的三种翻译方式（票 09）：纯本地 / 云端文字 / 云端音到音。 */
export type MethodScheme = Scheme | 'text';
/** 本地音频时的文字翻译来源（票 28）：纯本地（本机 / 系统翻译）或云端文字。 */
export type TextMethod = 'local' | 'text';
export type Provider = 'gemini' | 'doubao';
export type RuntimeLinkState = Partial<Record<Direction, LinkStateData | null>>;

export interface LinkConfigView {
  listenScheme: MethodScheme;
  speakScheme: MethodScheme;
  provider: Provider;
  geminiMode: string;
  doubaoMode: string;
}

export const DEFAULT_LINK_CONFIG: LinkConfigView = {
  listenScheme: 'local',
  speakScheme: 'local',
  provider: 'gemini',
  geminiMode: 'translate',
  doubaoMode: 's2s',
};

const MODE_LABEL: Record<Provider, Record<string, MessageKey>> = {
  gemini: {
    translate: 'scheme.mode.gemini.translate',
    live: 'scheme.mode.gemini.live',
  },
  doubao: {
    s2s: 'scheme.mode.doubao.s2s',
    s2t: 'scheme.mode.doubao.s2t',
  },
};

const MODE_NOTE: Record<Provider, Record<string, MessageKey>> = {
  gemini: {
    translate: 'scheme.mode.note.gemini.translate',
    live: 'scheme.mode.note.gemini.live',
  },
  doubao: {
    s2s: 'scheme.mode.note.doubao.s2s',
    s2t: 'scheme.mode.note.doubao.s2t',
  },
};

const PROVIDER_LABEL: Record<Provider, MessageKey> = {
  gemini: 'scheme.provider.gemini',
  doubao: 'scheme.provider.doubao',
};

export const MODE_OPTIONS: Record<Provider, readonly string[]> = {
  gemini: ['translate', 'live'],
  doubao: ['s2s', 's2t'],
};

export const asScheme = (v: unknown): Scheme => (v === 'cloud' ? 'cloud' : 'local');
/** 配置里的三值方案：`text` 必须保留，不能被压成 `local`（票 09）。 */
export const asMethodScheme = (v: unknown): MethodScheme =>
  v === 'cloud' ? 'cloud' : v === 'text' ? 'text' : 'local';
export const asProvider = (v: unknown): Provider => (v === 'doubao' ? 'doubao' : 'gemini');

function at(raw: Record<string, unknown> | null, path: string): unknown {
  let cur: unknown = raw;
  for (const seg of path.split('.')) {
    if (cur === null || typeof cur !== 'object') return undefined;
    cur = (cur as Record<string, unknown>)[seg];
  }
  return cur;
}

const str = (raw: Record<string, unknown> | null, path: string): string =>
  typeof at(raw, path) === 'string' ? (at(raw, path) as string) : '';

/** 从完整配置快照读 `link.*`；缺省 = 本地 / Gemini / translate。 */
export function readLinkConfig(raw: Record<string, unknown> | null): LinkConfigView {
  const provider = asProvider(at(raw, 'link.cloud.provider'));
  return {
    listenScheme: asMethodScheme(at(raw, 'link.listen.scheme')),
    speakScheme: asMethodScheme(at(raw, 'link.speak.scheme')),
    provider,
    geminiMode: str(raw, 'link.cloud.gemini.mode') || 'translate',
    doubaoMode: str(raw, 'link.cloud.doubao.mode') || 's2s',
  };
}

export function modeOf(view: LinkConfigView, provider: Provider = view.provider): string {
  return provider === 'doubao' ? view.doubaoMode : view.geminiMode;
}

/**
 * 翻译方向的方案覆盖（N-1298）：两方向各选各的方案，本地翻译服务的必要性由它决定。
 * - `both_cloud`：双方向都走云端实时 → 不需要本地翻译服务；
 * - `listen_cloud` / `speak_cloud`：只有一个方向云端 → 另一方向仍需本地翻译服务；
 * - `local`：两方向都本地（默认）。
 * 首页警告、翻译服务行与状态条共用这一份判定，不得各自再读 `link.*.scheme`。
 */
export type TranslateCoverage = 'local' | 'listen_cloud' | 'speak_cloud' | 'both_cloud';

export function translateCoverage(view: LinkConfigView): TranslateCoverage {
  if (view.listenScheme === 'cloud' && view.speakScheme === 'cloud') return 'both_cloud';
  if (view.listenScheme === 'cloud') return 'listen_cloud';
  if (view.speakScheme === 'cloud') return 'speak_cloud';
  return 'local';
}

export function modeLabel(provider: Provider, mode: string): string {
  const key = MODE_LABEL[provider][mode] ?? MODE_LABEL[provider][MODE_OPTIONS[provider][0] ?? ''];
  return key ? t(key) : mode;
}

export function modeNote(provider: Provider, mode: string): string {
  const key = MODE_NOTE[provider][mode] ?? MODE_NOTE[provider][MODE_OPTIONS[provider][0] ?? ''];
  return key ? t(key) : '';
}

export function providerLabel(provider: Provider): string {
  return t(PROVIDER_LABEL[provider]);
}

/** 该方向的可见方案：运行中的 `link_state` 优先（`stopped` 不算在跑），否则取配置。 */
export function directionScheme(
  view: LinkConfigView,
  direction: Direction,
  runtime: RuntimeLinkState | null = null,
): Scheme {
  const live = runtime?.[direction];
  // 运行时只回传 local / cloud；配置里的 `text` 表示音频仍在本地，归一到 local 再给消费方。
  if (live && live.phase !== 'stopped') return asScheme(live.scheme);
  const configured = direction === 'listen' ? view.listenScheme : view.speakScheme;
  return configured === 'cloud' ? 'cloud' : 'local';
}

/** 方案标识（字幕窗顶栏唯一一处常驻结论）：只说运行时真相；配置了但没开始、或发言方向未接通，都不冒充「在用云端」。 */
export function badgeText(view: LinkConfigView, runtime: RuntimeLinkState | null = null): string {
  const listenWanted = directionScheme(view, 'listen', runtime) === 'cloud';
  const speakWanted = directionScheme(view, 'speak', runtime) === 'cloud';
  if (!listenWanted && !speakWanted) return t('scheme.badge.local');
  // 只有 `link_state` 真的在云端跑、且该方向已接线，才算「已在用云端」。
  const liveCloud = (direction: Direction): LinkStateData | null => {
    if (!directionWired(direction)) return null;
    const live = runtime?.[direction];
    return live && live.phase !== 'stopped' && asScheme(live.scheme) === 'cloud' ? live : null;
  };
  const listenLive = liveCloud('listen');
  const speakLive = liveCloud('speak');
  if (!listenLive && !speakLive) {
    // 发言方向云端未接线（票 15b 未做）：选了云端也不能显示成已在用云端。
    if (speakWanted && !directionWired('speak')) return t('scheme.badge.not_wired');
    // 配置了云端但本场还没开始（无 `link_state` / 已停）：如实写「待开始」。
    return t('scheme.badge.pending');
  }
  const live = listenLive ?? speakLive ?? null;
  if (!live) return t('scheme.badge.pending');
  const provider = live.provider ? asProvider(live.provider) : view.provider;
  const mode = live.mode || modeOf(view, provider);
  const params = { provider: providerLabel(provider), mode: modeLabel(provider, mode) };
  if (listenLive && speakLive) return tf('scheme.badge.both_cloud', params);
  return tf(listenLive ? 'scheme.badge.listen_cloud' : 'scheme.badge.speak_cloud', params);
}

const REASON: Record<string, MessageKey> = {
  adc_missing: 'scheme.reason.adc_or_key',
  api_key_missing: 'scheme.reason.adc_or_key',
  project_missing: 'scheme.reason.project',
  location_unsupported: 'scheme.reason.location',
  model_missing: 'scheme.reason.model',
  key_missing: 'scheme.reason.key',
  credential_incomplete: 'scheme.reason.credential',
  lang_invalid: 'scheme.reason.lang',
  s2s_needs_chinese: 'scheme.reason.s2s_needs_chinese',
  voice_unsupported: 'scheme.reason.voice_unsupported',
  voice_unknown: 'scheme.reason.voice_unknown',
  config_invalid: 'scheme.reason.config_invalid',
  not_wired: 'scheme.reason.not_wired',
};

/** 不可用原因的白话；`null` = 可用或状态未读到。 */
export function unavailableReason(code: string | null | undefined): string | null {
  if (!code) return null;
  const key = REASON[code];
  return key ? t(key) : t('scheme.reason.not_wired');
}

/** 有 Key / ADC / 项目类缺口时「去配置」有用；「未接通」没有可配置项，语言对要回「语言与翻译」改。 */
export function canConfigure(code: string | null | undefined): boolean {
  return code !== null && code !== undefined && code !== 'not_wired' && code !== 'lang_invalid';
}

export function providerStatus(status: CloudStatusDto | null, provider: Provider): { available: boolean; reason: string | null } | null {
  if (!status) return null;
  return provider === 'doubao' ? status.doubao : status.gemini;
}

/** 云端方案当前配置的模型名（票 76）：只读 `link.cloud.*`；空 = 用供应商默认，不猜。 */
export function linkCloudModel(raw: Record<string, unknown> | null, provider: Provider): string {
  return provider === 'gemini' ? str(raw, 'link.cloud.gemini.model') : '';
}

// ───────── 首次告知（批 D） ─────────

/** 任一方向已选云端（音频可能外发）：换到未同意的服务商前必须先告知。 */
export function anyCloudScheme(raw: Record<string, unknown> | null): boolean {
  return at(raw, 'link.listen.scheme') === 'cloud' || at(raw, 'link.speak.scheme') === 'cloud';
}

/**
 * 文字翻译是否可能出网（票 28 / 票 29）：首页 / 面板的方案=本地时，后果句不能一律写「不联网」。
 * 与路由器同口径：
 * - `mode=local` 不出网；
 * - `mode=cloud` 只认非离线的 primary（system_mt 虽不是 is_local，但完全离线）；
 * - 主备：主或备任一是云端就可能出网；`never_cloud_fallback=true` 只拦「本机主 → 云端备」这一种
 *   （路由器按 `primary.is_local()` 判，system_mt 不算本机，所以系统翻译主仍可走云端备）。
 * 配置未加载时保守按不出网，沿用「纯本地」文案；未知 primary / 备用按云端保守处理。
 */
export function textRouteCanReachCloud(raw: Record<string, unknown> | null): boolean {
  if (!raw || at(raw, 'llm') === undefined) return false;
  const mode = str(raw, 'llm.tasks.translate.mode') || 'cloud';
  const offlineKind = (kind: string): boolean => kind === 'ollama' || kind === 'lmstudio' || kind === 'system_mt';
  const primary = str(raw, `llm.backends.${str(raw, 'llm.tasks.translate.primary')}.kind`);
  const fallback = str(raw, `llm.backends.${str(raw, 'llm.tasks.translate.fallback')}.kind`);
  const primaryCloud = primary === '' ? true : !offlineKind(primary);
  const fallbackCloud = fallback !== '' ? !offlineKind(fallback) : false;
  if (mode === 'local') return false;
  if (mode === 'cloud') return primaryCloud;
  if (mode === 'primary_fallback') {
    if (primaryCloud) return true;
    if (!fallbackCloud) return false;
    // `never_cloud_fallback` 只拦本机主（ollama / lmstudio）→ 云端备；系统翻译不是 is_local，路由器不拦。
    return primary === 'system_mt' || at(raw, 'llm.never_cloud_fallback') !== true;
  }
  return false;
}

/**
 * 本地音频时，共用文字翻译当前属于纯本地还是云端文字（票 28 首页三选一）。
 * 与设置页 `textMethod` 同口径：有 primary 就按它的后端类型判定（主备看主后端），
 * 未知 / 未配置 primary 时按 mode 兜底；配置未加载（null）保守按纯本地，避免冒充云端。
 */
export function textMethodFromConfig(raw: Record<string, unknown> | null): TextMethod {
  if (!raw) return 'local';
  const mode = str(raw, 'llm.tasks.translate.mode') || 'cloud';
  const primaryId = str(raw, 'llm.tasks.translate.primary');
  const kind = str(raw, `llm.backends.${primaryId}.kind`);
  if (kind === 'ollama' || kind === 'lmstudio' || kind === 'system_mt') return 'local';
  if (kind !== '') return 'text';
  return mode === 'local' ? 'local' : 'text';
}

/** 按服务商记账的告知状态；缺省 = 未同意。 */
export function cloudConsent(raw: Record<string, unknown> | null): Record<Provider, boolean> {
  return {
    gemini: at(raw, 'link.cloud.consent.gemini') === true,
    doubao: at(raw, 'link.cloud.consent.doubao') === true,
  };
}

/** 豆包会克隆说话人音色：s2s 且没选固定音色（首次告知卡多一行事实）。 */
export function doubaoVoiceClones(raw: Record<string, unknown> | null): boolean {
  const mode = str(raw, 'link.cloud.doubao.mode') || 's2s';
  return mode === 's2s' && str(raw, 'link.cloud.doubao.voice') === '';
}

// ───────── 写入 patch（首页与面板共用，避免两处手拼配置） ─────────

/** 只写本方向方案；另一方向不出现任何键（两方向独立）。 */
export function schemePatch(direction: Direction, next: MethodScheme): Record<string, unknown> {
  return { link: { [direction]: { scheme: next } } };
}

export function providerPatch(next: Provider): Record<string, unknown> {
  return { link: { cloud: { provider: next } } };
}

export function modePatch(provider: Provider, next: string): Record<string, unknown> {
  return { link: { cloud: { [provider]: { mode: next } } } };
}

/** 首次告知确认：按 provider 记账；`scheme=cloud` 时同时切本方向，provider 变更与记账一次写入。 */
export function consentPatch(direction: Direction, provider: Provider, scheme: Scheme | null): Record<string, unknown> {
  return {
    link: {
      ...(scheme === 'cloud' ? { [direction]: { scheme: 'cloud' as const } } : {}),
      cloud: { provider, consent: { [provider]: true } },
    },
  };
}
