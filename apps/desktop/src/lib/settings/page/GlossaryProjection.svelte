<script lang="ts">
  import { t, tf, type MessageKey } from '$lib/i18n';
  import {
    backgroundFromConfig,
    capsFor,
    combinedGlossary,
    project,
    type IgnoreReason,
    type Projection,
  } from '$lib/link/glossary';
  import { capabilitiesFor, evidenceKey, type Provider } from '$lib/link/capabilities';
  import type { ConfigView } from '../types';

  // 词表投递预览（票 08）：四列 written / translation / 常被听成 / 会话背景，按当前 provider 能力投影。
  // 超限不静默丢弃：写明「当前服务商仅支持 N 条」并逐行列出被忽略的条目与原因。
  // 票 21 起术语表库里就有目标译名与「常被听成」，镜像到 hotwords.*；缺译名的行仍必须明说不会发送。
  let {
    view,
    provider,
    mode,
    onNavigate,
  }: {
    view: ConfigView | null;
    provider: Provider;
    mode: string;
    onNavigate?: (route: string) => void;
  } = $props();

  const caps = $derived(capsFor(provider, mode));
  const projection = $derived<Projection>(project(combinedGlossary(view), caps));
  const total = $derived(projection.entries.length + projection.ignored);
  const missingTranslation = $derived(projection.ignoredWithReason.filter((x) => x.reason === 'missing_translation').length);
  // path-review-1201/09：配了背景但当前服务商不支持（豆包无投递字段）时必须明说，不能显示得像已投递。
  const backgroundDropped = $derived(backgroundFromConfig(view) !== null && !caps.supportsBackground);
  const evidence = $derived(capabilitiesFor(provider, mode).evidence);

  const REASON_KEY: Record<IgnoreReason, MessageKey> = {
    unsupported: 'glossary.reason.unsupported',
    missing_translation: 'glossary.reason.missing_translation',
    over_limit: 'glossary.reason.over_limit',
  };
</script>

<section class="proj" aria-labelledby="proj-title" data-testid="glossary-projection">
  <h3 id="proj-title" class="proj-title">{t('glossary.proj.title')}</h3>
  <p class="proj-sub" data-testid="glossary-proj-summary">
    {#if caps.maxEntries === 0}
      {tf('glossary.proj.unsupported', { n: String(total) })}
    {:else}
      {tf('glossary.proj.summary', { kept: String(projection.entries.length), max: String(caps.maxEntries) })}
    {/if}
  </p>
  <p class="proj-hint" data-testid="glossary-proj-hint">
    <span>{t('glossary.proj.hint')}</span>
    {#if onNavigate}
      <button type="button" class="link" data-testid="glossary-fix-translation" onclick={() => onNavigate?.('settings/sub/terms')}>
        {t('glossary.proj.fix')} ›
      </button>
    {/if}
  </p>

  {#if projection.entries.length > 0}
    <div class="proj-scroll">
      <table class="proj-table">
        <thead>
          <tr>
            <th scope="col">{t('glossary.col.written')}</th>
            <th scope="col">{t('glossary.col.translation')}</th>
            <th scope="col">{t('glossary.col.misheard')}</th>
          </tr>
        </thead>
        <tbody>
          {#each projection.entries as e, i (i)}
            <tr data-testid="glossary-row-{i}">
              <td>{e.written}</td>
              <td>{e.translation}</td>
              <td>{e.misheard.length > 0 ? e.misheard.join('、') : '—'}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="bg" data-testid="glossary-background">
      <span class="bg-label">{t('glossary.col.background')}</span>
      {#if backgroundDropped}
        <span data-testid="glossary-background-unsupported">{t('glossary.proj.background_unsupported')}</span>
        <span class="badge" data-testid="glossary-background-source" data-evidence={evidence}>
          {t(evidenceKey(evidence) as MessageKey)}
        </span>
      {:else}
        {projection.background ?? '—'}
      {/if}
    </p>
  {:else}
    <p class="empty" data-testid="glossary-proj-empty">{t('glossary.proj.empty')}</p>
  {/if}

  {#if projection.ignored > 0}
    <div class="ignored" role="status" data-testid="glossary-ignored">
      <p class="ignored-title">
        {#if caps.maxEntries === 0}
          {t('glossary.proj.unsupported_title')}
        {:else if missingTranslation === projection.ignored}
          {tf('glossary.proj.missing_only', { n: String(projection.ignored) })}
        {:else}
          {tf('glossary.proj.overflow', { max: String(caps.maxEntries) })}
        {/if}
      </p>
      <ul class="ignored-list">
        {#each projection.ignoredWithReason as x, i (i)}
          <li data-testid="glossary-ignored-{i}">
            {x.entry.written} → {x.entry.translation || '—'}
            <span class="reason" data-testid="glossary-ignored-reason-{i}" data-reason={x.reason}>
              {t(REASON_KEY[x.reason])}
            </span>
          </li>
        {/each}
      </ul>
    </div>
  {/if}
</section>

<style>
  .proj {
    display: flex;
    flex-direction: column;
    gap: 6px;
    border-top: 1px solid var(--line);
    padding-top: 12px;
  }
  .proj-title {
    margin: 0;
    color: var(--ink);
    font-size: var(--fs-body, 13px);
    font-weight: 600;
  }
  .proj-sub,
  .empty {
    margin: 0;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .proj-hint {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 6px;
    margin: 0;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .link {
    padding: 0;
    border: none;
    background: none;
    color: var(--accent);
    font-size: inherit;
    cursor: pointer;
  }
  .link:hover {
    text-decoration: underline;
  }
  .reason {
    margin-left: 6px;
    color: var(--ink-2);
  }
  .proj-scroll {
    overflow-x: auto;
  }
  .proj-table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-small, 12px);
    color: var(--ink);
  }
  .proj-table th,
  .proj-table td {
    border-bottom: 1px solid var(--line);
    padding: 5px 8px;
    text-align: left;
  }
  .proj-table thead th {
    color: var(--ink-2);
    font-weight: 500;
  }
  .bg {
    margin: 0;
    color: var(--ink);
    font-size: var(--fs-small, 12px);
  }
  .bg-label {
    margin-right: 6px;
    color: var(--ink-2);
  }
  .badge {
    margin-left: 6px;
    padding: 0 6px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    color: var(--ink-2);
  }
  .badge[data-evidence='measured'] {
    border-color: var(--accent);
    color: var(--accent);
  }
  .ignored {
    padding: 8px 10px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: var(--surface-2);
  }
  .ignored-title {
    margin: 0;
    color: var(--ink);
    font-size: var(--fs-small, 12px);
  }
  .ignored-list {
    margin: 4px 0 0;
    padding-left: 18px;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
</style>
