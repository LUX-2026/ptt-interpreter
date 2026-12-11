<script lang="ts">
  // 设备状态页的六个核心检查行（票 26）：名称 + 对外状态 + 一句结论 + 行内动作。
  // 文案全部走 i18n；状态色只用于小圆点，状态文字一律 ink/ink-2（令牌.md §2.3）。
  // 「正在检查」只属于顶部状态条；行内只用「检查中 / 等待检查」。
  import { t } from '$lib/i18n';
  import { tick } from 'svelte';
  import ChevronRight from '@lucide/svelte/icons/chevron-right';
  import { commands } from '$lib/bindings';
  import type { ModelRowDto, SelftestAction } from '$lib/bindings';
  import type { HomeStore } from '$lib/home/home.svelte';
  import type { SelfTestStore } from '$lib/selftest/store.svelte';
  import type { SelfTestActions } from '$lib/selftest/actions';
  import { parseAction } from '$lib/selftest/logic';
  import { deriveDeviceChecks, deriveDeviceWarnings, modelsFocusTarget, retestLabel, UX7_ROWS, type CheckRow } from './deviceChecks';
  import { capabilityInput, deriveCapabilities, type CapabilityId, type CapabilityRow } from './capabilities';
  import { deriveTranslateRealtime } from '$lib/settings/ai/logic';
  import CloudUsage from './CloudUsage.svelte';

  let {
    selftest,
    actions,
    home = null,
    navigate = undefined,
  }: {
    selftest: SelfTestStore;
    actions: SelfTestActions;
    /** 首页配置与能力档位（票 55）：详情里的「这台电脑能做什么」与卡顿提示。 */
    home?: HomeStore | null;
    /** 跳到设置 · 更多 · 性能（卡顿提示的唯一动作）。 */
    navigate?: ((route: string) => void) | undefined;
  } = $props();

  const capRows = $derived(
    deriveCapabilities(
      capabilityInput(home?.capability ?? null, home?.config ?? null, selftest.result?.items ?? null),
    ),
  );
  const stutter = $derived(home?.stutter ?? false);
  let confirming = $state<CapabilityId | null>(null);

  // 仅供 dev 截图脚本：?detail=open&force=denoise 把详情与风险确认直接摆出来；生产构建里 DEV=false，不生效。
  const devParams = import.meta.env.DEV && typeof location !== 'undefined' ? new URLSearchParams(location.search) : null;
  let detailOpen = $state(devParams?.get('detail') === 'open');
  const devForce = devParams?.get('force');
  if (devForce === 'diarization' || devForce === 'denoise') confirming = devForce;

  async function confirmEnable(cap: CapabilityRow): Promise<void> {
    if (!cap.patch || !home) return;
    if (await home.patchConfig(cap.patch)) confirming = null;
  }

  function goPerf(): void {
    // 票 08：性能设置就在默认设置页「更多」组；旧目标 `settings/adv/capability` 会被归一成 home（死链）。
    navigate?.('settings?section=more');
  }

  // V4 / U-20：模型行缺项时按真实 `models_status` 的 role 归因到识别 / 合成 / 标点 / 说话人。
  // 每轮自测结果更新后重读一次（状态只是文件探测，不联网、不重算哈希）；失败保留旧行，不猜。
  let modelRows = $state<ModelRowDto[] | null>(null);
  $effect(() => {
    void selftest.result;
    void (async () => {
      try {
        const r = await commands.modelsStatus();
        if (r.status === 'ok' && Array.isArray(r.data)) modelRows = r.data;
      } catch {
        // 读不到明细时保持已有归因（或退回「识别」）。
      }
    })();
  });

  // 票 76：翻译服务行只给三态真值；配置未加载时返回 null（不覆写缓存结论），与顶部状态条共用同一派生入口。
  const translateState = $derived(deriveTranslateRealtime(home?.config ?? null, selftest.result?.items ?? null));
  const rows = $derived(
    deriveDeviceChecks({
      items: selftest.result?.items ?? null,
      models: modelRows,
      running: selftest.running,
      stages: selftest.stages,
      translateInline: translateState?.text ?? null,
      translateKind: translateState?.kind ?? null,
    }),
  );
  // 设备设反提醒（票 71）：后端只给读得到的明确组合；这里只负责展示与出口，不自行判断设备。
  const warnings = $derived(deriveDeviceWarnings(home?.devices?.warnings ?? null));
  const running = $derived(selftest.running);

  function startRetest(): void {
    if (selftest.running) return;
    void selftest.start('manual');
  }

  async function runFix(
    fix: SelftestAction | null,
    key: string,
    trigger: HTMLElement | null = document.activeElement instanceof HTMLElement ? document.activeElement : null,
  ): Promise<void> {
    if (!fix || selftest.running || selftest.busy) return;
    // 修复动作可能把焦点交给系统设置；动作结束后把焦点还给触发的行内按钮
    // （Safari 点按钮不自动聚焦，所以由点击事件给出 currentTarget，而不是只读 activeElement）。
    await selftest.runAction(parseAction(fix.action), key, actions);
    await tick();
    // 再测进行中按钮会被禁用，聚焦禁用的元素没有效果；这时退回页标题。
    const usable = trigger?.isConnected && !(trigger instanceof HTMLButtonElement && trigger.disabled);
    if (usable) trigger?.focus();
    else {
      (document.getElementById('page-title') ?? document.getElementById('device-checks-title'))?.focus?.();
    }
  }

  function rowFix(row: CheckRow, trigger: HTMLElement | null): void {
    void runFix(row.fix, `${row.key}:fix`, trigger);
  }
