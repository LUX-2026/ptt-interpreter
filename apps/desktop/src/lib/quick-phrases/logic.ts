// 常用语的纯函数（可单测，不依赖 Svelte）。校验规则与 crates/core/src/quick_phrase.rs 保持一致，
// 后端仍会再校验一次，这里只为尽早给出一句白话提示。
import { t, tf } from '$lib/i18n';
import { isNotReady } from '$lib/ipc';
import {
  HOTKEY_SLOTS,
  MAX_LABEL_CHARS,
  MAX_PHRASES,
  MAX_PHRASE_CHARS,
  type CacheStatus,
  type Phrase,
} from './types';

/** 字数按 Unicode 码点计（与 Rust `chars().count()` 一致）。 */
export function charCount(s: string): number {
  return Array.from(s).length;
}

/** 控制字符（含换行、制表）换成空格后去首尾空白。 */
export function sanitize(raw: string): string {
  return raw.replace(/\p{Cc}/gu, ' ').trim();
}

export type PhraseCheck =
  | { ok: true; label: string; text: string }
  | { ok: false; reason: 'full' | 'text_empty' | 'text_too_long' | 'label_too_long' };

/** 新增/编辑常用语的校验。`isNew` 时还要检查条数上限。 */
export function checkPhrase(label: string, text: string, count: number, isNew: boolean): PhraseCheck {
  if (isNew && count >= MAX_PHRASES) return { ok: false, reason: 'full' };
  const body = sanitize(text);
  if (body === '') return { ok: false, reason: 'text_empty' };
  if (charCount(body) > MAX_PHRASE_CHARS) return { ok: false, reason: 'text_too_long' };
  const name = sanitize(label);
  if (charCount(name) > MAX_LABEL_CHARS) return { ok: false, reason: 'label_too_long' };
  return { ok: true, label: name, text: body };
}

export function phraseRejectMessage(reason: 'full' | 'text_empty' | 'text_too_long' | 'label_too_long'): string {
  switch (reason) {
    case 'full':
      return tf('quick.phrases.full', { max: String(MAX_PHRASES) });
    case 'text_empty':
      return t('quick.phrases.text_empty');
    case 'text_too_long':
      return tf('quick.phrases.text_too_long', { max: String(MAX_PHRASE_CHARS) });
    default:
      return tf('quick.phrases.label_too_long', { max: String(MAX_LABEL_CHARS) });
  }
}

/** 缓存状态的一句白话。 */
export function statusText(s: CacheStatus): string {
  switch (s) {
    case 'ready':
      return t('quick.phrases.status.ready');
    case 'pending':
      return t('quick.phrases.status.pending');
    case 'failed':
      return t('quick.phrases.status.failed');
    default:
      return t('quick.phrases.status.missing');
  }
}

/** 第 `index`（从 0 起）条常用语的热键展示（仅前 6 条有）。 */
export function hotkeyLabel(index: number): string | null {
  return index >= 0 && index < HOTKEY_SLOTS ? `⌃⌥${index + 1}` : null;
}

/** 列表显示名：名称优先，没有名称用原文。 */
export function displayName(p: Phrase): string {
  return p.label.trim() !== '' ? p.label : p.text;
}

/** 把任何错误变成“一句白话”：后端未接线→“还没准备好”；含错误码或过长→通用句。永不返回含 `E_` 的文字。 */
export function friendlyMessage(e: unknown): string {
  if (isNotReady(e)) return t('common.not_ready');
  const raw = e && typeof e === 'object' && 'user_message' in e ? String((e as { user_message: unknown }).user_message) : '';
  if (raw && !/E_[A-Z0-9_]+/.test(raw) && raw.length <= 60) return raw;
  return t('quick.error.generic');
}
