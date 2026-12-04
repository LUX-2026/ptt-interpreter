<script lang="ts">
  import { untrack } from 'svelte';
  import Button from '$lib/components/Button.svelte';
  import { Input } from '$lib/components/ui/input';
  import { t, tf } from '$lib/i18n';
  import { copyText, saveAsFile } from '$lib/export/download';
  import { minutesToMarkdown, minutesToText } from '$lib/export/minutes';
  import { isNotReady } from '$lib/ipc';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { ackAll, ackMark, applyLocal, applySnapshot, badgeCount, emptyView, groupItems, isDone, resolveSources, type MinutesView } from './logic';
  import type { Mark, MinutesItem, SourceLine } from './types';

  // 纪要页（UI设计 §8.6a）：分组展示，新增/更新/完成条目高亮并带文字标记，点“出处”看来源句；
  // 会后可置顶/改文字/删除并导出（T-0058）。数据由上层从 minutes_get 喂入（items+round）；本组件不调用 IPC，
  // 动作经回调交给上层，成功后才改本地视图，失败给一句白话。
  let {
    items = [],
    round = 0,
    lines = [],
    enabled = true,
    sessionId = null,
    emptyMode,
    live = false,
    failStreak = 0,
    onRefresh,
    onEdit,
    onPin,
    onDelete,
    onExport,
    onViewLine,
    intervalMin = 5,
    recording,
    onStartRecord,
  }: {
    /** 来源句「在对话中查看」：切到对话标签并定位到该句。 */
    onViewLine?: (uttId: number) => void;
    /** 整理间隔（分钟），只用于空态文案。 */
    intervalMin?: number;
    /** 记录开关现状；为 false 时提示“纪要只会整理「记录」里的内容”。 */
    recording?: boolean;
    onStartRecord?: () => void;
    /** 空态文案：`live` 会议进行中（会定时整理）/ `ended` 已结束的会议；缺省为通用文案。 */
    emptyMode?: 'live' | 'ended';
    /** 该场正在生成（显示 [立即生成]）。 */
    live?: boolean;
    /** 连续失败次数；>0 时提示检查 AI 服务设置。 */
    failStreak?: number;
    /** 立即生成一轮；返回 false 表示现在没有进行中的会议。 */
    onRefresh?: () => Promise<boolean> | boolean;
    onEdit?: (id: number, text: string) => Promise<void> | void;
    onPin?: (id: number, pinned: boolean) => Promise<void> | void;
    onDelete?: (id: number) => Promise<void> | void;
    /** 由后端生成导出文本（与 Rust 导出逐字一致，置顶在前）；未传则用前端纯函数。 */
    onExport?: (format: 'md' | 'txt') => Promise<string> | string;
    /** 会话 id；变化时清空视图（新会话 round 从 1 起，不能被旧会话的轮次压住）。 */
    sessionId?: string | number | null;
    items?: MinutesItem[];
    /** 纪要轮次，单调递增；不大于已应用轮次的快照被丢弃。 */
    round?: number;
    lines?: SourceLine[];
    /** 纪要开关（`llm.tasks.minutes.enabled`）。 */
    enabled?: boolean;
  } = $props();

  let view = $state<MinutesView>(emptyView());
  let lastSession: string | number | null | undefined = undefined;
  $effect(() => {
    const sid = sessionId;
    const its = items;
    const r = round;
    untrack(() => {
      if (lastSession !== undefined && sid !== lastSession) {
        view = emptyView();
        focusedId = null;
      }
      lastSession = sid;
      // 基线 = 空视图（round=0 且无条目）收到的第一份快照：载入已有纪要不算“新增”。
      const baseline = view.round === 0 && view.items.length === 0;
      view = applySnapshot(view, its, r, { baseline });
    });
  });

  let focusedId = $state<number | null>(null);
  let notice = $state<string | null>(null);

  const groups = $derived(groupItems(view.items));
  const badge = $derived(badgeCount(view));
  const focused = $derived(view.items.find((i) => i.id === focusedId) ?? null);
  const sources = $derived(focused ? resolveSources(focused, lines) : { found: [], missing: 0 });

  const MARK_KEY: Record<Mark, 'minutes.mark.new' | 'minutes.mark.updated' | 'minutes.mark.done'> = {
    new: 'minutes.mark.new',
    updated: 'minutes.mark.updated',
    done: 'minutes.mark.done',
  };

  function openSource(it: MinutesItem) {
    focusedId = it.id;
    view = ackMark(view, it.id);
  }

  async function exportText(format: 'md' | 'txt'): Promise<string> {
    if (onExport) return await onExport(format);
    return format === 'md' ? minutesToMarkdown(view.items) : minutesToText(view.items);
  }

  async function doCopy() {
    try {
      notice = (await copyText(await exportText('md'))) ? t('export.copied') : t('export.failed');
    } catch {
      notice = t('export.failed');
    }
  }

  async function doSave(format: 'md' | 'txt') {
    const stamp = new Date().toISOString().slice(0, 10);
    const name = `${t('export.title.minutes')}-${stamp}.${format}`;
    const mime = format === 'md' ? 'text/markdown;charset=utf-8' : 'text/plain;charset=utf-8';
    try {
      const content = await exportText(format);
      notice = saveAsFile(name, content, mime) ? tf('export.saved', { name }) : t('export.failed');
    } catch {
      notice = t('export.failed');
    }
  }

  // ── 会后维护：置顶 / 改文字 / 删除 / 立即生成 ──
  let editingId = $state<number | null>(null);
  let draft = $state('');
  let deletingId = $state<number | null>(null);
  let actionError = $state<string | null>(null);
  let busy = false;

  async function guarded(fn: () => Promise<void> | void): Promise<boolean> {
    if (busy) return false;
    busy = true;
    actionError = null;
    try {
      await fn();
      return true;
    } catch (e) {
      actionError = isNotReady(e) ? t('common.not_ready') : t('minutes.action_failed');
      return false;
    } finally {
      busy = false;
    }
  }

  async function togglePin(it: MinutesItem) {
    const to = !it.pinned;
    if (await guarded(() => onPin?.(it.id, to))) view = applyLocal(view, { type: 'pin', id: it.id, pinned: to });
  }

  function startEdit(it: MinutesItem) {
    editingId = it.id;
    draft = it.text;
    deletingId = null;
  }

  async function saveEdit() {
    const id = editingId;
    const text = draft.replace(/\s+/g, ' ').trim();
    if (id === null) return;
    if (text === '') {
      actionError = t('minutes.action_failed');
      return;
    }
    if (await guarded(() => onEdit?.(id, text))) {
      view = applyLocal(view, { type: 'edit', id, text: [...text].slice(0, 200).join('') });
      editingId = null;
    }
  }

  async function confirmDelete(id: number) {
    if (await guarded(() => onDelete?.(id))) {
      view = applyLocal(view, { type: 'delete', id });
      deletingId = null;
      if (focusedId === id) focusedId = null;
    }
  }

  let refreshNote = $state('');
  async function refreshNow() {
    refreshNote = '';
    try {
      const sent = await onRefresh?.();
      refreshNote = sent === false ? t('minutes.refresh.none') : t('minutes.refresh.sent');
    } catch (e) {
      refreshNote = friendlyMessage(e);
    }
  }
