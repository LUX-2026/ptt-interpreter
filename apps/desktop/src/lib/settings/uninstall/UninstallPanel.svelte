<script lang="ts">
  import { onMount } from 'svelte';
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import { friendlyMessage } from '$lib/privacy/logic';
  import type { DataFlowReport } from '$lib/privacy/types';
  import UninstallPage from './UninstallPage.svelte';
  import { realUninstallServices, type UninstallServices } from './services';
  import type { UninstallPlanItem } from './types';

  // 「卸载与清理」的接线层：读可删项与大小（只读）→ 页面；执行与清除数据都经页面的二次确认。
  // 数据流向（“数据发往哪里”）读 get_data_flow，读不到不影响卸载。
  let { services = realUninstallServices }: { services?: UninstallServices } = $props();

  let plan = $state<UninstallPlanItem[]>([]);
  let report = $state<DataFlowReport | null>(null);
  let reportFailed = $state(false);
  let loading = $state(true);
  let failure = $state<string | null>(null);

  async function loadReport() {
    reportFailed = false;
    try {
      report = await services.dataFlow();
    } catch {
      report = null;
      reportFailed = true;
    }
  }

  async function load() {
    failure = null;
    loading = true;
    try {
      plan = await services.plan();
    } catch (e) {
      failure = friendlyMessage(e);
    } finally {
      loading = false;
    }
    await loadReport();
  }

  // 执行后重读一次大小，页面上的数字与磁盘一致。
  async function run(items: Parameters<UninstallServices['run']>[0], confirmText: string) {
    const r = await services.run(items, confirmText);
    void services.plan().then((p) => (plan = p)).catch(() => {});
    return r;
  }

  // 清除数据成功后同样重读大小（清了历史/音色，页面上的数字不能是旧的）。
  async function erase(items: Parameters<UninstallServices['erase']>[0], word: string) {
    const r = await services.erase(items, word);
    void services.plan().then((p) => (plan = p)).catch(() => {});
    return r;
  }

  onMount(load);
</script>

{#if loading}
  <p data-testid="uninstall-loading" style="color: var(--ink-2)">{t('settings.uninstall.loading')}</p>
{:else if failure}
  <div role="alert" data-testid="uninstall-load-failed" style="color: var(--bad)">
    <p>{failure}</p>
    <Button size="sm" onclick={load}>{t('common.retry')}</Button>
  </div>
{:else}
  <UninstallPage {plan} {report} {reportFailed} onRetryReport={loadReport} onRun={run} onErase={erase} />
{/if}
