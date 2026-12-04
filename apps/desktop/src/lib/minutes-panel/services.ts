// 纪要页的真实服务（T-0058）：读某一场的纪要、来源句，置顶/改字/删除/导出/立即生成。命令来自生成的 bindings。
import { commands, type DataFlowReport, type MinutesDto, type MinutesFormat, type SessionDetail } from '$lib/bindings';
import { unwrap, type IpcResult } from '$lib/ipc';
import { toLines } from '$lib/settings/history/services';
import type { SessionSummary } from '$lib/settings/history/types';
import type { MinutesItem, MinutesKind, MinutesState, SourceLine } from './types';

export interface MinutesApi {
  listSessions(from: number | null, to: number | null): Promise<IpcResult<SessionSummary[]>>;
  minutesGet(sessionId: number | null): Promise<IpcResult<MinutesDto>>;
  getSession(id: number): Promise<IpcResult<SessionDetail>>;
  minutesRefresh(): Promise<IpcResult<boolean>>;
  minutesItemEdit(itemId: number, text: string): Promise<IpcResult<null>>;
  minutesItemPin(itemId: number, pinned: boolean): Promise<IpcResult<null>>;
  minutesItemDelete(itemId: number): Promise<IpcResult<null>>;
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
  minutesExport: (s, f) => commands.minutesExport(s, f),
  dataFlow: () => commands.getDataFlow(),
};

export interface MinutesSnapshot {
  items: MinutesItem[];
  round: number;
  live: boolean;
  failStreak: number;
  enabled: boolean;
}

const KINDS: readonly string[] = ['decision', 'todo', 'point', 'question'];
const STATES: readonly string[] = ['open', 'closed', 'frozen'];

export function toSnapshot(d: MinutesDto): MinutesSnapshot {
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
    exportText: async (sessionId: number, format: MinutesFormat): Promise<string> => unwrap(await api.minutesExport(sessionId, format)),
    /** 纪要去向：`minutes` 这一步有没有 cloud 目的地；读不到 = null。 */
    dataFlow: async (): Promise<'local' | 'cloud' | null> => {
      const task = unwrap(await api.dataFlow()).tasks.find((x) => x.task === 'minutes');
      if (!task) return null;
      return task.destinations.some((d) => d.locality === 'cloud') ? 'cloud' : 'local';
    },
  };
}
