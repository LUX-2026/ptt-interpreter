// 说话人改名/合并/改归属 + 可撤销操作日志：纯逻辑 reducer，不依赖 Svelte。
// 形状镜像 spec/db.sql 的 speakers / utterances.speaker_id（merged_into 链）；实际落库与回填由后端
// speakers_rename / speakers_merge / backfill_undo 完成（spec/ipc.md），这里只维护界面状态与日志。
// 待 bindings 生成后，Speaker 等类型应改为从 bindings 引用（此处手写镜像，不手改 bindings.ts）。
import { t, tf } from '$lib/i18n';
import type { NameSource } from './naming';
import { labelIndex, letterOf } from './palette';

export interface Speaker {
  id: number;
  /** `spkN` / `me` / `unknown`（db.sql speakers.label）。 */
  label: string;
  displayName: string | null;
  /** 显示名来源（票 26）：user / profile / null（未命名）。旧数据只有名字的按 user 解释。 */
  nameSource?: NameSource | null;
  mergedInto: number | null;
}

export type LogEntry =
  | { opId: number; ts: number; kind: 'rename'; id: number; from: string | null; to: string | null; fromName: string; toName: string }
  | { opId: number; ts: number; kind: 'merge'; from: number; into: number; count: number; fromName: string; intoName: string }
  | {
      opId: number;
      ts: number;
      kind: 'reassign';
      scope: 'one' | 'all_same';
      /** 受影响句子及其改前的原始归属（撤销时逐句还原）。 */
      moved: { uttId: number; prev: number | null }[];
      to: number;
      toName: string;
    }
  | {
      /** 拆分（V2-05）：把几句拆给一个新说话人；新说话人的 id/label 由后端回执给出（所以不是乐观更新）。 */
      opId: number;
      ts: number;
      kind: 'split';
      newId: number;
      label: string;
      /** 用户填的名字（空 = 默认称呼）。 */
      name: string | null;
      moved: { uttId: number; prev: number | null }[];
      toName: string;
    };

export interface SpeakersState {
  speakers: Record<number, Speaker>;
  /** 展示顺序（首次出现顺序）。 */
  order: number[];
  /** 句子 id → 原始归属（可经 mergedInto 链解析为当前有效说话人）。 */
  utts: Record<number, number | null>;
  /** 已执行（栈顶=最近一次），可撤销。 */
  done: LogEntry[];
  /** 已撤销，可恢复；新操作会清空。 */
  undone: LogEntry[];
  nextOpId: number;
}

export type SpeakerError =
  | 'not_found'
  | 'not_renamable'
  | 'too_long'
  | 'duplicate'
  | 'unchanged'
  | 'merged'
  | 'same'
  | 'not_mergeable'
  | 'target_merged'
  | 'nothing_to_undo'
  | 'nothing_to_redo'
  | 'split_none'
  | 'split_invalid';

export type SpeakerAction =
  | { type: 'rename'; id: number; name: string; ts: number }
  | { type: 'merge'; from: number; into: number; ts: number }
  | { type: 'reassign'; uttId: number; to: number; scope: 'one' | 'all_same'; ts: number }
  | { type: 'split'; uttIds: number[]; newId: number; label: string; name: string | null; ts: number }
  | { type: 'undo' }
  | { type: 'redo' };

export interface ApplyResult {
  state: SpeakersState;
  /** 本次产生（或撤销/恢复）的日志项。 */
  entry?: LogEntry;
  error?: SpeakerError;
}

export const MAX_NAME_CHARS = 20;
/** “已回填 N 条 [撤销]”提示的有效时长（UI设计 §8.3）。 */
export const UNDO_WINDOW_MS = 10_000;

/** 后端最近操作（`backfill_recent`）的纯数据镜像：用于跨重启重建撤销栈（N-1335）。 */
export interface RecentMoved {
  uttId: number;
  prev: number | null;
}

export interface RecentOp {
  /** 后端回执里的 op_id。 */
  opId: number;
  kind: 'rename' | 'merge' | 'reassign' | 'split';
  /** rename 的说话人 / merge 的来源说话人。 */
  speakerId?: number | null;
  /** split 新建的说话人。 */
  newSpeakerId?: number | null;
  /** split 新建说话人的标签（后端附带；说话人已不在 `speakers_view` 时仍能重建日志项）。 */
  newLabel?: string | null;
  /** rename 改前的名字。 */
  prev?: string | null;
  /** reassign / split 影响的句子及改前归属。 */
  moved?: RecentMoved[];
}

