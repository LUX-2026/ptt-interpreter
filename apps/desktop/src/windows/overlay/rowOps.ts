// 字幕行的“动作服务”（V2-3）：⋯ 行菜单的 [加入热词]、“（未识别）[重新识别]”、点说话人标签的改名/合并/“这句不是 TA”。
// 全部经真实命令（`hotword_add` / `asr_retry` / `speakers_*` / `backfill_undo`），UI 只管显示；校验（重名/“我”与 `?` 不可合并/名字长度）
// 复用说话人页的 reducer（`lib/speakers/reducer.ts`），不另写一套。会话取“最近一场”（与说话人页同口径，07 §C 的 id 映射待 G07 收口）。
import {
  commands,
  type BackfillReceipt,
  type HotwordSide,
  type SpeakersView,
} from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import { createHistoryServices } from '$lib/settings/history/services';
import type { SpeakersApi } from '$lib/speakers/ops';
import {
  MAX_NAME_CHARS,
  initState,
  reduce,
  type Speaker,
  type SpeakerError,
  type SpeakersState,
} from '$lib/speakers/reducer';

export { MAX_NAME_CHARS };

export interface RowOpsApi {
  /** `asr_retry`：失败抛 AppErrorDto（带白话 user_message）。 */
  asrRetry(uttId: number): Promise<void>;
  /** 字幕行句 id → 库内句 id；没入库 = null。 */
  uttStoreId(uttId: number): Promise<number | null>;
  /** 当前已有的热词（某一侧）。 */
  hotwordTerms(side: HotwordSide): Promise<string[]>;
  hotwordAdd(term: string, side: HotwordSide): Promise<void>;
  /** 最近一场会话 id；没有 = null（没开记录）。 */
  latestSessionId(): Promise<number | null>;
  /** 票 26：本次运行内存账本里已确认的显示名（`speakers_known`）。 */
  speakersKnown(): Promise<{ label: string; name: string; source: string }[]>;
  speakers: SpeakersApi;
}

export const tauriRowOpsApi: RowOpsApi = {
  asrRetry: async (id) => {
    const r = await commands.asrRetry(id);
    if (r.status !== 'ok') throw r.error;
  },
  uttStoreId: async (id) => unwrap(await commands.uttStoreId(id)) ?? null,
  hotwordTerms: async (side) => {
    const cfg = unwrap(await commands.getConfig()) as unknown as { hotwords?: Partial<Record<HotwordSide, { term?: string }[]>> };
    return (cfg.hotwords?.[side] ?? []).map((h) => h.term ?? '').filter((s) => s !== '');
  },
  hotwordAdd: async (term, side) => {
    const r = await commands.hotwordAdd(term, null, side);
    if (r.status !== 'ok') throw r.error;
  },
  latestSessionId: async () => {
    const list = await createHistoryServices().listSessions();
    const first = [...list].sort((a, b) => b.started_at - a.started_at)[0];
    return first?.id ?? null;
  },
  speakersKnown: () => commands.speakersKnown(),
  speakers: {
    speakersView: (s) => commands.speakersView(s),
    speakersRename: (i, n) => commands.speakersRename(i, n),
    speakersMerge: (f, i) => commands.speakersMerge(f, i),
    speakersReassign: (u, to, sc) => commands.speakersReassign(u, to, sc),
    speakersSplit: (u, n) => commands.speakersSplit(u, n),
    backfillUndo: (o) => commands.backfillUndo(o),
    backfillRecent: (s, l) => commands.backfillRecent(s, l),
  },
};

/** 校验失败（reducer 的错误码）：界面用 `speakers.error.<code>` 取白话。 */
export class SpeakerOpError extends Error {
  constructor(readonly code: SpeakerError | 'no_session' | 'not_stored') {
    super(code);
    this.name = 'SpeakerOpError';
  }
}

