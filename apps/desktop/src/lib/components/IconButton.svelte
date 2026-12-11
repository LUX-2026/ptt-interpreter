<script lang="ts">
  import type { Component } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import { mergeProps } from 'bits-ui';
  import Tooltip from './Tooltip.svelte';

  // 图标按钮（主窗皮肤，方形 32）；label 必填，同时作 aria-label 与 tooltip；pressed 为开关态。
  // HUD 版在 hud/IconButton.svelte（N-834 皮肤拆分，两侧互不引用）。
  let {
    icon: Icon,
    label,
    pressed,
    badge,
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
    tooltip?: boolean;
  } = $props();
</script>

{#snippet btn(tipProps: Record<string, unknown>)}
  <button
    type="button"
    {...mergeProps(tipProps, rest)}
    aria-label={label}
    aria-pressed={pressed}
    data-variant="light"
    class="ptt-ib {cls}"
  >
    <Icon size={18} aria-hidden="true" />
    {#if badge}
      <span class="ptt-ib-badge" aria-hidden="true" data-testid="icon-button-badge">{typeof badge === 'number' ? badge : ''}</span>
    {/if}
  </button>
{/snippet}

{#if tooltip}
  <Tooltip content={label} trigger={btn} />
{:else}
  {@render btn({})}
{/if}

<style>
  .ptt-ib {
    position: relative;
    display: inline-grid;
    place-items: center;
    padding: 0;
    border: 0;
    background: transparent;
    border-radius: var(--radius);
    transition:
      background-color var(--dur-fast) var(--ease),
      opacity var(--dur-fast) var(--ease);
  }
  /* 任务窗皮肤：跟随系统浅/深 */
  .ptt-ib[data-variant='light'] {
    width: var(--hit-min);
    height: var(--hit-min);
    color: var(--ink-2);
  }
  .ptt-ib[data-variant='light']:hover:not(:disabled) {
    background: var(--surface-2);
    color: var(--ink);
  }
  .ptt-ib[data-variant='light'][aria-pressed='true'] {
    background: var(--accent-soft);
    color: var(--accent);
  }
  .ptt-ib-badge {
    position: absolute;
    top: 2px;
    right: 2px;
    min-width: 8px;
    height: 8px;
    padding: 0 3px;
    border-radius: var(--radius-pill);
    background: var(--accent-danger);
    color: var(--ink);
    font-size: var(--fs-badge);
    line-height: 8px;
    font-weight: 700;
  }
</style>
