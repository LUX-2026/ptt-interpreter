// 纪要面板的纯逻辑：分组、相对上一轮的“新增/更新/完成”标记、来源句解析。不依赖 Svelte。
import { KIND_ORDER, type Mark, type MinutesItem, type MinutesKind, type SourceLine } from './types';

export interface MinutesView {
  items: MinutesItem[];
  /** 尚未被用户看过的变化标记（条目 id → 标记）。 */
  marks: Record<number, Mark>;
  /** 最近应用的轮次；小于等于它的快照视为过期丢弃。 */
  round: number;
}

export const emptyView = (): MinutesView => ({ items: [], marks: {}, round: 0 });

/** 本轮相对上一轮的变化：新出现=new；进行中→已关闭/冻结=done（优先于 updated）；文字或类别变了=updated。 */
export function diffMarks(prev: MinutesItem[], next: MinutesItem[]): Record<number, Mark> {
  const before = new Map(prev.map((i) => [i.id, i]));
  const out: Record<number, Mark> = {};
  for (const it of next) {
    const old = before.get(it.id);
    if (!old) out[it.id] = 'new';
    else if (old.state === 'open' && it.state !== 'open') out[it.id] = 'done';
    else if (old.text !== it.text || old.kind !== it.kind) out[it.id] = 'updated';
  }
  return out;
}

/** 合并两轮标记：new 保持 new（除非随后完成）；done 保持 done；其余以最新为准。 */
function mergeMark(old: Mark | undefined, cur: Mark): Mark {
  if (!old) return cur;
  if (cur === 'done') return 'done';
  if (old === 'new') return 'new';
  if (old === 'done') return 'done';
  return cur;
}

/**
 * 应用一次纪要快照。`baseline=true`（首次载入/打开页面）只记下内容，不打标记；
 * `round` 不大于当前轮次的（过期/重复）快照原样丢弃，避免旧数据覆盖新数据。
 */
export function applySnapshot(
  view: MinutesView,
  items: MinutesItem[],
  round: number,
  opts: { baseline?: boolean } = {},
): MinutesView {
  if (round <= view.round && view.round !== 0) return view;
  if (opts.baseline) return { items, marks: {}, round };
  const diff = diffMarks(view.items, items);
  const ids = new Set(items.map((i) => i.id));
  const marks: Record<number, Mark> = {};
  for (const [k, v] of Object.entries(view.marks)) if (ids.has(Number(k))) marks[Number(k)] = v;
  for (const [k, v] of Object.entries(diff)) marks[Number(k)] = mergeMark(marks[Number(k)], v);
  return { items, marks, round };
}

/** 置顶的排前面，其余保持原顺序（稳定；与后端 `minutes_get` 的顺序一致）。 */
export function sortPinned(items: MinutesItem[]): MinutesItem[] {
  return [...items.filter((i) => i.pinned), ...items.filter((i) => !i.pinned)];
}

/** 用户自己的编辑（置顶/改文字/删除）直接作用在当前视图上：不产生“新增/更新”标记，也不动轮次。 */
export function applyLocal(
  view: MinutesView,
  change: { type: 'pin'; id: number; pinned: boolean } | { type: 'edit'; id: number; text: string } | { type: 'delete'; id: number },
): MinutesView {
  let items = view.items;
  if (change.type === 'pin') items = sortPinned(items.map((i) => (i.id === change.id ? { ...i, pinned: change.pinned } : i)));
  else if (change.type === 'edit') items = items.map((i) => (i.id === change.id ? { ...i, text: change.text, user_edited: true } : i));
  else items = items.filter((i) => i.id !== change.id);
  const marks = { ...view.marks };
  delete marks[change.id];
  return { ...view, items, marks };
}

/** 用户看过某条（点开来源/聚焦）后清掉它的标记。 */
export function ackMark(view: MinutesView, id: number): MinutesView {
  if (!(id in view.marks)) return view;
  const marks = { ...view.marks };
  delete marks[id];
  return { ...view, marks };
}

export function ackAll(view: MinutesView): MinutesView {
  return Object.keys(view.marks).length ? { ...view, marks: {} } : view;
}

/** “纪要 +N”徽标数：有标记（未看）的条目数。 */
export function badgeCount(view: MinutesView): number {
  return Object.keys(view.marks).length;
}

export interface Group {
  kind: MinutesKind;
  items: MinutesItem[];
}

/** 按 决定/待办/要点/问题 分组，空组不出现；组内保持原顺序。 */
export function groupItems(items: MinutesItem[]): Group[] {
  return KIND_ORDER.map((kind) => ({ kind, items: items.filter((i) => i.kind === kind) })).filter((g) => g.items.length > 0);
}

export function isDone(it: MinutesItem): boolean {
  return it.state !== 'open';
}

/** 条目的来源句；找不到的 id 计入 missing（例如该场历史已被清除）。 */
export function resolveSources(item: MinutesItem, lines: SourceLine[]): { found: SourceLine[]; missing: number } {
  const byId = new Map(lines.map((l) => [l.id, l]));
  const found: SourceLine[] = [];
  let missing = 0;
  for (const id of item.src_seg_ids) {
    const l = byId.get(id);
    if (l) found.push(l);
    else missing += 1;
  }
  return { found, missing };
}
