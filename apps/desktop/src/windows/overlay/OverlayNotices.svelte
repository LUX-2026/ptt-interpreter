<script lang="ts">
  import type { Snippet } from 'svelte';
  import { region } from './regions';

  // 提示区槽位（V2-6 在这里接提示栈/出错卡）。2a 先承载现有的提示：听不到声音分类、全停提示、一行反馈、降级/性能/追赶提示。
  // 区内内容都要点得到（按钮），整块上报为交互区；没有子节点时高度为 0，不上报也不占 gap。
  let { children }: { children?: Snippet } = $props();
</script>

<div class="notices" data-slot="notices" data-testid="overlay-notices" use:region>
  {@render children?.()}
</div>

<style>
  .notices {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
    /* N-255 安全区：提示栈（含错误提示/降级提示）在低透明度下额外叠深底，合成后有效底 = max(用户透明度, 0.82) */
    border-radius: var(--hud-r);
    background: rgb(var(--hud-safe-rgb) / var(--hud-safe-a, 0));
  }
  .notices:empty {
    display: none;
  }
</style>
