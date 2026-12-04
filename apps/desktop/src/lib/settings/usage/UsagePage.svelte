<script lang="ts">
  import { onMount } from 'svelte';
  import type { UsageLine, UsageRangeArg, UsageUpdateData } from '$lib/bindings';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import Card from '$lib/components/Card.svelte';
  import HelpTip from '$lib/components/HelpTip.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import { Input } from '$lib/components/ui/input';
  import Switch from '$lib/components/Switch.svelte';
  import { t, type MessageKey } from '$lib/i18n';
  import type { ConfigView } from '../types';
  import {
    ON_CAP_VALUES,
    PATH,
    RANGES,
    budgetRows,
    budgetText,
    formatCost,
    formatTokens,
    levelNotice,
    onCapValue,
    parseCap,
    showUsage,
    taskLabel,
    totals,
    type UsageServices,
  } from './logic';
  import { realUsageServices } from './services';

  // 设置→用量与预算（W-08）：按范围（本场/今天/本月）列出各任务/后端的令牌与估算金额；日/月预算进度与超限提示；
  // “会议页显示本场用量”开关（cost.show_usage）；清除统计。数据只在本机；金额是按价格表的估算，没有价格的后端显示“—”。
  // `budget=false`：只留用量明细（设置→翻译与语言里预算/超限/显示用量由 03 §1 C 分组的设置行负责，避免两套控件改同一批键）。
  let { services = realUsageServices, budget = true }: { services?: UsageServices; budget?: boolean } = $props();

  let config = $state<ConfigView | null>(null);
  let range = $state<UsageRangeArg>('session');
  let lines = $state<UsageLine[] | null>(null);
  // N-1180：读取中与「读失败」必须分开——`lines === null` 不再同时表示这两件事，
  // 否则真失败会永久停在「正在读取…」且没有出口。
  let loading = $state(true);
  // 这次 error 是否来自用量读取（决定是否给「重试」；改上限/清除失败的 error 不能重试读取）。
  let canRetry = $state(false);
  let snapshot = $state<UsageUpdateData | null>(null);
  let error = $state<string | null>(null);
  let confirmClear = $state(false);
  let notice = $state<string | null>(null);

  const sum = $derived(totals(lines ?? []));
  const budgets = $derived(budgetRows(config, snapshot));
  const warn = $derived(levelNotice(snapshot?.level));

  async function reload() {
    loading = true;
    try {
      lines = await services.usage(range);
      error = null;
      canRetry = false;
    } catch {
      lines = null;
      error = t('usage.load_failed');
      canRetry = true;
    } finally {
      loading = false;
    }
  }

  onMount(() => {
    void (async () => {
      try {
        config = await services.loadConfig();
      } catch {
        error = t('usage.load_failed');
        canRetry = false;
      }
      await reload();
    })();
    // 新用量到达：刷新预算进度，并重读当前范围的表（后端已落库）。
    return services.onUpdate((u) => {
      snapshot = u;
      void reload();
    });
  });

  async function pick(r: UsageRangeArg) {
    range = r;
    await reload();
  }

  async function save(path: string, value: unknown) {
    error = null;
    canRetry = false;
    try {
      config = await services.patch(path, value);
    } catch {
      error = t('usage.save_failed');
      canRetry = false;
      try {
        config = await services.loadConfig();
      } catch {
        /* 保持原值 */
      }
    }
  }

  function capInput(path: string, e: Event & { currentTarget: HTMLInputElement }) {
    const v = parseCap(e.currentTarget.value);
    if (v === undefined) {
      // 非法输入：回显盘上的值，不写配置。
      e.currentTarget.value = capText(path);
      error = t('usage.cap_invalid');
      canRetry = false;
      return;
    }
    void save(path, v);
  }

  function capText(path: string): string {
    const b = budgets.find((x) => (x.id === 'day') === (path === PATH.dailyCap));
    return b?.cap === null || b === undefined ? '' : String(b.cap);
  }

  async function clearAll() {
    confirmClear = false;
    try {
      await services.clear();
      notice = t('usage.cleared');
      await reload();
    } catch {
      error = t('usage.clear_failed');
      canRetry = false;
    }
  }
</script>

