<script lang="ts">
  // 统一退出确认块（P-03/P-04，票 27）：四路退出共用；失败态就地替换（WD-7）。
  // 文案与结构按 L3-08 / 主窗口 §1.6：一句问题 + 数据去向 + 退出 / 先留着；字幕告知只在 WB-1 时追加。
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import {
    quitDestinationKeys,
    quitQuestionKey,
    type QuitFlow,
  } from './quit.svelte';

  let { flow }: { flow: QuitFlow } = $props();

  let confirmEl: HTMLDivElement | undefined = $state();
  const focusButton = (id: 'quit-stay' | 'quit-retry') =>
    confirmEl?.querySelector<HTMLButtonElement>(`[data-testid="${id}"]`)?.focus();

  const reasons = $derived(flow.decision?.reasons ?? []);
  const destinations = $derived(quitDestinationKeys(reasons));

  // 默认焦点在「先留着」，不能让回车直接退出（L3-08）。
  $effect(() => {
    if (flow.phase === 'confirm') focusButton('quit-stay');
    if (flow.phase === 'failed') focusButton('quit-retry');
  });

  function onKeydown(e: KeyboardEvent): void {
    if (e.key === 'Escape' && flow.phase === 'confirm') {
      e.preventDefault();
      flow.cancel();
    }
  }
</script>

<svelte:window on:keydown={onKeydown} />

{#if flow.open}
  <!-- 点确认块外 = 取消退出（L3-08 出口）。 -->
  <div
    class="overlay"
    role="presentation"
    onclick={(e) => {
      if (e.target === e.currentTarget && flow.phase === 'confirm') flow.cancel();
    }}
  >
    <div
      bind:this={confirmEl}
      class="confirm"
      role="dialog"
      aria-modal="true"
      aria-label={t('quit.aria')}
      data-testid="quit-confirm"
      data-phase={flow.phase}
    >
      {#if flow.phase === 'failed'}
        <p class="title" data-testid="quit-failed">{t('quit.failed.title')}</p>
        <p class="line consequence" data-testid="quit-failed-consequence">
          {t('quit.failed.consequence')}
        </p>
        <div class="actions">
          <Button
            type="button"
            size="sm"
            variant="secondary"
            data-testid="quit-retry"
            disabled={flow.busy}
            onclick={() => void flow.retry()}
          >
            {t('quit.btn.retry')}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="danger-solid"
            data-testid="quit-force"
            disabled={flow.busy}
            onclick={() => void flow.forceQuit()}
          >
            {t('quit.btn.force')}
          </Button>
        </div>
      {:else}
        <p class="title" data-testid="quit-question">{t(quitQuestionKey(reasons))}</p>
        {#each destinations as key (key)}
          <p class="line" data-testid="quit-dest">{t(key)}</p>
        {/each}
        {#if flow.decision?.subtitle_notice}
          <p class="line subtitle" data-testid="quit-subtitle">{t('quit.subtitle')}</p>
        {/if}
        <div class="actions">
          <Button
            type="button"
            size="sm"
            variant="danger-solid"
            data-testid="quit-quit"
            disabled={flow.busy}
            onclick={() => void flow.confirm()}
          >
            {t('quit.btn.quit')}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="secondary"
            data-testid="quit-stay"
            disabled={flow.busy}
            onclick={() => flow.cancel()}
          >
            {t('quit.btn.stay')}
          </Button>
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  .overlay {
    position: fixed;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--overlay-bg);
    z-index: 50;
  }

  .confirm {
    box-sizing: border-box;
    width: 320px;
    padding: 16px;
    background: var(--surface);
    color: var(--ink);
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
  }

  .title {
    margin: 0 0 8px;
    font-size: var(--fs-body);
    font-weight: 600;
  }

  .line {
    margin: 0 0 6px;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }

  .consequence {
    color: var(--ink);
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 12px;
  }

</style>
