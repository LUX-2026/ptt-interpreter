<script lang="ts">
  // 会前自检卡（U8 15b）：一屏红黄绿，红/黄项一个按钮直达修复；“对方能否听到你”用回环自测（真放一段提示音）。
  import { onMount } from 'svelte';
  import type { PreflightLoopback, PreflightReport } from '$lib/bindings';
  import Button from '$lib/components/Button.svelte';
  import Card from '$lib/components/Card.svelte';
  import { t } from '$lib/i18n';
  import { fixLabel, itemText, itemTitle, LEVEL_VIEW, levelOf, loopbackText } from './model';
  import { realPreflightServices, type PreflightServices } from './services';

  let { services = realPreflightServices }: { services?: PreflightServices } = $props();

  let report = $state<PreflightReport | null>(null);
  let busy = $state(false);
  let failed = $state(false);
  let loop = $state<PreflightLoopback | null>(null);
  async function run() {
    busy = true;
    failed = false;
    try {
      const r = await services.run();
      report = r;
      failed = r === null;
    } catch {
      failed = true;
    } finally {
      busy = false;
    }
  }

  async function runLoopback() {
    busy = true;
    try {
      loop = await services.loopback(true);
    } catch {
      loop = null;
    }
    busy = false;
    await run();
  }

  async function doFix(i: { fix?: { kind: string; arg?: string | null } | null }) {
    if (!i.fix) return;
    if (i.fix.kind === 'run_loopback') return runLoopback();
    const again = await services.fix({ kind: i.fix.kind, arg: i.fix.arg ?? null });
    if (again) await run();
  }

  onMount(() => void run());

  const overallTone = $derived(report?.overall === 'bad' ? 'bad' : report?.overall === 'warn' ? 'warn' : 'ok');
</script>

<Card title={t('preflight.title')} description={t('preflight.desc')} data-testid="preflight-card">
  {#snippet actions()}
    <Button size="sm" loading={busy} onclick={run} data-testid="preflight-rerun">{t('preflight.rerun')}</Button>
  {/snippet}

  {#if failed}
    <p class="m-0 text-body" aria-live="polite" data-testid="preflight-failed">{t('preflight.failed')}</p>
  {:else if !report}
    <p class="m-0 text-body text-[var(--ink-2)]" aria-live="polite">{t('preflight.running')}</p>
  {:else}
    <p class="m-0 mb-2 text-body font-medium" data-testid="preflight-overall" data-overall={report.overall} style:color={`var(--${overallTone})`}>
      {t(`preflight.overall.${report.overall}` as 'preflight.overall.ok')}
    </p>
    <ul class="m-0 flex list-none flex-col gap-1.5 p-0">
      {#each report.items as i (i.id)}
        {@const v = LEVEL_VIEW[levelOf(i)]}
        <li class="flex flex-wrap items-center gap-2 text-body" data-testid={`pf-${i.id}`} data-level={i.level}>
          <span class="w-4 text-center font-mono" style:color={v.tone === 'neutral' ? 'var(--ink-2)' : `var(--${v.tone})`} aria-hidden="true">{v.glyph}</span>
          <span class="font-medium">{itemTitle(i)}</span>
          <span class="text-[var(--ink-2)]">{itemText(i)}</span>
          {#if i.fix && i.fix.kind !== 'hint' && i.level !== 'ok'}
            <Button size="sm" onclick={() => doFix(i)} data-testid={`pf-fix-${i.id}`}>{fixLabel(i.fix.kind)}</Button>
          {:else if i.id === 'meeting_app' && i.fix?.kind === 'copy'}
            <Button size="sm" onclick={() => doFix(i)} data-testid="pf-fix-meeting_app">{fixLabel('copy')}</Button>
          {/if}
        </li>
      {/each}
    </ul>
    {#if loop}
      <p class="m-0 mt-2 text-small text-[var(--ink-2)]" data-testid="preflight-loopback-result" aria-live="polite">{loopbackText(loop)}</p>
    {/if}
    <p class="m-0 mt-2 text-small text-[var(--ink-3)]">{t('preflight.limits')}</p>
  {/if}
</Card>
