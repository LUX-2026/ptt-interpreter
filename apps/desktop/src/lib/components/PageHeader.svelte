<script lang="ts">
  import type { Snippet } from 'svelte';

  // 页面标题：窗口大标题 22px + 一句说明 + 右侧操作。`id` 供 <main aria-labelledby> 引用。
  let {
    title,
    description,
    id,
    actions,
  }: { title: string; description?: string; id?: string; actions?: Snippet } = $props();
</script>

<header class="flex flex-wrap items-end justify-between gap-3">
  <div class="min-w-0">
    <h1 {id} tabindex="-1" class="m-0 text-display leading-tight font-semibold">{title}</h1>
    {#if description}<p class="m-0 mt-1 text-body text-[var(--ink-2)]">{description}</p>{/if}
  </div>
  {#if actions}<div class="flex items-center gap-2">{@render actions()}</div>{/if}
</header>
