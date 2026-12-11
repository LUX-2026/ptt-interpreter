<script lang="ts">
  import { untrack } from 'svelte';
  import type { HTMLTextareaAttributes } from 'svelte/elements';
  import Field from './Field.svelte';
  import { Textarea } from '$lib/components/ui/textarea';
  import { cn } from '$lib/utils';
  import { wantsKey, type WantsKeyParams } from '$lib/window/hud';

  // 多行输入（N-833：内核 ui/textarea）：同 TextField；给了 maxlength 时显示“已输入/上限”计数。
  // Enter 发送一类逻辑由调用方写，判定须 `!e.isComposing`（输入法组合中不算，04 册 F5）。
  let {
    value = $bindable(''),
    label,
    hint,
    error,
    hudKey,
    id: idProp,
    class: cls = '',
    ...rest
  }: Omit<HTMLTextareaAttributes, 'value'> & {
    value?: string;
    label: string;
    hint?: string;
    error?: string | null;
    hudKey?: string | WantsKeyParams;
  } = $props();

  const uid = $props.id();
  let id = $derived(idProp ?? `ta-${uid}`);
  let keyParams = $derived<WantsKeyParams>(
    typeof hudKey === 'string' ? { label: hudKey } : (hudKey ?? { label: '', disabled: true }),
  );
  let el = $state<HTMLElement | null>(null);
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
  <Textarea
    {...rest}
    {id}
    bind:ref={el}
    bind:value
    aria-invalid={error ? 'true' : undefined}
    data-testid="text-area"
    class={cn(
      'field-sizing-fixed min-h-16 resize-y border-[var(--line-strong)] bg-[var(--surface)] text-body md:text-body dark:bg-[var(--surface)]',
      cls,
    )}
  />
  {#if rest.maxlength}
    <span class="self-end text-small text-[var(--ink-2)]" data-testid="text-area-count">{value.length}/{rest.maxlength}</span>
  {/if}
</Field>
