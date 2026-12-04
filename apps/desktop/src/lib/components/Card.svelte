<script lang="ts">
  import type { Snippet } from 'svelte';
  import * as UiCard from '$lib/components/ui/card';
  import { cn } from '$lib/utils';

  // 圆角分组卡片（N-833：内核 ui/card）：可选标题/说明/右上角操作；tone 给听/说通道一条顶部色标。
  let {
    title,
    description,
    tone = 'none',
    padded = true,
    class: cls = '',
    actions,
    children,
    style: styleProp = '',
    ...rest
  }: {
    title?: string;
    description?: string;
    tone?: 'none' | 'listen' | 'speak';
    padded?: boolean;
    class?: string;
    /** 内联样式；与 tone 色标合并，不被覆盖。 */
    style?: string;
    actions?: Snippet;
    children?: Snippet;
    [key: string]: unknown;
  } = $props();

  const accent = $derived(tone === 'listen' ? 'var(--accent-listen)' : tone === 'speak' ? 'var(--accent-speak)' : null);
</script>

<UiCard.Root
  {...rest}
  class={cn(
    'gap-0 rounded-[var(--radius-lg)] border border-[var(--line)] py-0 text-body shadow-[var(--shadow-card)] ring-0',
    cls,
  )}
  style={[styleProp, accent ? `border-top: 2px solid ${accent}` : ''].filter(Boolean).join('; ') || undefined}
>
  {#if title || actions}
    <UiCard.Header class="flex items-start justify-between gap-3 px-4 pt-4">
      <div class="min-w-0">
        {#if title}<h3 class="m-0 text-title-sm font-semibold">{title}</h3>{/if}
        {#if description}<p class="m-0 mt-0.5 text-small text-[var(--ink-2)]">{description}</p>{/if}
      </div>
      {#if actions}<div class="flex shrink-0 items-center gap-2">{@render actions()}</div>{/if}
    </UiCard.Header>
  {/if}
  <UiCard.Content class={cn('flex flex-1 flex-col', padded ? 'p-4' : 'px-0')}>{@render children?.()}</UiCard.Content>
</UiCard.Root>
