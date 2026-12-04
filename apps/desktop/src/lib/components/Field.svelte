<script lang="ts">
  import type { Snippet } from 'svelte';
  import { Label } from '$lib/components/ui/label';

  // 表单行（N-833：标签用 ui/label）：标签 + 控件 + 一句白话说明 + 可选错误。layout=row 时标签在左、控件在右（设置页常用）。
  let {
    label,
    for: forId,
    labelId,
    hint,
    error,
    layout = 'stack',
    children,
  }: {
    label: string;
    for?: string;
    labelId?: string;
    hint?: string;
    error?: string | null;
    layout?: 'stack' | 'row';
    children?: Snippet;
  } = $props();
</script>

<div class={layout === 'row' ? 'flex flex-wrap items-center justify-between gap-x-6 gap-y-2' : 'flex flex-col gap-1.5'}>
  <div class="min-w-0 {layout === 'row' ? 'flex-1 basis-56' : ''}">
    {#if forId}
      <Label for={forId} id={labelId} class="text-body leading-normal">{label}</Label>
    {:else}
      <span id={labelId} class="text-body font-medium">{label}</span>
    {/if}
    {#if hint && layout === 'row'}<p class="m-0 text-small text-[var(--ink-2)]">{hint}</p>{/if}
  </div>
  <div class="flex min-w-0 flex-col gap-1.5 {layout === 'row' ? 'items-end' : ''}">
    {@render children?.()}
    {#if hint && layout === 'stack'}<span class="text-small text-[var(--ink-2)]">{hint}</span>{/if}
    {#if error}<span class="text-small text-[var(--bad)]" role="alert">{error}</span>{/if}
  </div>
</div>
