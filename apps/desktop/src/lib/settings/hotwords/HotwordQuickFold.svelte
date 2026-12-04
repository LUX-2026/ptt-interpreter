<script lang="ts">
  import { t } from '$lib/i18n';
  import HotwordQuickAdd from './HotwordQuickAdd.svelte';
  import type { Hotword, HotwordSide } from './types';

  // 「识别错了一个词？」折叠块（V1 功能保留，P5）：从首页挪到 设置→翻译与语言→热词与术语（设计基础 §3 功能→位置表：热词的主入口），
  // 折叠、低频；加入后通知上层重读列表。主入口之外的另一条路是字幕行 ⋯ 「加入热词」。
  let {
    list = [],
    onAdd,
    onAdded,
  }: {
    /** 现有“对方说”热词（先在本地查重）。 */
    list?: Hotword[];
    onAdd: (term: string, side: HotwordSide) => Promise<void> | void;
    onAdded?: () => void;
  } = $props();
</script>

<details class="rounded-[var(--radius)] border border-[var(--line)] px-4 py-2" data-testid="meeting-hotword">
  <summary class="cursor-pointer text-body font-medium">{t('meeting.hotword.title')}</summary>
  <p class="m-0 mt-2 mb-2 text-small text-[var(--ink-2)]">{t('meeting.hotword.hint')}</p>
  <HotwordQuickAdd
    {list}
    onAdd={async (term: string, side: HotwordSide) => {
      await onAdd(term, side);
      onAdded?.();
    }}
  />
</details>
