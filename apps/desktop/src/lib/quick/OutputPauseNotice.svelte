<script lang="ts">
  import { t, tf } from '$lib/i18n';
  import type { QuickController } from './controller.svelte';
  import { outputPauseView } from './outputPause';

  // 输出暂停常驻提示（N-140）：一键全停“输出已暂停（含原声）”与“已静音我的发言”两种暂停，文案与按钮不同；
  // 只要还处于暂停就一直显示（不自动消失），并给恢复入口。常驻 role=status 的 live 区：出现/变化时读屏播报一次，
  // 同一状态不重复念（DOM 不变不会再念）。字幕窗固定深色。
  // skipPanic：空态居中版已显示「已全停」时横幅不重复；centered：内容区居中版（01 §2.7「已全停」）
  let { controller, skipPanic = false, centered = false }: { controller: QuickController; skipPanic?: boolean; centered?: boolean } = $props();
  const view = $derived.by(() => {
    const v = outputPauseView(controller.state.tray);
    return v && skipPanic && v.kind === 'panic' ? null : v;
  });
  const hint = $derived(view?.hotkey ? tf('overlay.output_paused.hotkey', { key: view.hotkey }) : null);
</script>

<div role="status" aria-live="polite" aria-atomic="true" data-testid={skipPanic && outputPauseView(controller.state.tray)?.kind === 'panic' ? undefined : 'output-pause-live'} class="contents">
  {#if view}
    <div class="row" class:centered class:panic={view.kind === 'panic'} data-testid="output-pause" data-kind={view.kind}>
      <span class="text">{t(view.textKey)}{hint ? ` ${hint}` : ''}</span>
      <button type="button" class="hud-btn" data-testid="output-pause-action" onclick={() => void controller.run(view.actionId)}>{t(view.actionLabelKey)}</button>
    </div>
  {/if}
</div>

<style>
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 4px 10px;
    border-radius: var(--hud-r);
    background: var(--hud-warn-soft);
    color: var(--hud-ink);
    font-size: var(--hud-fs);
  }
  /* 全停比静音更严重（原声也没出去）：偏红，并有 ■✕ 形状前缀，不只靠颜色 */
  .row.panic {
    background: var(--hud-bad-soft);
    font-weight: 600;
  }
  .row.panic::before {
    content: '■✕';
    font-family: var(--font-mono, monospace);
  }
  .row.centered {
    justify-content: center;
    text-align: center;
    background: transparent;
    font-size: var(--hud-fs-md);
  }
  .row.centered::before {
    content: none;
  }
  .text {
    min-width: 0;
    flex: 1 1 auto;
  }
</style>
