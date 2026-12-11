<script module lang="ts">
  // 本次应用会话内的展开记忆（主窗口 §4.6.6）：云端分区展开后切到别页再回来保持展开，重开应用回到默认折叠。
  // 只给标了 `remember` 的分区用（当前只有高级设置的云端分区）；模块级普通对象随应用进程存活，离开页面卸载组件也不丢。
  const openMemory: Record<string, boolean> = {};
  /** 仅供测试：清空本次会话的展开记忆。 */
  export function resetFoldMemory(): void {
    for (const key of Object.keys(openMemory)) delete openMemory[key];
  }
</script>

<script lang="ts">
  import type { Snippet } from 'svelte';
  import ChevronRight from '@lucide/svelte/icons/chevron-right';

  // 折叠分区（03 §0.2「折叠块」：标题行高 40）。内容只在展开后才挂载：重的分区（模型、卸载、诊断…）不会在进标签时一起发命令。
  // `forceOpen`：路由深链到该分区（`#/settings/<标签>/<分区>`）时强制展开。
  // `defaultOpen`：票 16 / 票 24 高级设置六分区里「字幕与识别 / 快捷键 / 通用」默认展开，云端 / 本机 / 会话记忆默认折叠。
  // 标题行整行可点（原生 summary），右侧 `›` 展开后转成 `↓`；hover 给底色，键盘焦点给可见环。
  let {
    secKey,
    title,
    forceOpen = false,
    defaultOpen = false,
    remember = false,
    testid = undefined,
    children,
  }: {
    /** 分区锚点（路由 section 与 DOM id `sec-<secKey>`）。 */
    secKey: string;
    title: string;
    forceOpen?: boolean;
    /** 首次挂载是否展开；深链 `forceOpen` 优先。 */
    defaultOpen?: boolean;
    /** 在本次应用会话内记住展开状态（§4.6.6 云端分区）；重开应用清零。 */
    remember?: boolean;
    /** 区块的 data-testid；缺省 `set-adv-<secKey>`（高级标签）。 */
    testid?: string;
    children?: Snippet;
  } = $props();

  // 初值取 forceOpen / 本次会话记忆 / defaultOpen：深链命中的分区第一次渲染就是展开的（不等 effect）
  // svelte-ignore state_referenced_locally
  let open = $state(forceOpen || (remember ? (openMemory[secKey] ?? defaultOpen) : defaultOpen));
  $effect(() => {
    if (forceOpen) open = true;
  });
  $effect(() => {
    if (remember) openMemory[secKey] = open;
  });
</script>

<section id={`sec-${secKey}`} data-section={secKey} data-testid={testid ?? `set-adv-${secKey}`} class="rounded-[var(--radius-lg)] border border-[var(--line)] bg-[var(--surface)] px-4">
  <details bind:open>
    <summary
      class="fold-summary -mx-2 flex h-10 cursor-pointer list-none items-center justify-between gap-3 rounded-[var(--radius)] px-2 text-title-sm font-medium marker:hidden [&::-webkit-details-marker]:hidden"
      data-testid={`${testid ?? `set-adv-${secKey}`}-summary`}
    >
      <span>{title}</span>
      <span class="chev" aria-hidden="true"><ChevronRight size={16} /></span>
    </summary>
    {#if open}
      <div class="flex flex-col gap-4 pb-4 pt-1">
        {@render children?.()}
      </div>
    {/if}
  </details>
</section>

<style>
  .fold-summary:hover {
    background: var(--mute-soft);
  }
  .fold-summary:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .chev {
    display: inline-flex;
    flex: none;
    color: var(--ink-2);
    transition: transform 0.15s ease;
  }
  details[open] > .fold-summary .chev {
    transform: rotate(90deg);
  }
  @media (prefers-reduced-motion: reduce) {
    .chev {
      transition: none;
    }
  }
</style>
