<script lang="ts">
  import type { Snippet } from 'svelte';
  import Info from '@lucide/svelte/icons/info';
  import CircleCheck from '@lucide/svelte/icons/circle-check';
  import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
  import CircleX from '@lucide/svelte/icons/circle-x';
  import * as UiAlert from '$lib/components/ui/alert';
  import { cn } from '$lib/utils';

  // 提示条（N-833：外壳 ui/alert）：图标 + 文字 + 可选操作。图标形状 + 文字 + 颜色三重编码。
  // role 默认按语气：bad/warn 用 alert，其余 status；可显式覆盖。
  let {
    tone = 'info',
    role,
    class: cls = '',
    actions,
    children,
    ...rest
  }: {
    tone?: 'info' | 'ok' | 'warn' | 'bad';
    role?: 'alert' | 'status' | 'none';
    class?: string;
    actions?: Snippet;
    children?: Snippet;
    [key: string]: unknown;
  } = $props();

  const icons = { info: Info, ok: CircleCheck, warn: TriangleAlert, bad: CircleX } as const;
  const styles = {
    info: 'bg-[var(--surface-2)] border-[var(--line)] [--tone:var(--ink-2)]',
    ok: 'bg-[var(--ok-soft)] border-[color-mix(in_srgb,var(--ok)_35%,transparent)] [--tone:var(--ok)]',
    warn: 'bg-[var(--warn-soft)] border-[color-mix(in_srgb,var(--warn)_40%,transparent)] [--tone:var(--warn)]',
    bad: 'bg-[var(--bad-soft)] border-[color-mix(in_srgb,var(--accent-danger)_40%,transparent)] [--tone:var(--danger-ink)]',
  } as const;
  const Icon = $derived(icons[tone]);
  const r = $derived(role === 'none' ? undefined : (role ?? (tone === 'bad' || tone === 'warn' ? 'alert' : 'status')));
</script>

<UiAlert.Root
  {...rest}
  role={r}
  class={cn('flex items-start gap-3 rounded-[var(--radius)] px-3 py-2.5 text-body text-[var(--ink)]', styles[tone], cls)}
>
  <span class="mt-0.5 shrink-0 text-[var(--tone)]"><Icon size={16} aria-hidden="true" /></span>
  <div class="min-w-0 flex-1 text-body">{@render children?.()}</div>
  {#if actions}<div class="flex shrink-0 items-center gap-2">{@render actions()}</div>{/if}
</UiAlert.Root>