export function initState(
  speakers: Speaker[],
  utts: { id: number; speakerId: number | null }[] = [],
  restored: LogEntry[] = [],
): SpeakersState {
  const map: Record<number, Speaker> = {};
  const order: number[] = [];
  for (const s of speakers) {
    if (map[s.id]) continue;
    map[s.id] = { ...s };
    order.push(s.id);
  }
  const u: Record<number, number | null> = {};
  for (const x of utts) u[x.id] = x.speakerId;
  return { speakers: map, order, utts: u, done: [...restored], undone: [], nextOpId: restored.length + 1 };
}

/** `RecentOp[]`（新→旧）→ 本地撤销栈项（旧→新），本地 opId 从 1 起。 */
export function restoreEntries(
  recent: RecentOp[],
  speakers: Speaker[],
  utts: { id: number; speakerId: number | null }[],
): LogEntry[] {
  const byId: Record<number, Speaker> = {};
  for (const s of speakers) byId[s.id] = s;
  // 逆序重建出“操作完成后的名字/归属”，让栈项里的 to 与重做一致（撤销只用 prev，不依赖它）。
  const nextName: Record<number, string | null> = {};
  const nextSpeaker: Record<number, number | null> = {};
  for (const s of speakers) nextName[s.id] = s.displayName;
  for (const u of utts) nextSpeaker[u.id] = u.speakerId;
  const out: LogEntry[] = [];
  const n = recent.length;
  for (let i = 0; i < n; i++) {
    const r = recent[i];
    if (!r) continue;
    const opId = n - i; // 最旧的一项 = 1
    if (r.kind === 'rename') {
      const sp = r.speakerId == null ? undefined : byId[r.speakerId];
      if (!sp) continue;
      const from = r.prev ?? null;
      const to = nextName[sp.id] ?? null;
      out.push({
        opId,
        ts: 0,
        kind: 'rename',
        id: sp.id,
        from,
        to,
        fromName: from ?? defaultName(sp.label),
        toName: to ?? defaultName(sp.label),
      });
      nextName[sp.id] = from;
    } else if (r.kind === 'merge') {
      const sp = r.speakerId == null ? undefined : byId[r.speakerId];
      if (!sp || sp.mergedInto === null) continue;
      const into = sp.mergedInto;
      out.push({
        opId,
        ts: 0,
        kind: 'merge',
        from: sp.id,
        into,
        count: utts.filter((u) => u.speakerId === sp.id).length,
        fromName: displayLabelFrom(byId, sp.id),
        intoName: displayLabelFrom(byId, into),
      });
    } else if (r.kind === 'reassign') {
      const moved = r.moved ?? [];
      const first = moved[0];
      const to = first ? (nextSpeaker[first.uttId] ?? null) : null;
      if (to === null) continue;
      out.push({ opId, ts: 0, kind: 'reassign', scope: moved.length > 1 ? 'all_same' : 'one', moved, to, toName: displayLabelFrom(byId, to) });
      for (const m of moved) nextSpeaker[m.uttId] = m.prev;
    } else {
      const id = r.newSpeakerId;
      if (id == null) continue;
      const sp = byId[id];
      const moved = r.moved ?? [];
      // 拆分建的新说话人可能已被后来的改归属变成空行（`speakers_view` 不列它）：
      // 撤销只需要 `moved` + `newId`，不能因为视图里没有这一行就丢掉整条撤销项。
      // 标签优先取当前视图，其次取后端附带的 `new_label`，都没有才用未知称呼占位。
      const label = sp?.label ?? r.newLabel ?? t('speakers.unknown');
      const name = nextName[id] ?? null;
      out.push({
        opId,
        ts: 0,
        kind: 'split',
        newId: id,
        label,
        name,
        moved,
        toName: name ?? (sp ? defaultName(sp.label) : t('speakers.unknown')),
      });
      // 与 reassign 分支同一口径：把受影响句子的归属回退到拆分前，供更早的项计算 `to`。
      for (const m of moved) nextSpeaker[m.uttId] = m.prev;
    }
  }
  return out.reverse();
}

/** 后端最近操作 → 本地 opId 映射（与 [`restoreEntries`] 同一编号规则）。 */
export function restoreLinks(recent: RecentOp[]): [number, number][] {
  return recent.map((r, i) => [recent.length - i, r.opId] as [number, number]);
}

