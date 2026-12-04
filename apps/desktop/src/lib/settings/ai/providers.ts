// AI 服务商清单（FT-90 的“内置清单”部分）：设置页与引导下拉的唯一数据源。日后加厂商只改这里。
//
// 2026-11-22 定稿：下拉只留 3 项——「OpenAI 兼容」（默认预填 DeepSeek，可改地址/模型；Anthropic 也走它的兼容层）、
// Ollama、LM Studio。2026-11-25 起再增「系统翻译」（kind `system_mt`，无 Key、无地址/模型）。旧条目（deepseek / openai /
// anthropic / bigmodel / aliyun / gemini / cohere）仍留在 `PROVIDERS` 里供读取已保存配置，不出现在下拉。
//
// - `id` 同时是写进配置的后端名（`llm.backends.<id>`）与路由里的 `primary`；一个服务商一个后端。
// - `kind` 取自 spec/config.schema.json `llm.backends.kind`（协议由 genai 原生适配，ADR-0006）。
// - `baseUrl` 必须以 `/` 结尾（genai 用字符串拼接，见 crates/translate/src/providers.rs 的说明与 ADR-0012）。
// - `model` 只是**可编辑的默认值**：模型名易过期，用真实 Key 实测见 README.md「已知限制」。
// - 本地后端（`local`）不填 Key，`baseUrl` 只允许回环地址；模型名必须由用户从本机已有模型里选。

import { tf } from '$lib/i18n';

export type BackendKind =
  | 'openai_compat'
  | 'anthropic'
  | 'gemini'
  | 'deepseek'
  | 'bigmodel'
  | 'aliyun'
  | 'cohere'
  | 'ollama'
  | 'lmstudio'
  | 'system_mt';

export interface AiProvider {
  id: string;
  kind: BackendKind;
  /** 界面展示名（产品名，不随界面语言变化）。 */
  display: string;
  baseUrl: string;
  model: string;
  /** 本地后端：不填 Key、只连本机、可用 `local_llm_probe` 检测。 */
  local: boolean;
  /**
   * 去哪里拿 Key：厂商控制台的域名（只当文字显示，不做成链接，避免内嵌未审 URL；FT-104）。
   * 域名取自各厂商公开的开发者控制台，未逐一联网核对，换厂商入口时只改这里。本地后端为 null。
   */
  keyHost: string | null;
}

/**
 * 默认服务商（2026-11-22 收敛）：唯一的「OpenAI 兼容」出口，默认预填 DeepSeek 的地址与模型。
 * 开箱即用仍是 DeepSeek，用户可把地址/模型改成任何 OpenAI 兼容端点。
 */
export const DEFAULT_PROVIDER_ID = 'openai';

/**
 * 全部已知服务商（含历史项，供读取已保存配置）：`providerById` / `providerForBackend` 仍能解析旧配置。
 * 下拉只取 `SELECTABLE_PROVIDERS`（2026-11-25 为 4 项：OpenAI 兼容 / Ollama / LM Studio / 系统翻译）。
 */
