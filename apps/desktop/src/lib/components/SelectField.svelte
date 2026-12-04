<script lang="ts" module>
  export interface SelectOption {
    value: string;
    label: string;
    disabled?: boolean;
  }
</script>

<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLSelectAttributes } from 'svelte/elements';
  import { NativeSelect } from '$lib/components/ui/native-select';

  // 下拉（票 77 定案）：全应用唯一的可选项下拉，包 ui/native-select——DOM 仍是原生 select 元素，
  // 键盘上下/Home/End/Esc/Enter、role=combobox 与焦点返回都由系统原生控件承担；
  // data-testid/aria-*/onchange 等直接落在 select 上，测试沿用 `fireEvent.change(select, ...)`（见 lib/test/select.ts）。
  // 页面不得再写裸 select 标签，也不使用第二套列表下拉（旧 ui/select 已删除）。
  let {
    value = $bindable(''),
    options,
    size = 'default',
    class: cls = '',
    children,
    ...rest
  }: Omit<HTMLSelectAttributes, 'size' | 'value'> & {
    value?: string;
    options?: SelectOption[];
    size?: 'sm' | 'default';
    children?: Snippet;
  } = $props();
</script>

<NativeSelect bind:value {size} class={cls} {...rest}>
  {#if options}
    {#each options as o (o.value)}
      <option value={o.value} disabled={o.disabled}>{o.label}</option>
    {/each}
  {/if}
  {@render children?.()}
</NativeSelect>