function displayLabelFrom(speakers: Record<number, Speaker>, id: number | null): string {
  if (id === null) return t('speakers.unknown');
  const s = speakers[id];
  if (!s) return t('speakers.unknown');
  return s.displayName ?? defaultName(s.label);
}

/** 沿 mergedInto 链找到当前有效说话人（防环，最多 32 跳）。 */
export function resolveSpeaker(state: SpeakersState, id: number | null): number | null {
  let cur = id;
  for (let i = 0; i < 32 && cur !== null; i++) {
    const s = state.speakers[cur];
    if (!s) return cur;
    if (s.mergedInto === null) return cur;
    cur = s.mergedInto;
  }
  return cur;
}

export function effectiveSpeakerId(state: SpeakersState, uttId: number): number | null {
  const raw = state.utts[uttId];
  return raw === undefined ? null : resolveSpeaker(state, raw);
}

/** 默认称呼：我 / ? / 对方 A。 */
export function defaultName(label: string): string {
  if (label === 'me') return t('speakers.me');
  if (label === 'unknown') return t('speakers.unknown');
  const idx = labelIndex(label);
  if (idx !== null) return tf('speakers.peer_default', { letter: letterOf(idx) });
  return label;
}

export function displayLabel(state: SpeakersState, id: number | null): string {
  if (id === null) return t('speakers.unknown');
  const s = state.speakers[resolveSpeaker(state, id) ?? id];
  if (!s) return t('speakers.unknown');
  return s.displayName ?? defaultName(s.label);
}

/** 仍有效（未被合并掉）的说话人，按展示顺序。 */
export function activeSpeakers(state: SpeakersState): Speaker[] {
  return state.order
    .map((id) => state.speakers[id])
    .filter((s): s is Speaker => !!s && s.mergedInto === null);
}

/** 每个有效说话人的句数。 */
export function speakerCounts(state: SpeakersState): Record<number, number> {
  const out: Record<number, number> = {};
  for (const s of activeSpeakers(state)) out[s.id] = 0;
  for (const raw of Object.values(state.utts)) {
    const r = resolveSpeaker(state, raw);
    if (r !== null && r in out) out[r] = (out[r] ?? 0) + 1;
  }
  return out;
}

function normalizeName(name: string): string {
  return name.replace(/\s+/g, ' ').trim();
}

function pushLog(state: SpeakersState, entry: LogEntry): SpeakersState {
  return { ...state, done: [...state.done, entry], undone: [], nextOpId: state.nextOpId + 1 };
}

function fail(state: SpeakersState, error: SpeakerError): ApplyResult {
  return { state, error };
}

export function reduce(state: SpeakersState, action: SpeakerAction): ApplyResult {
  switch (action.type) {
    case 'rename':
      return rename(state, action);
    case 'merge':
      return merge(state, action);
    case 'reassign':
      return reassign(state, action);
    case 'split':
      return split(state, action);
    case 'undo':
      return undo(state);
    case 'redo':
      return redo(state);
  }
}

function rename(state: SpeakersState, a: Extract<SpeakerAction, { type: 'rename' }>): ApplyResult {
  const sp = state.speakers[a.id];
  if (!sp) return fail(state, 'not_found');
  if (sp.mergedInto !== null) return fail(state, 'merged');
  if (sp.label === 'unknown') return fail(state, 'not_renamable');
  const name = normalizeName(a.name);
  if ([...name].length > MAX_NAME_CHARS) return fail(state, 'too_long');
  const to = name === '' ? null : name;
  if (to === sp.displayName) return fail(state, 'unchanged');
  const shown = to ?? defaultName(sp.label);
  for (const other of activeSpeakers(state)) {
    if (other.id !== a.id && (other.displayName ?? defaultName(other.label)) === shown) {
      return fail(state, 'duplicate');
    }
  }
  const entry: LogEntry = {
    opId: state.nextOpId,
    ts: a.ts,
    kind: 'rename',
    id: a.id,
    from: sp.displayName,
    to,
    fromName: sp.displayName ?? defaultName(sp.label),
    toName: shown,
  };
  const next = {
    ...state,
    speakers: { ...state.speakers, [a.id]: { ...sp, displayName: to, nameSource: (to ? 'user' : null) as NameSource | null } },
  };
  return { state: pushLog(next, entry), entry };
}

