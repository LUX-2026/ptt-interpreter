<script lang="ts">
  import type { Component } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import { mergeProps } from 'bits-ui';
  import Tooltip from './Tooltip.svelte';

  // HUD 图标按钮（N-834：与主窗 IconButton 皮肤拆分，只用 --hud-*）：方形 28；label 必填，同时作 aria-label 与 tooltip；pressed 为开关态。
  // 闲置图标不透明度 ≥60%（--hud-idle-opacity），悬停/聚焦/按下/prominent 为 100%（05 册 5.4）。
  let {
    icon: Icon,
    label,
    pressed,
    badge,
    prominent = false,
    tooltip = true,
    class: cls = '',
    ...rest
  }: HTMLButtonAttributes & {
    icon: Component<{ size?: number; 'aria-hidden'?: boolean | 'true' | 'false' }>;
    label: string;
    /** 开关态（aria-pressed）；不传则不是开关。 */
    pressed?: boolean;
    /** 右上角小圆点（true）或计数（数字）。语义由调用方写进 label。 */
    badge?: boolean | number;
    /** 始终 100% 不透明（暂停键、状态点这类会中必需操作）。 */
    prominent?: boolean;
    tooltip?: boolean;
  } = $props();
</script>

{#snippet btn(tipProps: Record<string, unknown>)}
  <button
    type="button"
    {...mergeProps(tipProps, rest)}
    aria-label={label}
    aria-pressed={pressed}
    data-variant="hud"
    data-prominent={prominent || undefined}
    class="hud-ib {cls}"
  >
    <Icon size={16} aria-hidden="true" />
    {#if badge}
      <span class="hud-ib-badge" aria-hidden="true" data-testid="icon-button-badge">{typeof badge === 'number' ? badge : ''}</span>
    {/if}
  </button>
{/snippet}

{#if tooltip}
  <Tooltip content={label} trigger={btn} />
{:else}
  {@render btn({})}
{/if}

<style>
  .hud-ib {
    position: relative;
    display: inline-grid;
    place-items: center;
    padding: 0;
    border: 0;
    background: transparent;
    border-radius: var(--hud-r);
    width: var(--hit-hud);
    height: var(--hit-hud);
    min-height: 0;
    color: var(--hud-ink);
    opacity: var(--hud-idle-opacity);
    transition:
      background-color var(--dur-fast) var(--ease),
      opacity var(--dur-fast) var(--ease);
  }
  .hud-ib[data-prominent],
  .hud-ib:hover:not(:disabled),
  .hud-ib:focus-visible,
  .hud-ib[aria-pressed='true'] {
    opacity: 1;
  }
  :global(.hud-surface:hover) .hud-ib,
  :global(.hud-surface:focus-within) .hud-ib {
    opacity: 1;
  }
  .hud-ib:hover:not(:disabled) {
    background: var(--hud-hover);
  }
  .hud-ib[aria-pressed='true'] {
    background: var(--hud-active);
  }
  .hud-ib:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  .hud-ib:disabled {
    opacity: 0.4;
  }
  .hud-ib-badge {
    position: absolute;
    top: 2px;
    right: 2px;
    min-width: 8px;
    height: 8px;
    padding: 0 3px;
    border-radius: var(--hud-r-pill);
    background: var(--hud-bad);
    color: var(--hud-chip-base);
    font-size: var(--hud-fs-3xs);
    line-height: 8px;
    font-weight: 700;
  }
</style>
