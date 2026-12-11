<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import Loader2 from '@lucide/svelte/icons/loader-circle';
  import { Button as UiButton } from '$lib/components/ui/button';
  import { cn } from '$lib/utils';

  // 统一按钮（N-833：内核 ui/button）：primary（主操作 accent-primary）/ speak（说话 accent-speak）/ secondary（默认）/ ghost / danger（描边红）/ danger-solid（危险实心，票 10 从页脚/确认块抽入）。
  // 对外 API 不变。loading 时禁用并显示转圈（文字保留，读屏用 aria-busy）。
  type Variant = 'primary' | 'speak' | 'secondary' | 'ghost' | 'danger' | 'danger-solid';
  type Size = 'sm' | 'md' | 'lg';
  let {
    variant = 'secondary',
    size = 'md',
    loading = false,
    full = false,
    class: cls = '',
    children,
    ...rest
  }: HTMLButtonAttributes & {
    variant?: Variant;
    size?: Size;
    loading?: boolean;
    full?: boolean;
    children?: Snippet;
  } = $props();

  // 字号：项目正文 13px（text-body），不用 shadcn 默认 14px。
  const sizes: Record<Size, string> = {
    sm: 'h-7 px-2.5 text-small',
    md: 'h-8 px-3.5 text-body',
    lg: 'h-11 px-6 text-title-sm font-semibold',
  };
  const hoverAccent = 'hover:bg-[color-mix(in_srgb,var(--accent-primary)_88%,black)]';
  const hoverSpeak = 'hover:bg-[color-mix(in_srgb,var(--accent-speak)_88%,black)]';
  // secondary/danger：控件边界用 --line-strong（≥3:1，不用 shadcn 默认的 --border 装饰线），固定暗色一套。
  const variants: Record<Variant, { ui: 'default' | 'outline' | 'ghost'; cls: string }> = {
    primary: { ui: 'default', cls: `shadow-[var(--shadow-card)] ${hoverAccent}` },
    speak: { ui: 'default', cls: `bg-[var(--accent-speak)] text-[var(--on-accent-primary)] shadow-[var(--shadow-card)] ${hoverSpeak}` },
    secondary: {
      ui: 'outline',
      cls: 'border-[var(--line-strong)] bg-[var(--surface)] text-[var(--ink)] shadow-[var(--shadow-card)] hover:bg-[var(--surface-2)] dark:border-[var(--line-strong)] dark:bg-[var(--surface)] dark:hover:bg-[var(--surface-2)]',
    },
    ghost: { ui: 'ghost', cls: 'text-[var(--ink-2)] hover:bg-[var(--surface-2)] hover:text-[var(--ink)] dark:hover:bg-[var(--surface-2)]' },
    danger: {
      ui: 'outline',
      cls: 'border-[var(--accent-danger)] bg-[var(--surface)] text-[var(--danger-ink)] hover:bg-[var(--bad-soft)] dark:border-[var(--accent-danger)] dark:bg-[var(--surface)] dark:hover:bg-[var(--bad-soft)]',
    },
    'danger-solid': {
      ui: 'default',
      cls: 'bg-[var(--accent-danger)] text-[var(--on-bad)] shadow-[var(--shadow-card)] hover:bg-[color-mix(in_srgb,var(--accent-danger)_88%,black)]',
    },
  };
  const v = $derived(variants[variant]);
</script>

<UiButton
  {...rest as Record<string, unknown>}
  variant={v.ui}
  data-variant={variant}
  disabled={rest.disabled || loading}
  aria-busy={loading || undefined}
  class={cn('gap-2 whitespace-nowrap', sizes[size], v.cls, full && 'w-full', cls)}
>
  {#if loading}<Loader2 size={14} class="ptt-spin" aria-hidden="true" />{/if}
  {@render children?.()}
</UiButton>