function merge(state: SpeakersState, a: Extract<SpeakerAction, { type: 'merge' }>): ApplyResult {
  const from = state.speakers[a.from];
  const into = state.speakers[a.into];
  if (!from || !into) return fail(state, 'not_found');
  if (a.from === a.into) return fail(state, 'same');
  if (from.mergedInto !== null) return fail(state, 'merged');
  if (into.mergedInto !== null) return fail(state, 'target_merged');
  // “我”与“对方”不能互并；归属不确定的 `?` 不能当来源（只能逐句指定归属）。
  if (from.label === 'me' || into.label === 'me' || from.label === 'unknown' || into.label === 'unknown') {
    return fail(state, 'not_mergeable');
  }
  const count = Object.values(state.utts).filter((r) => resolveSpeaker(state, r) === a.from).length;
  const entry: LogEntry = {
    opId: state.nextOpId,
    ts: a.ts,
    kind: 'merge',
    from: a.from,
    into: a.into,
    count,
    fromName: displayLabel(state, a.from),
    intoName: displayLabel(state, a.into),
  };
  const next = { ...state, speakers: { ...state.speakers, [a.from]: { ...from, mergedInto: a.into } } };
  return { state: pushLog(next, entry), entry };
}

function reassign(state: SpeakersState, a: Extract<SpeakerAction, { type: 'reassign' }>): ApplyResult {
  if (!(a.uttId in state.utts)) return fail(state, 'not_found');
  const target = state.speakers[a.to];
  if (!target) return fail(state, 'not_found');
  if (target.mergedInto !== null) return fail(state, 'target_merged');
  if (target.label === 'me' || target.label === 'unknown') return fail(state, 'not_mergeable');
  const curEff = effectiveSpeakerId(state, a.uttId);
  const curSpeaker = curEff === null ? undefined : state.speakers[curEff];
  if (curSpeaker?.label === 'me') return fail(state, 'not_mergeable');
  if (curEff === a.to) return fail(state, 'unchanged');
  const ids =
    a.scope === 'one'
      ? [a.uttId]
      : Object.keys(state.utts)
          .map(Number)
          .filter((id) => effectiveSpeakerId(state, id) === curEff);
  const moved = ids.map((uttId) => ({ uttId, prev: state.utts[uttId] ?? null }));
  const utts = { ...state.utts };
  for (const id of ids) utts[id] = a.to;
  const entry: LogEntry = {
    opId: state.nextOpId,
    ts: a.ts,
    kind: 'reassign',
    scope: a.scope,
    moved,
    to: a.to,
    toName: displayLabel(state, a.to),
  };
  return { state: pushLog({ ...state, utts }, entry), entry };
}

function split(state: SpeakersState, a: Extract<SpeakerAction, { type: 'split' }>): ApplyResult {
  const ids = [...new Set(a.uttIds)];
  if (ids.length === 0) return fail(state, 'split_none');
  for (const id of ids) {
    if (!(id in state.utts)) return fail(state, 'not_found');
    const eff = effectiveSpeakerId(state, id);
    const sp = eff === null ? undefined : state.speakers[eff];
    // 只拆“对方”：`me`/`unknown`（以及没有归属）不能拆
    if (!sp || sp.label === 'me' || sp.label === 'unknown') return fail(state, 'split_invalid');
  }
  const name = a.name === null ? null : normalizeName(a.name) || null;
  if (name !== null && [...name].length > MAX_NAME_CHARS) return fail(state, 'too_long');
  const moved = ids.map((uttId) => ({ uttId, prev: state.utts[uttId] ?? null }));
  const utts = { ...state.utts };
  for (const id of ids) utts[id] = a.newId;
  const sp: Speaker = { id: a.newId, label: a.label, displayName: name, mergedInto: null };
  const speakers = { ...state.speakers, [a.newId]: sp };
  const order = state.order.includes(a.newId) ? state.order : [...state.order, a.newId];
  const entry: LogEntry = {
    opId: state.nextOpId,
    ts: a.ts,
    kind: 'split',
    newId: a.newId,
    label: a.label,
    name,
    moved,
    toName: name ?? defaultName(a.label),
  };
  return { state: pushLog({ ...state, speakers, order, utts }, entry), entry };
}

