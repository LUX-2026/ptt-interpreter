<script lang="ts">
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import InlineConfirm from '$lib/components/InlineConfirm.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import SettingGroup from '../../SettingGroup.svelte';
  import SettingRow from '../../SettingRow.svelte';
  import BackupPanel from '../../BackupPanel.svelte';
  import { getPath } from '../../logic';
  import { realSettingsServices } from '../../services';
  import type { QuickController } from '$lib/quick/controller.svelte';
  import type { ConfigView, ImportOutcome, PatchFn } from '../../types';

  // 高级设置·通用（票 24）：会议中保持唤醒、重新运行首次引导、备份与恢复。
  // 「重新运行引导」与菜单/托盘同一实现：quick_run 的 `cmd.window.wizard`（打开引导窗口并按已保存步骤续走）。
  // 备份与恢复由 BackupPanel 承载（导出不含密钥 / 导入失败逐条列原因 / 恢复推荐二次确认），
  // 后端经 app 层 config_export / config_import / restore_recommended 接线，成功后把新配置交回外壳。
  let {
    view = null,
    ready = false,
    patch,
    controller = undefined,
    onConfig = undefined,
    backup = realSettingsServices,
  }: {
    view?: ConfigView | null;
    ready?: boolean;
    patch: PatchFn;
    controller?: QuickController;
    /** 导入/恢复成功后把新配置交给外层（设置页与主窗口同步刷新）。 */
    onConfig?: (config: ConfigView) => void;
    backup?: {
      exportConfig(): Promise<string>;
      importConfig(text: string): Promise<ImportOutcome>;
      restore(): Promise<ConfigView>;
    };
  } = $props();

  const disabled = $derived(!ready);
  let rerunning = $state(false);
  let rerunDone = $state(false);
  let rerunFailed = $state(false);
  let doneTimer: ReturnType<typeof setTimeout> | undefined;

  async function rerunWizard() {
    if (!controller || rerunning) return;
    rerunning = true;
    rerunDone = false;
    rerunFailed = false;
    try {
      const res = await controller.run('cmd.window.wizard');
      if (res?.ok) {
        rerunDone = true;
        clearTimeout(doneTimer);
        doneTimer = setTimeout(() => (rerunDone = false), 3000);
      } else {
        // 票 08：失败不冒充成功——把「没打开」说清楚，主按钮本身就是重试入口。
        rerunFailed = true;
      }
    } catch {
      rerunFailed = true;
    } finally {
      rerunning = false;
    }
  }

  let resetOpen = $state(false);
  let resetting = $state(false);

  /** 重置引导（P2-7）：显式清空 `onboarding` 进度后再打开向导；语言方向随重置回到自动识别，翻译服务配置不动。 */
  async function resetWizard() {
    if (!controller || resetting) return;
    resetting = true;
    try {
      // 重新引导必须同时清流程层 guided 与地基层 pending，否则下次启动不会自动打开向导（spec §6.10）。
      const saved = await patch('onboarding', { step: 1, done: false, guided: false, pending: [], done_steps: [], later_steps: [] }, 'set-adv-general-onboard');
      if (saved === false) return;
      // 重置按新装口径回到「自动识别」；只写 per_sentence，peer 保持真实语言码。
      const langSaved = await patch('lang', { per_sentence: true }, 'set-adv-general-onboard');
      if (langSaved === false) return;
      resetOpen = false;
      const res = await controller.run('cmd.window.wizard');
      if (res?.ok) {
        resetting = false;
        rerunDone = true;
        clearTimeout(doneTimer);
        doneTimer = setTimeout(() => (rerunDone = false), 3000);
      }
    } finally {
      resetting = false;
    }
  }
</script>

<div class="flex flex-col gap-6" data-testid="general-section">
  <SettingGroup>
    <SettingRow
      title={t('settings.adv.sleep.row')}
      description={t('settings.adv.sleep.short')}
      help={t('settings.adv.sleep.desc')}
      testid="set-adv-general-sleep"
      path="power.prevent_idle_sleep"
    >
      <Switch
        label={t('settings.adv.sleep.row')}
        checked={getPath(view, 'power.prevent_idle_sleep') !== false}
        controlled
        disabled={disabled}
        data-testid="set-adv-general-sleep-switch"
        onchange={(v) => void patch('power.prevent_idle_sleep', v, 'set-adv-general-sleep')}
      />
    </SettingRow>
    <SettingRow title={t('settings.adv.onboard.title')} description={t('settings.adv.onboard.desc')} testid="set-adv-general-onboard">
      <Button
        size="sm"
        variant="ghost"
        data-testid="set-adv-general-onboard-btn"
        disabled={disabled || !controller || rerunning}
        loading={rerunning}
        onclick={() => void rerunWizard()}>{t('settings.adv.onboard.replay')}</Button
      >
      <Button
        size="sm"
        variant="ghost"
        data-testid="set-adv-general-onboard-reset"
        disabled={disabled || !controller || resetting}
        loading={resetting}
        onclick={() => (resetOpen = true)}>{t('settings.adv.onboard.reset')}</Button
      >
      {#if resetOpen}
        <InlineConfirm
          prompt={t('settings.adv.onboard.reset_prompt')}
          confirmLabel={t('settings.adv.onboard.reset_confirm')}
          cancelLabel={t('common.cancel')}
          danger
          onconfirm={() => void resetWizard()}
          oncancel={() => (resetOpen = false)}
        />
      {/if}
      {#if !controller}
        <span class="text-small" style="color: var(--ink-2)" data-testid="set-adv-general-onboard-hint">{t('settings.adv.onboard.no_ctl')}</span>
      {/if}
      {#if rerunDone}
        <span class="text-small" style="color: var(--ink-2)" role="status" data-testid="set-adv-general-onboard-done">{t('settings.adv.onboard.done')}</span>
      {:else if rerunFailed}
        <span class="text-small" style="color: var(--bad)" role="alert" data-testid="set-adv-general-onboard-failed">{t('settings.adv.onboard.failed')}</span>
      {/if}
    </SettingRow>
  </SettingGroup>

  <BackupPanel
    onExport={backup.exportConfig}
    onImport={backup.importConfig}
    onRestore={backup.restore}
    {onConfig}
    disabled={disabled}
  />
</div>
