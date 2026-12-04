// 常用语（`speak.phrases[]`）的配置读写纯函数。
// 配置写入是 JSON merge patch：数组整体替换，所以每次改动都发完整的新数组。
import { MAX_LABEL_CHARS, MAX_PHRASE_CHARS, MAX_PHRASES, type Phrase } from '$lib/quick-phrases/types';

export interface SpeakCfg {
  phrases: Phrase[];
}

/** 从完整配置里取 speak 段；形状不对的项丢弃，不抛错。 */
export function parseSpeakCfg(config: unknown): SpeakCfg {
  const speak = config && typeof config === 'object' ? (config as { speak?: unknown }).speak : null;
  const s = speak && typeof speak === 'object' ? (speak as { phrases?: unknown }) : {};
  const phrases: Phrase[] = [];
  if (Array.isArray(s.phrases)) {
    for (const p of s.phrases) {
      if (!p || typeof p !== 'object') continue;
      const o = p as Record<string, unknown>;
      if (typeof o.id !== 'string' || o.id === '' || typeof o.text !== 'string') continue;
      phrases.push({
        id: o.id,
        label: typeof o.label === 'string' ? o.label : '',
        text: o.text,
        lang: typeof o.lang === 'string' ? o.lang : 'auto',
      });
    }
  }
  return { phrases: phrases.slice(0, MAX_PHRASES) };
}

export const phrasesPatch = (phrases: Phrase[]): Record<string, unknown> => ({ speak: { phrases } });

/** 新增一条（id 由前端生成；字数/条数校验在组件里已做，这里再兜底截断以免写出超限配置）。 */
export function addPhrase(list: Phrase[], label: string, text: string, newId: () => string): Phrase[] {
  return [...list, { id: newId(), label: label.slice(0, MAX_LABEL_CHARS), text: text.slice(0, MAX_PHRASE_CHARS), lang: 'auto' }].slice(
    0,
    MAX_PHRASES,
  );
}

export const updatePhrase = (list: Phrase[], id: string, label: string, text: string): Phrase[] =>
  list.map((p) => (p.id === id ? { ...p, label, text } : p));

export const removePhrase = (list: Phrase[], id: string): Phrase[] => list.filter((p) => p.id !== id);

export function newPhraseId(): string {
  return `p-${globalThis.crypto.randomUUID().slice(0, 8)}`;
}
