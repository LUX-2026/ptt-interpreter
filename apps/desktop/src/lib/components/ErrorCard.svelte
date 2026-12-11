<script lang="ts" module>
  export interface ErrorCardAction {
    label: string;
    kind?: 'primary' | 'default';
    run: () => void | Promise<void>;
    disabled?: boolean;
  }
</script>

<script lang="ts">
  import Info from '@lucide/svelte/icons/info';
  import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
  import CircleX from '@lucide/svelte/icons/circle-x';
  import X from '@lucide/svelte/icons/x';
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';

  // 出错卡（字幕窗出错卡 / 首页问题卡 / 自测“还差一步”共用内核，NoticeStack 复用它的语气与按钮规则）。
  // 契约（01 §出错卡）：{ title, desc?, actions≤3（含且仅含 ≤1 个主按钮）, tone }；bad/warn 为 role=alert，其余 status；
  // 按钮 run 返回 Promise 时 pending 转圈并禁用；无模态、不抢焦点；出现 140ms 淡入，reduced-motion 下无动画。
  // 文案由调用方传入（各批的 err.* 键），本组件只管结构与行为。
  let {
    title,
    desc,
    actions = [],
    tone = 'bad',
    variant = 'main',
    onclose,
    closeLabel,
    ...rest
  }: {
    title: string;
    desc?: string;
    actions?: ErrorCardAction[];
    tone?: 'bad' | 'warn' | 'info';
    /** hud：字幕窗固定深色皮肤；main：跟随主题。 */
    variant?: 'main' | 'hud';
    /** 给了就显示右上角 ✕（条类/可忽略的卡）。 */
    onclose?: () => void;
    closeLabel?: string;
    [key: string]: unknown;
  } = $props();

  const icons = { bad: CircleX, warn: TriangleAlert, info: Info } as const;
  const Icon = $derived(icons[tone]);
  const role = $derived(tone === 'info' ? 'status' : 'alert');
  // 至多 3 个按钮、至多 1 个主按钮（多出的主按钮降为默认）
  const shown = $derived.by(() => {
    let seen = false;
    return actions.slice(0, 3).map((a) => {
      const primary = a.kind === 'primary' && !seen;
      if (primary) seen = true;
      return { ...a, primary };
    });
  });
  let pending = $state<number | null>(null);

  async function click(i: number, run: () => void | Promise<void>) {
    if (pending !== null) return;
    pending = i;
    try {
      await run();
    } finally {
      pending = null;
    }
  }
</script>

<div {...rest} {role} class="card {variant} {tone}" data-testid="error-card" data-tone={tone}>
  <span class="icon" aria-hidden="true"><Icon size={18} /></span>
  <div class="body">
    <div class="title">{title}</div>
    {#if desc}<div class="desc">{desc}</div>{/if}
    {#if shown.length > 0}
      <div class="actions">
        {#each shown as a, i (a.label)}
          <Button
            type="button"
            size="sm"
            variant={a.primary ? 'primary' : 'secondary'}
            class="h-7 gap-1.5 rounded-[var(--radius)] px-3 text-body {variant === 'hud'
              ? a.primary
                ? '!border-transparent !bg-[var(--hud-ink)] !text-[var(--hud-chip-base)]'
                : '!border-[var(--hud-ink-3)] !bg-transparent !text-[var(--hud-ink)]'
              : ''}"
            data-testid="error-card-action"
            data-kind={a.primary ? 'primary' : 'default'}
            disabled={a.disabled || pending !== null}
            loading={pending === i}
            onclick={() => void click(i, a.run)}
          >
            {a.label}
          </Button>
        {/each}
      </div>
    {/if}
  </div>
  {#if onclose}
    <button type="button" class="close" data-testid="error-card-close" aria-label={closeLabel ?? t('common.close')} onclick={onclose}>
      <X size={14} aria-hidden="true" />
    </button>
  {/if}
</div>

<style>
  .card {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    padding: 12px 14px;
    border-radius: var(--radius-lg);
    border: 1px solid var(--line-strong);
    background: var(--surface);
    color: var(--ink);
    font-size: var(--fs-body);
    animation: card-in var(--dur-enter) var(--ease);
  }
  .card.bad {
    background: var(--bad-soft);
  }
  .card.warn {
    background: var(--warn-soft);
  }
  .card.bad .icon {
    color: var(--bad);
  }
  .card.warn .icon {
    color: var(--warn);
  }
  .card.info .icon {
    color: var(--ink-2);
  }
  .card.hud {
    background: var(--hud-chip-base);
    border-color: var(--hud-line);
    color: var(--hud-ink);
    box-shadow: var(--shadow-hud);
  }
  .card.hud.bad .icon {
    color: var(--hud-bad);
  }
  .card.hud.warn .icon {
    color: var(--hud-warn);
  }
  .card.hud.info .icon {
    color: var(--hud-ink-2);
  }
  .icon {
    flex: none;
    margin-top: 1px;
  }
  .body {
    flex: 1 1 auto;
    min-width: 0;
  }
  .title {
    font-weight: 600;
    font-size: var(--fs-title-sm);
  }
  .desc {
    margin-top: 2px;
    color: var(--ink-2);
  }
  .hud .desc {
    color: var(--hud-ink-2);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 10px;
  }
  .close:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .hud .close:focus-visible {
    outline-color: var(--hud-ink);
  }
  .close {
    flex: none;
    display: grid;
    place-items: center;
    width: var(--hit-min);
    height: var(--hit-min);
    margin: -6px -8px 0 0;
    border: 0;
    border-radius: var(--radius);
    background: transparent;
    color: inherit;
    cursor: pointer;
  }
  @keyframes card-in {
    from {
      opacity: 0;
    }
    to {
      opacity: 1;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .card {
      animation: none;
    }
  }
  @media (prefers-contrast: more) {
    .card {
      border-width: 2px;
    }
  }
</style>
