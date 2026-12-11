<script lang="ts">
  import type { Snippet } from 'svelte';

  // 热键徽标（主窗皮肤）：等宽、浅底 + 描边。HUD 不使用（N-834 皮肤拆分）。
  let { children }: { children?: Snippet } = $props();
</script>

<kbd class="ptt-kbd" data-testid="kbd">{@render children?.()}</kbd>

<style>
  .ptt-kbd {
    display: inline-block;
    padding: 0 6px;
    border-radius: var(--radius-sm);
    font-family: var(--font-mono);
    font-size: var(--fs-small);
    line-height: 18px;
    white-space: nowrap;
  }
  .ptt-kbd {
    background: var(--surface-2);
    color: var(--ink-2);
    border: 1px solid var(--line-strong);
  }
</style>
