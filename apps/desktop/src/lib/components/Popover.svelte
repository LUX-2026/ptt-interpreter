<script lang="ts">
  import type { Snippet } from 'svelte';
  import { Popover } from 'bits-ui';

  // 弹层（主窗皮肤；HUD 版在 hud/Popover.svelte，N-834）：基于 bits-ui Popover。点外部/Esc 关闭并把焦点还给触发按钮。
  // trigger 片段拿到要摊到触发元素上的属性（IconButton 用 `{...props}` 即可，aria-expanded 等已含）。
  let {
    open = $bindable(false),
    label,
    side = 'bottom',
    align = 'end',
    trigger,
    children,
  }: {
    open?: boolean;
    /** 弹层的可访问名称。 */
    label: string;
    side?: 'top' | 'bottom' | 'left' | 'right';
    align?: 'start' | 'center' | 'end';
    trigger: Snippet<[Record<string, unknown>]>;
    children?: Snippet;
  } = $props();
</script>

<Popover.Root bind:open>
  <Popover.Trigger>
    {#snippet child({ props })}
      {@render trigger(props)}
    {/snippet}
  </Popover.Trigger>
  <Popover.Portal>
    <Popover.Content {side} {align} sideOffset={6} role="dialog" aria-label={label} class="ptt-pop ptt-pop-light" data-testid="popover">
      {@render children?.()}
    </Popover.Content>
  </Popover.Portal>
</Popover.Root>

<style>
  :global(.ptt-pop) {
    z-index: 20;
    min-width: 200px;
    max-width: 320px;
    padding: var(--space-3);
    border-radius: var(--radius-lg);
    font-size: var(--fs-small);
  }
  :global(.ptt-pop-light) {
    background: var(--surface);
    color: var(--ink);
    border: 1px solid var(--line);
    box-shadow: var(--shadow-float);
  }
</style>