/** 一次点标签时读到的说话人上下文。`sessionId === null` = 没有记录/读不到：只能改本次显示（内存）。 */
export interface SpeakerCtx {
  sessionId: number | null;
  /** 点的这个标签对应的说话人（`spkN`）；找不到 = null。 */
  self: Speaker | null;
  /** 可作为合并/改归属目标的其它对方（`spkN`，未被并入）。 */
  others: Speaker[];
  state: SpeakersState | null;
}

export interface SpeakerOutcome {
  /** 后端回执的操作号（`backfill_undo` 用）；本地改名（没记录）= null。 */
  opId: number | null;
  /** 回填的历史句数。 */
  count: number;
  /** 本地（没开记录）：只在这次运行内有效。 */
  localOnly: boolean;
}

export type HotwordResult = 'added' | 'exists';

const nowMs = () => Date.now();

export class OverlayRowOps {
  /** 当前正在记录的会话 id（`record_changed.on` 的 `record_id`，N-285）；null = 没开记录，回落“最近一场”。 */
  private sessionId: number | null = null;

  constructor(private api: RowOpsApi = tauriRowOpsApi) {}

  /** 记录开关变化时由字幕窗喂入：有记录就用当前会话，没有就回落“最近一场”（与说话人页同口径）。 */
  setSessionId(id: number | null): void {
    this.sessionId = id;
  }

  asrRetry(uttId: number): Promise<void> {
    return this.api.asrRetry(uttId);
  }

  /** [加入热词]：已在列表里就不再写（给“已经在热词里了”）。 */
  async addHotword(term: string, side: HotwordSide): Promise<HotwordResult> {
    const t = term.trim();
    if (t === '') throw new Error('empty');
    const have = await this.api.hotwordTerms(side).catch(() => [] as string[]);
    if (have.includes(t)) return 'exists';
    await this.api.hotwordAdd(t, side);
    return 'added';
  }

  /**
   * 票 26：当前该显示的名字。先读本次运行账本（`speakers_known`，可跨场带回），再用当前会话
   * `speakers_view` 覆盖（库是持久真值）。没有记录时只取账本。只返回未合并、名字非空的行。
   */
  async knownNames(): Promise<Map<string, { name: string; source: 'user' | 'profile' }>> {
    const out = new Map<string, { name: string; source: 'user' | 'profile' }>();
    const remembered = (await this.api.speakersKnown().catch(() => [])) ?? [];
    for (const k of remembered) {
      if (k.name.trim() !== '') out.set(k.label, { name: k.name, source: k.source === 'profile' ? 'profile' : 'user' });
    }
    let sessionId: number | null = this.sessionId;
    if (sessionId === null) sessionId = await this.api.latestSessionId().catch(() => null);
    if (sessionId !== null) {
      try {
        const view = unwrap(await this.api.speakers.speakersView(sessionId));
        for (const s of view.speakers) {
          if (s.merged_into !== null) continue;
          const name = s.display_name?.trim() ?? '';
          if (name === '') continue;
          out.set(s.label, { name, source: s.name_source === 'profile' ? 'profile' : 'user' });
        }
      } catch {
        // 没权限/库故障：只用账本里的名字，不影响字幕。
      }
    }
    return out;
  }

  /** 读说话人上下文：有记录用当前会话 id，没有则回落“最近一场”；失败/没有会话 = 没开记录。 */
  async speakerCtx(label: string): Promise<SpeakerCtx> {
    let sessionId: number | null = null;
    let view: SpeakersView | null = null;
    try {
      sessionId = this.sessionId ?? (await this.api.latestSessionId());
      if (sessionId !== null) view = unwrap(await this.api.speakers.speakersView(sessionId));
    } catch {
      view = null;
    }
    if (sessionId === null || view === null) return { sessionId: null, self: null, others: [], state: null };
    const speakers: Speaker[] = view.speakers.map((s) => ({ id: s.id, label: s.label, displayName: s.display_name, mergedInto: s.merged_into }));
    const state = initState(
      speakers,
      view.utterances.map((u) => ({ id: u.id, speakerId: u.speaker_id })),
    );
    const self = speakers.find((s) => s.label === label && s.mergedInto === null) ?? null;
    const others = speakers.filter((s) => s.mergedInto === null && s.id !== self?.id && /^spk\d+$/.test(s.label));
    return { sessionId, self, others, state };
  }

