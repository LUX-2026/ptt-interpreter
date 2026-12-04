<script lang="ts">
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import { t } from '$lib/i18n';
  import type { ToastStore } from './toast.svelte';

  // 一行非模态反馈的显示层（主窗皮肤）：主窗口右下角兜底（字幕窗不可见时，后端反馈也能被看到），沿用 Alert 令牌。
  // 字幕窗（HUD）版是 HudToastHost.svelte（N-826 拆分，两侧皮肤互不引用）；`variant` 仅为兼容既有调用（恒为 main）。
  // 读屏：容器常驻 role=status/aria-live=polite，内容变化即播报；不抢焦点、无模态。
  let { toasts }: { toasts: ToastStore; variant?: 'main' } = $props();
  const item = $derived(toasts.current);
</script>

<div class="main-host" role="status" aria-live="polite" aria-label={t('quick.toast.region')} data-testid="toast-host">
  {#if item}
    <div class="main-item" class:fading={toasts.fading} data-testid="toast" data-tone={item.tone}>
      <Alert tone={item.tone === 'error' ? 'bad' : item.tone === 'warn' ? 'warn' : 'info'} role="none">
        {item.text}
        {#snippet actions()}
          {#each item.actions as a (a.label)}
            <Button size="sm" variant="secondary" data-testid="toast-action" onclick={() => void a.run()}>{a.label}</Button>
          {/each}
          <Button size="sm" variant="ghost" aria-label={t('quick.toast.close')} data-testid="toast-close" onclick={() => toasts.dismiss()}>×</Button>
        {/snippet}
      </Alert>
    </div>
  {/if}
</div>

<style>
  .main-host {
    position: fixed;
    right: 20px;
    /* 让出主窗口吸底页脚（64px，StickyFooter）：toast 不盖住 [一键全停]/静音开关 */
    bottom: 76px;
    z-index: 50;
    max-width: min(440px, calc(100vw - 40px));
    pointer-events: none;
  }
  .main-item {
    pointer-events: auto;
    box-shadow: var(--shadow-float);
    border-radius: var(--radius);
    background: var(--surface);
    animation: toast-in 0.16s ease-out;
    transition: opacity 0.25s;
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
    .main-item {
      animation: none;
      transition: none;
    }
  }
</style>
