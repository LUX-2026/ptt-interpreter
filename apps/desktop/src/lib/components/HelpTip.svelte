<script lang="ts">
  import CircleHelp from '@lucide/svelte/icons/circle-help';
  import * as Tooltip from '$lib/components/ui/tooltip';
  import { t } from '$lib/i18n';

  // 帮助提示（N-832）：小问号图标，悬停/键盘聚焦出一句白话说明（ui/tooltip）。
  // 只放“可删的补充”，关键信息不要藏在这里。label 是按钮读屏名，缺省“说明”。
  // 票 10：图标仍是 14px，按钮框 28×28（size-7），负外边距保住原布局——命中区 ≥ 令牌 hit-min。
  let {
    text,
    label = '',
    side = 'top',
    testid = 'help-tip',
  }: { text: string; label?: string; side?: 'top' | 'bottom' | 'left' | 'right'; testid?: string } = $props();
  // 读屏：提示正文始终挂在 DOM 里（sr-only），问号按钮用 aria-describedby 指过去——不依赖悬停才播报（N-805）
  const uid = $props.id();
</script>

<Tooltip.Provider delayDuration={300}>
  <Tooltip.Root>
    <Tooltip.Trigger
      type="button"
      aria-label={label || t('common.help')}
      data-testid={testid}
      aria-describedby="{uid}-d"
      class="inline-flex size-7 shrink-0 -m-1 items-center justify-center rounded-full text-[var(--ink-3)] outline-none hover:text-[var(--ink)] focus-visible:ring-3 focus-visible:ring-ring/50"
    >
      <CircleHelp size={14} aria-hidden="true" />
    </Tooltip.Trigger>
    <span id="{uid}-d" class="sr-only" data-testid="{testid}-text">{text}</span>
    <Tooltip.Content {side} data-testid="{testid}-content">{text}</Tooltip.Content>
  </Tooltip.Root>
</Tooltip.Provider>