</script>

<section aria-labelledby="min-title" class="flex flex-col gap-3" data-testid="minutes-panel">
  <div class="flex items-center gap-3">
    <h2 id="min-title" class="sr-only">{t('minutes.title')}</h2>
    {#if badge > 0}
      <span role="status" class="text-small font-semibold" style="color: var(--accent)" data-testid="minutes-badge" aria-label={tf('minutes.badge_aria', { n: String(badge) })}>{tf('minutes.badge', { n: String(badge) })}</span>
      <Button size="sm" data-testid="minutes-ack-all" onclick={() => (view = ackAll(view))}>{t('minutes.ack_all')}</Button>
    {:else}
      <span role="status" class="sr-only" data-testid="minutes-badge"></span>
    {/if}
  </div>

  <!-- 状态条：整理失败静默（灰，不红）；开着但没开记录时提示；整理中非阻塞 -->
  {#if failStreak > 0}
    <p role="status" class="m-0 rounded-[var(--radius)] bg-[var(--surface-2)] px-3 py-2 text-body text-[var(--ink-2)]" data-testid="minutes-failing">{t('minutes.status.failed')}</p>
  {/if}
  {#if live && onRefresh && !enabled}
    <p class="m-0 text-body text-[var(--ink-2)]" data-testid="minutes-refresh-off">{t('minutes.off_note')}</p>
  {:else if live && onRefresh}
    <div class="flex items-center gap-2">
      <Button size="sm" data-testid="minutes-refresh" onclick={refreshNow}>{t('minutes.refresh')}</Button>
      <span role="status" class="text-small text-[var(--ink-2)]" data-testid="minutes-refresh-note">{refreshNote}</span>
    </div>
  {/if}
  {#if actionError}
    <p role="alert" class="m-0 text-body" style="color: var(--bad)" data-testid="minutes-action-error">{actionError}</p>
  {/if}

  {#if !enabled && view.items.length === 0}
    <p class="m-0 py-3 text-body text-[var(--ink-2)]" data-testid="minutes-disabled">{t('minutes.off')}</p>
  {:else if view.items.length === 0}
    <p class="m-0 py-3 text-body text-[var(--ink-2)]" data-testid="minutes-empty">
      {emptyMode === 'live' ? tf('minutes.status.empty', { n: String(intervalMin) }) : emptyMode === 'ended' ? t('minutes.empty.ended') : t('minutes.empty')}
    </p>
    {#if recording === false && onStartRecord}
      <p class="m-0 text-body text-[var(--ink-2)]" data-testid="minutes-no-record">
        {t('minutes.status.no_record')}
        <Button size="sm" class="ml-2" onclick={onStartRecord}>{t('history.rec.start')}</Button>
      </p>
    {/if}
  {:else}
    {#if !enabled}
      <p class="m-0 text-body text-[var(--ink-2)]" data-testid="minutes-off-note">{t('minutes.off_note')}</p>
    {/if}

    {#each groups as g (g.kind)}
      <section aria-labelledby={`min-g-${g.kind}`}>
        <h3 id={`min-g-${g.kind}`} class="m-0 mb-1 text-body font-semibold text-[var(--ink-2)]">{t(`minutes.kind.${g.kind}` as const)}</h3>
        <ul class="m-0 flex list-none flex-col gap-1 p-0">
          {#each g.items as it (it.id)}
            {@const mark = view.marks[it.id]}
            <li
              class="min-row rounded-[var(--radius)] border bg-[var(--surface)] px-3 py-2"
              style:border-color={mark ? 'var(--accent)' : 'var(--line)'}
              data-testid="minutes-item"
              data-id={it.id}
              data-mark={mark ?? ''}
            >
              <div class="flex flex-wrap items-center gap-2">
                <span aria-hidden="true">{it.kind === 'todo' ? (isDone(it) ? '☑' : '☐') : '•'}</span>
                {#if editingId === it.id}
                  <Input
                    class="h-8 min-w-0 flex-1 border-[var(--accent)] bg-[var(--surface)] text-body md:text-body"
                    aria-label={t('minutes.edit.label')}
                    data-testid="minutes-edit-input"
                    maxlength={200}
                    bind:value={draft}
                    onkeydown={(e) => {
                      if (e.key === 'Enter') {
                        e.preventDefault();
                        void saveEdit();
                      } else if (e.key === 'Escape') editingId = null;
                    }}
                  />
                  <Button size="sm" variant="primary" data-testid="minutes-edit-save" onclick={saveEdit}>{t('minutes.edit.save')}</Button>
                  <Button size="sm" data-testid="minutes-edit-cancel" onclick={() => (editingId = null)}>{t('common.cancel')}</Button>
                {:else}
                  <span class="min-w-0 flex-1 text-body" style:text-decoration={isDone(it) ? 'line-through' : 'none'}>{it.text}</span>
                  <span class="text-small text-[var(--ink-2)]" data-testid="minutes-state">· {isDone(it) ? t('minutes.state.done') : t('minutes.state.open')}</span>
                {/if}
                {#if mark}
                  <span class="inline-flex items-center gap-1 text-small font-semibold" style="color: var(--accent)" data-testid="minutes-mark"
                    ><span class="inline-block h-1.5 w-1.5 rounded-full" style="background: var(--accent)" aria-hidden="true"></span>{t(MARK_KEY[mark])}</span
                  >
                {/if}
                {#if it.pinned}<span class="text-small text-[var(--ink-2)]" data-testid="minutes-pinned">{t('minutes.pinned')}</span>{/if}
                {#if it.user_edited}<span class="text-small text-[var(--ink-2)]" data-testid="minutes-edited">{t('minutes.mark.frozen')}</span>{/if}
              </div>
              <!-- 操作：hover / 聚焦时显示（键盘可达） -->
              <div class="min-actions mt-1 flex flex-wrap items-center gap-1.5">
                <button type="button" class="mini" data-testid="minutes-source" aria-pressed={focusedId === it.id} onclick={() => openSource(it)}>{tf('minutes.source', { n: String(it.src_seg_ids.length) })}</button>
                {#if onPin}
                  <button type="button" class="mini" aria-pressed={!!it.pinned} data-testid="minutes-pin" onclick={() => togglePin(it)}>{it.pinned ? t('minutes.unpin') : t('minutes.pin')}</button>
                {/if}
                {#if onEdit && editingId !== it.id}
                  <button type="button" class="mini" data-testid="minutes-edit" onclick={() => startEdit(it)}>{t('minutes.edit')}</button>
                {/if}
                {#if onDelete}
                  {#if deletingId === it.id}
                    <span role="alert" class="text-small" style="color: var(--bad)" data-testid="minutes-delete-text">{t('minutes.delete.prompt')}</span>
                    <button type="button" class="mini danger" data-testid="minutes-delete-yes" onclick={() => confirmDelete(it.id)}>{t('minutes.delete.yes')}</button>
                    <button type="button" class="mini" data-testid="minutes-delete-no" onclick={() => (deletingId = null)}>{t('common.cancel')}</button>
                  {:else}
                    <button type="button" class="mini" data-testid="minutes-delete" onclick={() => (deletingId = it.id)}>{t('minutes.delete')}</button>
                  {/if}
                {/if}
              </div>
              {#if focusedId === it.id}
                <div class="mt-2 rounded-[var(--radius)] bg-[var(--surface-2)] px-3 py-2" data-testid="minutes-sources">
                  <h4 id="min-src-title" class="m-0 mb-1 text-small font-semibold text-[var(--ink-2)]">{t('minutes.source.title')}</h4>
                  {#if sources.found.length === 0}
                    <p class="m-0 text-body text-[var(--ink-2)]" data-testid="minutes-source-none">{t('minutes.source.none')}</p>
                  {:else}
                    <ul class="m-0 flex list-none flex-col gap-1 p-0">
                      {#each sources.found.slice(0, 3) as l (l.id)}
                        <li id={`seg-${l.id}`} class="text-body" data-testid="minutes-source-line">
                          <span class="font-semibold">{l.speaker}</span>：{l.translated ?? l.raw}
                          {#if l.translated}<span class="block text-small text-[var(--ink-2)]">{l.raw}</span>{/if}
                        </li>
                      {/each}
                    </ul>
                    {#if sources.missing > 0}
                      <p class="m-0 mt-1 text-small text-[var(--ink-2)]" data-testid="minutes-source-missing">{tf('minutes.source.missing', { n: String(sources.missing) })}</p>
                    {/if}
                    {#if onViewLine && sources.found[0]}
                      <button type="button" class="mini mt-1" data-testid="minutes-view-in-talk" onclick={() => onViewLine?.(sources.found[0]!.id)}>{t('minutes.view_in_talk')}</button>
                    {/if}
                  {/if}
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      </section>
    {/each}

    <!-- 导出行 -->
    <div class="mt-1 flex flex-wrap items-center gap-2" data-testid="minutes-export-bar">
      <Button size="sm" data-testid="minutes-export-md" onclick={() => doSave('md')}>{t('export.md')}</Button>
      <Button size="sm" data-testid="minutes-export-txt" onclick={() => doSave('txt')}>{t('export.txt')}</Button>
      <Button size="sm" data-testid="minutes-copy" onclick={doCopy}>{t('export.copy')}</Button>
      <Button size="sm" disabled title={t('minutes.polish_not_ready')} data-testid="minutes-polish">{t('minutes.polish')}</Button>
      <span class="flex-1"></span>
      <span class="text-small text-[var(--ink-2)]">{t('minutes.edit_hint')}</span>
    </div>
    <p role="status" class="m-0 text-small text-[var(--ink-2)]" data-testid="minutes-notice">{notice ?? ''}</p>
  {/if}
</section>

<style>
  .mini {
    min-height: 24px;
    padding: 0 8px;
    border-radius: var(--radius);
    border: 1px solid var(--line);
    background: var(--surface);
    color: var(--ink-2);
    font-size: var(--fs-small);
  }
  .mini:hover {
    color: var(--ink);
    background: var(--surface-2);
  }
  .mini.danger {
    color: var(--bad);
    border-color: var(--accent-danger);
  }
  /* 操作 hover / 聚焦显示（触屏与键盘始终可达：聚焦行内任一控件即展开） */
  .min-actions {
    opacity: 0;
    height: 0;
    overflow: hidden;
    transition: opacity 0.12s;
  }
  .min-row:hover .min-actions,
  .min-row:focus-within .min-actions {
    opacity: 1;
    height: auto;
    overflow: visible;
  }
  @media (hover: none) {
    .min-actions {
      opacity: 1;
      height: auto;
    }
  }
</style>
