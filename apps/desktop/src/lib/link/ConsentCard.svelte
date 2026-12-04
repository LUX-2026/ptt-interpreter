<script lang="ts">
  import { t, tf } from '$lib/i18n';
  import { providerLabel, type Provider } from './scheme';

  // 首次告知卡（批 D）：首页 / 面板选择处与设置页服务商行共用同一张卡。
  // - 待确认（选云端 / 换服务商）：确认前不写任何配置；`role=alertdialog`。
  // - 常驻（配置已是云端但未记账）：多一句「云端不会开始」，确认 = 补记账；`role=note`，不抢焦点。
  let {
    provider,
    testid,
    standing = false,
    showClone = false,
    cancelLabel = '',
    onConfirm,
    onCancel,
  }: {
    provider: Provider;
    testid: string;
    /** 配置已是云端但该服务商未同意（导入 / 旧配置）：常驻卡 + 多一句事实。 */
    standing?: boolean;
    /** 豆包会克隆说话人音色（s2s 且未选固定音色）：多一行事实。 */
    showClone?: boolean;
    /** 拒绝按钮文案；缺省「改用本地」。换服务商的待确认卡传「取消」（不改配置）。 */
    cancelLabel?: string;
    onConfirm: () => void;
    onCancel: () => void;
  } = $props();

  const name = $derived(providerLabel(provider));
  const title = $derived(tf('scheme.consent.title', { provider: name }));
</script>

<div
  class="consent"
  role={standing ? 'note' : 'alertdialog'}
  aria-label={title}
  data-testid={testid}
>
  <p class="consent-title">{title}</p>
  <p class="consent-body">{tf('scheme.consent.body', { provider: name })}</p>
  {#if standing}
    <p class="consent-body" data-testid={`${testid}-standing`}>{t('scheme.consent.standing')}</p>
  {/if}
  {#if showClone}
    <p class="consent-body" data-testid={`${testid}-voice`}>{t('scheme.consent.doubao_voice')}</p>
  {/if}
  <div class="consent-actions">
    <button type="button" class="act primary" data-testid={`${testid}-confirm`} onclick={onConfirm}>
      {t('scheme.consent.confirm')}
    </button>
    <button type="button" class="act secondary" data-testid={`${testid}-cancel`} onclick={onCancel}>
      {cancelLabel || t('scheme.consent.cancel')}
    </button>
  </div>
</div>

<style>
  .consent {
    padding: 8px 10px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: var(--surface-2);
  }
  .consent-title {
    margin: 0;
    color: var(--ink);
    font-size: var(--fs-body, 13px);
    font-weight: 600;
  }
  .consent-body {
    margin: 4px 0 0;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .consent-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
  }
  .act {
    padding: 0 10px;
    border-radius: var(--radius);
    font: inherit;
    font-size: var(--fs-small, 12px);
    cursor: pointer;
  }
  /* 固定高度（主 32 / 次 24）：文案长短不改变卡片高度。 */
  .act.primary {
    height: 32px;
    border: 0;
    background: var(--accent-primary);
    color: var(--on-accent-primary);
  }
  .act.secondary {
    height: 24px;
    border: 1px solid var(--line-strong);
    background: transparent;
    color: var(--ink);
  }
  .act:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
</style>
