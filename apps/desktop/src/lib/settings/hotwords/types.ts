// 热词页的数据形状：镜像 spec/config.schema.json 的 `$defs.hotword` 与 `hotwords.*`。
// 接线（命令 hotwords_set / hotword_add / hotword_pinyin，见 spec/ipc.md「设置子页」）并经 tauri-specta
// 生成 bindings 后，应改为引用 bindings（不手改 bindings.ts）；此处为待替换的手写镜像。

/** `hotwords.peer[]` / `hotwords.mine[]` 的一项。 */
export interface Hotword {
  term: string;
  /** 译法；null 或空 = 只纠正识别，不指定译法。 */
  target?: string | null;
  note?: string;
  /** 缺省视为启用。 */
  on?: boolean;
}

/** 方向：对方说（listen）/ 我说（speak）。 */
export type HotwordSide = 'peer' | 'mine';

/** 每方向上限（UI设计 §8.8；与 ptt_asr::MAX_HOTWORDS 一致）。 */
export const MAX_HOTWORDS_PER_SIDE = 200;
/** 导入（CSV 文件/粘贴）的体量上限：超过就整体拒绝并提示拆分。 */
export const IMPORT_MAX_BYTES = 512 * 1024;
export const IMPORT_MAX_ROWS = 2000;
/** 单条原词/译法字数上限（与翻译提示注入 `HOTWORD_ITEM_MAX_CHARS` 一致）。 */
export const MAX_TERM_CHARS = 40;

/** 命令 `hotword_pinyin` 的返回（ptt_asr::PinyinPreview；`complete=false` = 含拼音未知字，该词只做精确匹配）；来自 bindings。 */
export type { PinyinPreview } from '../../bindings';

export type TermError = 'empty' | 'too_long' | 'target_too_long' | 'duplicate' | 'full';

/** 批量导入/粘贴的汇总。 */
export interface ImportReport {
  added: number;
  duplicate: number;
  invalid: number;
  /** 因达到上限没加进来的条数。 */
  full: number;
}
