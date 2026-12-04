<script lang="ts">
  // 一直说停止原因（票 06，2026-12-03）：降级/失败/半句丢弃时固定区给一行事实 + 「重新开一直说」，
  // 不再出现“停了但什么都没有”。只在模式仍是「一直说」时显示；切模式后自动隐藏（模式本身已说明状态）。
  import { onMount } from 'svelte';
  import { t } from '$lib/i18n';
  import type { QuickController } from '$lib/quick/controller.svelte';
  import {
    liveStoppedStep,
    tauriLiveStoppedFeed,
    type LiveStoppedFeed,
    type LiveStoppedKind,
  } from './liveStopped';

  let {
    controller,
    feed = tauriLiveStoppedFeed,
  }: { controller: QuickController; feed?: LiveStoppedFeed } = $props();

  let kind = $state<LiveStoppedKind | null>(null);
  const mode = $derived(controller.state.tray?.speak_mode ?? 'off');
  const visible = $derived(kind !== null && mode === 'auto');
  const fact = $derived(
    kind === 'fallback'
      ? t('overlay.live_stopped.fallback')
      : kind === 'failed'
        ? t('overlay.live_stopped.failed')
        : t('overlay.live_stopped.half'),
  );
  const hint = $derived(kind === 'fallback' ? t('overlay.live_stopped.fallback_hint') : null);

  // 切离一直说后旧模式的停止原因不再成立（再次点一直说会重新开；不能拿旧事实冒充当前状态）。
  $effect(() => {
    if (mode !== 'auto') kind = null;
  });

  onMount(() => {
    let off: (() => void) | null = null;
    let alive = true;
    void feed
      .listen((state) => {
        kind = liveStoppedStep(kind, state);
      })
      .then((u) => {
        if (alive) off = u;
        else u();
      })
      .catch(() => {});
    return () => {
      alive = false;
      off?.();
    };
  });
</script>

{#if visible}
  <div class="row" data-testid="live-stopped" data-kind={kind} role="status">
    <span class="text">
      {fact}
      {#if hint}<span class="hint">{hint}</span>{/if}
    </span>
    <button
      type="button"
      class="act"
      data-testid="live-stopped-reopen"
      onclick={() => void controller.run('cmd.speak_mode.auto')}>{t('overlay.live_stopped.reopen')}</button
    >
  </div>
{/if}

<style>
  .row {
    flex: none;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 4px 10px;
    border-radius: var(--hud-r);
    background: var(--hud-warn-soft);
    color: var(--hud-ink);
    font-size: var(--hud-fs);
  }
  .text {
    flex: 1 1 auto;
    min-width: 0;
  }
  .hint {
    margin-left: var(--space-2);
  }
  .act {
    flex: none;
    min-height: 0;
    height: 24px;
    padding: 0 10px;
    border: 1px solid var(--hud-line-strong);
    border-radius: var(--hud-r-sm);
    background: transparent !important;
    color: var(--hud-ink);
    font-size: var(--hud-fs);
    cursor: pointer;
  }
  .act:hover {
    background: var(--hud-hover) !important;
  }
  .act:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
</style>