<div class="flex flex-col gap-4" data-testid="usage-page">
  <p class="m-0 flex items-center gap-1 text-small" style="color: var(--ink-2)">{t('usage.intro')}<HelpTip text={t('usage.intro_help')} testid="help-usage-intro" /></p>
  {#if error}
    <Alert tone="warn" data-testid="usage-error">
      {error}
      {#snippet actions()}
        {#if canRetry}
          <Button size="sm" variant="secondary" loading={loading} data-testid="usage-retry" onclick={() => void reload()}>{t('common.retry')}</Button>
        {/if}
      {/snippet}
    </Alert>
  {/if}
  {#if warn}
    <Alert tone="warn" data-testid="usage-level">{warn}</Alert>
  {/if}

  <Card title={t('usage.table.title')} description={t('usage.table.desc')}>
    <div class="mb-3 flex gap-2" role="group" aria-label={t('usage.range.label')}>
      {#each RANGES as r (r)}
        <Button
          size="sm"
          variant={range === r ? 'primary' : 'secondary'}
          aria-pressed={range === r}
          data-testid={`usage-range-${r}`}
          onclick={() => void pick(r)}>{t(`usage.range.${r}` as MessageKey)}</Button
        >
      {/each}
    </div>
    {#if loading && lines === null}
      <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="usage-loading">{t('usage.loading')}</p>
    {:else if lines !== null && lines.length === 0}
      <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="usage-empty">{t('usage.empty')}</p>
    {:else if lines !== null}
      <table class="w-full border-collapse text-body" data-testid="usage-table">
        <thead>
          <tr class="text-left" style="color: var(--ink-2)">
            <th class="py-1 pr-2 font-medium">{t('usage.col.task')}</th>
            <th class="py-1 pr-2 font-medium">{t('usage.col.backend')}</th>
            <th class="py-1 pr-2 text-right font-medium">{t('usage.col.in')}</th>
            <th class="py-1 pr-2 text-right font-medium">{t('usage.col.out')}</th>
            <th class="py-1 text-right font-medium">{t('usage.col.cost')}</th>
          </tr>
        </thead>
        <tbody>
          {#each lines as l (`${l.task}/${l.backend}`)}
            <tr data-testid="usage-row">
              <td class="py-1 pr-2">{taskLabel(l.task)}</td>
              <td class="py-1 pr-2">{l.backend}</td>
              <td class="py-1 pr-2 text-right">{formatTokens(l.in_tokens)}</td>
              <td class="py-1 pr-2 text-right">{formatTokens(l.out_tokens)}</td>
              <td class="py-1 text-right">{formatCost(l.cost_est)}</td>
            </tr>
          {/each}
          <tr class="font-medium" data-testid="usage-total">
            <td class="pt-2 pr-2" colspan="2">{t('usage.total')}</td>
            <td class="pt-2 pr-2 text-right">{formatTokens(sum.inTokens)}</td>
            <td class="pt-2 pr-2 text-right">{formatTokens(sum.outTokens)}</td>
            <td class="pt-2 text-right">{formatCost(sum.cost)}</td>
          </tr>
        </tbody>
      </table>
    {/if}
    <div class="mt-3 flex flex-wrap items-center gap-2">
      {#if confirmClear}
        <span class="text-small">{t('usage.clear.confirm')}</span>
        <Button size="sm" variant="danger" data-testid="usage-clear-yes" onclick={() => void clearAll()}>{t('usage.clear.yes')}</Button>
        <Button size="sm" variant="ghost" data-testid="usage-clear-no" onclick={() => (confirmClear = false)}>{t('common.cancel')}</Button>
      {:else}
        <Button size="sm" variant="secondary" data-testid="usage-clear" onclick={() => (confirmClear = true)}>{t('usage.clear')}</Button>
      {/if}
      {#if notice}<span class="text-small" style="color: var(--ink-2)" role="status" data-testid="usage-notice">{notice}</span>{/if}
    </div>
  </Card>

  {#if budget}
  <Card title={t('usage.budget.title')} description={t('usage.budget.desc')}>
    <ul class="m-0 mb-3 flex list-none flex-col gap-1 p-0 text-body" data-testid="usage-budget-lines">
      {#each budgets as b (b.id)}
        <li data-testid={`usage-budget-${b.id}`}>{budgetText(b)}</li>
      {/each}
    </ul>
    <div class="flex flex-col gap-3 text-body">
      <label class="flex items-center gap-2">
        <span class="w-28">{t('usage.cap.day')}</span>
        <Input
          type="text"
          inputmode="decimal"
          class="w-28"
          placeholder={t('usage.cap.none')}
          disabled={config === null}
          data-testid="usage-cap-day"
          value={capText(PATH.dailyCap)}
          onchange={(e) => capInput(PATH.dailyCap, e)}
        />
        <span style="color: var(--ink-2)">{t('usage.cap.unit')}</span>
      </label>
      <label class="flex items-center gap-2">
        <span class="w-28">{t('usage.cap.month')}</span>
        <Input
          type="text"
          inputmode="decimal"
          class="w-28"
          placeholder={t('usage.cap.none')}
          disabled={config === null}
          data-testid="usage-cap-month"
          value={capText(PATH.monthlyCap)}
          onchange={(e) => capInput(PATH.monthlyCap, e)}
        />
        <span style="color: var(--ink-2)">{t('usage.cap.unit')}</span>
      </label>
      <label class="flex items-center gap-2">
        <span class="w-28">{t('usage.on_cap.label')}</span>
        <SelectField
          class="w-40"
          disabled={config === null}
          data-testid="usage-on-cap"
          value={onCapValue(config)}
          onchange={(e) => void save(PATH.onCap, e.currentTarget.value)}
        >
          {#each ON_CAP_VALUES as v (v)}
            <option value={v}>{t(`usage.on_cap.${v}` as MessageKey)}</option>
          {/each}
        </SelectField>
      </label>
    </div>
  </Card>

  <Card title={t('usage.show.title')} description={t('usage.show.desc')}>
    <Switch
      label={t('usage.show.title')}
      data-testid="usage-show-switch"
      checked={showUsage(config)}
      controlled
      disabled={config === null}
      onchange={(v) => void save(PATH.showUsage, v)}
    />
  </Card>
  {/if}
</div>
