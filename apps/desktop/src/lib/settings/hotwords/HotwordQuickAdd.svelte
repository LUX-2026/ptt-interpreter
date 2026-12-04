<script lang="ts">
  import { untrack } from 'svelte';
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import { Input } from '$lib/components/ui/input';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { quickAddEntry, quickAddMessage, validateTerm } from './logic';
  import type { Hotword, HotwordSide } from './types';

  // 会中一键加入热词（TASKS T-0025 第四轮）：字幕里选中识别错的词 → 这个行内小表单 → [加入热词] → 命令 `hotword_add`。
  // 会中无模态框：本组件只是一块普通的行内区域，不抢焦点、不遮挡字幕；挂载位置由字幕窗/会议页决定。
  let {
    text = '',
    side = 'peer',
    list = [],
    onAdd,
    onDone,
  }: {
    /** 字幕里选中的文字。 */
    text?: string;
    /** 默认加到“对方说”（选中的是对方被识别错的词）。 */
    side?: HotwordSide;
    /** 该方向现有热词（先在本地查重，少一次来回）。 */
    list?: Hotword[];
    onAdd?: (term: string, side: HotwordSide) => Promise<void> | void;
    /** 加入成功后通知上层收起本区域。 */
    onDone?: () => void;
  } = $props();

  // 只取初始值：每次选中新文字由上层重新创建本组件（用 {#key} 包一层即可）。
  let term = $state(untrack(() => quickAddEntry(text).term));
  let chosen = $state<HotwordSide>(untrack(() => side));
  let message = $state<string | null>(null);
  let failed = $state(false);
  let busy = $state(false);

  async function submit() {
    message = null;
    failed = false;
    const entry = quickAddEntry(term);
    const err = validateTerm(list, entry.term, null, { adding: true });
    if (err) {
      message = quickAddMessage(err);
      failed = err !== 'duplicate';
      return;
    }
    if (!onAdd) {
      message = t('common.not_ready');
      failed = true;
      return;
    }
    busy = true;
    try {
      await onAdd(entry.term, chosen);
      message = quickAddMessage(null);
      onDone?.();
    } catch (e) {
      const detail = (e as { dto?: { detail?: string } } | null)?.dto?.detail?.replace(/^rejected:/, '');
      // 满额与超长都按设置页同一后端拒绝点给白话；其余保持通用失败句。
      message =
        detail === 'glossary_full'
          ? t('settings.hotwords.error.full')
          : detail === 'glossary_word'
            ? t('settings.hotwords.error.too_long')
            : friendlyMessage(e);
      failed = true;
    } finally {
      busy = false;
    }
  }
</script>

<div class="flex flex-col gap-2" role="group" aria-label={t('settings.hotwords.quick.title')} data-testid="hw-quick">
  <span class="font-medium">{t('settings.hotwords.quick.title')}</span>
  <div class="flex flex-wrap items-center gap-2">
    <Input class="w-48" aria-label={t('settings.hotwords.col.term')} data-testid="hwq-term" bind:value={term} />
    <SelectField
      class="w-32"
      aria-label={t('settings.hotwords.quick.side')}
      data-testid="hwq-side"
      value={chosen}
      onchange={(e) => (chosen = e.currentTarget.value as HotwordSide)}
      options={[
        { value: 'peer', label: t('settings.hotwords.tab.peer') },
        { value: 'mine', label: t('settings.hotwords.tab.mine') },
      ]}
    />
    <Button size="sm" variant="primary" data-testid="hwq-add" disabled={busy || term.trim() === ''} onclick={submit}>{t('settings.hotwords.quick.add')}</Button>
  </div>
  <p role="status" class="m-0 text-small" style="color: {failed ? 'var(--bad)' : 'var(--ink-2)'}" data-testid="hwq-message">{message ?? ''}</p>
</div>
