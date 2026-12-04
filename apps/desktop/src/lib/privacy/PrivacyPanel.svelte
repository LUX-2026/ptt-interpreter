<script lang="ts">
  import { t, tOr, tf } from '$lib/i18n';
  import { audioStatusText, canErase, destinationLabel, friendlyMessage, realtimeLegText, summaryText } from './logic';
  import { ERASE_ITEMS, IRREVERSIBLE, type DataFlowReport, type EraseItem, type EraseReport } from './types';

  // 数据由上层（app 层 IPC，待接线）传入；本组件只负责展示与回调，不直接调用命令。
  let {
    report = null,
    reportFailed = false,
    unlisted = [],
    onErase,
    onRetry,
  }: {
    report?: DataFlowReport | null;
    /** 数据去向读取失败：音频行显示「状态未读到」并给重试，不回落成「不会离开这台电脑」。 */
    reportFailed?: boolean;
    /** 当前外联里不在上表中的域名（标红）。 */
    unlisted?: string[];
    onErase?: (items: EraseItem[], confirmText: string) => Promise<EraseReport>;
    onRetry?: () => void;
  } = $props();

  let selected = $state<EraseItem[]>([]);
  let confirmText = $state('');
  let result = $state<EraseReport | null>(null);
  let error = $state<string | null>(null);
  let busy = $state(false);

  function toggle(item: EraseItem, on: boolean) {
    const rest = selected.filter((i) => i !== item);
    selected = on ? ERASE_ITEMS.filter((i) => i === item || rest.includes(i)) : rest;
  }

  let enabled = $derived(!busy && canErase(selected, confirmText));
  let needsWord = $derived(selected.some((i) => IRREVERSIBLE.includes(i)));

  async function run(items: EraseItem[]) {
    error = null;
    result = null;
    if (!onErase) {
      error = t('privacy.erase.not_ready');
      return;
    }
    busy = true;
    try {
      result = await onErase(items, confirmText);
      // 成功项从勾选中移除，失败项保留，便于直接重试
      const failed = new Set(result.failed.map((f) => f.item));
      selected = selected.filter((i) => failed.has(i));
      if (failed.size === 0) confirmText = '';
    } catch (e) {
      error = friendlyMessage(e);
    } finally {
      busy = false;
    }
  }

  const itemLabel = (i: EraseItem) => t(`privacy.erase.item.${i}` as const);
</script>

