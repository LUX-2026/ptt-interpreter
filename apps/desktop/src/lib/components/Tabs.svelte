<script lang="ts" module>
  export interface TabItem {
    id: string;
    label: string;
    disabled?: boolean;
  }
</script>

<script lang="ts">
  import type { Snippet } from 'svelte';
  import * as UiTabs from '$lib/components/ui/tabs';
  import { cn } from '$lib/utils';

  // 标签组（N-833：内核 ui/tabs = bits-ui Tabs，ARIA APG tabs，03 §0.6）：
  //  tablist(aria-label) > tab(aria-selected，roving tabindex，仅选中者 tabindex=0) + 一个 tabpanel(aria-labelledby, tabindex=0)。
  //  ←/→ 移到上/下一个（跳过 disabled）并立即激活，首尾循环；Home/End 到首/尾；↑/↓ 不处理；焦点留在标签上。
  //  children(active) 渲染当前面板内容（TabbedPanel = Tabs + 内容区，不另建组件）。
  let {
    tabs,
    value = $bindable(''),
    label,
    onchange,
    children,
    sticky = false,
    actions,
  }: {
    tabs: TabItem[];
    value?: string;
    /** tablist 的读屏名（如“设置分类”，由调用方传入）。 */
    label: string;
    onchange?: (id: string) => void;
    /** 吸顶 + 条高 44（设置六标签，03 §0.1/§0.2；02 §2.7 已回写为同值）。 */
    sticky?: boolean;
    children?: Snippet<[string]>;
    /** 标签条右侧的附加动作（设置搜索，票 74）；只在标签行内，不进面板。 */
    actions?: Snippet;
  } = $props();

  const enabled = $derived(tabs.filter((t) => !t.disabled));
  const active = $derived(tabs.find((t) => t.id === value && !t.disabled) ?? enabled[0]);
</script>

<UiTabs.Root
  value={active?.id ?? ''}
  onValueChange={(id: string) => {
    if (id === value) return;
    value = id;
    onchange?.(id);
  }}
  class="gap-0"
  data-testid="tabs"
>
  <div
    class={cn(
      'flex items-center gap-2',
      // 设置标签条（03 §0.2）：高 44、吸顶、灰轨 + 选中白块；右侧可挂搜索框。
      sticky && 'sticky top-0 z-5 h-11 rounded-[var(--radius)] bg-[var(--surface-2)] p-1 shadow-[0_-12px_0_var(--bg)]',
    )}
  >
    <UiTabs.List
      aria-label={label}
      variant={sticky ? 'default' : 'line'}
      class={cn(
        'h-auto justify-start gap-1 rounded-none border-b border-[var(--line)] p-0 group-data-horizontal/tabs:h-auto',
        sticky
          ? 'h-full min-w-0 flex-1 border-b-0 p-0 group-data-horizontal/tabs:h-full'
          : 'w-full',
      )}
    >
      {#each tabs as tab (tab.id)}
        {@const sel = active?.id === tab.id}
        <UiTabs.Trigger
          value={tab.id}
          disabled={tab.disabled}
          data-testid="tab-{tab.id}"
          class={cn(
            'min-h-8 flex-none rounded-none px-3.5 text-body text-[var(--ink-2)] hover:text-[var(--ink)] data-active:bg-transparent data-active:font-semibold data-active:text-[var(--accent)] dark:data-active:bg-transparent dark:data-active:border-transparent',
            !sticky && 'h-auto self-stretch after:bottom-0 after:bg-[var(--accent)]',
            sticky &&
              'h-9 min-h-9 flex-1 rounded-[calc(var(--radius)-2px)] px-4 data-active:bg-[var(--surface)] data-active:font-medium data-active:text-[var(--ink)] data-active:shadow-[var(--shadow-card)] dark:data-active:bg-[var(--surface)] after:hidden',
          )}
          data-sel={sel || undefined}
        >
          {tab.label}
        </UiTabs.Trigger>
      {/each}
    </UiTabs.List>
    {#if actions}
      <div class="w-64 flex-none" data-testid="tabs-actions">{@render actions()}</div>
    {/if}
  </div>
  {#if children}
    <UiTabs.Content value={active?.id ?? ''} data-testid="tabpanel" class="text-body outline-none focus-visible:outline-2 focus-visible:outline-[var(--accent)]">
      {@render children(active?.id ?? '')}
    </UiTabs.Content>
  {/if}
</UiTabs.Root>
