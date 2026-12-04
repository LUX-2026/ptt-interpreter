<script lang="ts">
  import { t } from '$lib/i18n';

  // 连续几句语种对不上时的一句提示（不自动切换）。是否显示由调用方用 LangGuard.observe 的结果决定。
  let {
    visible = false,
    swap = false,
    onSwap,
    onOpenSettings,
    onDismiss,
  }: {
    visible?: boolean;
    /** 发言链路“这句已是对方语言（设置可能设反）”：提示改成“语言可能设反”并给 [互换]（N-200）。 */
    swap?: boolean;
    onSwap?: () => Promise<void> | void;
    onOpenSettings?: () => void;
    onDismiss?: () => void;
  } = $props();

  let swapFailed = $state(false);
  async function doSwap() {
    swapFailed = false;
    try {
      await onSwap?.();
    } catch {
      swapFailed = true;
    }
  }
</script>

{#if visible}
  <div role="status" class="flex flex-wrap items-center gap-2 rounded border p-2" style="border-color: var(--warn)" data-testid="lang-mismatch">
    <span>{swap ? t('lang.mismatch.swap_text') : t('lang.mismatch')}</span>
    {#if swap && onSwap}
      <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" data-testid="lang-mismatch-swap" onclick={doSwap}>{t('lang.mismatch.swap')}</button>
    {/if}
    {#if swapFailed}<span data-testid="lang-mismatch-swap-failed" style="color: var(--ink-2)">{t('lang.mismatch.swap_failed')}</span>{/if}
    {#if onOpenSettings}
      <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" data-testid="lang-mismatch-settings" onclick={() => onOpenSettings?.()}
        >{t('lang.mismatch.settings')}</button
      >
    {/if}
    <button type="button" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" data-testid="lang-mismatch-dismiss" onclick={() => onDismiss?.()}
      >{t('lang.mismatch.dismiss')}</button
    >
  </div>
{/if}