<section aria-labelledby="privacy-title" class="flex flex-col gap-4" data-testid="privacy-panel">
  <h2 id="privacy-title" class="text-base font-semibold">{t('privacy.title')}</h2>

  <p data-testid="privacy-audio" class="font-medium">{audioStatusText(report, reportFailed)}</p>
  {#if !report && reportFailed && onRetry}
    <div>
      <button
        type="button"
        data-testid="privacy-audio-retry"
        class="rounded border px-3 py-1"
        style="border-color: var(--line-strong)"
        onclick={onRetry}>{t('common.retry')}</button
      >
    </div>
  {/if}

  <div class="flex flex-col gap-2">
    <h3 class="font-medium">{t('privacy.flow.heading')}</h3>
    {#if report}
      <p data-testid="privacy-summary">{summaryText(report)}</p>
      <table class="w-full text-left text-sm" data-testid="privacy-flow-table">
        <thead>
          <tr style="color: var(--ink-2)">
            <th class="py-1 pr-3">{t('privacy.flow.col_task')}</th>
            <th class="py-1 pr-3">{t('privacy.flow.col_source')}</th>
            <th class="py-1 pr-3">{t('privacy.flow.col_dest')}</th>
            <th class="py-1">{t('privacy.flow.col_content')}</th>
          </tr>
        </thead>
        <tbody>
          {#each report.tasks as row (row.task)}
            <tr data-testid="privacy-row-{row.task}">
              <td class="py-1 pr-3">{tOr(`privacy.task.${row.task}`, 'privacy.task.translate')}</td>
              {#if row.destinations.length === 0}
                <td class="py-1 pr-3" colspan="2" style="color: var(--ink-2)"
                  >{row.unresolved ? t('privacy.flow.unknown') : t('privacy.flow.none')}</td
                >
              {:else}
                <td class="py-1 pr-3">
                  {#each row.destinations as d, i (d.backend)}
                    <div>
                      {tOr(`privacy.locality.${d.locality}`, 'privacy.locality.cloud')}{i > 0
                        ? t('privacy.flow.backup')
                        : ''}
                    </div>
                  {/each}
                </td>
                <td class="py-1 pr-3">
                  {#each row.destinations as d (d.backend)}
                    <div>{destinationLabel(d)}</div>
                  {/each}
                  {#if row.unresolved}
                    <div style="color: var(--ink-2)">{t('privacy.flow.unknown')}</div>
                  {/if}
                </td>
              {/if}
              <td class="py-1">{tOr(`privacy.content.${row.content}`, 'privacy.content.translate_text')}</td>
            </tr>
          {/each}
        </tbody>
      </table>
      {#if report.realtime && (report.realtime.listen.scheme === 'cloud' || report.realtime.speak.scheme === 'cloud')}
        <div class="flex flex-col gap-1 text-sm" data-testid="privacy-realtime">
          <div class="font-medium">{t('privacy.realtime.heading')}</div>
          <div data-testid="privacy-realtime-listen">{t('privacy.realtime.listen')}：{realtimeLegText(report.realtime.listen)}</div>
          <div data-testid="privacy-realtime-speak">{t('privacy.realtime.speak')}：{realtimeLegText(report.realtime.speak)}</div>
        </div>
      {/if}
      {#if report.has_remote_local_warning}
        <p role="alert" data-testid="privacy-remote-warning" style="color: var(--ink)">
          {t('privacy.remote_warning')}
        </p>
      {/if}
    {/if}
    {#if unlisted.length > 0}
      <div role="alert" data-testid="privacy-unlisted" style="color: var(--bad)">
        <p class="font-medium">{t('privacy.unlisted.title')}</p>
        <ul class="m-0 list-none p-0">
          {#each unlisted as h (h)}
            <li>{h}</li>
          {/each}
        </ul>
        <p class="text-sm">{t('privacy.unlisted.hint')}</p>
      </div>
    {/if}
  </div>

  <fieldset class="flex flex-col gap-2 border-0 p-0" data-testid="privacy-erase">
    <legend class="mb-1 font-medium">{t('privacy.erase.heading')}</legend>
    {#each ERASE_ITEMS as item (item)}
      <label class="flex items-center gap-2">
        <input
          type="checkbox"
          data-testid="erase-{item}"
          checked={selected.includes(item)}
          disabled={busy}
          onchange={(e) => toggle(item, e.currentTarget.checked)}
        />
        <span>{itemLabel(item)}</span>
        {#if IRREVERSIBLE.includes(item)}
          <span class="text-xs" style="color: var(--ink-2)">{t('privacy.erase.irreversible')}</span>
        {/if}
      </label>
    {/each}

    {#if needsWord}
      <label class="flex flex-col gap-1 text-sm">
        <span>{t('privacy.erase.confirm_label')}</span>
        <input
          type="text"
          data-testid="erase-confirm"
          class="rounded border px-2 py-1"
          style="border-color: var(--line-strong)"
          bind:value={confirmText}
        />
      </label>
    {/if}

    <div class="flex gap-2">
      <button
        type="button"
        data-testid="erase-run"
        class="rounded border px-3 py-1.5"
        style="border-color: var(--line-strong)"
        disabled={!enabled}
        onclick={() => run([...selected])}>{t('privacy.erase.button')}</button
      >
    </div>

    {#if selected.length === 0 && !result}
      <p class="text-sm" style="color: var(--ink-2)">{t('privacy.erase.nothing')}</p>
    {/if}

    {#if error}
      <div role="alert" data-testid="privacy-error" style="color: var(--bad)">
        <p>{error}</p>
        <div class="flex gap-2">
          <button type="button" class="rounded border px-3 py-1" style="border-color: var(--line-strong)" onclick={() => run([...selected])}
            >{t('common.retry')}</button
          >
          <button type="button" class="rounded border px-3 py-1" style="border-color: var(--line-strong)" onclick={() => (error = null)}
            >{t('privacy.error.close')}</button
          >
        </div>
      </div>
    {/if}

    {#if result}
      {#if result.cleared.length > 0}
        <p data-testid="erase-done">
          {tf('privacy.erase.done', { items: result.cleared.map(itemLabel).join('、') })}
        </p>
      {/if}
      {#if result.failed.length > 0}
        <div role="alert" data-testid="erase-residual" style="color: var(--ink)">
          <p>
            {tf('privacy.erase.residual', {
              items: result.failed.flatMap((f) => (f.residual.length ? f.residual : [itemLabel(f.item)])).join('、'),
            })}
          </p>
          <div class="flex gap-2">
            <button
              type="button"
              data-testid="erase-retry"
              class="rounded border px-3 py-1"
              style="border-color: var(--line-strong)"
              disabled={!enabled}
              onclick={() => run([...selected])}>{t('privacy.erase.retry')}</button
            >
          </div>
        </div>
      {/if}
    {/if}
  </fieldset>
</section>
