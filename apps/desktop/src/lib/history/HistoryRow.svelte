<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import MoreHorizontal from '@lucide/svelte/icons/more-horizontal';
  import Trash2 from '@lucide/svelte/icons/trash-2';
  import Badge from '$lib/components/Badge.svelte';
  import Button from '$lib/components/Button.svelte';
  import Popover from '$lib/components/Popover.svelte';
  import { t, tf } from '$lib/i18n';
  import { dotColor, type StatusBarLevel } from '$lib/status-bar/conclusion';
  import type { SessionSummary } from '$lib/settings/history/types';
  import { displayTitle, durationText, isLiveRecord, rowTime, schemeTagAria, schemeTagLabel, sessionFacts, sessionFactLabel, sessionScheme, summaryStatusLabel, type EditUndoResult, type ReplacePreviewResult, type ReplaceSaveResult } from './logic';

  let {
    session,
    selected,
    index,
    onSelect,
    recording = false,
    newestId = null,
    onRename,
    onDelete,
    onStop,
    onGenerateSummary,
    onReplacePreview,
    onReplace,
    onUndoReplace,
    picked,
    onToggleSelect,
  }: {
    session: SessionSummary;
    selected: number | null;
    index: number;
    onSelect: (id: number) => void;
    recording?: boolean;
    newestId?: number | null;
    onRename: (id: number, title: string) => Promise<void>;
    onDelete: (id: number) => Promise<'deleted' | 'running' | 'failed'>;
    onStop: () => void;
    onGenerateSummary?: (id: number) => void;
    /** 本场同词替换预览（票 13）：命中句子数或白话失败原因。 */
    onReplacePreview?: (id: number, from: string, to: string) => Promise<ReplacePreviewResult>;
    /** 本场同词替换（票 13）：确认后写库，回执带撤销号；失败原因由页面按错误码翻译。 */
    onReplace?: (id: number, from: string, to: string) => Promise<ReplaceSaveResult>;
    /** 撤销最近一次替换（与逐句编辑共用 `history_undo`）；带上场次 id 供页面只重读该场。 */
    onUndoReplace?: (opId: number, sessionId: number) => Promise<EditUndoResult>;
    /** 批量删除的勾选集合（票 78）。 */
    picked: ReadonlySet<number>;
    onToggleSelect: (id: number, next: boolean) => void;
  } = $props();

  const live = $derived(isLiveRecord(session, newestId, recording));
  const schemeTag = $derived(sessionScheme(session));
  const facts = $derived(sessionFacts(session, live));
  const sel = $derived(selected === session.id);
  // 票 20：行状态点复用结论映射（不新增颜色表）——已结束=可用（绿），记录中=需处理（琥珀）。
  const statusLevel = $derived<StatusBarLevel>(live ? 'setup_incomplete' : 'ready');
  let editing = $state(false);
  let draft = $state('');
  let menuOpen = $state(false);
  let confirm = $state(false);
  let notice = $state('');
  let busy = $state(false);

  // ───────── 替换本场词语（ADR-0021，票 13）：行内面板 → 命中数 → 确认写入 → 10 秒撤销。
  const REPLACE_OFFER_MS = 10_000;
  const FLASH_MS = 3_000;
  let replaceOpen = $state(false);
  let replaceFrom = $state('');
  let replaceTo = $state('');
  let preview = $state<number | null>(null);
  let previewBusy = $state(false);
  let replaceError = $state('');
  let replaceBusy = $state(false);
  let replaceOffer = $state<{ opId: number; hits: number } | null>(null);
  let replaceFlash = $state('');
  let previewTimer: ReturnType<typeof setTimeout> | null = null;
  let offerTimer: ReturnType<typeof setTimeout> | null = null;
  let flashTimer: ReturnType<typeof setTimeout> | null = null;
  let previewSeq = 0;
  let fromInput: HTMLInputElement | null = $state(null);
  const canRun = $derived(
    preview !== null && preview > 0 && !replaceBusy && !previewBusy && replaceFrom !== replaceTo,
  );

  function clearPreviewTimer() {
    if (previewTimer !== null) clearTimeout(previewTimer);
    previewTimer = null;
  }
  function clearOfferTimer() {
    if (offerTimer !== null) clearTimeout(offerTimer);
    offerTimer = null;
  }
  function clearFlashTimer() {
    if (flashTimer !== null) clearTimeout(flashTimer);
    flashTimer = null;
  }
  function showReplaceFlash(text: string) {
    clearFlashTimer();
    replaceFlash = text;
    flashTimer = setTimeout(() => {
      replaceFlash = '';
      flashTimer = null;
    }, FLASH_MS);
  }

  async function startReplace() {
    menuOpen = false;
    onSelect(session.id);
    replaceOpen = true;
    replaceFrom = '';
    replaceTo = '';
    preview = null;
    previewErrorReset();
    replaceOffer = null;
    clearOfferTimer();
    replaceFlash = '';
    await tick();
    fromInput?.focus();
  }

  function previewErrorReset() {
    previewSeq += 1;
    clearPreviewTimer();
    previewBusy = false;
    replaceError = '';
  }

  function cancelReplace() {
    replaceOpen = false;
    replaceFrom = '';
    replaceTo = '';
    preview = null;
    previewErrorReset();
  }

  // 原词/新词都填好且不同才查命中（§3.4a）；输入变化先清旧计数，200ms 防抖。
  $effect(() => {
    const from = replaceFrom;
    const to = replaceTo;
    const open = replaceOpen;
    if (!open) return;
    previewSeq += 1;
    clearPreviewTimer();
    preview = null;
    previewBusy = false;
    replaceError = '';
    if (from.trim() === '' || to.trim() === '' || from === to || !onReplacePreview) return;
    const seq = previewSeq;
    previewTimer = setTimeout(async () => {
      previewBusy = true;
      const r = await onReplacePreview(session.id, from, to);
      if (seq !== previewSeq) return;
      previewBusy = false;
      if (r.ok) preview = r.hits;
      else replaceError = r.message;
    }, 200);
    return () => clearPreviewTimer();
  });

  async function runReplace() {
    if (!onReplace || !canRun) return;
    const from = replaceFrom;
    const to = replaceTo;
    replaceBusy = true;
    replaceError = '';
    const r = await onReplace(session.id, from, to);
    replaceBusy = false;
    if (!r.ok) {
      replaceError = r.message;
      return;
    }
    replaceOpen = false;
    replaceFrom = '';
    replaceTo = '';
    preview = null;
    replaceError = '';
    clearOfferTimer();
    replaceOffer = { opId: r.opId, hits: r.hits };
    offerTimer = setTimeout(() => {
      replaceOffer = null;
      offerTimer = null;
    }, REPLACE_OFFER_MS);
  }

  async function undoReplace() {
    if (!replaceOffer || !onUndoReplace) return;
    const opId = replaceOffer.opId;
    const r = await onUndoReplace(opId, session.id);
    clearOfferTimer();
    replaceOffer = null;
    showReplaceFlash(r.ok ? t('history.edit.undone') : r.message);
  }

  function replaceKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.stopPropagation();
      cancelReplace();
    } else if (e.key === 'Enter' && !e.isComposing) {
      e.preventDefault();
      void runReplace();
    }
  }

  onDestroy(() => {
    clearPreviewTimer();
    clearOfferTimer();
    clearFlashTimer();
  });

  function startRename() {
    editing = true;
    draft = session.title?.trim() ?? '';
    menuOpen = false;
    notice = '';
  }

  async function saveRename() {
    const text = draft.trim();
    if (text === '') {
      editing = false;
      return;
    }
    busy = true;
    try {
      await onRename(session.id, text);
      editing = false;
    } catch {
      editing = false;
    } finally {
      busy = false;
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      void saveRename();
    } else if (e.key === 'Escape') {
      e.stopPropagation();
      editing = false;
    }
  }

  async function remove() {
    busy = true;
    try {
      const r = await onDelete(session.id);
      confirm = false;
      if (r === 'running') notice = t('history.running');
    } finally {
      busy = false;
    }
  }
