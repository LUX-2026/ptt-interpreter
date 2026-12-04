<script lang="ts">
  import { untrack } from 'svelte';
  import ChevronDown from '@lucide/svelte/icons/chevron-down';
  import ChevronRight from '@lucide/svelte/icons/chevron-right';
  import Button from '$lib/components/Button.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import { t, tf } from '$lib/i18n';
  import SpeakersPanel from './SpeakersPanel.svelte';
  import type { SpeakerColors, SpeakerStyle } from './palette';
  import type { SpeakersData, createSpeakerOps } from './ops';
  import { restoreEntries, restoreLinks, type RecentOp } from './reducer';

  // 历史页内的「说话人（N）」折叠区（02 §6.5，D8）：顶部开关「区分不同的人」=字幕设置里同一个键（perf.diarization）；
  // 关闭时只显示一句说明+[打开]；没有在记录且没选记录时显示「没有在记录…[开始记录]」；其余交给 SpeakersPanel（改名/合并/拆分/撤销）。
  let {
    data,
    ops,
    sessionId,
    diarOn,
    recording,
    running = false,
    hasRecord,
    style = 'color+letter',
    colors = 'auto',
    onToggleDiar,
    onStartRecord,
    onChanged,
    open = $bindable(false),
  }: {
    data: SpeakersData;
    ops: ReturnType<typeof createSpeakerOps>;
    sessionId: number | null;
    diarOn: boolean;
    recording: boolean;
    /** 选中的是记录中的场次：改名 / 合并 / 拆分 / 改归属置灰，后端按 running 拒绝。 */
    running?: boolean;
    /** 有选中的记录。 */
    hasRecord: boolean;
    style?: SpeakerStyle;
    colors?: SpeakerColors;
    onToggleDiar: (on: boolean) => void;
    onStartRecord: () => void;
    /** 改名/合并/改归属/撤销落地后：上层重读这次对话的逐句。 */
    onChanged: () => void;
    open?: boolean;
  } = $props();

  const count = $derived(data.speakers.filter((s) => s.mergedInto === null && s.label.startsWith('spk')).length);
  const body = 'speakers-section-body';

  // N-1335：打开说话人管理 / 切会话时读回最近的撤销操作，重建跨重启撤销栈。
  let recentOps = $state<RecentOp[]>([]);
  let recentSeq = 0;
  $effect(() => {
    const sid = sessionId;
    const isOpen = open;
    untrack(() => {
      const my = ++recentSeq;
      if (!isOpen) {
        recentOps = [];
        ops.restore([]);
        return;
      }
      void (async () => {
        const items = sid === null ? [] : await ops.recent(sid).catch(() => []);
        if (my !== recentSeq) return;
        recentOps = items;
        ops.restore(restoreLinks(items));
      })();
    });
  });
  const restored = $derived(restoreEntries(recentOps, data.speakers, data.utterances));
</script>

<section class="rounded-[var(--radius-lg)] border border-[var(--line)] bg-[var(--surface)]" data-testid="speakers-section">
  <h3 class="m-0">
    <button
      type="button"
      class="flex w-full items-center gap-2 rounded-[var(--radius-lg)] border-0 bg-transparent px-4 py-3 text-left text-body font-semibold"
      aria-expanded={open}
      aria-controls={body}
      data-testid="speakers-toggle"
      onclick={() => (open = !open)}
    >
      {#if open}<ChevronDown size={16} aria-hidden="true" />{:else}<ChevronRight size={16} aria-hidden="true" />{/if}
      {tf('history.spk.heading', { n: String(count) })}
    </button>
  </h3>
  {#if open}
    <div id={body} class="flex flex-col gap-3 px-4 pb-4">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <span class="text-body">{t('history.spk.diar')}</span>
        <Switch checked={diarOn} controlled label={t('history.spk.diar')} data-testid="diar-switch" onchange={(v) => onToggleDiar(v)} />
      </div>
      {#if !diarOn}
        <p class="m-0 text-body text-[var(--ink-2)]" data-testid="spk-diar-off">
          {t('history.spk.diar_off')}
          <Button size="sm" class="ml-2" onclick={() => onToggleDiar(true)}>{t('history.spk.turn_on')}</Button>
        </p>
      {:else if !hasRecord && !recording}
        <p class="m-0 text-body text-[var(--ink-2)]" data-testid="spk-not-recording">
          {t('history.spk.not_recording')}
          <Button size="sm" class="ml-2" onclick={onStartRecord}>{t('history.rec.start')}</Button>
        </p>
      {:else}
        {#if running}
          <p class="m-0 text-body text-[var(--ink-2)]" data-testid="spk-running-note">{t('speakers.running')}</p>
        {/if}
        {#if data.speakers.length === 0}
          <p class="m-0 text-body text-[var(--ink-2)]" data-testid="spk-section-empty">{t('history.spk.empty')}</p>
        {/if}
        <SpeakersPanel
          speakers={data.speakers}
          utterances={data.utterances}
          sourceId={sessionId}
          {restored}
          {style}
          {colors}
          enabled={diarOn}
          {running}
          onRename={async (id, n, l) => {
            await ops.rename(id, n, l);
            onChanged();
          }}
          onMerge={async (f, i, l) => {
            await ops.merge(f, i, l);
            onChanged();
          }}
          onReassign={async (u, to, sc, l) => {
            await ops.reassign(u, to, sc, l);
            onChanged();
          }}
          onSplit={async (u, n, l) => {
            const r = await ops.split(u, n, l);
            onChanged();
            return r;
          }}
          onUndo={async (e) => {
            await ops.undo(e.opId);
            // 本地 opId = 在最近列表里的位置（旧→新）；撤销成功后从列表移除，避免重读后又被重建回来。
            recentOps = recentOps.filter((_, i) => recentOps.length - i !== e.opId);
            onChanged();
          }}
        />
        <p class="m-0 text-small text-[var(--ink-2)]">{t('history.spk.note')}</p>
      {/if}
    </div>
  {/if}
</section>
