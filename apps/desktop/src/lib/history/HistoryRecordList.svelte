<script lang="ts">
  import { t } from '$lib/i18n';
  import type { SessionSummary } from '$lib/settings/history/types';
  import HistoryRow from './HistoryRow.svelte';
  import type { EditUndoResult, ReplacePreviewResult, ReplaceSaveResult } from './logic';

  // 一组场次行（今天 / 昨天 / 某个月）：行交互见 HistoryRow。
  let {
    sessions,
    selected,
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
    sessions: SessionSummary[];
    selected: number | null;
    onSelect: (id: number) => void;
    recording?: boolean;
    newestId?: number | null;
    onRename: (id: number, title: string) => Promise<void>;
    onDelete: (id: number) => Promise<'deleted' | 'running' | 'failed'>;
    onStop: () => void;
    onGenerateSummary?: (id: number) => void;
    onReplacePreview?: (id: number, from: string, to: string) => Promise<ReplacePreviewResult>;
    onReplace?: (id: number, from: string, to: string) => Promise<ReplaceSaveResult>;
    onUndoReplace?: (opId: number, sessionId: number) => Promise<EditUndoResult>;
    picked: ReadonlySet<number>;
    onToggleSelect: (id: number, next: boolean) => void;
  } = $props();
</script>

<ul class="m-0 flex list-none flex-col p-0" aria-label={t('history.list.label')} data-testid="hp-list">
  {#each sessions as s, i (s.id)}
    <HistoryRow
      session={s}
      {selected}
      index={i}
      {onSelect}
      {recording}
      {newestId}
      {onRename}
      {onDelete}
      {onStop}
      {onGenerateSummary}
      {onReplacePreview}
      {onReplace}
      {onUndoReplace}
      {picked}
      {onToggleSelect}
    />
  {/each}
</ul>

<style>
  /* 行间分隔线（票 12，L4-03r）：一场一行，行与行之间用细线而不是留白。 */
  ul :global(li + li) {
    border-top: 1px solid var(--line);
  }
</style>
