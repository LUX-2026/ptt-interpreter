<script lang="ts">
  // Global status bar mounted on top-level home/settings pages only; collapses to a 32px single-line row when normal.
  // 共享屏幕是次级事实，显示在结论下方，不改变结论、不加动作（主窗口与面板同义）。
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import { dotColor, extraCountText, type StatusBarState } from './conclusion';

  let {
    state,
    onFix,
    onRecheck,
    retestAll = null,
  }: {
    state: StatusBarState;
    /** 「去修」/「还有 N 项」：去设备状态页并聚焦第一处问题行。 */
    onFix?: (firstProblemId: string | null) => void;
    /** 权限「无法确认」：就地重读授权（WD-15）。 */
    onRecheck?: () => void;
    /** 设备状态页的页面级动作「全部重测」（票 09）：只在首页传入；其它页不渲染。 */
    retestAll?: { disabled?: boolean; run: () => void } | null;
  } = $props();

  // 票 20（L4-02）：设备状态页受限时，「去修」是页面主行动作，「全部重测」降为次级文字动作；
  // 其余情况维持原层级（正常态「全部重测」是唯一页面级动作）。
  const primaryFix = $derived(retestAll !== null && state.level === 'restricted' && state.action === 'fix');
  const expanded = $derived(
    (state.level !== 'ready' && state.level !== 'checking') ||
      state.action !== null ||
      Boolean(state.sharingText),
  );
</script>

<section
  class={expanded
    ? 'rounded-[var(--radius)] border border-[var(--line)] bg-[var(--surface)] px-4 py-3'
    : 'flex min-h-8 items-center rounded-[var(--radius)] border border-[var(--line)] bg-[var(--surface)] px-3 py-0'}
  aria-label={t('statusbar.aria')}
  data-testid="global-status-bar"
  data-level={state.level}
  data-compact={expanded ? 'false' : 'true'}
>
  <div class="flex w-full flex-wrap items-center gap-x-2 gap-y-1">
    <!-- 状态点：与文字结论同组，颜色只是辅助（状态文字始终在场，不只靠颜色表达）。 -->
    <span
      class="dot"
      data-level={state.level}
      data-testid="status-bar-dot"
      style:background={dotColor(state.level)}
      aria-hidden="true"
    ></span>
    <span class={expanded ? 'text-lg font-semibold' : 'text-body font-medium'} data-testid="status-bar-text">{state.text}</span>
    {#if state.action === 'fix'}
      {#if primaryFix}
        <Button variant="secondary" size="sm" data-testid="status-bar-fix" onclick={() => onFix?.(state.firstProblemId)}>
          {t('conclusion.fix')}
        </Button>
      {:else}
        <button
          type="button"
          class="bar-link cursor-pointer border-0 bg-transparent p-0 text-body underline-offset-2 outline-none hover:underline focus-visible:ring-2 focus-visible:ring-[var(--accent)]"
          style:color="var(--accent)"
          data-testid="status-bar-fix"
          onclick={() => onFix?.(state.firstProblemId)}
        >
          {t('conclusion.fix')}
        </button>
      {/if}
    {:else if state.action === 'recheck'}
      <button
        type="button"
        class="bar-link cursor-pointer border-0 bg-transparent p-0 text-body underline-offset-2 outline-none hover:underline focus-visible:ring-2 focus-visible:ring-[var(--accent)]"
        style:color="var(--accent)"
        data-testid="status-bar-recheck"
        onclick={() => onRecheck?.()}
      >
        {t('conclusion.recheck')}
      </button>
    {/if}
    {#if state.extraCount > 0 || retestAll}
      <span class="ml-auto flex items-center gap-3">
        {#if state.extraCount > 0}
          <button
            type="button"
            class="bar-link cursor-pointer border-0 bg-transparent p-0 text-small text-[var(--ink-2)] underline-offset-2 outline-none hover:underline focus-visible:ring-2 focus-visible:ring-[var(--accent)]"
            data-testid="status-bar-extra"
            onclick={() => onFix?.(state.firstProblemId)}
          >
            {extraCountText(state.extraCount)}
          </button>
        {/if}
        {#if retestAll}
          {#if primaryFix}
            <button
              type="button"
              class="bar-link cursor-pointer border-0 bg-transparent p-0 text-small text-[var(--ink-2)] underline-offset-2 outline-none hover:underline focus-visible:ring-2 focus-visible:ring-[var(--accent)] disabled:pointer-events-none disabled:opacity-50"
              data-testid="status-bar-retest-all"
              disabled={retestAll.disabled ?? false}
              onclick={() => retestAll.run()}
            >
              {t('device.action.retest_all')}
            </button>
          {:else}
            <Button
              variant="secondary"
              size="sm"
              data-testid="status-bar-retest-all"
              disabled={retestAll.disabled ?? false}
              onclick={() => retestAll.run()}
            >
              {t('device.action.retest_all')}
            </Button>
          {/if}
        {/if}
      </span>
    {/if}
  </div>
  {#if state.sharingText}
    <p class="mt-1 mb-0 text-small text-[var(--ink-2)]" data-testid="status-bar-sharing">{state.sharingText}</p>
  {/if}
</section>

<style>
  /* 状态点（令牌 §2.3 / §四）：6px 圆角方点；颜色由 conclusion.ts 的 dotColor 统一给（两处共用）。 */
  .dot {
    width: 6px;
    height: 6px;
    flex: 0 0 auto;
    border-radius: 2px;
    background: var(--state-unknown);
  }
  /* 「去修 / 再检查 / 还有 N 项」外观仍是文字，命中区补到 ≥28×28（令牌 §四）。 */
  .bar-link {
    display: inline-flex;
    align-items: center;
    min-width: 28px;
    min-height: 28px;
  }
</style>
