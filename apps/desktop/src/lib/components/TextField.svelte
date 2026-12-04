<script lang="ts">
  import { untrack } from 'svelte';
  import type { HTMLInputAttributes } from 'svelte/elements';
  import Field from './Field.svelte';
  import { Input } from '$lib/components/ui/input';
  import { cn } from '$lib/utils';
  import { wantsKey, type WantsKeyParams } from '$lib/window/hud';

  // 单行输入（N-833：内核 ui/input）：统一高度/边框/焦点环/错误态（aria-invalid + 下方错误文字，不只靠颜色）。
  // hudKey：给了就在 HUD/非激活窗口里按需取键（wantsKey），值为窗口 label 或完整参数。
  let {
    value = $bindable(''),
    label,
    hint,
    error,
    hudKey,
    id: idProp,
    class: cls = '',
    ...rest
  }: Omit<HTMLInputAttributes, 'value'> & {
    value?: string;
    label: string;
    hint?: string;
    error?: string | null;
    hudKey?: string | WantsKeyParams;
  } = $props();

  const uid = $props.id();
  let id = $derived(idProp ?? `tf-${uid}`);
  let keyParams = $derived<WantsKeyParams>(
    typeof hudKey === 'string' ? { label: hudKey } : (hudKey ?? { label: '', disabled: true }),
  );
  let el = $state<HTMLInputElement | null>(null);
  // 与原 use:wantsKey 等价：挂载时创建一次，参数变化只走 update（不重建，避免丢失待归还的失焦计时）。
  let keyAction: ReturnType<typeof wantsKey> | null = null;
  $effect(() => {
    if (!el) return;
    const a = wantsKey(el, untrack(() => keyParams));
    keyAction = a;
    return () => {
      keyAction = null;
      a.destroy();
    };
  });
  $effect(() => {
    keyAction?.update(keyParams);
  });
</script>

<Field {label} for={id} {hint} {error}>
  <Input
    {...rest as Record<string, unknown>}
    {id}
    bind:ref={el}
    bind:value
    aria-invalid={error ? 'true' : undefined}
    data-testid="text-field"
    class={cn('border-[var(--line-strong)] bg-[var(--surface)] text-body md:text-body dark:bg-[var(--surface)]', cls)}
  />
</Field>
