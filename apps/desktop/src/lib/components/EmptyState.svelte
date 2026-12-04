<script lang="ts">
  import type { Component, Snippet } from 'svelte';
  import * as Empty from '$lib/components/ui/empty';
  import { cn } from '$lib/utils';

  // 空状态（N-833：外壳 ui/empty）：图标 + 一句标题 + 一句说明 + 可选操作（UI设计 §18.2：告诉用户下一步做什么）。
  let {
    icon: Icon,
    title,
    description,
    compact = false,
    children,
    ...rest
  }: {
    icon?: Component<{ size?: number; 'aria-hidden'?: boolean | 'true' | 'false' }>;
    title: string;
    description?: string;
    compact?: boolean;
    children?: Snippet;
    [key: string]: unknown;
  } = $props();
</script>

<Empty.Root {...rest} class={cn('flex-none gap-2 rounded-none border-0 text-pretty', compact ? 'px-4 py-6' : 'px-6 py-12')}>
  {#if Icon}
    <span class="mb-1 flex h-11 w-11 items-center justify-center rounded-full bg-[var(--surface-2)] text-[var(--ink-2)]">
      <Icon size={22} aria-hidden="true" />
    </span>
  {/if}
  <p class="m-0 text-title-sm font-semibold">{title}</p>
  {#if description}<p class="m-0 max-w-sm text-body text-[var(--ink-2)]">{description}</p>{/if}
  {#if children}<div class="mt-2 flex flex-wrap items-center justify-center gap-2">{@render children()}</div>{/if}
</Empty.Root>
