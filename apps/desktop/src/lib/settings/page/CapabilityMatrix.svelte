<script lang="ts">
  import { t, type MessageKey } from '$lib/i18n';
  import {
    CAPABILITY_COLUMNS,
    capabilityRows,
    capabilityStateKey,
    evidenceKey,
    type CapabilityId,
    type ProviderModeRow,
  } from '$lib/link/capabilities';

  // 能力矩阵（票 08）：数据全部来自 lib/link/capabilities.ts 的一张表；组件不写任何能力事实。
  // 不支持的项显式显示「不支持」，不留空。
  let { highlight = '' }: { highlight?: string } = $props();

  const COLUMN_LABEL: Record<CapabilityId, MessageKey> = {
    voice: 'cap.col.voice',
    dual_subtitles: 'cap.col.dual',
    glossary: 'cap.col.glossary',
    background: 'cap.col.background',
    speaker: 'cap.col.speaker',
    reconnect: 'cap.col.reconnect',
    voice_quality: 'cap.col.voice_quality',
  };

  const rows = capabilityRows();
  const isHit = (r: ProviderModeRow) =>
    highlight.trim() !== '' && `${r.provider} ${r.mode}`.toLowerCase().includes(highlight.trim().toLowerCase());
</script>

<section class="cap" aria-labelledby="cap-title" data-testid="capability-matrix">
  <h3 id="cap-title" class="cap-title">{t('cap.title')}</h3>
  <p class="cap-sub">{t('cap.sub')}</p>
  <div class="cap-scroll">
    <table class="cap-table">
      <thead>
        <tr>
          <th scope="col">{t('cap.col.row')}</th>
          {#each CAPABILITY_COLUMNS as col (col)}
            <th scope="col">{t(COLUMN_LABEL[col])}</th>
          {/each}
          <th scope="col">{t('cap.col.source')}</th>
        </tr>
      </thead>
      <tbody>
        {#each rows as row (row.provider + row.mode)}
          <tr data-testid={`cap-row-${row.provider}-${row.mode}`} data-highlight={String(isHit(row))} class:hit={isHit(row)}>
            <th scope="row">{t(row.labelKey as MessageKey)}</th>
            {#each CAPABILITY_COLUMNS as col (col)}
              {@const cell = row.caps[col]}
              <td data-cap={col} data-cap-state={cell.state}>
                <span class="state">{t(capabilityStateKey(cell.state) as MessageKey)}</span>
                {#if cell.noteKey}
                  <span class="note">{t(cell.noteKey as MessageKey)}</span>
                {/if}
              </td>
            {/each}
            <td>
              <span class="badge" data-evidence={row.evidence}>{t(evidenceKey(row.evidence) as MessageKey)}</span>
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
</section>

<style>
  .cap {
    display: flex;
    flex-direction: column;
    gap: 6px;
    border-top: 1px solid var(--line);
    padding-top: 12px;
  }
  .cap-title {
    margin: 0;
    color: var(--ink);
    font-size: var(--fs-body, 13px);
    font-weight: 600;
  }
  .cap-sub {
    margin: 0;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .cap-scroll {
    overflow-x: auto;
  }
  .cap-table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-small, 12px);
    color: var(--ink);
  }
  .cap-table th,
  .cap-table td {
    border-bottom: 1px solid var(--line);
    padding: 6px 8px;
    text-align: left;
    vertical-align: top;
    /* 票 31 P1-2：1040 宽下来源列会被卡片右缘裁切；允许单元格内换行，让表格收进容器。 */
    white-space: normal;
  }
  .cap-table thead th {
    color: var(--ink-2);
    font-weight: 500;
    white-space: nowrap;
  }
  .cap-table tbody th {
    font-weight: 600;
  }
  tr.hit {
    background: var(--accent-soft);
  }
  .state {
    color: var(--ink);
    white-space: nowrap;
  }
  td[data-cap-state='no'] .state {
    color: var(--ink-3);
  }
  .note {
    display: block;
    /* 票 31 P1-2：说明从 ink-3 提到 ink-2，与正文的层级差不再靠过暗表达。 */
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .badge {
    display: inline-block;
    padding: 0 6px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    color: var(--ink-2);
  }
  .badge[data-evidence='measured'] {
    border-color: var(--accent);
    color: var(--accent);
  }
</style>
