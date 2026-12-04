<script lang="ts">
  import type { Snippet } from 'svelte';

  // 内容区槽位（链 H 的 4 个槽位之一，08 §1「链 H」）：V2-3 在这里接字幕行/空闲提示/回看；2a 先只放现有字幕列表，不改行为。
  let { children }: { children?: Snippet } = $props();
</script>

<div class="content" data-slot="content" data-testid="overlay-content">
  {@render children?.()}
</div>

<style>
  .content {
    display: flex;
    flex: 1 1 0;
    flex-direction: column;
    min-height: 0;
  }
</style>
