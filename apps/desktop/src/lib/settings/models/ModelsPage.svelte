<script lang="ts">
  import HelpTip from '$lib/components/HelpTip.svelte';
  import { untrack } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { friendlyMessage } from '$lib/privacy/logic';
  import {
    actionLabel,
    diskHint,
    failureView,
    formatBytes,
    missingSummary,
    preflightDisk,
    progressPercent,
    progressText,
    repairBytes,
    SpeedTracker,
    statusLabel,
  } from './logic';
  import type { DownloadProgressEvent, FailureAction, ModelFailure, ModelRow } from './types';

  // 设置→语音模型（UI设计 §8.10）：模型清单（必需/可选）、检查/修复/下载/删除、进度、失败白话（≤2 个按钮）、剩余磁盘提示。
  // 数据与动作全部由上层经 models_status / models_verify / models_repair / models_download / models_cancel / models_delete
  // 与事件 download_progress 提供（spec/ipc.md「设置子页」）；未传回调时提示“还没准备好”。
  let {
    rows = [],
    progress = {},
    failures = {},
    diskFreeBytes = null,
    loading = false,
    loadError = null,
    clock = () => Date.now(),
    onReload,
    onCheck,
    onRepair,
    onDownload,
    onDownloadRequired,
    onDelete,
    onCancel,
    onSwitchMirror,
    onOpenStorage,
  }: {
    rows?: ModelRow[];
    /** 每个模型最近一次 `download_progress` 事件。 */
    progress?: Record<string, DownloadProgressEvent>;
    /** 后端报告的失败（按模型 id）。 */
    failures?: Record<string, ModelFailure>;
    /** 模型目录所在卷的剩余字节；未知为 null。 */
    diskFreeBytes?: number | null;
    /** 正在读取清单（空列表时显示“正在读取”而不是“没有清单”）。 */
    loading?: boolean;
    /** 读取清单失败的白话原因。 */
    loadError?: string | null;
    clock?: () => number;
    /** 重新读取清单（读取失败时的 [重试]）。 */
    onReload?: () => Promise<void> | void;
    /** 不传 id = 检查全部。 */
    onCheck?: (id?: string) => Promise<void> | void;
    onRepair?: (id: string) => Promise<void> | void;
    /** 可选模型 [下载]。 */
    onDownload?: (id: string) => Promise<void> | void;
    /** [一键备齐必需模型]。 */
    onDownloadRequired?: () => Promise<void> | void;
    /** 可选模型 [删除]（页面内先二次确认）。 */
    onDelete?: (id: string) => Promise<void> | void;
    onCancel?: (id: string) => Promise<void> | void;
    onSwitchMirror?: (id: string) => Promise<void> | void;
    onOpenStorage?: () => Promise<void> | void;
  } = $props();

  let error = $state<string | null>(null);
  let localFail = $state<Record<string, ModelFailure | undefined>>({});
  let speeds = $state<Record<string, number>>({});
  const trackers: Record<string, SpeedTracker> = {};

  // 每来一条进度事件就更新对应模型的速度（平滑）；不读取 speeds，避免自触发。
  $effect(() => {
    const snapshot = progress;
    untrack(() => {
      const next: Record<string, number> = { ...speeds };
      for (const [id, p] of Object.entries(snapshot)) {
        const tr = (trackers[id] ??= new SpeedTracker());
        if (p.state === 'done' || p.state === 'failed') tr.reset();
        next[id] = p.state === 'running' ? tr.push(clock(), p.done_bytes) : 0;
      }
      speeds = next;
    });
  });

  const hint = $derived(diskHint(diskFreeBytes, repairBytes(rows)));
  const summary = $derived(missingSummary(rows));

  async function run(fn: (() => Promise<void> | void) | undefined) {
    error = null;
    if (!fn) {
      error = t('common.not_ready');
      return;
    }
    try {
      await fn();
    } catch (e) {
      error = friendlyMessage(e);
    }
  }

  async function repair(row: ModelRow) {
    localFail = { ...localFail, [row.id]: undefined };
    const pre = preflightDisk(diskFreeBytes, row.size_bytes ?? 0);
    if (pre) {
      localFail = { ...localFail, [row.id]: pre };
      return;
    }
    // 可选模型还没装：走“下载”；其余（必需缺失/损坏）走“修复”。后端两者都是重新备齐。
    const useDownload = row.delivery === 'optional' && row.status === 'missing' && !!onDownload;
    await run(useDownload ? () => onDownload?.(row.id) : onRepair ? () => onRepair(row.id) : undefined);
  }

  // 删除需要二次确认（点一次变成“确认删除”，再点才执行；点别处/取消复位）。
  let confirmDelete = $state<string | null>(null);
  async function remove(row: ModelRow) {
    if (confirmDelete !== row.id) {
      confirmDelete = row.id;
      return;
    }
    confirmDelete = null;
    await run(onDelete ? () => onDelete(row.id) : undefined);
  }

  async function act(a: FailureAction, row: ModelRow) {
    if (a === 'retry') await repair(row);
    else if (a === 'switch_mirror') await run(onSwitchMirror ? () => onSwitchMirror(row.id) : undefined);
    else await run(onOpenStorage);
  }

  const failureOf = (row: ModelRow) => localFail[row.id] ?? failures[row.id];
  const busy = (row: ModelRow) => row.status === 'downloading' || row.status === 'verifying';
  const anyBusy = $derived(rows.some(busy));
