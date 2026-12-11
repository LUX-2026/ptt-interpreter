<script lang="ts">
  // 8 段共用的段壳：组标题、置灰、测试锚点。票 47。
  import type { Snippet } from 'svelte';

  let {
    id,
    title,
    muted = false,
    children,
  }: {
    id: string;
    title: string;
    /** 运行关着时除设备 / 出口外整段置灰（可见但不可操作）。 */
    muted?: boolean;
    children: Snippet;
  } = $props();
</script>

<section
  class="group"
  class:muted
  data-testid={`panel-${id}-group`}
  data-group={id}
  data-muted={muted ? 'true' : 'false'}
  aria-label={title}
>
  <h2 class="title">{title}</h2>
  {@render children()}
</section>

<style>
  .group {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
    /* 组内行距与组标题到首行都是 8；上下各 8 让相邻两组之间为 16。 */
    padding: 8px 0;
    border-top: 1px solid var(--line);
  }

  .group:first-child {
    border-top: 0;
  }

  /* 禁用不透明度 0.38（令牌 §2.4），并取消整段的指针事件；设备组与出口不套本类。 */
  .group.muted {
    opacity: 0.38;
    pointer-events: none;
  }

  /* 分组小标题：ink-2、--fs-caption（11px）、.06em（令牌 §三 label / DESIGN.md「控件与文字层级」）。 */
  .title {
    margin: 0;
    color: var(--ink-2);
    font-size: var(--fs-caption);
    font-weight: 600;
    letter-spacing: 0.06em;
    line-height: 1.25;
  }
</style>