  /** 改名；`name=''` 恢复默认称呼。没有记录时只做格式校验（重名在没有说话人表时无从判断），结果是本地显示名。 */
  async rename(ctx: SpeakerCtx, name: string): Promise<SpeakerOutcome> {
    const trimmed = name.trim();
    if ([...trimmed].length > MAX_NAME_CHARS) throw new SpeakerOpError('too_long');
    if (ctx.self === null || ctx.state === null) return { opId: null, count: 0, localOnly: true };
    const r = reduce(ctx.state, { type: 'rename', id: ctx.self.id, name: trimmed, ts: nowMs() });
    if (r.error) throw new SpeakerOpError(r.error);
    const receipt = unwrap(await this.api.speakers.speakersRename(ctx.self.id, trimmed === '' ? null : trimmed));
    return outcome(receipt);
  }

  /** 合并到另一位对方（“我”和 `?` 不可合并）。 */
  async merge(ctx: SpeakerCtx, intoId: number): Promise<SpeakerOutcome> {
    if (ctx.self === null || ctx.state === null) throw new SpeakerOpError('no_session');
    const r = reduce(ctx.state, { type: 'merge', from: ctx.self.id, into: intoId, ts: nowMs() });
    if (r.error) throw new SpeakerOpError(r.error);
    return outcome(unwrap(await this.api.speakers.speakersMerge(ctx.self.id, intoId)));
  }

  /** “这句不是 TA 说的”：把这一句（或同类全部）改给另一位。`uttId` = 字幕行的句 id（先换成库内 id）。 */
  async notThem(ctx: SpeakerCtx, uttId: number, toId: number, scope: 'one' | 'all_same'): Promise<SpeakerOutcome> {
    if (ctx.state === null) throw new SpeakerOpError('no_session');
    const store = await this.api.uttStoreId(uttId).catch(() => null);
    if (store === null) throw new SpeakerOpError('not_stored');
    const r = reduce(ctx.state, { type: 'reassign', uttId: store, to: toId, scope, ts: nowMs() });
    if (r.error) throw new SpeakerOpError(r.error);
    return outcome(unwrap(await this.api.speakers.speakersReassign([store], toId, scope)));
  }

  async undo(opId: number): Promise<void> {
    unwrap(await this.api.speakers.backfillUndo(opId));
  }

  /**
   * 开记录后把本次运行的内存名按 `spkN` 回填进会话（01 §2.5 / A-P2，N-285）。
   * 新会话的说话人行要等第一句识别出来才存在，所以调用方在记录开始与之后每次出现新 `spkN` 时各试一次；
   * 已写成功的标签从待回填集合里去掉。返回这次写成功的标签。
   */
  async backfillNames(sessionId: number, names: Record<string, string>): Promise<string[]> {
    const labels = Object.keys(names);
    if (labels.length === 0) return [];
    let view: SpeakersView;
    try {
      view = unwrap(await this.api.speakers.speakersView(sessionId));
    } catch {
      return [];
    }
    const done: string[] = [];
    for (const s of view.speakers) {
      if (s.merged_into !== null) continue;
      const name = names[s.label];
      if (name === undefined) continue;
      try {
        unwrap(await this.api.speakers.speakersRename(s.id, name === '' ? null : name));
        done.push(s.label);
      } catch {
        // 单个说话人写失败（例如它已被并入）不影响其它标签；留在待回填集合里下次再试
      }
    }
    return done;
  }
}

function outcome(r: BackfillReceipt): SpeakerOutcome {
  return { opId: r.op_id, count: r.updated_count, localOnly: false };
}
