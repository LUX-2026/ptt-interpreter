<script lang="ts" module>
  import type { ErrorCardAction } from './ErrorCard.svelte';
  export type NoticeKind = 'error' | 'degrade' | 'backlog' | 'lang' | 'perf' | 'toast';
  export interface NoticeItem {
    id: string;
    kind: NoticeKind;
    text: string;
    title?: string;
    actions?: ErrorCardAction[];
    ttl?: number;
    onclose?: () => void;
  }
</script>

<script lang="ts">
  import { onDestroy } from 'svelte';
  import ErrorCard from './ErrorCard.svelte';

  // HUD 提示栈（01 §2.6 的 HintStack）：同时显示 ≤1 条，其余折叠为「+N」，点开列出剩余条目。
  // 优先级 错误 > 降级 > 积压 > 语种不符 > 性能 > toast；同优先级保持传入顺序。
  // 每条 ≤2 个按钮；ttl（毫秒）到点调 ondismiss(id)；error 不传 ttl 即常驻到处理（成功 4s / 警告 8s 由调用方传）。
  // 文案（含「+N」的读屏名）由调用方传入，本组件不含任何中文。
  const ORDER: NoticeKind[] = ['error', 'degrade', 'backlog', 'lang', 'perf', 'toast'];
  const TONE = { error: 'bad', degrade: 'warn', backlog: 'warn', lang: 'warn', perf: 'info', toast: 'info' } as const;

  let {
    items,
    ondismiss,
    moreLabel,
  }: {
    items: NoticeItem[];
    ondismiss?: (id: string) => void;
    /** 「+N」按钮的读屏名（如“还有 {n} 条提示”由调用方格式化后传入）；缺省时只读出 +N。 */
    moreLabel?: (n: number) => string;
  } = $props();

  const sorted = $derived(
    [...items]
      .map((it, idx) => ({ it, idx }))
      .sort((a, b) => ORDER.indexOf(a.it.kind) - ORDER.indexOf(b.it.kind) || a.idx - b.idx)
      .map((x) => x.it),
  );
  const top = $derived(sorted[0]);
  const rest = $derived(sorted.slice(1));
  let expanded = $state(false);
  $effect(() => {
    if (rest.length === 0) expanded = false;
  });

  // ttl 计时：按条目 id 各自一个定时器；条目消失即清
  const timers: Record<string, ReturnType<typeof setTimeout>> = {};
  $effect(() => {
    const live = new Set(items.map((i) => i.id));
    for (const id of Object.keys(timers)) {
      if (!live.has(id)) {
        clearTimeout(timers[id]);
        delete timers[id];
      }
    }
    for (const it of items) {
      if (it.ttl && it.ttl > 0 && !(it.id in timers)) {
        timers[it.id] = setTimeout(() => {
          delete timers[it.id];
          ondismiss?.(it.id);
        }, it.ttl);
      }
    }
  });
  onDestroy(() => {
    for (const id of Object.keys(timers)) {
      clearTimeout(timers[id]);
      delete timers[id];
    }
  });

  const actionsOf = (it: NoticeItem) => (it.actions ?? []).slice(0, 2);
</script>

<div class="stack" data-testid="notice-stack" data-count={items.length}>
  {#if top}
    <div class="row">
      <div class="main" data-testid="notice" data-kind={top.kind}>
        <ErrorCard variant="hud" tone={TONE[top.kind]} title={top.title ?? top.text} desc={top.title ? top.text : undefined} actions={actionsOf(top)} onclose={top.onclose} />
      </div>
      {#if rest.length > 0}
        <button
          type="button"
          class="more"
          data-testid="notice-more"
          aria-expanded={expanded}
          aria-label={moreLabel ? moreLabel(rest.length) : undefined}
          onclick={() => (expanded = !expanded)}
        >
          +{rest.length}
        </button>
      {/if}
    </div>
    {#if expanded}
      <ul class="list" data-testid="notice-list">
        {#each rest as it (it.id)}
          <li data-testid="notice-extra" data-kind={it.kind}>
            <ErrorCard variant="hud" tone={TONE[it.kind]} title={it.title ?? it.text} desc={it.title ? it.text : undefined} actions={actionsOf(it)} onclose={it.onclose} />
          </li>
        {/each}
      </ul>
    {/if}
  {/if}
</div>

<style>
  .stack {
    display: grid;
    gap: 6px;
  }
  .stack:empty {
    display: none;
  }
  .row {
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  .main {
    flex: 1 1 auto;
    min-width: 0;
  }
  .more {
    flex: none;
    min-width: var(--hit-hud);
    height: var(--hit-hud);
    padding: 0 8px;
    border-radius: var(--radius-pill);
    border: 1px solid var(--hud-ink-3);
    background: var(--hud-chip-base);
    color: var(--hud-ink);
    font-size: var(--fs-small);
    cursor: pointer;
  }
  .more:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 2px;
  }
  .list {
    display: grid;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
</style>
