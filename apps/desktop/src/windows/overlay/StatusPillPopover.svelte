<script lang="ts">
  import LevelMeter from '$lib/components/hud/LevelMeter.svelte';
  import { t } from '$lib/i18n';
  import type { PillState } from '$lib/pill/pill';

  // 状态胶囊点开的弹层内容（01 §2.4 Popover 内）：标题=胶囊文案、一句原因、“同传箱送出的声音”电平（只读）、固定说明、按钮。
  // 只陈述同传箱这一侧能确认的事实，没有“软提示行”（D5/D20/F-12）；电平只在有真实数据时渲染（D59）。
  // 静音态按钮是 [取消静音]，其余是 [静音我的麦克风]；红行（#3/#4）带 [自测一下]。
  let {
    state,
    level,
    onmute,
    onselftest,
    onaction,
  }: {
    state: PillState;
    /** 同传箱送出的声音电平 0..1；无数据 null。 */
    level: number | null;
    onmute: () => void;
    onselftest: () => void;
    /** PillState.action 的“修复行”（装驱动/去选麦克风/打开系统设置…）；不传则不显示。 */
    onaction?: (id: NonNullable<PillState['action']>['id']) => void;
  } = $props();

  const muted = $derived(state.k === 'mute_user');
  const showSelftest = $derived(state.tone === 'bad');
  // 取消静音走静音钮（同一动作），不重复出现在修复行
  const fix = $derived(state.action && state.action.id !== 'unmute' ? state.action : null);
</script>

<div class="body" data-testid="pill-popover">
  <p class="title" data-testid="pill-popover-title">{state.text}</p>
  {#if state.why}<p class="why" data-testid="pill-popover-why">{state.why}</p>{/if}
  <LevelMeter level={state.k === 'orig' || state.k === 'tr' ? level : null} label={t('status.popover.levels_label')} />
  <p class="note">{t('status.popover.disclaimer')}</p>
  <div class="actions">
    <button type="button" class="act" data-testid="pill-popover-mute" onclick={onmute}>{muted ? t('status.action.unmute') : t('menu.mute.on')}</button>
    {#if fix}
      <button type="button" class="act" data-testid="pill-popover-fix" onclick={() => onaction?.(fix.id)}>{fix.label}</button>
    {/if}
    {#if showSelftest}
      <button type="button" class="act" data-testid="pill-popover-selftest" onclick={onselftest}>{t('common.selftest')}</button>
    {/if}
  </div>
</div>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 240px;
  }
  .title {
    margin: 0;
    font-weight: 700;
    color: var(--hud-ink);
  }
  .why,
  .note {
    margin: 0;
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .act {
    min-height: 28px;
    padding: 0 var(--space-3);
    border: 0;
    border-radius: var(--hud-r);
    background: var(--hud-hover);
    color: var(--hud-ink);
    cursor: pointer;
  }
  .act:hover {
    background: var(--hud-active);
  }
  .act:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
</style>