export const PROVIDERS: readonly AiProvider[] = [
  { id: 'openai', kind: 'openai_compat', display: 'OpenAI 兼容', baseUrl: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', local: false, keyHost: null },
  { id: 'anthropic', kind: 'anthropic', display: 'Anthropic', baseUrl: 'https://api.anthropic.com/v1/', model: 'claude-haiku-4-5', local: false, keyHost: 'console.anthropic.com' },
  { id: 'ollama', kind: 'ollama', display: 'Ollama（本机）', baseUrl: 'http://127.0.0.1:11434/', model: '', local: true, keyHost: null },
  { id: 'lmstudio', kind: 'lmstudio', display: 'LM Studio（本机）', baseUrl: 'http://127.0.0.1:1234/v1/', model: '', local: true, keyHost: null },
  // 系统翻译（2026-11-25）：走 Apple 系统翻译框架，无 Key、无服务地址/模型，是否可用由语言包状态决定。
  { id: 'system_mt', kind: 'system_mt', display: '系统翻译', baseUrl: '', model: '', local: false, keyHost: null },
  // 历史项（2026-11-22 起不在下拉）：保留读取；已保存的后端继续按原协议与自己的地址/模型工作。
  { id: 'deepseek', kind: 'deepseek', display: 'DeepSeek', baseUrl: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', local: false, keyHost: 'platform.deepseek.com' },
  { id: 'bigmodel', kind: 'bigmodel', display: '智谱 BigModel', baseUrl: 'https://open.bigmodel.cn/api/paas/v4/', model: 'glm-4-flash', local: false, keyHost: 'open.bigmodel.cn' },
  { id: 'aliyun', kind: 'aliyun', display: '阿里云百炼', baseUrl: 'https://dashscope.aliyuncs.com/compatible-mode/v1/', model: 'qwen-plus', local: false, keyHost: 'bailian.console.aliyun.com' },
  { id: 'gemini', kind: 'gemini', display: 'Google Gemini', baseUrl: 'https://generativelanguage.googleapis.com/v1beta/', model: 'gemini-2.0-flash', local: false, keyHost: 'aistudio.google.com' },
  { id: 'cohere', kind: 'cohere', display: 'Cohere', baseUrl: 'https://api.cohere.com/v1/', model: 'command-r', local: false, keyHost: 'dashboard.cohere.com' },
];

/** 下拉可选的服务商（2026-11-25：OpenAI 兼容 → Ollama → LM Studio → 系统翻译）。 */
export const SELECTABLE_PROVIDER_IDS = ['openai', 'ollama', 'lmstudio', 'system_mt'] as const;
export type SelectableProviderId = (typeof SELECTABLE_PROVIDER_IDS)[number];

export const SELECTABLE_PROVIDERS: readonly AiProvider[] = SELECTABLE_PROVIDER_IDS.map((id) => providerById(id))
  .filter((p): p is AiProvider => p !== undefined);

/** 引导「在线翻译」下拉：全部云端可选服务商（不含本地与系统翻译；两者是另外的单选）。 */
export const CLOUD_PROVIDERS: readonly AiProvider[] = SELECTABLE_PROVIDERS.filter((p) => !p.local && !isSystemMt(p));

/** 两个本机后端（引导「本地 AI」下拉与设置页共用）。 */
export const LOCAL_PROVIDERS: readonly AiProvider[] = SELECTABLE_PROVIDERS.filter((p) => p.local);

/** 系统翻译：无 Key、无地址/模型，v1 仅随系统语言包可用。 */
export function isSystemMt(p: AiProvider | null | undefined): boolean {
  return p?.kind === 'system_mt';
}

/** 是否需要填 Key（本机与系统翻译都不需要）。 */
export function providerNeedsKey(p: AiProvider): boolean {
  return !p.local && !isSystemMt(p);
}

/** 地址与模型名常显（不折进「高级」）：OpenAI 兼容与两个本机后端。 */
export function showsEndpoint(p: AiProvider): boolean {
  return p.local || p.kind === 'openai_compat';
}

/**
 * 下拉选项：可选清单 +（仅当当前服务商不在可选清单时）当前项，避免旧配置/自定义后端在界面上变成空白或
 * 被误显示成默认商。已知历史项标注「已保存 · 仅保留」；未知/自定义后端显示「自定义（{id}）」并保留原 id。
 */
export function selectableOptions(currentId?: string): { value: string; label: string }[] {
  const opts = SELECTABLE_PROVIDERS.map((p) => ({ value: p.id, label: p.display }));
  if (currentId && !SELECTABLE_PROVIDER_IDS.includes(currentId as SelectableProviderId)) {
    const legacy = providerById(currentId);
    opts.push({
      value: currentId,
      label: legacy ? `${legacy.display}（已保存 · 仅保留）` : tf('translate.custom', { provider: currentId }),
    });
  }
  return opts;
}

/**
 * 「去哪儿拿 Key」的域名：预置项用固定值；OpenAI 兼容项按当前地址推断，
 * 改成非 DeepSeek / OpenAI 地址后不再冒充别家控制台（返回 null，界面写通用提示）。
 */
export function keyHintHost(p: AiProvider, baseUrl: string): string | null {
  if (p.keyHost) return p.keyHost;
  try {
    const host = new URL(baseUrl.trim()).hostname;
    if (host === 'api.deepseek.com') return 'platform.deepseek.com';
    if (host === 'api.openai.com') return 'platform.openai.com';
  } catch {
    // 地址还没填好：不给域名提示。
  }
  return null;
}

export function providerById(id: string): AiProvider | undefined {
  return PROVIDERS.find((p) => p.id === id);
}

/** 配置里的后端（名字 + 协议）对应到清单里的服务商：先按名字，再按协议；都对不上返回 undefined。 */
export function providerForBackend(name: string, kind: string): AiProvider | undefined {
  return providerById(name) ?? PROVIDERS.find((p) => p.kind === kind);
}
