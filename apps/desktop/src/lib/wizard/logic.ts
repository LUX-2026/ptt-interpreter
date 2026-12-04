// 向导的纯函数（可单测，不依赖 Svelte）：Key 清洗与前缀提示、录音质量分、字节显示、错误白话化。
import { t, tf } from '$lib/i18n';
import { isNotReady } from '$lib/ipc';
import type { DiskVerdict } from './types';

// ───── API Key ─────

/** 空白、全角空格（U+3000）与零宽空格（U+200B）；用 RegExp 构造器写转义，避免源码里出现不可见字符。 */
const INVISIBLE_OR_SPACE = new RegExp('[\\s\\u3000\\u200b]+', 'g');

/** 粘贴自动清洗：去掉首尾引号、`Bearer ` 前缀与所有空白（含换行、全角空格）。 */
export function sanitizeApiKey(raw: string): string {
  let s = raw.trim().replace(/^["'“”‘’`]+|["'“”‘’`]+$/g, '');
  s = s.replace(/^bearer\s+/i, '');
  return s.replace(INVISIBLE_OR_SPACE, '');
}

/** 常见服务商的 Key 前缀（只用来给一句提示，不拦截；未列出的服务商不检查）。 */
const KEY_PREFIXES: Record<string, string[]> = {
  deepseek: ['sk-'],
  anthropic: ['sk-ant-'],
  gemini: ['AIza'],
};

export function keyPrefixMismatch(provider: string, key: string): boolean {
  const prefixes = KEY_PREFIXES[provider];
  if (!prefixes || key === '') return false;
  return !prefixes.some((p) => key.startsWith(p));
}

/** “服务商+Key”的指纹（FNV-1a 32 位，只在内存里比较是否变过；不是密码学摘要，也不落盘/不进日志）。 */
export function keyFingerprint(provider: string, key: string): number {
  let h = 0x811c9dc5;
  for (const ch of `${provider}\u0000${key}`) {
    h ^= ch.codePointAt(0) ?? 0;
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h;
}

// ───── 显示辅助 ─────

/** 字节 → “1.9 GB / 104 MB”（按 1024 进位，与系统“可用空间”一致）。 */
export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return '—';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let v = n;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${i === 0 ? v.toFixed(0) : v.toFixed(v >= 10 ? 0 : 1)} ${units[i]}`;
}

/** 磁盘检查结论 → 一句白话。 */
export function diskText(v: DiskVerdict): string {
  switch (v.kind) {
    case 'nothing':
      return t('wizard.models.disk.nothing');
    case 'ok':
      return tf('wizard.models.disk.ok', { need: formatBytes(v.need_bytes), free: formatBytes(v.free_bytes) });
    case 'insufficient':
      return tf('wizard.models.disk.insufficient', { short: formatBytes(v.short_by), free: formatBytes(v.free_bytes) });
    case 'unknown':
      return tf('wizard.models.disk.unknown', { need: formatBytes(v.need_bytes) });
  }
}

/** 首页常驻“去设置 AI”：向导完成后 AI 仍未配置时显示，配好后消失。 */
export const showSetupAiBanner = (requiredDone: boolean, aiConfigured: boolean): boolean => requiredDone && !aiConfigured;

/** 把任何错误变成一句白话：后端未实现→“还没准备好”；含错误码/技术细节→通用句。永不返回含 `E_` 的文字。 */
export function friendlyMessage(e: unknown): string {
  if (e instanceof NotReadyError || isNotReady(e)) return t('common.not_ready');
  const raw = e && typeof e === 'object' && 'user_message' in e ? String((e as { user_message: unknown }).user_message) : '';
  if (raw && !/E_[A-Z0-9_]+/.test(raw) && raw.length <= 60) return raw;
  return t('wizard.error.generic');
}

/** app 层未接线时服务抛出的错误。 */
export class NotReadyError extends Error {
  constructor(readonly command: string) {
    super(`not_ready:${command}`);
    this.name = 'NotReadyError';
  }
}
