<script lang="ts">
  // 关运行前的字幕告知（WB-1，票 27）：本次运行字幕有内容且记录关着时，关运行会静默丢掉看过但没记录的字幕。
  // 就地一行事实 + 「关运行 / 取消」，不换层（首页运行组、面板运行组共用）。
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';

  let { onConfirm, onCancel }: { onConfirm: () => void; onCancel: () => void } = $props();
</script>

<div class="notice" role="alertdialog" aria-label={t('home.run.notice_aria')} data-testid="run-off-confirm">
  <p class="line" data-testid="run-off-subtitle">{t('home.run.subtitle_notice')}</p>
  <div class="actions">
    <Button type="button" size="sm" variant="secondary" data-testid="run-off-cancel" onclick={onCancel}>
      {t('home.run.cancel')}
    </Button>
    <Button type="button" size="sm" variant="secondary" data-testid="run-off-confirm-off" onclick={onConfirm}>
      {t('home.run.confirm_off')}
    </Button>
  </div>
</div>

<style>
  .notice {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 0 0;
  }

  .line {
    margin: 0;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }

</style>
