<script lang="ts">
  import type { Snippet } from 'svelte';
  import { Badge as UiBadge } from '$lib/components/ui/badge';
  import { cn } from '$lib/utils';

  // 小标签（N-833：内核 ui/badge）：语义色底 + 文字（不只靠颜色）。
  let {
    tone = 'neutral',
    class: cls = '',
    children,
    ...rest
  }: {
    tone?: 'neutral' | 'listen' | 'speak' | 'ok' | 'warn' | 'bad';
    class?: string;
    children?: Snippet;
    [key: string]: unknown;
  } = $props();

  const tones = {
    neutral: 'bg-[var(--surface-2)] text-[var(--ink-2)] border-[var(--line)]',
    // 胶囊底随语气；文字一律 ink/ink-2（令牌.md §2.3：状态色不用于文字，错误文字用 danger-ink）
    listen: 'bg-[var(--tr-soft)] text-[var(--ink)] border-transparent',
    speak: 'bg-[var(--accent-speak-soft)] text-[var(--ink)] border-transparent',
    ok: 'bg-[var(--ok-soft)] text-[var(--ink)] border-transparent',
    warn: 'bg-[var(--warn-soft)] text-[var(--ink)] border-transparent',
    bad: 'bg-[var(--bad-soft)] text-[var(--danger-ink)] border-transparent',
  } as const;
</script>

<!-- ui/badge 默认 rounded-4xl + h-5；这里保持项目的胶囊圆角、12px 字号、随内容的高度 -->
<UiBadge {...rest} variant="secondary" class={cn('h-auto rounded-[var(--radius-pill)] py-0.5 text-small', tones[tone], cls)}>{@render children?.()}</UiBadge>
