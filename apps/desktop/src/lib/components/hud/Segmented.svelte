<script module lang="ts">
  import type { Component } from 'svelte';
  export interface SegmentOption<T extends string> {
    value: T;
    label: string;
    icon?: Component<{ size?: number; 'aria-hidden'?: boolean | 'true' | 'false' }>;
    disabled?: boolean;
  }
</script>

<script lang="ts" generics="V extends string">
  import { ToggleGroup } from 'bits-ui';

  // HUD 分段选择（N-834：与主窗 Segmented 皮肤拆分，只用 --hud-*）。
  // 单选、必选一项：基于 bits-ui ToggleGroup，方向键移动、空格/回车选中；再点已选项不会取消选择。
  let {
    value = $bindable(),
    options,
    label,
    onchange,
    ...rest
  }: {
    value: V;
    options: SegmentOption<V>[];
    /** 整组的可访问名称。 */
    label: string;
    onchange?: (v: V) => void;
    [key: string]: unknown;
  } = $props();

  function onValueChange(v: string) {
    if (!v || v === value) return; // 单选组点已选项会变空：忽略
    value = v as V;
    onchange?.(value);
  }
</script>

<ToggleGroup.Root type="single" bind:value={() => value, onValueChange} aria-label={label} class="hud-seg" data-testid="segmented" {...rest}>
  {#each options as o (o.value)}
    <ToggleGroup.Item value={o.value} disabled={o.disabled} class="hud-seg-item" data-testid="segmented-{o.value}">
      {#if o.icon}<o.icon size={14} aria-hidden="true" />{/if}
      <span>{o.label}</span>
    </ToggleGroup.Item>
  {/each}
</ToggleGroup.Root>

<style>
  :global(.hud-seg) {
    display: inline-flex;
    gap: 2px;
    padding: 2px;
    border-radius: var(--hud-r);
    background: var(--hud-line);
  }
  :global(.hud-seg-item) {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-height: var(--hit-hud);
    padding: 0 10px;
    border: 0;
    border-radius: calc(var(--hud-r) - 2px);
    background: transparent;
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
    white-space: nowrap;
  }
  :global(.hud-seg-item:hover:not(:disabled)) {
    background: var(--hud-hover);
    color: var(--hud-ink);
  }
  :global(.hud-seg-item[data-state='on']) {
    background: var(--hud-active);
    color: var(--hud-ink);
    font-weight: 600;
  }
  :global(.hud-seg-item:focus-visible) {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  :global(.hud-seg-item:disabled) {
    opacity: 0.4;
    cursor: not-allowed;
  }
</style>
