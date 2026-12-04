<script lang="ts">
  import { t } from '$lib/i18n';
  import PrivacyPanel from '$lib/privacy/PrivacyPanel.svelte';
  import { CONFIRM_WORD, type DataFlowReport, type EraseItem, type EraseReport } from '$lib/privacy/types';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { formatBytes } from '$lib/settings/models/logic';
  import { afterGuide, canUninstall, confirmSentence, defaultSelection, hasIrreversible, itemLabel, itemNote, orderPlan } from './logic';
  import type { UninstallItemId, UninstallPlanItem, UninstallResult } from './types';

  // 帮助/设置→卸载与清理（UI设计 §20.9）。两件事分开：
  //  ① 清除数据：直接复用 T-0038 的 `PrivacyPanel`（勾选式清除，不可恢复项须输入“清除”）；
  //  ② 卸载与清理：列出可删项与大小（默认勾选应用设置、模型；历史、音色、驱动默认不勾），点 [卸载…] 后二次确认，
  //     含不可恢复项须输入“清除”；驱动需要管理员密码（由系统弹窗输入，本界面不收集密码）。
  // 数据与动作来自 `uninstall_plan` / `uninstall_run` / `run_erase`（spec/ipc.md），由上层传入；未传回调时提示“还没准备好”。
  let {
    plan = [],
    onRun,
    onErase,
    report = null,
    reportFailed = false,
    unlisted = [],
    onRetryReport,
  }: {
    plan?: UninstallPlanItem[];
    /** 返回结果时，没做成的项会连同白话手动步骤一起显示；确认词一并传给后端（它会再校验一次）。 */
    onRun?: (items: UninstallItemId[], confirmText: string) => Promise<UninstallResult | void> | UninstallResult | void;
    /** 透传给清除数据面板。 */
    onErase?: (items: EraseItem[], confirmText: string) => Promise<EraseReport>;
    report?: DataFlowReport | null;
    /** 数据去向读取失败（透传给清除数据面板，不回落成「不会离开这台电脑」）。 */
    reportFailed?: boolean;
    unlisted?: string[];
    onRetryReport?: () => void;
  } = $props();

  let picked = $state<UninstallItemId[] | null>(null);
  let step = $state<'choose' | 'confirm' | 'done'>('choose');
  let confirmText = $state('');
  let busy = $state(false);
  let error = $state<string | null>(null);
  let result = $state<UninstallResult | null>(null);

  const ordered = $derived(orderPlan(plan));
  const selected = $derived(picked ?? defaultSelection(plan));
  const needsWord = $derived(hasIrreversible(selected));
  const needsAdmin = $derived(selected.includes('driver'));

  function toggle(item: UninstallItemId, on: boolean) {
    const cur = picked ?? defaultSelection(plan);
    picked = on ? [...cur.filter((i) => i !== item), item] : cur.filter((i) => i !== item);
  }

  function ask() {
    error = null;
    confirmText = '';
    step = 'confirm';
  }

  async function run() {
    error = null;
    if (!onRun) {
      error = t('common.not_ready');
      return;
    }
    busy = true;
    try {
      const r = await onRun([...selected], confirmText);
      result = r ?? null;
      step = 'done';
    } catch (e) {
      error = friendlyMessage(e);
    } finally {
      busy = false;
    }
  }
</script>

<section aria-labelledby="uninstall-title" class="subpage flex flex-col gap-4" data-testid="uninstall-page">
  <h2 id="uninstall-title" class="sr-only">{t('settings.uninstall.title')}</h2>

  <details data-testid="up-clear-data">
    <summary class="font-medium">{t('settings.uninstall.clear_data')}</summary>
    <p class="text-sm" style="color: var(--ink-2)">{t('settings.uninstall.clear_data_hint')}</p>
    <PrivacyPanel {report} {reportFailed} {unlisted} {onErase} onRetry={onRetryReport} />
  </details>

  <div class="flex flex-col gap-2" data-testid="up-plan">
    <h3 class="font-medium">{t('settings.uninstall.heading')}</h3>
    <p class="m-0 text-sm" style="color: var(--ink-2)">{t('settings.uninstall.intro')}</p>

    {#if ordered.length === 0}
      <p data-testid="up-empty" style="color: var(--ink-2)">{t('settings.uninstall.empty')}</p>
    {:else if step === 'done'}
      <div role="status" data-testid="up-done" class="flex flex-col gap-1">
        {#if result && result.failed.length > 0}
          <p class="m-0">{t('settings.uninstall.done_partial')}</p>
          <ul class="m-0 flex list-none flex-col gap-1 p-0" data-testid="up-failed">
            {#each result.failed as f (f.item)}
              <li class="text-sm" data-testid="up-failed-{f.item}"><span class="font-medium">{itemLabel(f.item)}</span>：{f.hint}</li>
            {/each}
          </ul>
        {:else}
          <p class="m-0">{t('settings.uninstall.done')}</p>
        {/if}
        <p class="m-0 text-sm" style="color: var(--ink-2)" data-testid="up-guide">{afterGuide()}</p>
      </div>
    {:else}
      <ul class="m-0 flex list-none flex-col gap-1 p-0">
        {#each ordered as p (p.item)}
          <li>
            <label class="flex flex-wrap items-center gap-2">
              <input
                type="checkbox"
                data-testid="up-item-{p.item}"
                checked={selected.includes(p.item)}
                disabled={busy || step === 'confirm'}
                onchange={(e) => toggle(p.item, e.currentTarget.checked)}
              />
              <span>{itemLabel(p.item)}</span>
              <span class="text-sm" style="color: var(--ink-2)">{formatBytes(p.size)}</span>
            </label>
            <span class="block pl-6 text-xs" style="color: var(--ink-2)">{itemNote(p.item)}</span>
          </li>
        {/each}
      </ul>

      {#if step === 'choose'}
        <div>
          <button
            type="button"
            class="rounded border px-3 py-1.5"
            style="border-color: var(--line-strong)"
            data-testid="up-ask"
            disabled={selected.length === 0}
            onclick={ask}>{t('settings.uninstall.start')}</button
          >
        </div>
      {:else}
        <div class="flex flex-col gap-2 rounded border p-3" style="border-color: var(--line-strong)" role="alert" data-testid="up-confirm">
          <p class="m-0" data-testid="up-confirm-sentence">{confirmSentence(plan, selected)}</p>
          {#if needsAdmin}
            <p class="m-0 text-sm" style="color: var(--ink-2)" data-testid="up-admin">{t('settings.uninstall.admin')}</p>
          {/if}
          {#if needsWord}
            <label class="flex flex-col gap-1 text-sm">
              <span>{t('settings.uninstall.confirm_label')}</span>
              <input type="text" class="rounded border px-2 py-1" style="border-color: var(--line-strong)" placeholder={CONFIRM_WORD} data-testid="up-word" bind:value={confirmText} />
            </label>
          {/if}
          <div class="flex gap-2">
            <button
              type="button"
              class="rounded border px-3 py-1"
              style="border-color: var(--line-strong)"
              data-testid="up-run"
              disabled={busy || !canUninstall(selected, confirmText)}
              onclick={run}>{t('settings.uninstall.confirm')}</button
            >
            <button type="button" class="rounded border px-3 py-1" style="border-color: var(--line-strong)" data-testid="up-back" disabled={busy} onclick={() => (step = 'choose')}
              >{t('settings.uninstall.back')}</button
            >
          </div>
        </div>
      {/if}
    {/if}

    {#if error}
      <p role="alert" data-testid="up-error" style="color: var(--bad)">{error}</p>
    {/if}
  </div>
</section>
