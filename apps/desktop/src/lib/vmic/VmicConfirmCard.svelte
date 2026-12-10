<script lang="ts">
  // 首次发言的一次性确认卡（验收 27/34）：设备可用且未确认时出现；
  // 用户点「知道了」写 `devices.virtual_mic_ack=true`，以后不再出现。
  import { onDestroy, onMount, tick } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';

  let {
    name,
    busy = false,
    onAcknowledge,
    onDismiss = undefined,
  }: {
    name: string;
    busy?: boolean;
    onAcknowledge: () => void;
    /** 可关闭：键盘 Esc 或「以后再说」；不写 ack，下次还会提醒。 */
    onDismiss?: () => void;
  } = $props();

  let card = $state<HTMLElement | null>(null);
  /** 卡片自动接管焦点；关闭后把焦点还给它出现前的控件。 */
  let previousFocus: HTMLElement | null = null;

  function restoreFocus(): void {
    const target = previousFocus;
    void tick().then(() => {
      const fallback =
        (document.getElementById('page-title') as HTMLElement | null) ??
        (document.querySelector('[data-testid="vmic-state-row"]') as HTMLElement | null) ??
        (document.querySelector('[data-testid="panel-speak-mode"]') as HTMLElement | null) ??
        (document.getElementById('wiz-title') as HTMLElement | null);
      const to = target?.isConnected && target !== document.body ? target : fallback;
      to?.focus?.();
    });
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape' && onDismiss) {
      e.stopPropagation();
      onDismiss();
    }
  }

  function acknowledge(): void {
    if (!busy) onAcknowledge();
  }

  function dismiss(): void {
    if (!busy) onDismiss?.();
  }

  onMount(() => {
    previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    queueMicrotask(() => card?.focus());
  });

  // 卡片移除时焦点还在卡片内或掉到 body；这时才归还，避免页面整体卸载时抢焦点。
  onDestroy(() => {
    const active = document.activeElement;
    if (active !== document.body && !card?.contains(active)) return;
    restoreFocus();
  });
</script>

<div
  class="card"
  role="dialog"
  aria-modal="false"
  aria-labelledby="vmic-confirm-title"
  aria-describedby="vmic-confirm-desc vmic-confirm-once"
  tabindex="-1"
  bind:this={card}
  onkeydown={onKeydown}
  data-testid="vmic-confirm-card"
>
  <p id="vmic-confirm-title" class="m-0 text-title-sm font-semibold">
    {tf('vmic.confirm.title', { name })}
  </p>
  <p id="vmic-confirm-desc" class="m-0 text-small" style="color: var(--ink-2)">
    {t('vmic.confirm.desc')}
  </p>
  <p id="vmic-confirm-once" class="sr-only">{t('vmic.confirm.once')}</p>
  <div class="flex flex-wrap gap-2">
    <Button size="sm" disabled={busy} onclick={acknowledge} data-testid="vmic-confirm-ok">
      {t('vmic.confirm.ok')}
    </Button>
    {#if onDismiss}
      <Button size="sm" variant="ghost" disabled={busy} onclick={dismiss} data-testid="vmic-confirm-later">
        {t('vmic.confirm.later')}
      </Button>
    {/if}
  </div>
</div>

<style>
  .card {
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
    max-width: 100%;
    padding: 12px 14px;
    border: 1px solid var(--accent);
    border-radius: var(--radius);
    background: var(--accent-soft);
    outline: none;
  }
  .card p {
    overflow-wrap: anywhere;
  }
  .card:focus-visible {
    box-shadow: 0 0 0 2px var(--accent);
  }
</style>
