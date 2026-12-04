<script lang="ts">
  import type { Snippet } from 'svelte';
  import ChevronRight from '@lucide/svelte/icons/chevron-right';

  // 设置页三组共用的可折叠分组（主窗口 §1.7「设置分组」，票 12 视觉）：标题行与内容同属一张卡，
  // 标题行一律带折叠指示；展开时内容在标题行之下，收起只留标题行。
  let {
    title,
    testid,
    id = undefined,
    children,
  }: {
    title: string;
    testid: string;
    /** 分区锚点（`settings?section=more` 返回时滚到这里）；不传则不设 id。 */
    id?: string;
    children?: Snippet;
  } = $props();
</script>

<details open class="group" {id} data-testid={testid} data-setting-group>
  <summary class="group-summary">
    <span>{title}</span>
    <span class="chev" aria-hidden="true"><ChevronRight size={16} /></span>
  </summary>
  <div class="group-body">
    {@render children?.()}
  </div>
</details>

<style>
  .group {
    overflow: hidden;
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    background: var(--surface);
  }
  .group-summary {
    display: flex;
    cursor: pointer;
    list-style: none;
    align-items: center;
    justify-content: space-between;
    gap: 0.75rem;
    padding: 0.5rem 1rem;
    font-size: var(--fs-title-sm, 15px);
    font-weight: 600;
    color: var(--ink);
    transition: background-color 140ms ease;
  }
  .group-summary::-webkit-details-marker {
    display: none;
  }
  .group[open] > .group-summary {
    border-bottom: 1px solid var(--line);
  }
  .group-summary:hover {
    /* 统一用既有中性叠色令牌（令牌 §2.4：surface 上 hover 6%），不再自造 4% 底。 */
    background: var(--mute-soft);
  }
  .group-summary:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  .group-body {
    padding: 0 1rem;
  }
  .chev {
    display: inline-flex;
    flex: none;
    color: var(--ink-2);
    transition: transform 150ms ease;
  }
  details[open] > .group-summary .chev {
    transform: rotate(90deg);
  }
  @media (prefers-reduced-motion: reduce) {
    .group-summary,
    .chev {
      transition: none;
    }
  }
</style>
