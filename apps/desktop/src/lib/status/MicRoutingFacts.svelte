<script lang="ts">
  // 设备状态页「谁在用麦克风」只读卡（v1 卡 05，主窗口 §2.13）。
  // 只报应用此刻打开的输入设备；无动作、无状态迁移；不写「已接通」，不断言对方听得见。
  import { t } from '$lib/i18n';
  import type { MicRoutingFactsDto } from '$lib/bindings';
  import { deriveMicRoutes } from './micRouting';

  let { facts = null }: { facts?: MicRoutingFactsDto | null } = $props();
  const view = $derived(deriveMicRoutes(facts));
</script>

<section class="mic-routes" data-testid="mic-routes" aria-labelledby="mic-routes-title">
  <div class="head">
    <h2 id="mic-routes-title" class="title">{t('device.mic_routes.title')}</h2>
  </div>

  {#if view.kind === 'rows'}
    <ul class="rows">
      {#each view.rows as row (row.key)}
        <li class="route-row" data-testid="mic-route" data-state={row.state}>{row.text}</li>
      {/each}
    </ul>
  {:else if view.kind === 'loading'}
    <p class="note" data-testid="mic-routes-note">{t('device.mic_routes.loading')}</p>
  {:else}
    <p class="note" data-testid="mic-routes-note" data-kind={view.kind}>{view.note}</p>
  {/if}
</section>

<style>
  .mic-routes {
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    background: var(--surface);
    padding: 12px 16px;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    min-height: 34px;
  }
  .title {
    margin: 0;
    font-size: var(--fs-title-sm, 15px);
    font-weight: 600;
    color: var(--ink);
  }
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .route-row {
    padding: 7px 0;
    border-top: 1px solid var(--line);
    font-size: var(--fs-body, 13px);
    line-height: 1.5;
    color: var(--ink);
  }
  .note {
    margin: 4px 0 0;
    font-size: var(--fs-small, 12px);
    line-height: 1.5;
    color: var(--ink-2);
  }
</style>
