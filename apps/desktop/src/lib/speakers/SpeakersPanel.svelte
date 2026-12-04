<script lang="ts">
  import { untrack } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { isNotReady } from '$lib/ipc';
  import { readOnlyWriteMessage } from '$lib/read-only';
  import Button from '$lib/components/Button.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import { Input } from '$lib/components/ui/input';
  import SpeakerBadge from './SpeakerBadge.svelte';
  import { labelIndex, type SpeakerColors, type SpeakerStyle } from './palette';
  import {
    UNDO_WINDOW_MS,
    activeSpeakers,
    defaultName,
    describeEntry,
    displayLabel,
    effectiveSpeakerId,
    entryBackfillCount,
    errorText,
    initState,
    reduce,
    speakerCounts,
    toastUndoable,
    type LogEntry,
    type Speaker,
    type SpeakerAction,
    type SpeakersState,
  } from './reducer';

  // 说话人页（UI设计 §8.3）。本地先改界面状态（乐观更新），再调用 app 层回调落库/回填；
  // 回调失败（含“还没准备好”）则回滚并给出一句白话。未传回调时只改界面状态（开发期）。
  let {
    speakers = [],
    utterances = [],
    style = 'color+letter',
    colors = 'auto',
    enabled = true,
    running = false,
    onRename,
    onMerge,
    onReassign,
    onSplit,
    onUndo,
    sourceId = null,
    restored = [],
  }: {
    /** 会话/数据来源 id；变化才重置撤销栈（props 引用变化不重置）。 */
    sourceId?: string | number | null;
    speakers?: Speaker[];
    utterances?: { id: number; speakerId: number | null; raw: string }[];
    /** N-1335：从后端 `backfill_recent` 重建的跨重启撤销栈（旧→新，本地 opId 从 1 起）。 */
    restored?: LogEntry[];
    style?: SpeakerStyle;
    colors?: SpeakerColors;
    /** `perf.diarization` 不是 off。关闭时整页灰显。 */
    enabled?: boolean;
    /** 记录进行中：改名 / 合并 / 拆分 / 改归属保留可见但置灰（后端按 `running` 拒绝）。 */
    running?: boolean;
    /** 最后一个参数 `localOpId` 是前端撤销栈的本地序号；真实服务据此记“本地号 → 后端回执 op_id”（见 `ops.ts`）。 */
    onRename?: (id: number, name: string | null, localOpId: number) => Promise<void> | void;
    onMerge?: (from: number, into: number, localOpId: number) => Promise<void> | void;
    onReassign?: (uttIds: number[], to: number, scope: 'one' | 'all_same', localOpId: number) => Promise<void> | void;
    /** 拆分（V2-05）：返回后端新建的说话人（id + 标签）；未传（开发期）时本地生成一个。重做时返回值被忽略。 */
    onSplit?: (uttIds: number[], name: string | null, localOpId: number) => Promise<{ newId: number; label: string } | void> | { newId: number; label: string } | void;
    onUndo?: (entry: LogEntry) => Promise<void> | void;
  } = $props();

  let st = $state<SpeakersState>(initState([]));
  // 重置条件：首次、会话/数据来源 id（sourceId）变化，或还没有任何操作（此时重置不丢撤销/恢复栈）。
  // 有操作后仅因 props 引用变化不重置，否则撤销栈会丢。epoch 记录重置次数，供失败回滚判断期间是否换了数据。
  const UNSET = Symbol('unset');
  let lastSource: unknown = UNSET;
  let epoch = 0;
  let busy = false;
  $effect(() => {
    const sid = sourceId;
    const sp = speakers;
    const ut = utterances;
    const rs = restored;
    untrack(() => {
      const pristine = st.done.length === 0 && st.undone.length === 0;
      if (lastSource === UNSET || sid !== lastSource || pristine) {
        st = initState(
          sp,
          ut.map((u) => ({ id: u.id, speakerId: u.speakerId })),
          rs,
        );
        toast = null;
        epoch += 1;
      }
      lastSource = sid;
    });
  });

  const rawText = $derived(Object.fromEntries(utterances.map((u) => [u.id, u.raw])));
  const active = $derived(activeSpeakers(st));
  const counts = $derived(speakerCounts(st));

  let editingId = $state<number | null>(null);
  let draft = $state('');
  let mergeFrom = $state<number | null>(null);
  let mergeTo = $state<number | null>(null);
  let expandedId = $state<number | null>(null);
  let pendingReassign = $state<{ uttId: number; to: number } | null>(null);
  let error = $state<string | null>(null);
  let toast = $state<{ text: string; opId: number } | null>(null);
  let toastNow = $state(Date.now());
  let toastTimer: ReturnType<typeof setTimeout> | undefined;

  $effect(() => () => clearTimeout(toastTimer));

  function showToast(entry: LogEntry, text: string) {
    toastNow = Date.now();
    toast = { text, opId: entry.opId };
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast = null), UNDO_WINDOW_MS);
  }

  function friendly(e: unknown): string {
    if (isNotReady(e)) return t('common.not_ready');
    const d = (e as { dto?: { detail?: string | null } } | null)?.dto?.detail;
    if (d === 'rejected:running') return t('speakers.running');
    if (d === 'rejected:not_splittable') return t('speakers.split.not_splittable');
    // 只读库写入被拒（版本更高 / 迁移失败）：与主窗口顶部横幅同一条原因。
    if (d === 'store_read_only') return readOnlyWriteMessage();
    // 撤销找不到对应的后端操作（重启过/已不在日志里）：说清楚“没法撤销”，而不是笼统的“再试一次”。
    const o = e as { name?: string; dto?: { detail?: string | null } } | null;
    if (o?.name === 'UndoUnavailable' || o?.dto?.detail?.startsWith('not_found:backfill_op')) return t('speakers.undo_expired');
    return t('speakers.error.generic');
  }

  async function remote(entry: LogEntry, undoing: boolean) {
    if (undoing) return onUndo?.(entry);
    if (entry.kind === 'rename') return onRename?.(entry.id, entry.to, entry.opId);
    if (entry.kind === 'merge') return onMerge?.(entry.from, entry.into, entry.opId);
    // 重做拆分 = 把同样几句再拆一次（后端复用撤销后留下的空行，所以还是同一个说话人）
    if (entry.kind === 'split') {
      await onSplit?.(
        entry.moved.map((m) => m.uttId),
        entry.name,
        entry.opId,
      );
      return;
    }
    return onReassign?.(
      entry.moved.map((m) => m.uttId),
      entry.to,
      entry.scope,
      entry.opId,
    );
  }

  async function apply(action: SpeakerAction): Promise<boolean> {
    if (busy) return false; // 上一个操作的回调还没返回：不并发，避免回滚互相覆盖
    // 记录进行中不改归属（记录开始/界面刷新竞态也挡在这里）；撤销/恢复不新建改动，不拦。
    if (running && action.type !== 'undo' && action.type !== 'redo') {
      error = t('speakers.running');
      return false;
    }
    const r = reduce(st, action);
    if (r.error || !r.entry) {
      error = r.error ? errorText(r.error) : null;
      return false;
    }
    const before = st;
    const myEpoch = epoch;
    st = r.state;
    error = null;
    busy = true;
    try {
      // 撤销时传给 onUndo 的 entry.opId 是前端本地序号，不是后端 `backfill_undo{op_id}`；
      // 真实服务（ops.ts）按“本地序号 → 回执 op_id”的映射转换。
      await remote(r.entry, action.type === 'undo');
    } catch (e) {
      // 期间数据来源已重置（新数据）时不回滚，否则会用旧快照覆盖新数据
      if (epoch === myEpoch) st = before;
      error = friendly(e);
      return false;
    } finally {
      busy = false;
    }
    if (action.type === 'undo') {
      toast = null;
    } else if (action.type !== 'redo') {
      const n = entryBackfillCount(r.entry);
      showToast(r.entry, n > 0 ? tf('speakers.toast.backfilled', { n: String(n) }) : describeEntry(r.entry));
    }
    return true;
  }

  function startRename(s: Speaker) {
    if (running || s.label === 'unknown') return;
    editingId = s.id;
    draft = s.displayName ?? '';
  }

  async function commitRename() {
    if (editingId === null) return;
    const id = editingId;
    const sameAsNow = draft.trim() === (st.speakers[id]?.displayName ?? '');
    if (sameAsNow) {
      editingId = null;
      return;
    }
    if (await apply({ type: 'rename', id, name: draft, ts: Date.now() })) editingId = null;
  }

  function onRenameKey(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      void commitRename();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      editingId = null;
      error = null;
    }
  }

  function openMerge(s: Speaker) {
    if (running) return;
    mergeFrom = s.id;
    mergeTo = active.find((x) => x.id !== s.id && x.label !== 'me' && x.label !== 'unknown')?.id ?? null;
  }

  async function confirmMerge() {
    if (mergeFrom === null || mergeTo === null) return;
    if (await apply({ type: 'merge', from: mergeFrom, into: mergeTo, ts: Date.now() })) {
      mergeFrom = null;
      mergeTo = null;
    }
  }

  // ───── 拆分（V2-05，UI设计 §8.3）：[拆分…] → 列出该说话人的句子（勾选）→ 填新名字（默认“对方 下一字母”）→ [拆出]
  let splitFrom = $state<number | null>(null);
  let splitSel = $state<number[]>([]);
  let splitName = $state('');
  const splitLines = $derived(splitFrom === null ? [] : utterances.filter((u) => effectiveSpeakerId(st, u.id) === splitFrom).slice(0, 100));
  const nextLabel = $derived.by(() => {
    const max = Object.values(st.speakers).reduce((m, s) => Math.max(m, labelIndex(s.label) ?? -1), -1);
    return `spk${max + 1}`;
  });

  function openSplit(s: Speaker) {
    if (running) return;
    splitFrom = s.id;
    splitSel = [];
    splitName = '';
    mergeFrom = null;
    error = null;
  }
  function toggleSplit(id: number, on: boolean) {
    splitSel = on ? [...splitSel, id] : splitSel.filter((x) => x !== id);
  }

  async function confirmSplit() {
    if (running) {
      error = t('speakers.running');
      return;
    }
    if (splitFrom === null || busy) return;
    const ids = [...splitSel];
    if (ids.length === 0) {
      error = errorText('split_none');
      return;
    }
    // 全勾上 = 把这个人整个换个名字，请留下至少一句
    if (ids.length >= (counts[splitFrom] ?? 0)) {
      error = tf('speakers.split.only', { name: displayLabel(st, splitFrom) });
      return;
    }
    const name = splitName.trim() === '' ? null : splitName.trim();
    busy = true;
    error = null;
    const myEpoch = epoch;
    try {
      // 新说话人的 id/标签只有后端知道：先调后端，成功后再更新界面（不做乐观更新）
      const made = (await onSplit?.(ids, name, st.nextOpId)) ?? { newId: Math.max(0, ...Object.keys(st.speakers).map(Number)) + 1, label: nextLabel };
      if (epoch !== myEpoch) return;
      const r = reduce(st, { type: 'split', uttIds: ids, newId: made.newId, label: made.label, name, ts: Date.now() });
      if (r.error || !r.entry) {
        error = r.error ? errorText(r.error) : null;
        return;
      }
      st = r.state;
      splitFrom = null;
      splitSel = [];
      showToast(r.entry, tf('speakers.toast.split', { n: String(ids.length) }));
    } catch (e) {
      error = friendly(e);
    } finally {
      busy = false;
    }
  }

  const canMergeInto = (s: Speaker) => active.filter((x) => x.id !== s.id && x.label !== 'me' && x.label !== 'unknown').length > 0;

  function linesOf(id: number) {
    return utterances.filter((u) => effectiveSpeakerId(st, u.id) === id).slice(0, 20);
  }

  async function confirmReassign(scope: 'one' | 'all_same') {
    if (running) {
      error = t('speakers.running');
      return;
    }
    if (!pendingReassign) return;
    if (await apply({ type: 'reassign', uttId: pendingReassign.uttId, to: pendingReassign.to, scope, ts: Date.now() })) {
      pendingReassign = null;
    }
  }

  // 示例句（02 §6.5）：该说话人最长的一句，截断 24 字
  function sample(id: number): string {
    let best = '';
    for (const u of utterances) {
      if (effectiveSpeakerId(st, u.id) !== id) continue;
      const raw = rawText[u.id] ?? '';
      if ([...raw].length > [...best].length) best = raw;
    }
    const chars = [...best];
    return chars.length > 24 ? `${chars.slice(0, 24).join('')}…` : best;
  }

  const canUndo = $derived(st.done.length > 0);
  const canRedo = $derived(st.undone.length > 0);
  // 时钟是响应式的：显示提示时刷新；提示到期由 toastTimer 清空 toast，所以不会停在过期状态。
  const toastLive = $derived(toast !== null && toastUndoable(st, toastNow) && st.done[st.done.length - 1]?.opId === toast.opId);
