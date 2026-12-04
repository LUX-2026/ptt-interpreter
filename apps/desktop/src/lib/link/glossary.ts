// 词表能力投影（票 08，前端侧；与票 12 的 crates/link/src/glossary.rs 同源同值）。
// 单一真源：所有词表上限 / 「常被听成」/ 会话背景支持判断都走本模块，UI 与设置页不各写一套。
// 与 Rust 的对应关系（改动时两处同步）：
//   - LIVE_GLOSSARY_MAX = 200（crates/link/src/glossary.rs 常量）
//   - Gemini translate = 0 条（翻译专用模型无 tools/system instruction，§4.4）
//   - Gemini live / 豆包 = 200 条
//   - 会话背景：仅 Gemini live；豆包官方无投递字段（运行时 project_corpus 丢弃）
// 确定性截断：按用户顺序保留前 max_entries 条；无效条目（空 written/translation）跳过并计入 ignored。

import type { Provider } from './capabilities';

export interface GlossaryEntry {
  written: string;
  translation: string;
  /** 「常被听成」：仅支持的 provider 投递。 */
  misheard: string[];
}

export interface Glossary {
  entries: GlossaryEntry[];
  background: string | null;
}

export interface GlossaryCaps {
  maxEntries: number;
  supportsMisheard: boolean;
  supportsBackground: boolean;
}

/** 与 crates/link/src/glossary.rs 的 LIVE_GLOSSARY_MAX 保持一致。 */
export const LIVE_GLOSSARY_MAX = 200;

export const CAPS: Record<Provider, Record<string, GlossaryCaps>> = {
  gemini: {
    translate: { maxEntries: 0, supportsMisheard: false, supportsBackground: false },
    live: { maxEntries: LIVE_GLOSSARY_MAX, supportsMisheard: true, supportsBackground: true },
  },
  doubao: {
    // path-review-1201/09：project_corpus 没有会议背景字段可投递，能力表与运行时一致标不支持。
    s2s: { maxEntries: LIVE_GLOSSARY_MAX, supportsMisheard: true, supportsBackground: false },
    s2t: { maxEntries: LIVE_GLOSSARY_MAX, supportsMisheard: true, supportsBackground: false },
  },
};

export function capsFor(provider: Provider, mode: string): GlossaryCaps {
  return CAPS[provider][mode] ?? CAPS[provider][Object.keys(CAPS[provider])[0]!]!;
}

export type IgnoreReason = 'unsupported' | 'missing_translation' | 'over_limit';

export interface IgnoredEntry {
  entry: GlossaryEntry;
  reason: IgnoreReason;
}

export interface Projection {
  entries: GlossaryEntry[];
  background: string | null;
  /** 被忽略条数（UI 显示「当前服务商仅支持 N 条」）。 */
  ignored: number;
  /** 被忽略的具体行（保留原顺序）——必须可见，不静默丢弃。 */
  ignoredEntries: GlossaryEntry[];
  /** 被忽略的逐行原因：不支持 / 缺目标译名 / 超上限。 */
  ignoredWithReason: IgnoredEntry[];
}

/** 确定性投影：保留用户顺序的前 maxEntries 条，其余进 ignoredEntries。 */
export function project(input: Glossary, caps: GlossaryCaps): Projection {
  if (caps.maxEntries === 0) {
    return {
      entries: [],
      background: null,
      ignored: input.entries.length,
      ignoredEntries: [...input.entries],
      ignoredWithReason: input.entries.map((entry) => ({ entry, reason: 'unsupported' })),
    };
  }
  const entries: GlossaryEntry[] = [];
  const ignoredWithReason: IgnoredEntry[] = [];
  for (const e of input.entries) {
    const valid = e.written.trim() !== '' && e.translation.trim() !== '';
    const reason: IgnoreReason | null = !valid
      ? 'missing_translation'
      : entries.length >= caps.maxEntries
        ? 'over_limit'
        : null;
    if (reason !== null) {
      ignoredWithReason.push({ entry: e, reason });
      continue;
    }
    const kept: GlossaryEntry = {
      written: e.written,
      translation: e.translation,
      misheard: caps.supportsMisheard ? [...e.misheard] : [],
    };
    entries.push(kept);
  }
  const background =
    caps.supportsBackground && input.background !== null && input.background.trim() !== ''
      ? input.background.trim()
      : null;
  return {
    entries,
    background,
    ignored: ignoredWithReason.length,
    ignoredEntries: ignoredWithReason.map((x) => x.entry),
    ignoredWithReason,
  };
}

/** 从配置视图取词表与会话背景（`hotwords.*` + `background.fixed`）。 */
interface HotwordView {
  term?: unknown;
  target?: unknown;
  misheard?: unknown;
  on?: unknown;
}

function asStrings(v: unknown): string[] {
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
}

function entryOf(h: HotwordView): GlossaryEntry {
  return {
    written: typeof h.term === 'string' ? h.term : '',
    translation: typeof h.target === 'string' ? h.target : '',
    misheard: asStrings(h.misheard),
  };
}

/** 读取一路（mine/peer）的启用词；关闭的条目不投递。 */
export function glossaryFromConfig(
  raw: Record<string, unknown> | null,
  side: 'mine' | 'peer',
): GlossaryEntry[] {
  const hot = (raw?.hotwords as Record<string, unknown> | undefined)?.[side];
  if (!Array.isArray(hot)) return [];
  return (hot as HotwordView[])
    .filter((h) => h.on !== false)
    .map(entryOf)
    .filter((e) => e.written.trim() !== '' || e.translation.trim() !== '');
}

/** 会话背景：固定段（用户手写）。 */
export function backgroundFromConfig(raw: Record<string, unknown> | null): string | null {
  const fixed = (raw?.background as Record<string, unknown> | undefined)?.fixed;
  return typeof fixed === 'string' && fixed.trim() !== '' ? fixed : null;
}

/** 两方向合并后的投递输入（对方说在前，与字幕主方向一致）。 */
export function combinedGlossary(raw: Record<string, unknown> | null): Glossary {
  return {
    entries: [...glossaryFromConfig(raw, 'peer'), ...glossaryFromConfig(raw, 'mine')],
    background: backgroundFromConfig(raw),
  };
}
