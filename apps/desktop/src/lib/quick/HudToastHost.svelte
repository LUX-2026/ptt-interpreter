<script lang="ts">
  import { t } from '$lib/i18n';
  import type { ToastStore } from './toast.svelte';

  // 字幕窗（HUD 皮肤）的一行非模态反馈：状态栏下的一行，只用 --hud-* 令牌；主窗右下角兜底版是 ToastHost.svelte（N-826 拆分）。
  // 读屏：容器常驻 role=status/aria-live=polite，内容变化即播报；不抢焦点、无模态。
  let { toasts }: { toasts: ToastStore } = $props();
  const item = $derived(toasts.current);
</script>

<div class="host" role="status" aria-live="polite" aria-label={t('quick.toast.region')} data-testid="toast-host">
  {#if item}
    <div class="item" class:fading={toasts.fading} class:warn={item.tone !== 'info'} data-testid="toast" data-tone={item.tone}>
      <span class="text">{item.text}</span>
      {#each item.actions as a (a.label)}
        <button type="button" class="hud-btn" data-testid="toast-action" onclick={() => void a.run()}>{a.label}</button>
      {/each}
      {#if item.ttlMs <= 0}
        <button type="button" class="hud-btn" aria-label={t('quick.toast.close')} data-testid="toast-close" onclick={() => toasts.dismiss()}>×</button>
      {/if}
    </div>
  {/if}
</div>

<style>
  .host:empty {
    display: none;
  }
  .item {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 4px 10px;
    border-radius: var(--hud-r);
    background: var(--hud-fill);
    color: var(--hud-ink);
    font-size: var(--hud-fs);
    animation: toast-in 0.16s ease-out;
    transition: opacity 0.25s;
  }
  .item.warn {
    background: var(--hud-speak-soft);
  }
  .text {
    min-width: 0;
    flex: 1 1 auto;
  }
  .fading {
    opacity: 0;
  }
  @keyframes toast-in {
    from {
      opacity: 0;
    }
    to {
      opacity: 1;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .item {
      animation: none;
      transition: none;
    }
  }
</style>
