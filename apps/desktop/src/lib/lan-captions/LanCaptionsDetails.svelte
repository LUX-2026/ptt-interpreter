<script lang="ts">
  // 已开启的就地展开区（见 `docs/design/DESIGN.md`）：状态、访问地址、二维码、复制链接。
  // 两处宿主共用同一份组件与同一份 flow；这里只渲染，不自己存开态或地址。
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import QrCode from './QrCode.svelte';
  import type { LanCaptionsFlow } from './flow.svelte';

  let {
    flow,
    showState = true,
    showAddress = true,
  }: {
    flow: LanCaptionsFlow;
    /** 面板已在行下单独写地址时，展开区只留二维码与复制。 */
    showState?: boolean;
    showAddress?: boolean;
  } = $props();
</script>

<div class="lan-details" data-testid="lan-details">
  {#if showState}
    <p class="lan-state" data-testid="lan-state">{t('lan.state.on')}</p>
  {/if}
  {#if showAddress && flow.address}
    <p class="lan-address" data-testid="lan-address">
      {t('lan.address')} <span class="lan-link">{flow.address}</span>
    </p>
  {/if}
  {#if flow.address}
    <QrCode value={flow.address} label={t('lan.qr')} />
  {/if}
  <div class="lan-actions">
    <Button
      size="sm"
      variant="ghost"
      data-testid="lan-copy"
      disabled={flow.busy}
      onclick={() => void flow.copy()}
    >
      {flow.copied === 'ok' ? t('common.copied') : t('lan.copy')}
    </Button>
  </div>
  {#if flow.copied === 'fail'}
    <p class="copy-failed" role="status" data-testid="lan-copy-failed">{t('lan.copy_failed')}</p>
  {/if}
</div>

<style>
  .lan-details {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 8px;
  }

  .lan-state {
    margin: 0;
    font-size: var(--fs-small);
    color: var(--ink-2);
  }

  .lan-address {
    margin: 0;
    font-size: var(--fs-small);
    color: var(--ink-2);
    overflow-wrap: anywhere;
  }

  .lan-link {
    color: var(--ink);
    user-select: text;
    word-break: break-all;
  }

  .lan-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  .copy-failed {
    margin: 0;
    font-size: var(--fs-small);
    color: var(--bad);
  }
</style>
