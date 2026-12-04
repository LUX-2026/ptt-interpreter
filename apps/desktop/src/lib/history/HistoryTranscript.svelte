<script lang="ts">
  import { onDestroy } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import Ban from '@lucide/svelte/icons/ban';
  import AlertTriangle from '@lucide/svelte/icons/alert-triangle';
  import Pencil from '@lucide/svelte/icons/pencil';
  import Undo2 from '@lucide/svelte/icons/undo-2';
  import { t } from '$lib/i18n';
  import { formatClock, type TranscriptLine } from '$lib/export/transcript';
  import { highlightParts } from '$lib/export/search';
  import SpeakerBadge from '$lib/speakers/SpeakerBadge.svelte';
  import type { SpeakerColors, SpeakerStyle } from '$lib/speakers/palette';
  import { lineMarks, lineSchemeText, markLabel, type EditSaveResult, type EditUndoResult } from './logic';

  // 原文留底（主窗口 §3.6；ADR-0021）：按时间顺序的逐句列表 —— 说话人、原文、译文。
  // 译文可改（§3.4a，票 12）：双击译文或行尾铅笔进入行内编辑，回车保存、Esc 取消；原文/说话人/音频仍只读。
  // 改过的句子标「已编辑」，可展开看首次编辑前的机器译文；保存成功 10 秒内行内给「已保存 · 撤销」。
  // 正文可拖选 ⌘C，不设复制按钮；失败句在译文位写「这句没翻成」，不放假译文（导出同样保留这个标记）。
  let {
    lines,
    sessionStartMs,
    focusId = null,
    markQuery = '',
    style = 'color+letter',
    colors = 'auto',
    editable = false,
    onSave,
    onUndo,
  }: {
    lines: TranscriptLine[];
    sessionStartMs: number;
    focusId?: number | null;
    markQuery?: string;
    style?: SpeakerStyle;
    colors?: SpeakerColors;
    /** 只有已结束的场次可改译文（记录中走字幕行内编辑，§3.4a）。 */
    editable?: boolean;
    /** 保存一句译文；失败消息已按错误码翻译成白话（行内逐条透出）。 */
    onSave?: (id: number, text: string) => Promise<EditSaveResult>;
    /** 撤销一次编辑（`opId` 来自保存回执）；日志在后端内存里，重启即失效。 */
    onUndo?: (opId: number) => Promise<EditUndoResult>;
  } = $props();

  const ICON = { edited: Pencil, cancelled: Ban, undone: Undo2, send_failed: AlertTriangle } as const;
  /** 撤销提示的可见时长（§3.4a：10 秒后只留「已编辑」）。 */
  const UNDO_OFFER_MS = 10_000;
  const FLASH_MS = 3_000;

  let editingId = $state<number | null>(null);
  let draft = $state('');
  let saving = $state(false);
  let editError = $state('');
  let offer = $state<{ id: number; opId: number } | null>(null);
  let undoing = $state(false);
  let flash = $state<{ id: number; text: string } | null>(null);
  const expanded = new SvelteSet<number>();
  let offerTimer: ReturnType<typeof setTimeout> | null = null;
  let flashTimer: ReturnType<typeof setTimeout> | null = null;
  let lastSession: number | null = null;

  function clearOfferTimer() {
    if (offerTimer !== null) clearTimeout(offerTimer);
    offerTimer = null;
  }
  function clearFlashTimer() {
    if (flashTimer !== null) clearTimeout(flashTimer);
    flashTimer = null;
  }
  function showFlash(id: number, text: string) {
    clearFlashTimer();
    flash = { id, text };
    flashTimer = setTimeout(() => {
      flash = null;
      flashTimer = null;
    }, FLASH_MS);
  }
  function cancelEdit() {
    editingId = null;
    draft = '';
    editError = '';
    saving = false;
  }

  // 切场（同一组件实例换了会话）时清掉行内编辑与撤销提示，避免把上一场的草稿带到下一场。
  $effect(() => {
    const nowSession = sessionStartMs;
    if (lastSession !== null && nowSession !== lastSession) {
      cancelEdit();
      offer = null;
      flash = null;
      expanded.clear();
      clearOfferTimer();
      clearFlashTimer();
    }
    lastSession = nowSession;
  });

  onDestroy(() => {
    clearOfferTimer();
    clearFlashTimer();
  });

  function startEdit(l: TranscriptLine) {
    if (!onSave || !editable || l.cancelled || saving) return;
    flash = null;
    editError = '';
    editingId = l.id;
    draft = l.translated ?? '';
  }

  async function save(l: TranscriptLine) {
    if (!onSave || saving) return;
    const text = draft.trim();
    if (text === '') {
      editError = t('history.edit.fail.empty');
      return;
    }
    saving = true;
    editError = '';
    const r = await onSave(l.id, text);
    saving = false;
    if (!r.ok) {
      // 失败不吞输入：编辑框保持打开、草稿保留，原因就地逐条透出。
      editError = r.message;
      return;
    }
    editingId = null;
    if (r.opId > 0) {
      clearOfferTimer();
      offer = { id: l.id, opId: r.opId };
      offerTimer = setTimeout(() => {
        if (offer?.opId === r.opId) offer = null;
        offerTimer = null;
      }, UNDO_OFFER_MS);
    } else {
      offer = null;
    }
  }

  async function undo() {
    if (!onUndo || !offer || undoing) return;
    const { id, opId } = offer;
    undoing = true;
    clearOfferTimer();
    offer = null;
    const r = await onUndo(opId);
    undoing = false;
    showFlash(id, r.ok ? t('history.edit.undone') : r.message);
  }

  function onEditKey(e: KeyboardEvent, l: TranscriptLine) {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void save(l);
    } else if (e.key === 'Escape') {
      e.stopPropagation();
      cancelEdit();
    }
  }

  function toggleOriginal(id: number) {
    if (expanded.has(id)) expanded.delete(id);
    else expanded.add(id);
  }

  $effect(() => {
    const id = focusId;
    void lines.length;
    if (id === null || typeof document === 'undefined') return;
    queueMicrotask(() => document.getElementById(`hist-line-${id}`)?.scrollIntoView?.({ block: 'center' }));
  });
