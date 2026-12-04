<script lang="ts">
  import type { Snippet } from 'svelte';
  import { Popover } from 'bits-ui';

  // HUD 弹层（N-834：与主窗 Popover 皮肤拆分，只用 --hud-*）：基于 bits-ui Popover。点外部/Esc 关闭并把焦点还给触发按钮；z 层 --z-hud-pop。
  // 弹层内容带 `.hud-pop`：字幕窗据此自动收集为交互区（regions.ts）。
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
    <Popover.Content {side} {align} sideOffset={6} role="dialog" aria-label={label} class="hud-pop" data-testid="popover">
      {@render children?.()}
    </Popover.Content>
  </Popover.Portal>
</Popover.Root>

<style>
  :global(.hud-pop) {
    z-index: var(--z-hud-pop);
    min-width: 200px;
    max-width: 320px;
    padding: var(--space-3);
    border-radius: var(--hud-r-lg);
    font-size: var(--hud-fs);
    background: var(--hud-pop-bg);
    color: var(--hud-ink);
    box-shadow: var(--shadow-hud);
  }
</style>