</script>

<section aria-labelledby="models-title" class="subpage flex flex-col gap-3" data-testid="models-page">
  <h2 id="models-title" class="sr-only">{t('settings.models.title')}</h2>
  <p class="m-0 flex items-center gap-1" style="color: var(--ink-2)" data-testid="md-intro">{t('settings.models.intro')}<HelpTip text={t('settings.models.intro.tip')} testid="md-intro-tip" /></p>

  <div class="flex flex-wrap items-center gap-3">
    <button type="button" class="rounded border px-3 py-1" style="border-color: var(--line-strong)" data-testid="md-check-all" onclick={() => run(onCheck ? () => onCheck() : undefined)}
      >{t('settings.models.check_all')}</button
    >
    <span role="status" class="text-sm" style="color: var(--ink-2)" data-testid="md-disk">{hint}</span>
  </div>

  {#if summary}
    <div role="status" class="flex flex-col gap-1 rounded border p-3" style="border-color: var(--warn)" data-testid="md-summary">
      <p class="m-0 font-medium">{summary.text}</p>
      {#if summary.required}<p class="m-0 text-sm" data-testid="md-summary-required">{summary.required}</p>{/if}
      <p class="m-0 text-sm" style="color: var(--ink-2)" data-testid="md-summary-next">{summary.next}</p>
      {#if summary.required && !anyBusy}
        <button type="button" class="self-start rounded border px-3 py-1" style="border-color: var(--line-strong)" data-testid="md-fetch-required" onclick={() => run(onDownloadRequired)}
          >{t('settings.models.fetch_required')}</button
        >
      {/if}
    </div>
  {/if}

  {#if rows.length === 0}
    {#if loading}
      <p data-testid="md-loading" style="color: var(--ink-2)">{t('settings.models.loading')}</p>
    {:else if loadError}
      <div role="alert" class="flex flex-col gap-2" data-testid="md-load-failed" style="color: var(--bad)">
        <p class="m-0">{loadError}</p>
        {#if onReload}
          <button type="button" class="self-start rounded border px-3 py-1" style="border-color: var(--line-strong); color: var(--ink)" data-testid="md-reload" onclick={() => run(onReload)}
            >{t('common.retry')}</button
          >
        {/if}
      </div>
    {:else}
      <p data-testid="md-empty" style="color: var(--ink-2)">{t('settings.models.empty')}</p>
    {/if}
  {:else}
    <ul class="m-0 flex list-none flex-col gap-2 p-0" data-testid="md-list">
      {#each rows as row (row.id)}
        {@const p = progress[row.id]}
        {@const fail = failureOf(row)}
        <li class="flex flex-col gap-1 rounded border p-3" style="border-color: var(--line-strong)" data-testid="md-row-{row.id}">
          <div class="flex flex-wrap items-center gap-3">
            <span class="font-medium">{row.name}</span>
            <span class="text-sm" style="color: var(--ink-2)">{formatBytes(row.size_bytes)}</span>
            {#if row.note}<span class="text-sm" style="color: var(--ink-2)" data-testid="md-note-{row.id}">{row.note}</span>{/if}
            <span class="rounded border px-2 text-sm" style="border-color: var(--line-strong)" data-testid="md-status-{row.id}">{statusLabel(row.status)}</span>
            <span class="ml-auto flex gap-2">
              {#if row.status === 'downloading'}
                <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" data-testid="md-cancel-{row.id}" onclick={() => run(onCancel ? () => onCancel(row.id) : undefined)}
                  >{t('common.cancel')}</button
                >
              {:else}
                <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" data-testid="md-check-{row.id}" disabled={busy(row)} onclick={() => run(onCheck ? () => onCheck(row.id) : undefined)}
                  >{t('settings.models.check')}</button
                >
                {#if row.delivery === 'optional' && row.status === 'missing'}
                  <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" data-testid="md-download-{row.id}" onclick={() => repair(row)}
                    >{t('settings.models.download')}</button
                  >
                {:else if row.status === 'missing' || row.status === 'corrupt'}
                  <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" data-testid="md-repair-{row.id}" onclick={() => repair(row)}
                    >{t('settings.models.repair')}</button
                  >
                {/if}
                {#if !row.core && ((row.source !== 'bundled' && row.status === 'ready') || (row.job?.state === 'cancelled' && row.job.done_bytes > 0))}
                  <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" data-testid="md-delete-{row.id}" onclick={() => remove(row)}
                    >{confirmDelete === row.id ? t('settings.models.delete_confirm') : row.status === 'ready' ? t('settings.models.delete') : t('settings.models.delete_partial')}</button
                  >
                  {#if confirmDelete === row.id}
                    <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" data-testid="md-delete-cancel-{row.id}" onclick={() => (confirmDelete = null)}
                      >{t('common.cancel')}</button
                    >
                  {/if}
                {/if}
              {/if}
            </span>
          </div>

          {#if row.reason}
            <p class="m-0 text-sm" style="color: var(--bad)" data-testid="md-reason-{row.id}">{row.reason}</p>
          {/if}

          {#if row.status === 'downloading' && p}
            {@const pct = progressPercent(p)}
            <div class="flex flex-col gap-1">
              <div
                role="progressbar"
                aria-label={row.name}
                aria-valuemin="0"
                aria-valuemax="100"
                aria-valuenow={pct ?? undefined}
                class="h-2 w-full overflow-hidden rounded"
                style="background: var(--line)"
                data-testid="md-bar-{row.id}"
              >
                <div class="h-full" style="background: var(--ink); width: {pct ?? 30}%"></div>
              </div>
              <p class="m-0 text-sm" style="color: var(--ink-2)" data-testid="md-progress-{row.id}">
                {progressText(p, speeds[row.id] ?? 0)}{p.mirror ? ` · ${p.mirror}` : ''}
              </p>
            </div>
          {/if}

          {#if row.job?.state === 'cancelled' && row.status === 'missing' && !fail}
            <p class="m-0 text-sm" style="color: var(--ink-2)" data-testid="md-cancelled-{row.id}">{tf('settings.models.cancelled', { x: formatBytes(row.job.done_bytes) })}</p>
          {/if}

          {#if fail && row.status !== 'downloading'}
            {@const view = failureView(fail)}
            <div role="alert" class="flex flex-wrap items-center gap-2" data-testid="md-fail-{row.id}" style="color: var(--bad)">
              <span>{view.text}</span>
              {#each view.actions as a (a)}
                <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong); color: var(--ink)" data-testid="md-fail-{a}-{row.id}" onclick={() => act(a, row)}
                  >{actionLabel(a)}</button
                >
              {/each}
            </div>
          {/if}
        </li>
      {/each}
    </ul>
    {#if rows.every((r) => r.status === 'ready')}
      <p class="m-0 text-sm" style="color: var(--ink-2)" data-testid="md-all-ready">{t('settings.models.all_ready')}</p>
    {/if}
  {/if}

  {#if error}
    <p role="alert" data-testid="md-error" style="color: var(--bad)">{error}</p>
  {/if}
</section>
