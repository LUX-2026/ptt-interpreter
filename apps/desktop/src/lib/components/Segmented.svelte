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

  // 分段选择（单选，必选一项）：基于 bits-ui ToggleGroup，方向键移动、空格/回车选中。
  // 主窗皮肤（HUD 版在 hud/Segmented.svelte，N-834）；再点已选项不会取消选择。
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

<ToggleGroup.Root type="single" bind:value={() => value, onValueChange} aria-label={label} class="ptt-seg ptt-seg-light" data-testid="segmented" {...rest}>
  {#each options as o (o.value)}
    <ToggleGroup.Item value={o.value} disabled={o.disabled} class="ptt-seg-item" data-testid="segmented-{o.value}">
      {#if o.icon}<o.icon size={14} aria-hidden="true" />{/if}
      <span>{o.label}</span>
    </ToggleGroup.Item>
  {/each}
</ToggleGroup.Root>

<style>
  :global(.ptt-seg) {
    display: inline-flex;
    gap: 2px;
    padding: 2px;
    border-radius: var(--radius);
  }
  :global(.ptt-seg-item) {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0 10px;
    border: 0;
    border-radius: calc(var(--radius) - 2px);
    background: transparent;
    font-size: var(--fs-small);
    white-space: nowrap;
  }
  /* 任务窗 */
  :global(.ptt-seg-light) {
    background: var(--surface-2);
    border: 1px solid var(--line-strong);
  }
  :global(.ptt-seg-light .ptt-seg-item) {
    min-height: 28px;
    color: var(--ink-2);
  }
  :global(.ptt-seg-light .ptt-seg-item:hover:not(:disabled)) {
    background: var(--surface);
  }
  :global(.ptt-seg-light .ptt-seg-item[data-state='on']) {
    background: var(--surface);
    color: var(--accent);
    font-weight: 600;
    box-shadow: var(--shadow-card);
  }
  /* 票 31 P1-1：锁定态下未选中项压暗提示不可点；已选中项保留完整选中填充与文字色，
     否则会话锁定（methodLocked）时选中与未选中同样暗，看不出当前方式。 */
  :global(.ptt-seg-item:disabled) {
    cursor: not-allowed;
  }
  :global(.ptt-seg-item:disabled:not([data-state='on'])) {
    opacity: 0.4;
  }
</style>
