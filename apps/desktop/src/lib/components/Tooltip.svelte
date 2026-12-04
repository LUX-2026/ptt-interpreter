<script lang="ts">
  import type { Snippet } from 'svelte';
  import { Tooltip } from 'bits-ui';

  // 提示：延迟 400ms；键盘聚焦也显示；内容 portal 到本窗口 body 内
  // （非激活窗口里原生 title 不显示）。主窗皮肤；HUD 版在 hud/Tooltip.svelte（N-834）。trigger 片段拿到要摊到触发元素上的属性。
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
      <Tooltip.Content {side} sideOffset={6} class="ptt-tip ptt-tip-light" data-testid="tooltip">{content}</Tooltip.Content>
    </Tooltip.Portal>
  </Tooltip.Root>
</Tooltip.Provider>

<style>
  :global(.ptt-tip) {
    z-index: 30;
    max-width: 260px;
    padding: 4px 8px;
    border-radius: var(--radius-sm);
    font-size: var(--fs-small);
    line-height: 1.4;
    pointer-events: none;
  }
  :global(.ptt-tip-light) {
    background: var(--ink);
    color: var(--bg);
    box-shadow: var(--shadow-float);
  }
</style>