</script>

<ul class="m-0 flex list-none flex-col p-0" aria-label={t('history.lines.label')} data-testid="hist-table">
  {#each lines as l (l.id)}
    {@const marks = lineMarks(l).filter((m) => m !== 'edited')}
    <li
      id={`hist-line-${l.id}`}
      data-testid="hist-row"
      data-focus={focusId === l.id ? 'true' : undefined}
      class="border-b border-[var(--line)] px-3 py-2"
      style:opacity={l.cancelled ? '0.6' : undefined}
      style:background={focusId === l.id ? 'var(--accent-soft)' : undefined}
    >
      <div class="mb-0.5 flex flex-wrap items-center gap-2 text-small text-[var(--ink-2)]">
        <span class="tabular-nums">{formatClock(l.ts - sessionStartMs)}</span>
        <span class="inline-flex items-center gap-1">
          <SpeakerBadge label={l.speakerLabel ?? 'unknown'} name={l.speaker} {style} {colors} />
          <span>{l.speaker}</span>
          {#if l.speakerSource === 'profile'}
            <span
              class="rounded-[var(--radius-pill)] px-1.5 text-small"
              style="border: 1px solid var(--line); color: var(--ink-2)"
              data-testid="hist-name-source">{t('speakers.source.profile')}</span>
          {/if}
        </span>
        <span class="inline-flex items-center rounded-[var(--radius-pill)] px-1.5 text-small" style="border: 1px solid var(--line); color: var(--ink-2)" data-testid="hist-scheme">
          {lineSchemeText(l)}
        </span>
        {#each marks as m (m)}
          {@const Icon = ICON[m]}
          <span class="inline-flex items-center gap-1 rounded-[var(--radius-pill)] px-1.5 text-small" style="border: 1px solid var(--line)" data-testid="hist-mark">
            <Icon size={11} aria-hidden="true" />{markLabel(m)}
          </span>
        {/each}
      </div>

      <div class="text-title-sm text-[var(--ink)]" data-testid="hist-main" style:text-decoration={l.cancelled ? 'line-through' : 'none'}>
        {#if editingId === l.id}
          <div class="flex flex-col gap-1" data-testid="hist-edit">
            <input
              class="h-8 w-full rounded-[var(--radius-sm)] border border-[var(--line-strong)] bg-[var(--canvas)] px-2 text-body text-[var(--ink)] outline-none focus-visible:ring-2 focus-visible:ring-[var(--focus-ring)]"
              aria-label={t('history.edit.placeholder')}
              data-testid="hist-edit-input"
              bind:value={draft}
              onkeydown={(e) => onEditKey(e, l)}
              disabled={saving}
            />
            {#if saving}
              <span class="text-small text-[var(--ink-2)]" data-testid="hist-edit-saving">{t('history.edit.saving')}</span>
            {:else if editError}
              <span class="text-small" role="alert" data-testid="hist-edit-error" style="color: var(--bad)">{editError}</span>
            {/if}
          </div>
        {:else}
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <span
            data-testid="hist-translation"
            ondblclick={() => startEdit(l)}
          >
            {#if l.translated}
              {#each highlightParts(l.translated, markQuery) as p, i (i)}{#if p.hit}<mark>{p.text}</mark>{:else}{p.text}{/if}{/each}
            {:else if !l.cancelled}
              <span class="text-[var(--ink-2)]" data-testid="hist-failed">{t('history.transcript.failed')}</span>
            {/if}
          </span>
          {#if l.edited}
            <button
              type="button"
              class="ml-2 inline-flex items-center rounded-[var(--radius-pill)] border border-[var(--line)] bg-transparent px-1.5 text-small text-[var(--ink-2)]"
              aria-expanded={expanded.has(l.id)}
              data-testid="hist-edited-badge"
              onclick={() => toggleOriginal(l.id)}
            >
              {t('history.edit.badge')}
            </button>
            <button
              type="button"
              class="ml-1 border-0 bg-transparent p-0 text-small text-[var(--ink-2)] underline"
              data-testid="hist-original-toggle"
              onclick={() => toggleOriginal(l.id)}
            >
              {expanded.has(l.id) ? t('history.edit.original.hide') : t('history.edit.original.show')}
            </button>
          {/if}
          {#if editable && onSave && !l.cancelled}
            <button
              type="button"
              class="ml-1 inline-flex items-center border-0 bg-transparent p-0 text-[var(--ink-2)]"
              aria-label={t('history.edit.start')}
              title={t('history.edit.start')}
              data-testid="hist-edit-start"
              onclick={() => startEdit(l)}
            >
              <Pencil size={12} aria-hidden="true" />
            </button>
          {/if}
        {/if}
      </div>

      {#if l.edited && expanded.has(l.id)}
        <div class="text-small text-[var(--ink-2)]" data-testid="hist-original">
          <span>{t('history.edit.original.label')}：</span>
          {#if l.originalTranslated}
            {l.originalTranslated}
          {:else}
            <span data-testid="hist-original-none">{t('history.edit.original.none')}</span>
          {/if}
        </div>
      {/if}

      {#if offer?.id === l.id}
        <div class="flex items-center gap-2 text-small text-[var(--ink-2)]" data-testid="hist-edit-offer" role="status">
          <span>{t('history.edit.saved')}</span>
          <span aria-hidden="true">·</span>
          <button
            type="button"
            class="border-0 bg-transparent p-0 text-small underline"
            data-testid="hist-edit-undo"
            disabled={undoing}
            onclick={() => void undo()}
          >
            {t('history.edit.undo')}
          </button>
        </div>
      {/if}
      {#if flash?.id === l.id}
        <p class="m-0 text-small text-[var(--ink-2)]" role="status" data-testid="hist-edit-flash">{flash.text}</p>
      {/if}

      {#if l.raw}
        <div class="text-small text-[var(--ink-2)]" data-testid="hist-raw">
          {#each highlightParts(l.raw, markQuery) as p, i (i)}{#if p.hit}<mark>{p.text}</mark>{:else}{p.text}{/if}{/each}
        </div>
      {/if}
    </li>
  {/each}
</ul>
