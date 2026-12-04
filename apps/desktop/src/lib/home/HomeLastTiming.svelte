<script lang="ts">
  import { onMount } from 'svelte';
  import { events } from '$lib/bindings';
  import { t, tf } from '$lib/i18n';
  import { foldStage, fmtSec, totalOf, type StageEvt, type UttTiming } from './timing';

  // 首页折叠「最近一句」（02 §3.2 P2〔V1-152〕）：识别 · 翻译 · 合成 · 合计，数据取自 `pipeline_stage` 事件；没有数据时整块不出现。
  let { listen = (cb: (e: StageEvt) => void) => events.pipelineStage.listen((ev) => cb(ev.payload.data)) }: { listen?: (cb: (e: StageEvt) => void) => Promise<() => void> } = $props();

  let last = $state<UttTiming | null>(null);
  const total = $derived(last ? totalOf(last) : null);

  onMount(() => {
    let alive = true;
    let off: (() => void) | undefined;
    void listen((e) => (last = foldStage(last, e)))
      .then((u) => (alive ? (off = u) : u()))
      .catch(() => {});
    return () => {
      alive = false;
      off?.();
    };
  });
</script>

{#if last && total !== null}
  <details class="rounded-[var(--radius)] border border-[var(--line)] px-4 py-2" data-testid="home-last">
    <summary class="cursor-pointer text-body font-medium">{t('home.last.title')}</summary>
    <p class="m-0 mt-2 text-small text-[var(--ink-2)]" data-testid="home-last-value">
      {tf('home.last.value', { asr: fmtSec(last.asr), tr: fmtSec(last.translate), tts: fmtSec(last.tts), total: fmtSec(total) })}
    </p>
  </details>
{/if}
