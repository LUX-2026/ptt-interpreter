<script lang="ts">
  import { t } from '$lib/i18n';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';

  // 首页常驻横幅：向导完成但 AI 仍未配置时显示，配好后消失（显示条件见 logic.showSetupAiBanner）。
  // 挂载点：主窗口会议页（MainWindow 的 loadSetup 注入流程层 `onboarding.guided` 与 AI 是否已配好；未接线不显示）。
  let { visible, onGo }: { visible: boolean; onGo: () => void } = $props();
</script>

{#if visible}
  <Alert tone="warn" role="status" data-testid="setup-ai-banner">
    <span class="font-medium">{t('wizard.banner.setup_ai')}</span>
    {#snippet actions()}
      <Button variant="primary" size="sm" onclick={onGo}>{t('wizard.banner.setup_ai.action')}</Button>
    {/snippet}
  </Alert>
{/if}
