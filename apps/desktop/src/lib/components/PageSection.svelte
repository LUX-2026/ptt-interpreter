<script lang="ts">
  import type { Snippet } from 'svelte';

  // 页内小节（N-832）：不带卡片外壳的“小标题 + 一句说明 + 内容”，二级页里把内容按主题分段用。
  // 标题是 <h2>；页面大标题（h1）仍由 PageHeader 承担。
  let {
    title,
    description,
    id,
    actions,
    children,
  }: { title: string; description?: string; id?: string; actions?: Snippet; children?: Snippet } = $props();
</script>

<section class="flex flex-col gap-3" aria-labelledby={id}>
  <header class="flex flex-wrap items-end justify-between gap-2">
    <div class="min-w-0">
      <h2 {id} class="m-0 text-title-sm font-semibold">{title}</h2>
      {#if description}<p class="m-0 mt-0.5 text-small text-[var(--ink-2)]">{description}</p>{/if}
    </div>
    {#if actions}<div class="flex items-center gap-2">{@render actions()}</div>{/if}
  </header>
  {@render children?.()}
</section>
