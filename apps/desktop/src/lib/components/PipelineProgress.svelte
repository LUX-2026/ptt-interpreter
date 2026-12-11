<script lang="ts" module>
  export type StageState = 'pending' | 'running' | 'pass' | 'warn' | 'fail' | 'unverified' | 'skipped';
  export interface Stage {
    id: string;
    label: string;
    state: StageState;
    /** 节点可展开的细节（点着色节点触发 onselect）。 */
    detail?: string;
  }
</script>

<script lang="ts">
  // 自测管线进度（02 §4：5 节点一行，窄于 560 折两行）。节点状态：待测 · 进行中（高亮+转圈）· 通过 ✓ · 警告 ! · 失败 ✕ · 未确认 ? · 已跳过 –。
  // 规则：只在有真实阶段状态时渲染；不做假进度（无动画占位）；`compact`（结果态）只给“警告/失败/未确认”着色，通过的保持灰、不逐个打勾。
  // reduced-motion：不转圈，仅节点高亮 + 文字；`summary` 是给读屏的一句话（aria-live，由调用方按阶段变化传入）。
  let {
    stages,
    compact = false,
    summary,
    onselect,
  }: {
    stages: Stage[];
    compact?: boolean;
    summary?: string;
    onselect?: (id: string) => void;
  } = $props();

  const glyph: Record<StageState, string> = { pending: '', running: '', pass: '✓', warn: '!', fail: '✕', unverified: '?', skipped: '–' };
  const colored = (s: StageState) => s === 'warn' || s === 'fail' || s === 'unverified';
  const show = (s: StageState) => (compact ? (colored(s) ? s : s === 'running' ? 'running' : 'pending') : s);
</script>

{#if stages.length > 0}
  <div class="wrap" data-testid="pipeline-progress" data-compact={compact || undefined}>
    <ol class="nodes" aria-label={summary}>
      {#each stages as st, i (st.id)}
        {@const vs = show(st.state)}
        <li class="item" data-state={st.state}>
          {#if i > 0}<span class="link" aria-hidden="true"></span>{/if}
          {#if st.detail && onselect && colored(st.state)}
            <button type="button" class="node {vs}" data-testid="stage-{st.id}" onclick={() => onselect?.(st.id)}>
              <span class="g" aria-hidden="true">{glyph[st.state]}</span>{st.label}
            </button>
          {:else}
            <span class="node {vs}" data-testid="stage-{st.id}" aria-current={st.state === 'running' ? 'step' : undefined}>
              {#if st.state === 'running' && !compact}<span class="spin" aria-hidden="true"></span>{:else if !compact || colored(st.state)}<span class="g" aria-hidden="true">{glyph[st.state]}</span>{/if}{st.label}
            </span>
          {/if}
        </li>
      {/each}
    </ol>
    <div class="sr" role="status" aria-live="polite" data-testid="pipeline-summary">{summary ?? ''}</div>
  </div>
{/if}

<style>
  .wrap {
    position: relative;
  }
  .nodes {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 0;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .item {
    display: inline-flex;
    align-items: center;
  }
  .link {
    width: 16px;
    height: 1px;
    background: var(--line-strong);
  }
  .node {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 28px;
    padding: 0 10px;
    border-radius: var(--radius-pill);
    border: 1px solid var(--line-strong);
    background: transparent;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }
  button.node {
    cursor: pointer;
  }
  .node.running {
    border-color: var(--accent);
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }
  .node.pass {
    color: var(--ink);
  }
  .node.warn {
    border-color: var(--warn);
    background: var(--warn-soft);
    color: var(--ink);
  }
  .node.fail {
    border-color: var(--accent-danger);
    background: var(--bad-soft);
    color: var(--bad);
  }
  .node.unverified {
    border-color: var(--mute);
    background: var(--mute-soft);
    color: var(--mute);
  }
  .node:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .g {
    font-weight: 700;
  }
  .spin {
    width: 10px;
    height: 10px;
    border: 2px solid currentColor;
    border-right-color: transparent;
    border-radius: 50%;
    animation: pp-spin 0.9s linear infinite;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  @keyframes pp-spin {
    to {
      transform: rotate(360deg);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .spin {
      animation: none;
      border-right-color: currentColor;
    }
  }
  @media (prefers-contrast: more) {
    .node {
      border-width: 2px;
    }
  }
</style>
