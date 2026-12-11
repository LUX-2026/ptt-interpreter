<script lang="ts">
  import { untrack } from 'svelte';
  import Button from '$lib/components/Button.svelte';
  import type { MinutesItemDto, SessionSummaryDto } from '$lib/bindings';
  import { t, tf } from '$lib/i18n';
  import type { TranscriptLine } from '$lib/export/transcript';
  import { entryOrigin } from './logic';

  // 右列「会后总结」（主窗口 §3.6、§3.8；L4-09 / L4-11）：
  // 默认读总结；没有会后总结时先只读展示会中及时总结条目（同样带出处、可跳原文）再给「生成一整篇」；
  // 完全没有任何总结时才「还没有总结」+「生成总结」。生成面板就地展开，不弹窗；失败保留旧总结。
  let {
    sessionId,
    summary,
    timely,
    lines,
    provider,
    generating = false,
    failed = false,
    panel = $bindable(false),
    prompt = $bindable(''),
    onGenerate,
    onJump,
  }: {
    sessionId: number;
    summary: SessionSummaryDto | null;
    timely: MinutesItemDto[];
    lines: TranscriptLine[];
    /** 服务商展示名（设置里 `llm.tasks.translate.primary` 对应的产品名）。 */
    provider: string;
    generating?: boolean;
    failed?: boolean;
    /** 生成面板就地展开（由页面持有：切换场次时收起、行尾菜单也能打开）。 */
    panel?: boolean;
    prompt?: string;
    onGenerate: (prompt: string) => void;
    onJump: (uttId: number) => void;
  } = $props();

  let lastPrompt = $state('');
  let shownSession = untrack(() => sessionId);

  // 切换场次 / 切页：面板收起，未提交的提示词丢弃（L4-11）；首次挂载不动调用方给的面板状态。
  $effect(() => {
    if (sessionId === shownSession) return;
    shownSession = sessionId;
    panel = false;
    prompt = '';
    lastPrompt = '';
  });

  const hasSummary = $derived(summary !== null && summary.text.trim() !== '');
  const hasTimely = $derived(timely.length > 0);
  /** 有正文但没段落（旧总结）：按空行降级成一整篇，不出出处。 */
  const paragraphs = $derived(
    hasSummary && (summary?.entries.length ?? 0) === 0
      ? (summary?.text ?? '').split(/\n{2,}/).map((text) => ({ text, src_utt_ids: [] as number[] }))
      : (summary?.entries ?? []),
  );

  function submit() {
    lastPrompt = prompt;
    onGenerate(prompt);
  }

  function retry() {
    onGenerate(lastPrompt);
  }
</script>

<div class="flex flex-col gap-3" data-testid="hp-summary">
  {#if hasSummary}
    <div class="flex flex-col gap-2" data-testid="hp-summary-body">
      {#each paragraphs as p, i (i)}
        {@const origin = entryOrigin(p.src_utt_ids, lines)}
        <p class="m-0 text-title-sm leading-relaxed text-[var(--ink)]">
          {p.text}
          {#if origin}
            <button
              type="button"
              class="ml-1 inline-flex items-baseline gap-1 border-0 bg-transparent p-0 text-small text-[var(--ink-2)] underline"
              data-testid="hp-origin"
              title={t('history.jump_to_line')}
              onclick={() => onJump(origin.uttId)}
            >
              {origin.time} · {origin.speaker}{#if origin.crossSpeaker}{tf('history.summary.origin.more', { n: String(origin.count) })}{/if}
            </button>
          {/if}
        </p>
      {/each}
    </div>
    {#if !panel}
      <div>
        <Button size="sm" data-testid="hp-summary-regenerate" onclick={() => (panel = true)}>
          {t('history.menu.summary')}
        </Button>
      </div>
    {/if}
  {:else if hasTimely}
    <ul class="m-0 flex list-none flex-col gap-2 p-0" data-testid="hp-timely">
      {#each timely as item (item.id)}
        {@const origin = entryOrigin(item.src_seg_ids, lines)}
        <li class="text-title-sm text-[var(--ink)]" data-testid="hp-timely-item">
          {item.text}
          {#if origin}
            <button
              type="button"
              class="ml-1 inline-flex items-baseline gap-1 border-0 bg-transparent p-0 text-small text-[var(--ink-2)] underline"
              data-testid="hp-origin"
              title={t('history.jump_to_line')}
              onclick={() => onJump(origin.uttId)}
            >
              {origin.time} · {origin.speaker}{#if origin.crossSpeaker}{tf('history.summary.origin.more', { n: String(origin.count) })}{/if}
            </button>
          {/if}
        </li>
      {/each}
    </ul>
    {#if !panel}
      <div>
        <Button size="sm" data-testid="hp-summary-generate-one" onclick={() => (panel = true)}>{t('history.summary.generate_one')}</Button>
      </div>
    {/if}
  {:else}
    <div class="flex flex-col items-start gap-2" data-testid="hp-summary-empty">
      <p class="m-0 text-title-sm text-[var(--ink)]">{t('history.summary.empty')}</p>
      {#if !panel}<Button size="sm" data-testid="hp-summary-generate" onclick={() => (panel = true)}>{t('history.summary.generate')}</Button>{/if}
    </div>
  {/if}

  {#if panel}
    <div class="flex flex-col gap-2 rounded-[var(--radius-lg)] border border-[var(--line)] bg-[var(--surface)] px-3 py-3" data-testid="hp-generate-panel">
      <p class="m-0 text-small text-[var(--ink-2)]" data-testid="hp-generate-notice">{tf('history.summary.notice', { provider })}</p>
      {#if hasSummary}<p class="m-0 text-small text-[var(--ink-2)]" data-testid="hp-generate-replace">{t('history.summary.replace')}</p>{/if}
      <textarea
        class="min-h-[64px] w-full resize-y rounded-[var(--radius-sm)] border border-[var(--line-strong)] bg-[var(--surface)] px-2 py-1.5 text-body text-[var(--ink)] outline-none focus-visible:ring-2 focus-visible:ring-[var(--focus-ring)]"
        aria-label={t('history.summary.placeholder')}
        placeholder={t('history.summary.placeholder')}
        data-testid="hp-generate-prompt"
        bind:value={prompt}
        disabled={generating}
      ></textarea>
      <div class="flex items-center gap-2">
        <Button size="sm" variant="primary" disabled={generating} data-testid="hp-generate-submit" onclick={submit}>
          {generating ? t('history.summary.generating') : tf('history.summary.submit', { provider })}
        </Button>
        {#if !generating}
          <Button size="sm" data-testid="hp-generate-cancel" onclick={() => (panel = false)}>{t('common.cancel')}</Button>
        {/if}
      </div>
    </div>
  {/if}

  {#if failed}
    <div class="flex items-center gap-2 text-small text-[var(--ink-2)]" role="status" data-testid="hp-generate-failed">
      <span>{t('history.summary.failed')} · </span>
      <Button size="sm" data-testid="hp-generate-retry" onclick={retry}>
        {t('history.summary.retry')}
      </Button>
    </div>
  {/if}

  <p class="m-0 text-small text-[var(--ink-2)]" data-testid="hp-summary-privacy">{t('history.summary.privacy')}</p>
</div>
