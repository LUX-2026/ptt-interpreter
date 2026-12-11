<script lang="ts">
  // Quick panel · glossary group (ticket 47 / quick panel §4.6 / ticket 33 `glossary_*`):
  // collapsed, the summary line reads "N 个词在用" only (the group title is already 术语表);
  // expanded, it lists tables in mine/peer columns with one toggle per table.
  // No editing, creating or import/export here (management stays in settings).
  import '../../styles/panel.css';
  import { tick } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import Group from './Group.svelte';
  import { glossaryColumns, glossarySummary, type GlossaryLike } from './panel-model';

  let {
    tables,
    onToggleTable,
    onOpenSettings,
  }: {
    tables: readonly GlossaryLike[];
    onToggleTable: (id: string, on: boolean) => void;
    /** 空态「去设置」：设置 · 更多 · 术语表。 */
    onOpenSettings: () => void;
  } = $props();

  let expanded = $state(false);
  let contentEl: HTMLElement | undefined = $state();
  const summary = $derived(glossarySummary(tables));
  const columns = $derived(glossaryColumns(tables));

  // 票 21：术语表在最底部，展开后把第一行带入视野；只滚视口，不改变展开语义。
  async function toggle(): Promise<void> {
    expanded = !expanded;
    if (!expanded) return;
    await tick();
    contentEl?.scrollIntoView?.({ block: 'nearest' });
  }
</script>

<Group id="glossary" title={t('panel.glossary.title')}>
  <div class="summary-row">
    <button
      type="button"
      class="summary"
      data-testid="panel-glossary-toggle"
      aria-expanded={expanded}
      onclick={() => void toggle()}
    >
      <span>{summary}</span>
    </button>
    <button type="button" class="link panel-link" data-testid="panel-glossary-manage" onclick={onOpenSettings}>
      {t('panel.glossary.manage')}
    </button>
  </div>

  {#if expanded}
    <div class="expanded" bind:this={contentEl}>
      {#if tables.length === 0}
        <div class="empty" data-testid="panel-glossary-empty">
          <span>{t('panel.glossary.empty')}</span>
          <button type="button" class="link panel-link" data-testid="panel-glossary-settings" onclick={onOpenSettings}>
            {t('panel.glossary.go_settings')}
          </button>
        </div>
      {:else}
        <div class="columns">
          {#each [{ key: 'mine', title: t('panel.glossary.mine'), rows: columns.mine }, { key: 'peer', title: t('panel.glossary.peer'), rows: columns.peer }] as col (col.key)}
            <div class="column" data-testid={`panel-glossary-${col.key}`}>
              <h3 class="column-title">{col.title}</h3>
              {#each col.rows as table (table.id)}
                <label class="table-row">
                  <input
                    type="checkbox"
                    data-testid={`panel-glossary-table-${table.id}`}
                    checked={table.on}
                    onchange={(e) => onToggleTable(table.id, (e.currentTarget as HTMLInputElement).checked)}
                  />
                  <span class="table-name">{table.name}</span>
                  <span class="count">{tf('settings.sub.terms.word_count', { n: String(table.words.length) })}</span>
                </label>
              {/each}
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
</Group>

<style>
  .summary-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 28px;
  }

  .summary {
    flex: 0 1 auto;
    min-width: 0;
    min-height: 28px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--ink);
    font: inherit;
    font-size: var(--fs-body);
    text-align: left;
    cursor: pointer;
  }

  .summary:focus-visible,
  input:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }

  .empty {
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }

  .columns {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 10px;
  }

  .column {
    display: flex;
    min-width: 0;
    flex-direction: column;
    gap: 4px;
  }

  .column-title {
    margin: 0;
    color: var(--ink-2);
    font-size: var(--fs-small);
    font-weight: 600;
  }

  .table-row {
    display: flex;
    align-items: center;
    gap: 6px;
    /* 票 15：整行是勾选热区，命中高度 ≥ 令牌 §四 28。 */
    min-height: 28px;
    color: var(--ink);
    font-size: var(--fs-small);
    cursor: pointer;
  }

  .table-row input {
    flex: none;
    width: 14px;
    height: 14px;
    margin: 0;
    accent-color: var(--checkbox-fill, var(--accent));
  }

  .table-name {
    overflow: hidden;
    flex: 1;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .count {
    flex: none;
    color: var(--ink-2);
  }

</style>
