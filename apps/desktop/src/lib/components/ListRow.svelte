<script lang="ts">
  import type { Snippet } from 'svelte';

  // 设置项行：左 标题 + 一句白话说明，右 控件（children）。分隔线用 --line。
  // 传 onclick 时整行可点（渲染成 button，键盘可达）；此时右侧不要再放可交互控件。
  let {
    title,
    description,
    onclick,
    disabled = false,
    children,
    ...rest
  }: {
    title: string;
    description?: string;
    onclick?: () => void;
    disabled?: boolean;
    children?: Snippet;
    [key: string]: unknown;
  } = $props();
</script>

{#snippet body()}
  <span class="ptt-row-text">
    <span class="ptt-row-title">{title}</span>
    {#if description}<span class="ptt-row-desc">{description}</span>{/if}
  </span>
  <span class="ptt-row-ctl">{@render children?.()}</span>
{/snippet}

{#if onclick}
  <button type="button" {...rest} {disabled} {onclick} class="ptt-row ptt-row-click" data-testid="list-row">{@render body()}</button>
{:else}
  <div {...rest} class="ptt-row" data-testid="list-row">{@render body()}</div>
{/if}

<style>
  .ptt-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-6);
    min-height: 44px;
    padding: var(--space-2) var(--space-1);
    border-bottom: 1px solid var(--line);
    text-align: left;
  }
  .ptt-row:last-child {
    border-bottom: 0;
  }
  button.ptt-row-click {
    width: 100%;
    border-radius: 0;
    border-width: 0 0 1px;
    background: transparent;
  }
  button.ptt-row-click:hover:not(:disabled) {
    background: var(--surface-2);
  }
  .ptt-row-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
    flex: 1;
  }
  .ptt-row-title {
    font-size: var(--fs-body);
    font-weight: 500;
  }
  .ptt-row-desc {
    font-size: var(--fs-small);
    color: var(--ink-2);
  }
  .ptt-row-ctl {
    display: flex;
    align-items: center;
    flex-shrink: 0;
  }
</style>
