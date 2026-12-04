<script lang="ts">
  import { onMount } from 'svelte';
  import { commands, type CloudUsageLine } from '$lib/bindings';
  import { t, tf } from '$lib/i18n';
  import { unwrap } from '$lib/ipc';

  // 票 17：云端方案用量（今日）。只显示真实计数，不参与预算、不拦截。
  // 无数据（未装配云端腿 / 今天没用云端）时显示空态，不伪造数值。
  let lines = $state<CloudUsageLine[]>([]);
  let failed = $state(false);

  function audioText(ms: number): string {
    const total = Math.max(0, Math.round(ms / 1000));
    const m = Math.floor(total / 60);
    const s = total % 60;
    return m > 0 ? tf('device.cloud_usage.audio_m_s', { m: String(m), s: String(s) }) : tf('device.cloud_usage.audio_s', { s: String(s) });
  }

  function tokensText(n: number): string {
    return tf('device.cloud_usage.tokens', { n: String(n) });
  }

  function modeName(mode: string | null): string {
    if (mode === 'translate') return t('history.scheme.mode.translate');
    if (mode === 'live') return t('history.scheme.mode.live');
    if (mode === 's2s') return t('history.scheme.mode.s2s');
    if (mode === 's2t') return t('history.scheme.mode.s2t');
    return '';
  }

  function providerName(p: string): string {
    if (p === 'gemini') return t('history.scheme.provider.gemini');
    if (p === 'doubao') return t('history.scheme.provider.doubao');
    return p;
  }

  onMount(() => {
    void (async () => {
      try {
        // 真实后端必为数组；测试壳的统一 invoke 替身返回 null —— 非数组按「读取失败」处理，
        // 不伪造空态也不让整页崩掉。
        const res = unwrap(await commands.cloudUsageGet('day'));
        if (Array.isArray(res)) lines = res;
        else failed = true;
      } catch {
        failed = true;
      }
    })();
  });
</script>

<section class="cloud-usage" data-testid="cloud-usage" aria-labelledby="cloud-usage-title">
  <h3 id="cloud-usage-title" class="sub-title">{t('device.cloud_usage.title')}</h3>
  {#if failed}
    <p class="line" role="status" data-testid="cloud-usage-failed">{t('device.cloud_usage.failed')}</p>
  {:else if lines.length === 0}
    <p class="line" data-testid="cloud-usage-empty">{t('device.cloud_usage.empty')}</p>
  {:else}
    <ul class="list">
      {#each lines as l (l.provider + ':' + (l.mode ?? ''))}
        <li class="row" data-testid="cloud-usage-row">
          <span class="who">
            {providerName(l.provider)}{#if l.mode}{` · ${modeName(l.mode)}`}{/if}
          </span>
          <span class="nums">
            {#if l.audio_ms > 0}<span data-testid="cloud-usage-audio">{audioText(l.audio_ms)}</span>{/if}
            {#if l.in_tokens > 0 || l.out_tokens > 0}
              <span data-testid="cloud-usage-tokens">{tokensText(l.in_tokens + l.out_tokens)}</span>
            {/if}
            <span data-testid="cloud-usage-calls">{tf('device.cloud_usage.calls', { n: String(l.calls) })}</span>
          </span>
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .cloud-usage {
    margin-top: 14px;
  }
  .sub-title {
    margin: 0 0 6px;
    font-size: 12px;
    font-weight: 600;
    color: var(--ink-2);
  }
  .line {
    margin: 0;
    font-size: 12px;
    color: var(--ink-2);
  }
  .list {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .row {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 12px;
    padding: 3px 0;
    font-size: 12px;
    color: var(--ink-2);
  }
  .who {
    min-width: 0;
  }
  .nums {
    display: flex;
    gap: 10px;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
</style>