</script>

<section class="checks" data-testid="device-checks" aria-labelledby="device-checks-title">
  <div class="head">
    <h2 id="device-checks-title" class="title">{t('device.title')}</h2>
  </div>

  {#if warnings.length > 0}
    <ul class="warnings" data-testid="device-warnings">
      {#each warnings as w (w.code)}
        <li class="warning" data-testid="device-warning-{w.code}" data-warning={w.code}>
          <span class="warning-text">{w.text}</span>
          <button
            type="button"
            class="link"
            data-testid="device-warning-fix-{w.code}"
            disabled={running || selftest.busy !== null}
            onclick={(e) => void runFix(w.action, `device-warning:${w.code}`, e.currentTarget)}
          >
            {w.action.label}
          </button>
        </li>
      {/each}
    </ul>
  {/if}

  <ul class="rows">
    {#each rows as row (row.key)}
      <li
        class="check-row"
        data-testid="check-row-{row.key}"
        data-status-row={row.key}
        data-status-row-item={row.itemIds.join(' ')}
        data-state={row.state}
        tabindex="-1"
      >
        <div class="row">
          <span class="name-cell">
            <span class="name">{row.title}</span>
          </span>
          <span class="conclusion-cell">
            {#if row.state !== 'checking' && row.state !== 'waiting'}
              <span class="conclusion" data-testid="check-conclusion-{row.key}">{row.conclusion}</span>
              {#if row.components.length > 0}
                <span class="components" data-testid="check-components-{row.key}">{row.components.join(' / ')}</span>
              {/if}
            {/if}
          </span>
          <span class="status-cell">
            <span class="dot" data-state={row.state} aria-hidden="true"></span>
            <span class="status" data-testid="check-status-{row.key}">{row.status}</span>
          </span>
          <span class="action-cell">
            {#if row.key === 'vmic' && row.state !== 'checking' && row.state !== 'waiting'}
              <button
                type="button"
                class="link"
                data-testid="check-vmic-guide"
                onclick={() => navigate?.('settings/sub/mic-guide?focus=vmic')}
              >
                {t('device.action.vmic_guide')}
              </button>
            {/if}
            {#if row.key === 'models' && row.state !== 'ok' && row.state !== 'progress' && row.state !== 'checking' && row.state !== 'waiting' && navigate}
              <button
                type="button"
                class="link"
                data-testid="check-models-page"
                onclick={() => navigate(`settings/sub/models?focus=${modelsFocusTarget(modelRows)}`)}
              >
                {t('device.models.open')}
              </button>
            {:else if row.state === 'checking' || row.state === 'waiting'}
              <!-- 进行中不承诺该行结论，也不放可点动作。 -->
            {:else if row.action === 'restart'}
              <button
                type="button"
                class="link"
                data-testid="check-restart-{row.key}"
                onclick={() => void commands.appRestart()}
              >
                {t('perm.restart_action')}
              </button>
            {:else if row.action === 'fix'}
              <button
                type="button"
                class="link"
                data-testid="check-fix-{row.key}"
                disabled={running || selftest.busy !== null}
                onclick={(e) => rowFix(row, e.currentTarget)}
              >
                {t('conclusion.fix')}
              </button>
            {:else if row.action === 'recheck'}
              <button type="button" class="link" data-testid="check-recheck-{row.key}" disabled={running} onclick={startRetest}>
                {t('conclusion.recheck')}
              </button>
            {:else if row.action === 'retest'}
              <button
                type="button"
                class="link"
                data-testid="check-retest-{row.key}"
                disabled={running || !row.retestEnabled}
                onclick={startRetest}
              >
                {retestLabel(row)}
              </button>
            {/if}
          </span>
        </div>

        {#if row.fact}
          <p class="note fact" data-testid="check-fact-{row.key}">{row.fact}</p>
        {/if}

        {#if row.guidance && row.state !== 'checking' && row.state !== 'waiting'}
          <p class="note" data-testid="check-guidance-{row.key}">{row.guidance}</p>
        {/if}

        {#if row.subrows.length > 0}
          <ul class="subrows">
            {#each row.subrows as sub (sub.key)}
              <li class="subrow" data-testid="check-subrow-{sub.key}" data-state={sub.state}>
                <span class="sub-title">{sub.title}</span>
                <span class="conclusion">{sub.conclusion}</span>
                <span class="status-cell">
                  <span class="dot" data-state={sub.state} aria-hidden="true"></span>
                  <span class="status">{sub.status}</span>
                </span>
                <span class="action-cell">
                  {#if sub.fix}
                    <button
                      type="button"
                      class="link"
                      data-testid="check-subfix-{sub.key}"
                      disabled={running || selftest.busy !== null}
                      onclick={(e) => void runFix(sub.fix, `${sub.key}:fix`, e.currentTarget)}
                    >
                      {t('conclusion.fix')}
                    </button>
                  {/if}
                </span>
              </li>
            {/each}
          </ul>
        {/if}
      </li>
    {/each}
  </ul>

  <details class="detail" data-testid="checks-detail" bind:open={detailOpen}>
    <summary class="detail-summary">
      {detailOpen ? t('device.detail.collapse') : t('device.detail.toggle')}
      <span class="detail-chev" aria-hidden="true"><ChevronRight size={14} /></span>
    </summary>

    <section class="cap" data-testid="capability-list" aria-labelledby="capability-title">
      <h3 id="capability-title" class="sub-title">{t('device.cap.title')}</h3>
      <ul class="caps">
        {#each capRows as cap (cap.id)}
          <li class="cap-row" data-testid="capability-{cap.id}" data-state={cap.state}>
            <div class="cap-head">
              <span class="name">{cap.title}</span>
              <span class="cap-status" data-testid="capability-status-{cap.id}">{cap.status}</span>
            </div>
            <p class="cap-line" data-testid="capability-reason-{cap.id}">
              {t('device.cap.reason_label')}：{cap.reason}
            </p>
            <p class="cap-line" data-testid="capability-risk-{cap.id}">
              {t('device.cap.risk_label')}：{cap.risk}
            </p>
            {#if cap.patch}
              {#if confirming === cap.id}
                <div class="cap-confirm" data-testid="capability-confirm-{cap.id}">
                  <button
                    type="button"
                    class="link"
                    data-testid="capability-confirm-yes-{cap.id}"
                    disabled={!home}
                    onclick={() => void confirmEnable(cap)}
                  >
                    {t('device.cap.confirm')}
                  </button>
                  <button
                    type="button"
                    class="link"
                    data-testid="capability-confirm-cancel-{cap.id}"
                    onclick={() => (confirming = null)}
                  >
                    {t('device.cap.cancel')}
                  </button>
                </div>
              {:else}
                <button
                  type="button"
                  class="link"
                  data-testid="capability-enable-{cap.id}"
                  disabled={!home}
                  onclick={() => (confirming = cap.id)}
                >
                  {t('device.cap.enable')}
                </button>
              {/if}
            {:else if cap.manual}
              <span class="cap-line" data-testid="capability-manual-{cap.id}">{cap.manual}</span>
            {/if}
          </li>
        {/each}
      </ul>
    </section>

    {#if stutter}
      <button type="button" class="link stutter" data-testid="stutter-hint" onclick={goPerf}>
        {t('device.cap.stutter')}
      </button>
    {/if}

    <CloudUsage />

    <section class="ux7" data-testid="ux7-table">
      <h3 class="sub-title">{t('device.ux7.title')}</h3>
      <dl class="ux7-list">
        {#each UX7_ROWS as r (r.label)}
          <div class="ux7-row">
            <dt>{t(r.label)}</dt>
            <dd>{t(r.meaning)}</dd>
          </div>
        {/each}
      </dl>
    </section>
  </details>
</section>

<style>
  .checks {
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    background: var(--surface);
    /* 首页整屏：四边各收 2px，让状态条 + 引导 + 检查项 + 详情在 880×600 内容高内放下。 */
    padding: 10px 16px;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    /* 首页整屏：标题行收到 22px，与状态条同密度。 */
    min-height: 22px;
    padding-bottom: 4px;
    border-bottom: 1px solid var(--line);
  }
  .title {
    margin: 0;
    font-size: var(--fs-small, 12px);
    font-weight: 500;
    letter-spacing: 0.01em;
    color: var(--ink-2);
  }
  .rows,
  .subrows {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  /* 设反提醒（票 71）：放在六行之上，只占一句 + 一个出口，不抢检查行的状态词。 */
  .warnings {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
  }
  .warning {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    padding: 8px 10px;
    border-left: 3px solid var(--state-warn);
    border-radius: var(--radius);
    background: var(--surface-2);
  }
  .warning + .warning {
    margin-top: 6px;
  }
  .warning-text {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-body, 13px);
    line-height: 1.5;
    color: var(--ink);
  }
  .check-row {
    /* 首页整屏：行间纵向留白 10 → 4，行高仍保 26px 可点区。 */
    padding: 4px 0;
    border-top: 1px solid var(--line);
    outline: none;
  }
  .check-row:first-of-type {
    border-top: 0;
  }
  .check-row:focus-visible,
  .check-row:focus {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  /* 列序（票 12，L4-01r）：名称 → 一句人话 → 状态点 + 状态词 → 动作。 */
  .row,
  .subrow {
    display: grid;
    grid-template-columns: minmax(96px, 140px) minmax(0, 1fr) auto auto;
    align-items: center;
    column-gap: 16px;
    row-gap: 4px;
    /* 首页整屏：检查行基准高 30 → 26，六行合计省 24px；文字与动作仍按 13/12 号显示。 */
    min-height: 26px;
  }
  .name-cell {
    min-width: 0;
  }
  .conclusion-cell {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 6px;
    min-width: 0;
  }
  .status-cell {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    justify-self: end;
    white-space: nowrap;
  }
  .action-cell {
    justify-self: end;
    display: inline-flex;
    align-items: center;
    min-width: 64px;
    justify-content: flex-end;
  }
  .subrows {
    margin-top: 4px;
    padding-left: 16px;
    border-left: 1px solid var(--line);
    margin-left: 2px;
  }
  .subrow {
    min-height: 26px;
    grid-template-columns: minmax(96px, 140px) minmax(0, 1fr) auto auto;
  }
  .dot {
    width: 6px;
    height: 6px;
    flex: 0 0 auto;
    border-radius: 2px;
    background: var(--state-unknown);
  }
  .dot[data-state='ok'] {
    background: var(--state-ok);
  }
  .dot[data-state='needs'] {
    background: var(--state-warn);
  }
  .dot[data-state='limited'] {
    background: var(--state-limited);
  }
  .dot[data-state='checking'],
  .dot[data-state='waiting'],
  .dot[data-state='progress'],
  .dot[data-state='unknown'] {
    background: var(--state-unknown);
  }
  .name,
  .sub-title {
    font-size: var(--fs-body, 13px);
    color: var(--ink);
    font-weight: 500;
  }
  .status {
    font-size: var(--fs-small, 12px);
    color: var(--ink-2);
  }
  .conclusion {
    min-width: 0;
    font-size: var(--fs-body, 13px);
    color: var(--ink);
  }
  .components {
    font-size: var(--fs-small, 12px);
    color: var(--ink-2);
  }
  .note {
    margin: 2px 0 0;
    font-size: var(--fs-small, 12px);
    color: var(--ink-2);
  }
  .link {
    border: 0;
    background: transparent;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
    cursor: pointer;
    padding: 4px 6px;
    border-radius: var(--radius);
    transition: color 140ms ease, background-color 140ms ease;
  }
  .link:hover:not(:disabled) {
    color: var(--ink);
    background: var(--surface-2);
  }
  .link:disabled {
    opacity: 0.38;
    cursor: default;
  }
  .link:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  @media (prefers-reduced-motion: reduce) {
    .link {
      transition: none;
    }
  }
  .detail {
    /* 首页整屏：详情行接近检查行节奏，收起后只占一行。 */
    margin-top: 6px;
    border-top: 1px solid var(--line);
    padding-top: 4px;
  }
  .detail-summary {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-small, 12px);
    color: var(--ink-2);
    cursor: pointer;
    list-style: none;
  }
  .detail-summary::-webkit-details-marker {
    display: none;
  }
  .detail-chev {
    display: inline-flex;
    transition: transform 140ms ease;
  }
  details[open] > .detail-summary .detail-chev {
    transform: rotate(90deg);
  }
  @media (prefers-reduced-motion: reduce) {
    .detail-chev {
      transition: none;
    }
  }
  .cap {
    margin-top: 10px;
  }
  .sub-title {
    margin: 0 0 6px;
    font-size: var(--fs-title-sm, 15px);
    font-weight: 600;
    color: var(--ink);
  }
  .caps {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .cap-row {
    padding: 8px 0;
    border-top: 1px solid var(--line);
  }
  .cap-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
  }
  .cap-status {
    font-size: var(--fs-small, 12px);
    color: var(--ink-2);
  }
  .cap-row[data-state='degraded'] .cap-status {
    color: var(--ink);
  }
  .cap-line {
    margin: 4px 0 0;
    font-size: var(--fs-small, 12px);
    color: var(--ink-2);
  }
  .cap-confirm {
    margin-top: 4px;
  }
  .stutter {
    margin-top: 8px;
    text-align: left;
  }
  .ux7 {
    margin-top: 12px;
    border-top: 1px solid var(--line);
    padding-top: 8px;
  }
  .ux7-list {
    margin: 8px 0 0;
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 4px 16px;
    font-size: var(--fs-small, 12px);
  }
  .ux7-row {
    display: contents;
  }
  .ux7-row dt {
    color: var(--ink);
  }
  .ux7-row dd {
    margin: 0;
    color: var(--ink-2);
  }
</style>
