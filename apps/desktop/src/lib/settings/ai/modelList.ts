// 模型选择（2026-12-01）：入口资格、缓存键与本次页面会话的结果缓存。
// 后端 `llm_list_models` 只读已保存配置：本机 kind 复用 `local_llm_probe`，OpenAI 兼容 kind 查
// `GET {base_url}models`；其它 kind 一律 unsupported，界面据此不渲染入口（避免死入口）。
import type { LlmModelsResult } from '$lib/bindings';

/** 支持自动列模型的后端 kind：与后端 `is_openai_compatible` + 本机探测同口径。 */
export function modelListKind(kind: string): 'local' | 'remote' | null {
  if (kind === 'ollama' || kind === 'lmstudio') return 'local';
  if (kind === 'openai_compat' || kind === 'deepseek' || kind === 'bigmodel' || kind === 'aliyun') return 'remote';
  return null;
}

/** 缓存键 = 后端 + **已保存**地址；表单里还没保存的值不参与（列表永远按已保存配置获取）。 */
export function modelListCacheKey(backend: string, savedBaseUrl: string): string {
  return `${backend}\u0000${savedBaseUrl}`;
}

const cache = new Map<string, LlmModelsResult>();

export function cachedModelList(key: string): LlmModelsResult | undefined {
  return cache.get(key);
}

export function cacheModelList(key: string, result: LlmModelsResult): void {
  cache.set(key, result);
}

/** 测试用：清空页面会话缓存。 */
export function resetModelListCache(): void {
  cache.clear();
}
