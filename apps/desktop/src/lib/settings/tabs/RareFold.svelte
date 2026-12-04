<script lang="ts">
  import type { Snippet } from 'svelte';
  import ChevronRight from '@lucide/svelte/icons/chevron-right';

  // 组内折叠（N-837A）：分组卡底部的“高级选项”，收起不常用的项。和 Fold 不同：内容始终挂载（只是看不见），
  // 所以行内保存状态、测试里的 testid 都不受展开与否影响；深链命中（forceOpen）时展开。
  let {
    title,
    testid,
    forceOpen = false,
    children,
  }: { title: string; testid: string; forceOpen?: boolean; children?: Snippet } = $props();
</script>

<details class="group border-t border-[var(--line)]" open={forceOpen || undefined} data-testid={testid}>
  <summary class="flex h-10 cursor-pointer list-none items-center gap-1 text-small text-[var(--ink-2)] marker:hidden [&::-webkit-details-marker]:hidden">
    <ChevronRight size={14} class="transition-transform group-open:rotate-90" aria-hidden="true" />
    {title}
  </summary>
  <div class="flex flex-col">{@render children?.()}</div>
</details>