</script>

<li class="group relative" data-record-row={session.id} data-selected={sel ? 'true' : undefined}>
  {#if editing}
    <div class="rounded-[var(--radius)] border border-[var(--accent-listen)] bg-[var(--surface)] px-2.5 py-2" data-testid="hp-rename-row">
      <input
        class="h-7 w-full rounded-[var(--radius-sm)] border border-[var(--line-strong)] bg-[var(--canvas)] px-2 text-body text-[var(--ink)] outline-none focus-visible:ring-2 focus-visible:ring-[var(--focus-ring)]"
        aria-label={t('history.rename.placeholder')}
        placeholder={t('history.rename.placeholder')}
        data-testid="hp-rename-input"
        bind:value={draft}
        onkeydown={onKey}
        disabled={busy}
      />
    </div>
  {:else}
    <div class="relative flex items-stretch rounded-[var(--radius)] border" style:background={sel ? 'var(--surface-2)' : 'transparent'} style:border-color={sel ? 'var(--line)' : 'transparent'}>
      {#if live}
        <!-- 记录中的场次不能删（§3.3）：留同宽占位，避免其它行的勾选框左右跳动。 -->
        <span class="w-6 shrink-0" aria-hidden="true"></span>
      {:else}
        <label class="flex shrink-0 items-center pl-1.5">
          <input
            type="checkbox"
            class="h-3.5 w-3.5 accent-[var(--accent-listen)]"
            aria-label={t('history.batch.select')}
            title={t('history.batch.select')}
            data-testid="hp-select"
            data-select-id={session.id}
            checked={picked.has(session.id)}
            onchange={(e) => onToggleSelect(session.id, e.currentTarget.checked)}
          />
        </label>
      {/if}
      <button
        type="button"
        data-testid="hp-session"
        data-record-id={session.id}
        aria-current={sel ? 'true' : undefined}
        tabindex={sel || (selected === null && index === 0) ? 0 : -1}
        class="flex min-w-0 flex-1 flex-col justify-center gap-0.5 rounded-[var(--radius)] border-0 bg-transparent py-2.5 pl-2.5 pr-0 text-left outline-none focus-visible:ring-2 focus-visible:ring-[var(--focus-ring)]"
        onclick={() => onSelect(session.id)}
      >
        <span class="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 text-small text-[var(--ink-2)]">
          <span class="shrink-0 whitespace-nowrap tabular-nums" data-testid="hp-session-time">{rowTime(session.started_at)}</span>
          {#if session.source === 'summary'}<Badge tone="listen">{t('history.summary')}</Badge>{/if}
          {#if schemeTag !== 'none'}
            <span
              class="whitespace-nowrap"
              aria-label={schemeTagAria(schemeTag)}
              data-testid="hp-session-scheme"
            >{schemeTagLabel(schemeTag)}</span>
          {/if}
          {#each facts as fact (fact.kind)}
            <span
              class="whitespace-nowrap"
              data-testid="hp-session-fact"
              data-fact={fact.kind}
            >{sessionFactLabel(fact)}</span>
          {/each}
          <span
            class="session-status-dot"
            data-level={statusLevel}
            data-testid="hp-session-status-dot"
            style:background={dotColor(statusLevel)}
            aria-hidden="true"
          ></span>
          {#if live}
            <span class="whitespace-nowrap text-[var(--ink)]" data-testid="hp-live">{t('history.recording')}</span>
          {:else}
            <span class="whitespace-nowrap tabular-nums" data-testid="hp-session-summary-status">{summaryStatusLabel(session.has_summary)}</span>
          {/if}
        </span>
        <span class="flex min-w-0 items-center gap-2">
          <span class="truncate text-body font-semibold text-[var(--ink)]" data-testid="hp-session-name">{displayTitle(session)}</span>
          {#if !live}
            <span class="ml-auto shrink-0 whitespace-nowrap text-small tabular-nums text-[var(--ink-2)]" data-testid="hp-session-duration">{durationText(session)}</span>
          {/if}
        </span>
      </button>

      {#if live}
        <div class="flex shrink-0 items-center gap-1 pr-2">
          <Button size="sm" data-testid="hp-stop" onclick={() => onStop()}>{t('history.menu.stop')}</Button>
          <button
            type="button"
            class="border-0 bg-transparent p-1 opacity-40"
            disabled
            aria-label={t('history.clear.disabled')}
            title={t('history.clear.disabled')}
            data-testid="hp-delete-disabled"
          >
            <Trash2 size={14} aria-hidden="true" />
          </button>
        </div>
      {:else}
        <div class="pointer-events-none absolute top-1/2 right-1 flex -translate-y-1/2 items-center opacity-0 transition-opacity group-hover:pointer-events-auto group-hover:opacity-100 group-focus-within:pointer-events-auto group-focus-within:opacity-100">
          <Popover bind:open={menuOpen} label={t('history.menu.label')} align="end">
            {#snippet trigger(props)}
              <button
                {...props}
                type="button"
                class="rounded-[var(--radius-sm)] border-0 bg-transparent p-1.5 text-[var(--ink-2)] hover:bg-[var(--surface-2)] hover:text-[var(--ink)]"
                aria-label={t('history.menu.label')}
                data-testid="hp-session-menu"
              >
                <MoreHorizontal size={16} aria-hidden="true" />
              </button>
            {/snippet}
            <div class="flex min-w-[140px] flex-col gap-0.5" role="menu" data-testid="hp-menu">
              <button type="button" role="menuitem" class="rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body text-[var(--ink)] hover:bg-[var(--surface-2)]" data-testid="hp-menu-rename" onclick={startRename}>
                {t('history.menu.rename')}
              </button>
              <button type="button" role="menuitem" class="rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body text-[var(--ink)] hover:bg-[var(--surface-2)]" data-testid="hp-menu-summary" onclick={() => { menuOpen = false; onGenerateSummary?.(session.id); }}>
                {t('history.menu.summary')}
              </button>
              <button type="button" role="menuitem" class="rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body text-[var(--ink)] hover:bg-[var(--surface-2)]" data-testid="hp-menu-replace" onclick={() => void startReplace()}>
                {t('history.menu.replace')}
              </button>
              <button type="button" role="menuitem" class="rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body hover:bg-[var(--bad-soft)]" style="color: var(--danger-ink)" data-testid="hp-menu-delete" onclick={() => { menuOpen = false; confirm = true; }}>
                {t('history.menu.delete')}
              </button>
            </div>
          </Popover>
        </div>
      {/if}
    </div>
  {/if}

  {#if replaceOpen}
    <div class="mt-1 rounded-[var(--radius)] border border-[var(--accent-listen)] bg-[var(--surface)] px-3 py-2" data-testid="hp-replace-panel">
      <div class="flex flex-col gap-1.5">
        <label class="flex flex-col gap-0.5 text-small text-[var(--ink-2)]">
          {t('history.replace.from')}
          <input
            bind:this={fromInput}
            class="h-7 w-full rounded-[var(--radius-sm)] border border-[var(--line-strong)] bg-[var(--canvas)] px-2 text-body text-[var(--ink)] outline-none focus-visible:ring-2 focus-visible:ring-[var(--focus-ring)]"
            spellcheck="false"
            data-testid="hp-replace-from"
            bind:value={replaceFrom}
            disabled={replaceBusy}
            onkeydown={replaceKey}
          />
        </label>
        <label class="flex flex-col gap-0.5 text-small text-[var(--ink-2)]">
          {t('history.replace.to')}
          <input
            class="h-7 w-full rounded-[var(--radius-sm)] border border-[var(--line-strong)] bg-[var(--canvas)] px-2 text-body text-[var(--ink)] outline-none focus-visible:ring-2 focus-visible:ring-[var(--focus-ring)]"
            spellcheck="false"
            data-testid="hp-replace-to"
            bind:value={replaceTo}
            disabled={replaceBusy}
            onkeydown={replaceKey}
          />
        </label>
      </div>
      {#if replaceError}
        <p role="alert" class="m-0 mt-1.5 text-small" style="color: var(--danger-ink)" data-testid="hp-replace-error">{replaceError}</p>
      {:else if preview !== null}
        <p class="m-0 mt-1.5 text-small text-[var(--ink-2)]" data-testid="hp-replace-count" role="status">
          {preview > 0
            ? tf('history.replace.count', { n: String(preview), from: replaceFrom })
            : tf('history.replace.none', { from: replaceFrom })}
        </p>
      {/if}
      <div class="mt-2 flex gap-2">
        <Button size="sm" disabled={!canRun} data-testid="hp-replace-run" onclick={() => void runReplace()}>{t('history.replace.run')}</Button>
        <Button size="sm" data-testid="hp-replace-cancel" onclick={cancelReplace}>{t('common.cancel')}</Button>
      </div>
    </div>
  {/if}
  {#if replaceOffer}
    <div class="mt-1 flex items-center gap-2 px-2.5 text-small text-[var(--ink-2)]" role="status" data-testid="hp-replace-offer">
      <span>{tf('history.replace.done', { n: String(replaceOffer.hits) })}</span>
      <span aria-hidden="true">·</span>
      <button
        type="button"
        class="border-0 bg-transparent p-0 text-small underline"
        data-testid="hp-replace-undo"
        onclick={() => void undoReplace()}
      >
        {t('history.edit.undo')}
      </button>
    </div>
  {/if}
  {#if replaceFlash}
    <p role="status" class="m-0 mt-1 px-2.5 text-small text-[var(--ink-2)]" data-testid="hp-replace-flash">{replaceFlash}</p>
  {/if}

  {#if confirm}
    <div class="mt-1 rounded-[var(--radius)] border border-[var(--accent-danger)] bg-[var(--surface)] px-3 py-2" data-testid="hp-delete-confirm">
      <p class="m-0 text-body text-[var(--ink)]">{t('history.delete.confirm')}</p>
      <div class="mt-2 flex gap-2">
        <Button size="sm" variant="danger" disabled={busy} data-testid="hp-delete-yes" onclick={() => void remove()}>{t('history.menu.delete')}</Button>
        <Button size="sm" data-testid="hp-delete-cancel" onclick={() => (confirm = false)}>{t('history.delete.cancel')}</Button>
      </div>
    </div>
  {/if}
  {#if notice}
    <p role="status" class="m-0 mt-1 px-2.5 text-small text-[var(--ink-2)]" data-testid="hp-row-notice">{notice}</p>
  {/if}
</li>

<style>
  /* 票 20：列表行状态点——6px 圆角方点（半径 2px），颜色由 conclusion.ts 的 dotColor 统一给。 */
  .session-status-dot {
    width: 6px;
    height: 6px;
    flex: 0 0 auto;
    border-radius: 2px;
  }
</style>
