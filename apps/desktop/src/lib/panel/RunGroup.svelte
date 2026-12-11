<script lang="ts">
  // 快捷面板 · 运行组（票 10 / 票 47 / 票 76 / 快捷面板 §4.1）：总开关 + 异常七态 + 结论行 + 相位行 + 在听行 + 关运行可撤销。
  import '../../styles/panel.css';
  import Switch from '$lib/components/Switch.svelte';
  import { commands } from '$lib/bindings';
  import { t } from '$lib/i18n';
  import type { SharedDerivedState } from '$lib/stores/shared-derived';
  import { dotColor } from '$lib/status-bar/conclusion';
  import Group from './Group.svelte';
  import {
    conclusionLine,
    listeningText,
    runActionKey,
    runRowLabel,
    sevenStateAbnormal,
    sevenStateText,
  } from './panel-model';

  let {
    runEnabled,
    state,
    undoVisible = false,
    undoNotice = false,
    permissionDenied = false,
    phaseLine = null,
    onToggleRun,
    onGoFix,
  }: {
    runEnabled: boolean;
    state: SharedDerivedState;
    /** 关运行后一行可撤销（「运行已停止 · 撤销」）；撤销只恢复运行，不重发已丢弃的句子。 */
    undoVisible?: boolean;
    /** 字幕有内容且记录关着：追加「· 这次的字幕不会保存」（WB-1 修订）。 */
    undoNotice?: boolean;
    /** 权限明确被拒（票 76）：受限结论下给同一句重启提示 + 同一个重启动作。 */
    permissionDenied?: boolean;
    /** 链路卡住 ≥5 秒的只读事实（票 76）；null = 不显示。 */
    phaseLine?: string | null;
    onToggleRun: (enabled: boolean) => void;
    onGoFix?: () => void;
  } = $props();

  const status = $derived.by(() => {
    if (!sevenStateAbnormal({ ...state, runEnabled })) return null;
    const text = sevenStateText({ ...state, runEnabled });
    // 票 21：受限时七态与结论同为「受限」，只由结论行说一次。
    return text === conclusionLine(state).text ? null : text;
  });
  const conclusion = $derived(conclusionLine(state));
  const listening = $derived(listeningText(state));
</script>

<Group id="run" title={t('panel.run.title')}>
  <div class="row switch-row" data-testid="panel-run-switch-row">
    <span class="label" data-testid="panel-run-label">{t(runRowLabel(runEnabled))}</span>
    <Switch
      checked={runEnabled}
      controlled
      label={t(runActionKey(runEnabled))}
      onchange={(v: boolean) => onToggleRun(v)}
    />
  </div>

  <!-- 只读事实：结论回答「能不能用」，管道事实回答「有没有在跑」；两层同处一块，不再与开关读成三条并列状态。 -->
  <div class="readonly" data-testid="panel-run-readonly">
    {#if status}
      <p class="status" data-testid="panel-run-status">{status}</p>
    {/if}

    <div class="conclusion-block" data-role="conclusion">
      <p class="conclusion" data-testid="panel-run-conclusion">
        <span
          class="conclusion-dot"
          data-testid="panel-run-conclusion-dot"
          data-level={state.conclusion.level}
          style:background={dotColor(state.conclusion.level)}
          aria-hidden="true"
        ></span>
        <span>{conclusion.text}</span>
        {#if conclusion.fixable}
          <button type="button" class="link panel-link" data-testid="panel-run-go-fix" onclick={() => onGoFix?.()}>
            {t('panel.run.go_fix')}
          </button>
        {/if}
        {#if conclusion.extra}
          <button type="button" class="link extra panel-link" data-testid="panel-run-extra" onclick={() => onGoFix?.()}>
            {conclusion.extra}
          </button>
        {/if}
      </p>

      {#if permissionDenied && state.conclusion.level === 'restricted'}
        <p class="restart" data-testid="panel-run-restart-hint">
          <!-- 票 21：整句仍是「授权后要重启同传箱」，动作词只出现一次（作为按钮本体），不再并排重复。 -->
          <span>{t('perm.restart_hint_prefix')}</span>
          <button
            type="button"
            class="link panel-link"
            data-testid="panel-run-restart"
            onclick={() => void commands.appRestart()}
          >
            {t('perm.restart_action')}
          </button>
        </p>
      {/if}
    </div>

    <div class="pipeline" data-role="pipeline">
      {#if phaseLine}
        <p class="phase" data-testid="panel-run-phase" role="status">{phaseLine}</p>
      {/if}

      <p class="listen" data-testid="panel-run-listen" data-listening={state.listen.active ? 'true' : 'false'}>
        <span class="dot" class:on={state.listen.active} aria-hidden="true"></span>
        <span>{listening}</span>
      </p>
    </div>
  </div>

  {#if undoVisible && !runEnabled}
    <button type="button" class="undo" data-testid="panel-run-undo" onclick={() => onToggleRun(true)}>
      {t('panel.run.undo')}{#if undoNotice}<span class="undo-notice"> · {t('panel.run.undo_notice')}</span>{/if}
    </button>
  {/if}
</Group>

<style>
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 28px;
  }

  .label {
    font-size: var(--fs-body);
    font-weight: 500;
  }

  /* 只读事实与开关分开：一条细线把它们收成「状态区」，结论在上、管道在下。 */
  .readonly {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-left: 8px;
    border-left: 2px solid var(--line);
  }

  .conclusion-block,
  .pipeline {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .status {
    margin: 0;
    font-size: var(--fs-body);
    font-weight: 600;
  }

  .conclusion,
  .phase,
  .restart,
  .listen {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    color: var(--ink-2);
    font-size: var(--fs-small);
    line-height: 1.5;
  }

  /* 「能不能用」是结论，比管道事实更重；管道里的过渡态更轻，避免三条状态抢同一层。 */
  .conclusion {
    color: var(--ink);
    font-size: var(--fs-title-sm); /* 票 21：首屏最大文字是结论，不是开关行名「运行中」 */
    font-weight: 500;
  }

  /* 结论点（A · Console）：形状 + 文字共同表达状态；颜色由 conclusion.ts 的 dotColor 统一给（两处共用）。 */
  .conclusion-dot {
    flex: none;
    width: 6px;
    height: 6px;
    border-radius: 2px;
    background: var(--state-unknown);
  }

  .phase {
    color: var(--ink-2);
  }

  /* 在听 = ink 实心圆点；没在听 = ink-3 空心圆点（令牌 §2.3 R15）；文字本身区分，不靠颜色。 */
  .dot {
    box-sizing: border-box;
    flex: none;
    width: 7px;
    height: 7px;
    border: 1px solid var(--ink-3);
    border-radius: 50%;
  }

  .dot.on {
    border-color: var(--ink);
    background: var(--ink);
  }

  /* 命中区与皮肤在 styles/panel.css 的 .panel-link（票 18）。 */
  .extra {
    color: var(--ink-2);
    text-decoration: underline;
  }

  .undo {
    align-self: flex-start;
    padding: 0;
    border: 0;
    background: none;
    color: var(--ink);
    font: inherit;
    font-size: var(--fs-small);
    text-decoration: underline;
    cursor: pointer;
  }
</style>
