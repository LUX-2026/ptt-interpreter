<script lang="ts">
  import { untrack } from 'svelte';
  import Button from '$lib/components/Button.svelte';
  import Popover from '$lib/components/Popover.svelte';
  import { t } from '$lib/i18n';
  import { saveAsFile } from '$lib/export/download';
  import { buildHistoryExport, type HistoryExportKind, type HistorySessionExport } from '$lib/export/history-export';

  // 导出（主窗口 §3.9；L4-12）：默认层只有「这场 · Markdown · 含总结」与「更多」；
  // 「更多」是同一次操作里的二级展开：这场 TXT / 这场字幕（SRT，附「只含译文和时间」）/ 当天全部 Markdown。
  // 导出中就地显示「导出中」；失败保留当前场次，就地给「没导出来，再试一次」与「重试」，不弹窗、不弹成功提示。
  let {
    session,
    loadDay,
    disabled = false,
    initialMore = false,
    open = $bindable(false),
  }: {
    /** 当前选中这一场（文字 + 总结）。 */
    session: HistorySessionExport;
    /** 当天全部（懒加载：点「当天全部」才读）。 */
    loadDay: () => Promise<HistorySessionExport[]>;
    disabled?: boolean;
    /** 首次挂载就展开「更多」（截图/视觉对照用）。 */
    initialMore?: boolean;
    /** 菜单开合（页面可按 URL 预置，截图/视觉对照用）。 */
    open?: boolean;
  } = $props();

  let more = $state(untrack(() => initialMore));
  let busy = $state<HistoryExportKind | null>(null);
  let failed = $state(false);
  let last: HistoryExportKind | null = $state(null);
  let wasOpen = open;

  $effect(() => {
    if (open === wasOpen) return;
    wasOpen = open;
    if (open) {
      more = initialMore;
      failed = false;
    }
  });

  async function run(kind: HistoryExportKind) {
    if (busy !== null) return;
    last = kind;
    failed = false;
    busy = kind;
    try {
      const day = kind === 'day' ? await loadDay() : [];
      const f = buildHistoryExport(kind, session, day);
      if (!saveAsFile(f.filename, f.content, f.mime)) {
        failed = true;
        return;
      }
      open = false;
    } catch {
      failed = true;
    } finally {
      busy = null;
    }
  }

  function retry() {
    if (last !== null) void run(last);
  }
</script>

<Popover bind:open label={t('history.export.label')} align="end" side="bottom">
  {#snippet trigger(props)}
    <Button {...props} {disabled} data-testid="hp-export-open">{t('history.export')}</Button>
  {/snippet}
  <div class="flex min-w-[240px] flex-col gap-1" data-testid="export-menu">
    <div class="flex items-center gap-2">
      <button
        type="button"
        class="flex flex-1 items-center gap-2 rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body text-[var(--ink)] hover:bg-[var(--surface-2)]"
        disabled={busy !== null}
        data-testid="export-default"
        onclick={() => void run('md')}
      >
        <span class="flex-1">{t('history.export.default_item')}</span>
        <span class="rounded-[var(--radius-pill)] px-1.5 text-small" style="border: 1px solid var(--line); color: var(--ink-2)" data-testid="export-default-badge">
          {t('history.export.badge_default')}
        </span>
      </button>
    </div>
    <button
      type="button"
      class="flex items-center justify-between rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body text-[var(--ink)] hover:bg-[var(--surface-2)]"
      aria-expanded={more}
      data-testid="export-more"
      onclick={() => (more = !more)}
    >
      <span>{t('history.export.more')}</span>
      <span aria-hidden="true">{more ? '▾' : '▸'}</span>
    </button>
    {#if more}
      <div class="ml-2 flex flex-col gap-1 border-l pl-2" style="border-color: var(--line)" data-testid="export-more-list">
        <button type="button" class="rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body text-[var(--ink)] hover:bg-[var(--surface-2)]" disabled={busy !== null} data-testid="export-txt" onclick={() => void run('txt')}>
          {t('history.export.this_txt')}
        </button>
        <button type="button" class="rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body text-[var(--ink)] hover:bg-[var(--surface-2)]" disabled={busy !== null} data-testid="export-srt" onclick={() => void run('srt')}>
          {t('history.export.this_srt')}
          <span class="block text-small text-[var(--ink-2)]" data-testid="export-srt-note">{t('history.export.srt_note')}</span>
        </button>
        <button type="button" class="rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body text-[var(--ink)] hover:bg-[var(--surface-2)]" disabled={busy !== null} data-testid="export-json" onclick={() => void run('json')}>
          {t('history.export.this_json')}
          <span class="block text-small text-[var(--ink-2)]" data-testid="export-json-note">{t('history.export.json_note')}</span>
        </button>
        <button type="button" class="rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body text-[var(--ink)] hover:bg-[var(--surface-2)]" disabled={busy !== null} data-testid="export-day" onclick={() => void run('day')}>
          {t('history.export.day_all')}
        </button>
      </div>
    {/if}
    {#if busy !== null}
      <p role="status" class="m-0 px-2 text-small text-[var(--ink-2)]" data-testid="export-busy">{t('history.export.busy')}</p>
    {/if}
    {#if failed}
      <div class="flex items-center gap-2 px-2 text-small text-[var(--ink-2)]" role="status" data-testid="export-failed">
        <span>{t('history.export.error')}</span>
        <button type="button" class="border-0 bg-transparent p-0 text-small underline" style="color: var(--ink-2)" data-testid="export-retry" onclick={retry}>
          {t('history.export.retry')}
        </button>
      </div>
    {/if}
  </div>
</Popover>
