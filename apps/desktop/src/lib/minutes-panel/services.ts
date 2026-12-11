// 纪要页的真实服务（T-0058）：读某一场的纪要、来源句，置顶/改字/删除/导出/立即生成。命令来自生成的 bindings。
import { commands, type DataFlowReport, type MinutesDto, type MinutesFormat, type SessionDetail } from '$lib/bindings';
import { unwrap, type IpcResult } from '$lib/ipc';
import { toLines } from '$lib/settings/history/services';
import type { SessionSummary } from '$lib/settings/history/types';
import type { MinutesItem, MinutesKind, MinutesState, MinuteTopic, SourceLine, TopicStatus } from './types';

export interface MinutesApi {
  listSessions(from: number | null, to: number | null): Promise<IpcResult<SessionSummary[]>>;
  minutesGet(sessionId: number | null): Promise<IpcResult<MinutesDto>>;
  getSession(id: number): Promise<IpcResult<SessionDetail>>;
  minutesRefresh(): Promise<IpcResult<boolean>>;
  minutesItemEdit(itemId: number, text: string): Promise<IpcResult<null>>;
  minutesItemPin(itemId: number, pinned: boolean): Promise<IpcResult<null>>;
  minutesItemDelete(itemId: number): Promise<IpcResult<null>>;
  /** 话题改名（SPEC-MT-02）：trim 后 1–20 字，置 `user_edited`。 */
  minutesTopicRename(sessionId: number, topicId: number, title: string): Promise<IpcResult<null>>;
  /** 删除话题：话题下的条目保留，变为未归类。 */
  minutesTopicDelete(sessionId: number, topicId: number): Promise<IpcResult<null>>;
  /** 会议改名（复用历史页同一条命令）：`null` 恢复默认名。 */
  renameSession(id: number, title: string | null): Promise<IpcResult<SessionSummary>>;
  minutesExport(sessionId: number, format: MinutesFormat): Promise<IpcResult<string>>;
  /** 纪要这一步的数据去向（与隐私页同一事实源 `get_data_flow`，N-711）。 */
  dataFlow(): Promise<IpcResult<DataFlowReport>>;
}

const realApi: MinutesApi = {
  listSessions: (f, t) => commands.listSessions(f, t),
  minutesGet: (s) => commands.minutesGet(s),
  getSession: (i) => commands.getSession(i),
  minutesRefresh: () => commands.minutesRefresh(),
  minutesItemEdit: (i, t) => commands.minutesItemEdit(i, t),
  minutesItemPin: (i, p) => commands.minutesItemPin(i, p),
  minutesItemDelete: (i) => commands.minutesItemDelete(i),
  minutesTopicRename: (s, t, title) => commands.minutesTopicRename(s, t, title),
  minutesTopicDelete: (s, t) => commands.minutesTopicDelete(s, t),
  renameSession: (i, title) => commands.renameSession(i, title),
  minutesExport: (s, f) => commands.minutesExport(s, f),
  dataFlow: () => commands.getDataFlow(),
};

export interface MinutesSnapshot {
  items: MinutesItem[];
  /** 会中话题（SPEC-MT-01）：P0a 至多一条当前话题。 */
  topics: MinuteTopic[];
  round: number;
  live: boolean;
  failStreak: number;
  enabled: boolean;
}

const KINDS: readonly string[] = ['decision', 'todo', 'point', 'question'];
const STATES: readonly string[] = ['open', 'closed', 'frozen'];
const TOPIC_STATUSES: readonly string[] = ['current', 'closed'];

/** `toSnapshot` 的入参：历史页自己拼的 dto 还没有 `topics`，按“无话题”处理。 */
export type SnapshotInput = Omit<MinutesDto, 'topics'> & { topics?: ReadonlyArray<MinuteTopicInput> };

/** 生成绑定里的 `MinuteTopicDto` 与 `MinuteTopic` 的共同形状（status 在入口处收窄）。 */
interface MinuteTopicInput {
  id: number;
  title: string;
  status: string;
  summary: string;
  item_ids: number[];
  started_at: number;
  user_edited: boolean;
}

export function toSnapshot(d: SnapshotInput): MinutesSnapshot {
  return {
    items: d.items
      .filter((i) => KINDS.includes(i.kind) && STATES.includes(i.state))
      .map((i) => ({
        id: i.id,
        kind: i.kind as MinutesKind,
        text: i.text,
        state: i.state as MinutesState,
        src_seg_ids: i.src_seg_ids,
        at_ms: i.at_ms ?? null,
        speaker_id: i.speaker_id ?? null,
        pinned: i.pinned,
        user_edited: i.user_edited,
      })),
    topics: (d.topics ?? [])
      .filter((t) => TOPIC_STATUSES.includes(t.status))
      .map((t) => ({
        id: t.id,
        title: t.title,
        status: t.status as TopicStatus,
        summary: t.summary,
        item_ids: t.item_ids,
        started_at: t.started_at,
        user_edited: t.user_edited,
      })),
    round: d.round,
    live: d.live,
    failStreak: d.fail_streak,
    enabled: d.enabled,
  };
}

export function createMinutesServices(api: MinutesApi = realApi) {
  return {
    listSessions: async (): Promise<SessionSummary[]> => unwrap(await api.listSessions(null, null)),
    get: async (sessionId: number): Promise<MinutesSnapshot> => toSnapshot(unwrap(await api.minutesGet(sessionId))),
    /** 来源句：这一场的全部逐句（条目的 `src_seg_ids` 是句 id）。 */
    sourceLines: async (sessionId: number): Promise<SourceLine[]> =>
      toLines(unwrap(await api.getSession(sessionId))).map((l) => ({ id: l.id, speaker: l.speaker, raw: l.raw, translated: l.translated })),
    refresh: async (): Promise<boolean> => unwrap(await api.minutesRefresh()),
    edit: async (id: number, text: string): Promise<void> => {
      unwrap(await api.minutesItemEdit(id, text));
    },
    pin: async (id: number, pinned: boolean): Promise<void> => {
      unwrap(await api.minutesItemPin(id, pinned));
    },
    remove: async (id: number): Promise<void> => {
      unwrap(await api.minutesItemDelete(id));
    },
    renameTopic: async (sessionId: number, topicId: number, title: string): Promise<void> => {
      unwrap(await api.minutesTopicRename(sessionId, topicId, title));
    },
    deleteTopic: async (sessionId: number, topicId: number): Promise<void> => {
      unwrap(await api.minutesTopicDelete(sessionId, topicId));
    },
    renameSession: async (id: number, title: string | null): Promise<SessionSummary> => unwrap(await api.renameSession(id, title)),
    exportText: async (sessionId: number, format: MinutesFormat): Promise<string> => unwrap(await api.minutesExport(sessionId, format)),
    /** 纪要去向：`minutes` 这一步有没有 cloud 目的地；读不到 = null。 */
    dataFlow: async (): Promise<'local' | 'cloud' | null> => {
      const task = unwrap(await api.dataFlow()).tasks.find((x) => x.task === 'minutes');
      if (!task) return null;
      return task.destinations.some((d) => d.locality === 'cloud') ? 'cloud' : 'local';
    },
  };
}