</script>

<section
  aria-labelledby="spk-title"
  class="flex flex-col gap-3"
  data-testid="speakers-panel"
  style:opacity={enabled && !running ? '1' : '0.5'}
>
  <h2 id="spk-title" class="sr-only">{t('speakers.title')}</h2>

  {#if !enabled}
    <p data-testid="spk-disabled" style="color: var(--ink-2)">{t('speakers.disabled')}</p>
  {/if}

  {#if error}
    <p role="alert" data-testid="spk-error" style="color: var(--bad)">{error}</p>
  {/if}

  {#if active.length === 0}
    <p data-testid="spk-empty" style="color: var(--ink-2)">{t('speakers.empty')}</p>
  {:else}
    <ul class="m-0 flex list-none flex-col gap-2 p-0">
      {#each active as s (s.id)}
        <li class="spk-row" data-testid="spk-row" data-id={s.id}>
          <div class="flex flex-wrap items-center gap-2">
            <SpeakerBadge label={s.label} name={displayLabel(st, s.id)} {style} {colors} />
            {#if editingId === s.id}
              <Input
                type="text"
                class="h-7 w-40 border-[var(--line-strong)] bg-[var(--surface)] text-small md:text-small"
                aria-label={t('speakers.rename.label')}
                placeholder={t('speakers.rename.placeholder')}
                data-testid="spk-rename-input"
                bind:value={draft}
                onkeydown={onRenameKey}
              />
              <Button size="sm"  data-testid="spk-rename-save" onclick={commitRename}
                >{t('speakers.rename.save')}</Button>
              <Button size="sm"  onclick={() => (editingId = null)}
                >{t('common.cancel')}</Button>
            {:else if s.label === 'unknown'}
              <span data-testid="spk-name">{displayLabel(st, s.id)}</span>
            {:else}
              <button
                type="button"
                class="spk-name"
                data-testid="spk-name"
                disabled={running}
                aria-label={tf('speakers.rename.aria', { name: displayLabel(st, s.id) })}
                onclick={() => startRename(s)}>{displayLabel(st, s.id)}</button
              >
            {/if}
            <span class="text-small" style="color: var(--ink-2)" data-testid="spk-count">{tf('speakers.count', { n: String(counts[s.id] ?? 0) })}</span>
            <span class="ml-auto flex gap-1">
              <Button size="sm"
                data-testid="spk-merge-open"
                disabled={running || !canMergeInto(s) || s.label === 'me' || s.label === 'unknown'}
                onclick={() => openMerge(s)}>{t('speakers.merge.open')}</Button>
              <Button size="sm"
                data-testid="spk-split-open"
                disabled={running || s.label === 'me' || s.label === 'unknown' || (counts[s.id] ?? 0) < 2}
                onclick={() => openSplit(s)}>{t('speakers.split.open')}</Button>
              <Button size="sm"
                aria-expanded={expandedId === s.id}
                data-testid="spk-lines-toggle"
                onclick={() => (expandedId = expandedId === s.id ? null : s.id)}>{t('speakers.lines.toggle')}</Button>
            </span>
          </div>
          {#if sample(s.id)}
            <p class="spk-sample" data-testid="spk-sample">{sample(s.id)}</p>
          {/if}

          {#if mergeFrom === s.id}
            <div class="mt-2 flex flex-wrap items-center gap-2" data-testid="spk-merge-box">
              <label class="flex items-center gap-1">
                {t('speakers.merge.target')}
                <SelectField
                  size="sm"
                  class="w-auto min-w-[8rem]"
                  data-testid="spk-merge-target"
                  value={String(mergeTo ?? '')}
                  onchange={(e) => (mergeTo = Number((e.currentTarget as HTMLSelectElement).value))}
                  options={active.filter((x) => x.id !== s.id && x.label !== 'me' && x.label !== 'unknown').map((o) => ({ value: String(o.id), label: displayLabel(st, o.id) }))}
                />
              </label>
              {#if mergeTo !== null}
                <span data-testid="spk-merge-confirm-text"
                  >{tf('history.spk.merge_confirm', { from: displayLabel(st, s.id), into: displayLabel(st, mergeTo) })}</span
                >
              {/if}
              <Button size="sm"  data-testid="spk-merge-ok" onclick={confirmMerge}
                >{t('history.spk.merge_ok')}</Button>
              <Button size="sm"  onclick={() => (mergeFrom = null)}
                >{t('common.cancel')}</Button>
            </div>
          {/if}

          {#if splitFrom === s.id}
            <fieldset class="spk-box mt-2 flex flex-col gap-2" data-testid="spk-split-box">
              <legend class="px-1 text-small">{tf('speakers.split.title', { name: displayLabel(st, s.id) })}</legend>
              <p class="m-0 text-small" style="color: var(--ink-2)">{t('speakers.split.pick')}</p>
              <ul class="m-0 flex max-h-48 list-none flex-col gap-1 overflow-auto p-0">
                {#each splitLines as u (u.id)}
                  <li class="text-small">
                    <label class="flex items-start gap-2">
                      <input
                        type="checkbox"
                        data-testid="spk-split-line"
                        checked={splitSel.includes(u.id)}
                        onchange={(e) => toggleSplit(u.id, e.currentTarget.checked)}
                      />
                      <span>{[...u.raw].slice(0, 60).join('')}</span>
                    </label>
                  </li>
                {/each}
              </ul>
              <label class="flex flex-wrap items-center gap-2 text-small">
                {t('speakers.split.name')}
                <Input
                  type="text"
                  class="h-7 w-48 border-[var(--line-strong)] bg-[var(--surface)] text-small md:text-small"
                  placeholder={tf('speakers.split.name_ph', { name: defaultName(nextLabel) })}
                  data-testid="spk-split-name"
                  bind:value={splitName}
                />
              </label>
              <div class="flex gap-2">
                <Button size="sm"  data-testid="spk-split-ok" onclick={confirmSplit}
                  >{t('speakers.split.ok')}</Button>
                <Button size="sm"  data-testid="spk-split-cancel" onclick={() => (splitFrom = null)}
                  >{t('common.cancel')}</Button>
              </div>
            </fieldset>
          {/if}

          {#if expandedId === s.id}
            <ul class="m-0 mt-2 flex list-none flex-col gap-1 p-0" data-testid="spk-lines">
              {#each linesOf(s.id) as u (u.id)}
                <li class="flex flex-wrap items-center gap-2 text-small">
                  <span class="flex-1">{[...u.raw].slice(0, 60).join('')}</span>
                  {#if s.label !== 'me'}
                    <SelectField
                      size="sm"
                      class="w-auto min-w-[8rem]"
                      aria-label={t('speakers.reassign.label')}
                      data-testid="spk-reassign-select"
                      disabled={running}
                      onchange={(e) => {
                        const v = Number((e.currentTarget as HTMLSelectElement).value);
                        pendingReassign = Number.isFinite(v) && v > 0 ? { uttId: u.id, to: v } : null;
                      }}
                      options={[{ value: '0', label: t('speakers.reassign.placeholder') }, ...active.filter((x) => x.id !== s.id && x.label !== 'me' && x.label !== 'unknown').map((o) => ({ value: String(o.id), label: displayLabel(st, o.id) }))]}
                    />
                    {#if pendingReassign?.uttId === u.id}
                      <Button size="sm"  data-testid="spk-reassign-one" onclick={() => confirmReassign('one')}
                        >{t('speakers.reassign.one')}</Button>
                      <Button size="sm"  data-testid="spk-reassign-all" onclick={() => confirmReassign('all_same')}
                        >{t('speakers.reassign.all')}</Button>
                    {/if}
                  {/if}
                </li>
              {/each}
            </ul>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}

  <div role="status" class="spk-toast-region" data-testid="spk-toast-region">
    {#if toast && toastLive}
      <span data-testid="spk-toast">{toast.text}</span>
      <Button size="sm" class="ml-2" data-testid="spk-toast-undo" onclick={() => apply({ type: 'undo' })}
        >{t('speakers.undo')}</Button>
    {/if}
  </div>

  <details class="spk-logbox" data-testid="spk-log">
    <summary>{t('speakers.log.title')}</summary>
    <div class="mt-2 flex gap-2">
      <Button size="sm"  disabled={!canUndo} data-testid="spk-undo" onclick={() => apply({ type: 'undo' })}
        >{t('speakers.undo')}</Button>
      <Button size="sm"  disabled={!canRedo} data-testid="spk-redo" onclick={() => apply({ type: 'redo' })}
        >{t('speakers.redo')}</Button>
    </div>
    {#if st.done.length === 0}
      <p style="color: var(--ink-2)">{t('speakers.log.empty')}</p>
    {:else}
      <ol class="m-0 mt-2 pl-5" data-testid="spk-log-list">
        {#each st.done as e (e.opId)}
          <li>{describeEntry(e)}</li>
        {/each}
      </ol>
    {/if}
  </details>
</section>

<style>
  .spk-row {
    padding: 10px 12px;
    border-radius: var(--radius);
    border: 1px solid var(--line);
    background: var(--surface);
  }
  .spk-box {
    padding: 10px 12px;
    border-radius: var(--radius);
    border: 1px solid var(--line-strong);
    background: var(--surface-2);
  }
  .spk-name {
    padding: 0 4px;
    border: 0;
    background: transparent;
    color: var(--ink);
    font-weight: 600;
    text-decoration: underline dotted;
    text-underline-offset: 3px;
  }
  .spk-sample {
    margin: 4px 0 0;
    font-size: var(--fs-small);
    color: var(--ink-2);
  }
  .spk-toast-region:not(:empty) {
    padding: 8px 12px;
    border-radius: var(--radius);
    background: var(--accent-soft);
    color: var(--ink);
    font-size: var(--fs-small);
  }
  .spk-logbox {
    font-size: var(--fs-small);
    color: var(--ink-2);
  }
</style>
