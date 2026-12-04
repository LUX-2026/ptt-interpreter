// 术语表多表实体（票 33）：镜像 spec/ipc/04-settings-subpages.md 的 `GlossaryTable`。
// 生成 bindings 后本文件改为引用 bindings 类型（不手改 bindings.ts）。
export type GlossaryDirection = 'peer' | 'mine' | 'both';

/** 一条术语词（票 21）：词 + 目标译名 + 「常被听成」+ 逐词开关。 */
export interface GlossaryWord {
  word: string;
  /** 目标译名；空串 = 缺译名，该行不会发送。 */
  target: string;
  /** 「常被听成」。 */
  misheard: string[];
  /** 逐词开关（规格字段名 `on`）。 */
  on: boolean;
}

/** 一张术语表：命名分组 + 方向 + 整表开关 + 词条。 */
export interface GlossaryTable {
  id: string;
  name: string;
  direction: GlossaryDirection;
  /** 整表开关（规格字段名 `on`）；新建默认开启，可同时开启多张。 */
  on: boolean;
  words: GlossaryWord[];
}

/** 界面两栏的固定顺序：我说 / 对方说。 */
export const TERMS_SIDES = ['mine', 'peer'] as const;
export type TermsSide = (typeof TERMS_SIDES)[number];

export const MAX_TABLE_NAME_CHARS = 20;
export const MAX_WORD_CHARS = 40;
/** 每表词条容量（展示口径；拒绝仍以 store 为准，不在前端另造判断）。 */
export const MAX_WORDS_PER_TABLE = 200;