/** 撤销一条日志（不动 done/undone 栈）。 */
function revert(state: SpeakersState, e: LogEntry): SpeakersState {
  if (e.kind === 'split') {
    // 撤销拆分：句子还原归属，新说话人从界面上拿掉（后端那行成了没人用的空行，不再列出，重做时复用）
    const utts = { ...state.utts };
    for (const m of e.moved) utts[m.uttId] = m.prev;
    const { [e.newId]: _gone, ...speakers } = state.speakers;
    void _gone;
    return { ...state, utts, speakers, order: state.order.filter((x) => x !== e.newId) };
  }
  if (e.kind === 'rename') {
    const sp = state.speakers[e.id];
    return sp
      ? {
          ...state,
          speakers: {
            ...state.speakers,
            [e.id]: { ...sp, displayName: e.from, nameSource: e.from ? 'user' : null },
          },
        }
      : state;
  }
  if (e.kind === 'merge') {
    const sp = state.speakers[e.from];
    return sp ? { ...state, speakers: { ...state.speakers, [e.from]: { ...sp, mergedInto: null } } } : state;
  }
  const utts = { ...state.utts };
  for (const m of e.moved) utts[m.uttId] = m.prev;
  return { ...state, utts };
}

/** 重新执行一条日志（用于恢复）。 */
function replay(state: SpeakersState, e: LogEntry): SpeakersState {
  if (e.kind === 'split') {
    const utts = { ...state.utts };
    for (const m of e.moved) utts[m.uttId] = e.newId;
    const sp: Speaker = {
      id: e.newId,
      label: e.label,
      displayName: e.name,
      nameSource: e.name ? 'user' : null,
      mergedInto: null,
    };
    const order = state.order.includes(e.newId) ? state.order : [...state.order, e.newId];
    return { ...state, utts, speakers: { ...state.speakers, [e.newId]: sp }, order };
  }
  if (e.kind === 'rename') {
    const sp = state.speakers[e.id];
    return sp
      ? {
          ...state,
          speakers: {
            ...state.speakers,
            [e.id]: { ...sp, displayName: e.to, nameSource: e.to ? 'user' : null },
          },
        }
      : state;
  }
  if (e.kind === 'merge') {
    const sp = state.speakers[e.from];
    return sp ? { ...state, speakers: { ...state.speakers, [e.from]: { ...sp, mergedInto: e.into } } } : state;
  }
  const utts = { ...state.utts };
  for (const m of e.moved) utts[m.uttId] = e.to;
  return { ...state, utts };
}

function undo(state: SpeakersState): ApplyResult {
  const entry = state.done[state.done.length - 1];
  if (!entry) return fail(state, 'nothing_to_undo');
  const next = revert(state, entry);
  return { state: { ...next, done: state.done.slice(0, -1), undone: [...state.undone, entry] }, entry };
}

function redo(state: SpeakersState): ApplyResult {
  const entry = state.undone[state.undone.length - 1];
  if (!entry) return fail(state, 'nothing_to_redo');
  const next = replay(state, entry);
  return { state: { ...next, undone: state.undone.slice(0, -1), done: [...state.done, entry] }, entry };
}

/** 最近一次操作是否仍在“撤销提示”有效期内。 */
export function toastUndoable(state: SpeakersState, now: number, windowMs = UNDO_WINDOW_MS): boolean {
  const last = state.done[state.done.length - 1];
  return !!last && now - last.ts >= 0 && now - last.ts <= windowMs;
}

/** 日志项的一句白话（含 N 条回填数）。 */
export function describeEntry(e: LogEntry): string {
  if (e.kind === 'rename') return tf('speakers.log.rename', { from: e.fromName, to: e.toName });
  if (e.kind === 'merge') return tf('speakers.log.merge', { from: e.fromName, into: e.intoName, n: String(e.count) });
  if (e.kind === 'split') return tf('speakers.log.split', { to: e.toName, n: String(e.moved.length) });
  const key = e.scope === 'one' ? 'speakers.log.reassign_one' : 'speakers.log.reassign_all';
  return tf(key, { to: e.toName, n: String(e.moved.length) });
}

/** 受影响的句数（“已回填 N 条”）。改名只改显示，不改句子，返回 0。 */
export function entryBackfillCount(e: LogEntry): number {
  if (e.kind === 'merge') return e.count;
  if (e.kind === 'reassign' || e.kind === 'split') return e.moved.length;
  return 0;
}

export function errorText(e: SpeakerError): string {
  return t(`speakers.error.${e}` as const);
}
