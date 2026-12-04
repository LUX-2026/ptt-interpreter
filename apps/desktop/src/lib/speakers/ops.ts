// 说话人回填的真实服务（T-0058）。
//
// 前端撤销栈（reducer.ts）的 opId 是本地序号；后端 `backfill_undo{op_id}` 要的是**回执里的 op_id**，两者不是一回事。
// 这里按“本地 opId → 后端 op_id”记一张映射：每次改名/合并/改归属成功就记下回执的 op_id；撤销时按映射取后端号；
// “恢复”（redo）重新发同一条命令，得到新的回执与新的映射。映射按会话建一份（切会话即丢弃，本地序号会重新从 1 起）。
import {
  commands,
  type BackfillReceipt,
  type BackfillRecentOp,
  type ReassignScope,
  type SpeakersView,
} from '$lib/bindings';
import { unwrap, type IpcResult } from '$lib/ipc';
import type { RecentOp, Speaker } from './reducer';

export interface SpeakersApi {
  speakersView(sessionId: number): Promise<IpcResult<SpeakersView>>;
  speakersRename(id: number, name: string | null): Promise<IpcResult<BackfillReceipt>>;
  speakersMerge(from: number, into: number): Promise<IpcResult<BackfillReceipt>>;
  speakersReassign(uttIds: number[], to: number, scope: ReassignScope): Promise<IpcResult<BackfillReceipt>>;
  speakersSplit(uttIds: number[], name: string | null): Promise<IpcResult<BackfillReceipt>>;
  backfillUndo(opId: number): Promise<IpcResult<null>>;
  backfillRecent(sessionId: number | null, limit: number | null): Promise<IpcResult<BackfillRecentOp[]>>;
}

const realApi: SpeakersApi = {
  speakersView: (s) => commands.speakersView(s),
  speakersRename: (i, n) => commands.speakersRename(i, n),
  speakersMerge: (f, i) => commands.speakersMerge(f, i),
  speakersReassign: (u, to, sc) => commands.speakersReassign(u, to, sc),
  speakersSplit: (u, n) => commands.speakersSplit(u, n),
  backfillUndo: (o) => commands.backfillUndo(o),
  backfillRecent: (s, l) => commands.backfillRecent(s, l),
};

/** `backfill_recent` 的返回项 → 重建撤销栈用的纯数据（新→旧）。 */
export function toRecentOps(items: BackfillRecentOp[]): RecentOp[] {
  return items.map((it) => {
    if (it.kind === 'rename') {
      return { opId: it.op_id, kind: 'rename', speakerId: it.speaker_id, prev: it.prev };
    }
    if (it.kind === 'merge') {
      return { opId: it.op_id, kind: 'merge', speakerId: it.from };
    }
    const moved = it.moved.map((m) => ({ uttId: m.utt_id, prev: m.prev }));
    if (it.kind === 'reassign') return { opId: it.op_id, kind: 'reassign', moved };
    return { opId: it.op_id, kind: 'split', newSpeakerId: it.new_speaker_id, newLabel: it.new_label, moved };
  });
}

/** 撤销时找不到对应的后端操作（比如应用重启过，或这次改动已不在日志里）。 */
export class UndoUnavailable extends Error {
  constructor() {
    super('undo_unavailable');
    this.name = 'UndoUnavailable';
  }
}

export interface SpeakersData {
  speakers: Speaker[];
  utterances: { id: number; speakerId: number | null; raw: string }[];
}

export function createSpeakerOps(api: SpeakersApi = realApi) {
  /** 本地 opId → 后端 op_id。 */
  const backend = new Map<number, number>();
  /** 当前映射属于哪一场；切会话时丢弃（本地序号会重新从 1 起）。 */
  let session: number | null = null;
  const remember = (local: number, r: BackfillReceipt) => {
    backend.set(local, r.op_id);
    return r;
  };
  return {
    load: async (sessionId: number): Promise<SpeakersData> => {
      if (session !== sessionId) {
        backend.clear();
        session = sessionId;
      }
      const v = unwrap(await api.speakersView(sessionId));
      return {
        speakers: v.speakers.map((s) => ({ id: s.id, label: s.label, displayName: s.display_name, mergedInto: s.merged_into })),
        utterances: v.utterances.map((u) => ({ id: u.id, speakerId: u.speaker_id, raw: u.raw })),
      };
    },
    /** N-1335：最近的回填操作（新→旧）；跨重启重建撤销栈。 */
    recent: async (sessionId: number | null, limit = 20): Promise<RecentOp[]> =>
      toRecentOps(unwrap(await api.backfillRecent(sessionId, limit))),
    /** 用重建出的「本地 opId → 后端 op_id」整体替换映射（新会话/重开面板）。 */
    restore: (links: [number, number][]) => {
      backend.clear();
      for (const [local, op] of links) backend.set(local, op);
    },
    rename: async (id: number, name: string | null, local: number) =>
      void remember(local, unwrap(await api.speakersRename(id, name))),
    merge: async (from: number, into: number, local: number) =>
      void remember(local, unwrap(await api.speakersMerge(from, into))),
    reassign: async (uttIds: number[], to: number, scope: 'one' | 'all_same', local: number) =>
      void remember(local, unwrap(await api.speakersReassign(uttIds, to, scope))),
    /** 拆分：返回后端新建的说话人（id + `spkN` 标签），界面据此加一行；重做时同一个说话人行会被复用。 */
    split: async (uttIds: number[], name: string | null, local: number) => {
      const r = remember(local, unwrap(await api.speakersSplit(uttIds, name)));
      if (r.new_speaker_id == null || r.new_label == null) throw new Error('split_no_speaker');
      return { newId: r.new_speaker_id, label: r.new_label };
    },
    undo: async (local: number) => {
      const op = backend.get(local);
      if (op === undefined) throw new UndoUnavailable();
      unwrap(await api.backfillUndo(op));
      backend.delete(local);
    },
    /** 测试用：当前映射。 */
    mapping: () => new Map(backend),
  };
}
