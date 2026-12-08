// 纪要面板的数据形状：镜像 crates/minutes 的 Item（model.rs）与 spec/db.sql minutes_items；
// IPC `minutes_get` / 事件 `minutes_updated`（spec/ipc.md）接线并生成 bindings 后，应改为从 bindings 引用。

export type MinutesKind = 'decision' | 'todo' | 'point' | 'question';
/** open 进行中；closed 已关闭；frozen 已冻结（不再被模型改动）。界面上后两者都显示“已完成”。 */
export type MinutesState = 'open' | 'closed' | 'frozen';

export interface MinutesItem {
  id: number;
  kind: MinutesKind;
  text: string;
  state: MinutesState;
  /** 来源句子（utterance id，对应 Segment.id）。 */
  src_seg_ids: number[];
  /** 最早来源句的时间（毫秒）；没有来源句时为空。实时条目据此显示 `HH:MM` 出处。 */
  at_ms?: number | null;
  /** 最早来源句的说话人库内 id；没有来源句时为空。 */
  speaker_id?: number | null;
  /** 用户置顶（后端已把置顶的排在最前）。 */
  pinned?: boolean;
  /** 用户改过文本（之后模型不再覆盖）。 */
  user_edited?: boolean;
}

/** 会中话题（SPEC-MT-02）：`current` 恒在 `topics[0]`，其余为已结束话题（最近关闭在前）。 */
export type TopicStatus = 'current' | 'closed';

export interface MinuteTopic {
  id: number;
  /** 话题标题（≤14 字素，用户改名 ≤20 字）；界面单行省略号，完整标题进可访问名。 */
  title: string;
  status: TopicStatus;
  /** 话题摘要（模型可写；用户改过标题后仍可更新）。 */
  summary: string;
  /** 归属条目（库条目 id）；未归属任何话题的条目在界面单独成组。 */
  item_ids: number[];
  /** 首次出现的时刻（毫秒）。 */
  started_at: number;
  /** 用户改过标题：之后模型只可更新摘要，不再覆盖标题。 */
  user_edited: boolean;
}

/** 来源句：字幕历史里的一句（只需展示用字段）。 */
export interface SourceLine {
  id: number;
  speaker: string;
  raw: string;
  translated: string | null;
  /** 该句时间（毫秒）；实时出处行在条目缺 `at_ms` 时用它兜底。 */
  ts?: number;
}

/** 条目相对上一轮的变化标记：新增 / 更新 / 完成。 */
export type Mark = 'new' | 'updated' | 'done';

/** 分组顺序，同 Rust `to_markdown`。 */
export const KIND_ORDER: readonly MinutesKind[] = ['decision', 'todo', 'point', 'question'];

/** 未归属任何话题的条目的分组名（与 Rust 导出 `未归类` 一致）。 */
export const UNTAGGED_TOPIC = 'minutes.topic.untagged';
