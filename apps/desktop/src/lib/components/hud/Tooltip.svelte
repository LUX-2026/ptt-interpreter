<script lang="ts">
  import type { Snippet } from 'svelte';
  import { Tooltip } from 'bits-ui';

  // HUD 提示（N-834：与主窗 Tooltip 皮肤拆分，只用 --hud-*）：延迟 400ms；键盘聚焦也显示；内容 portal 到本窗口 body 内
  // （非激活窗口里原生 title 不显示，所以 HUD 一律用它）。trigger 片段拿到要摊到触发元素上的属性。
  let {
    content,
    delayDuration = 400,
    side = 'top',
    trigger,
  }: {
    content: string;
    delayDuration?: number;
    side?: 'top' | 'bottom' | 'left' | 'right';
    trigger: Snippet<[Record<string, unknown>]>;
  } = $props();
</script>

<Tooltip.Provider {delayDuration} disableHoverableContent>
  <Tooltip.Root>
    <Tooltip.Trigger>
      {#snippet child({ props })}
        {@render trigger(props)}
      {/snippet}
    </Tooltip.Trigger>
    <Tooltip.Portal>
      <Tooltip.Content {side} sideOffset={6} class="hud-tip" data-testid="tooltip">{content}</Tooltip.Content>
    </Tooltip.Portal>
  </Tooltip.Root>
</Tooltip.Provider>

<style>
  :global(.hud-tip) {
    z-index: var(--z-hud-toast);
    max-width: 260px;
    padding: 4px 8px;
    border-radius: var(--hud-r-sm);
    font-size: var(--hud-fs);
    line-height: 1.4;
    pointer-events: none;
    background: var(--hud-pop-bg);
    color: var(--hud-ink);
    box-shadow: var(--shadow-hud);
  }
</style>
