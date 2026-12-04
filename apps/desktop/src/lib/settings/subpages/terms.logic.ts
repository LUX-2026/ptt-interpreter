// 术语表页的逻辑（纯函数，可单测）：两栏分组、词数、错误详情 → 白话。
import type { GlossaryDirection, GlossaryTable, TermsSide } from './terms';

/** 该栏要显示的表：本方向的表 + 两边的表（`both` 在两侧都显示）。 */
export function tablesFor(tables: readonly GlossaryTable[], side: TermsSide): GlossaryTable[] {
  return tables.filter((t) => t.direction === side || t.direction === 'both');
}

export function directionOf(side: TermsSide): GlossaryDirection {
  return side;
}

export function wordCount(table: GlossaryTable): number {
  return table.words.length;
}

/** 云端投递上限：两个方向合计（与 `lib/link/glossary.ts` 的 LIVE_GLOSSARY_MAX 同值）。 */
export const MAX_COMBINED_WORDS = 200;

/**
 * 某方向实际会投递的词数：只数启用的表与「真会发出去」的词（含 `both` 表，两侧各算一次，与镜像配置一致）。
 * 判据与投递链同源：「词与目标译名都非空」取自 `lib/link/glossary.ts` 的 `project`（后端 `crates/link/src/glossary.rs::project` 同判据），
 * 「逐词开关开着」取自 `glossaryFromConfig`（glossary.ts）与后端 `cloud.rs` 的 `active_words(...).filter(|w| w.enabled)`——
 * 缺译名的行不会投递，不能算进合计（否则界面会虚报「只发送前 200 条」而实际发 0 条）。
 * 按词去重（与后端 `active_words` 同口径：首次出现的那条决定该词是否发送）。
 * 预览按「对方说在前、我说在后」截断，所以上限判断必须按两方向合计。
 */
export function activeWordCount(tables: readonly GlossaryTable[], side: TermsSide): number {
  const sendable = new Map<string, boolean>();
  for (const t of tables) {
    if (!t.on || (t.direction !== side && t.direction !== 'both')) continue;
    for (const w of t.words) {
      if (sendable.has(w.word)) continue;
      sendable.set(w.word, w.word.trim() !== '' && w.target.trim() !== '' && w.on);
    }
  }
  let n = 0;
  for (const ok of sendable.values()) if (ok) n += 1;
  return n;
}

/** 两个方向合计的投递词数。 */
export function combinedWordCount(tables: readonly GlossaryTable[]): number {
  return activeWordCount(tables, 'peer') + activeWordCount(tables, 'mine');
}

/** 后端 `rejected:glossary_*` → 白话；未登录的详情返回 null（交给 friendlyMessage）。 */
export function glossaryErrorText(detail: string | undefined): string | null {
  if (!detail) return null;
  const key = detail.replace(/^rejected:/, '');
  const map: Record<string, string> = {
    glossary_name: '表名要在 1–20 个字之间，且不能和别的表同名。',
    glossary_word: '词要在 1–40 个字之间。',
    glossary_full: '已满 200 条，删一个词再加。',
    glossary_tables_full: '最多只能有 12 张表，先删掉一些再新建。',
    glossary_last_table: '至少要保留一张表。',
    glossary_not_found: '这张表已经不在了，刷新后再试。',
    glossary_direction: '这张表的方向不对，刷新后再试。',
    glossary_write_failed: '没能保存，请再试一次。',
    glossary_db_corrupt: '术语表数据读不出来，请重启应用。',
  };
  return map[key] ?? null;
}
