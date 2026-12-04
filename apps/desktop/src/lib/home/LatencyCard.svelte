<script lang="ts">
  // 本场延迟（v2 卡 16）：诊断页实时显示当前方案的三个延迟 + 重连/降级计数。
  // 数字全部来自真实链路写进日志的 ms（口径 spec/testing.md §三方方案评测与实时延迟指标）；
  // 样本不足显示「—」，不补 0、不跨会话拼数据。
  import { onDestroy, onMount } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { commands, type DiagMetricsDto, type LatencyStatDto } from '$lib/bindings';

  let metrics = $state<DiagMetricsDto | null>(null);

  const empty: LatencyStatDto = { p50_ms: null, p95_ms: null, n: 0, last_ms: null };

  const tiles = $derived([
    { key: 'first_text', label: t('home.latency.first_text'), stat: metrics?.first_text ?? empty },
    { key: 'first_translated', label: t('home.latency.first_translated'), stat: metrics?.first_translated ?? empty },
    { key: 'first_audio', label: t('home.latency.first_audio'), stat: metrics?.first_audio ?? empty },
  ]);

  function fmt(ms: number | null): string {
    if (ms == null) return '—';
    if (ms < 1000) return `${ms} ms`;
    return `${(ms / 1000).toFixed(2)} s`;
  }

  async function refresh(): Promise<void> {
    if (typeof document !== 'undefined' && document.visibilityState === 'hidden') return;
    try {
      const r = await commands.diagMetrics();
      // 读取失败静默保持上一次显示（主窗口 §2.12），不弹错。
      if (r.status === 'ok') metrics = r.data;
    } catch {
      // 同上：诊断信息不影响任何功能。
    }
  }

  let timer: ReturnType<typeof setInterval> | undefined;
  onMount(() => {
    void refresh();
    timer = setInterval(() => void refresh(), 2000);
  });
  onDestroy(() => {
    if (timer) clearInterval(timer);
  });
</script>

<section class="latency" data-testid="latency-card" aria-labelledby="latency-title">
  <div class="head">
    <h2 id="latency-title" class="title">{t('home.latency.title')}</h2>
    <span class="scope">{t('home.latency.scope')}</span>
  </div>
  <div class="tiles">
    {#each tiles as tile (tile.key)}
      <div class="tile" data-testid={`latency-${tile.key}`}>
        <span class="name">{tile.label}</span>
        <span class="value" class:empty={tile.stat.p50_ms == null}>{fmt(tile.stat.p50_ms)}</span>
        <span class="sub">
          {#if tile.stat.p50_ms == null}
            {t('home.latency.few')}
          {:else}
            {tf('home.latency.p95', { ms: fmt(tile.stat.p95_ms), n: String(tile.stat.n) })}
          {/if}
        </span>
      </div>
    {/each}
  </div>
  <div class="counters">
    <span class="counter">{t('home.latency.reconnect')}<b>{metrics?.reconnects ?? 0}</b></span>
    <span class="counter">{t('home.latency.degrade')}<b>{metrics?.degrades ?? 0}</b></span>
  </div>
</section>

<style>
  .latency {
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    background: var(--surface);
    padding: 12px 16px;
  }
  .head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 12px;
    min-height: 28px;
  }
  .title {
    margin: 0;
    font-size: var(--fs-title-sm, 15px);
    font-weight: 600;
    color: var(--ink);
  }
  .scope {
    font-size: var(--fs-small, 12px);
    color: var(--ink-3);
  }
  .tiles {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px;
    margin-top: 8px;
  }
  .tile {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 8px 10px;
    border: 1px solid var(--line);
    border-radius: var(--radius-md);
    background: var(--surface-2);
    min-width: 0;
  }
  .name {
    font-size: var(--fs-small, 12px);
    color: var(--ink-2);
  }
  .value {
    font-size: 22px;
    line-height: 1.2;
    font-weight: 600;
    color: var(--ink);
    font-variant-numeric: tabular-nums;
  }
  .value.empty {
    color: var(--ink-3);
    font-weight: 400;
  }
  .sub {
    font-size: var(--fs-small, 12px);
    color: var(--ink-3);
    font-variant-numeric: tabular-nums;
  }
  .counters {
    display: flex;
    gap: 16px;
    margin-top: 8px;
    font-size: var(--fs-small, 12px);
    color: var(--ink-3);
  }
  .counter {
    display: inline-flex;
    align-items: baseline;
    gap: 6px;
  }
  .counter b {
    color: var(--ink-2);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
</style>
