<script lang="ts">
  import HelpTip from '$lib/components/HelpTip.svelte';
  import { tick, untrack } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { friendlyMessage } from '$lib/privacy/logic';
  import {
    actionLabel,
    deleteImpact,
    diskHint,
    failureView,
    formatBytes,
    installedTotals,
    isFolded,
    planMissingBytes,
    preflightDisk,
    progressPercent,
    progressText,
    progressValueText,
    repairBytes,
    rowStatusLabel,
    sortRows,
    SpeedTracker,
    voiceSlotLabel,
    voiceSlotLabels,
  } from './logic';
  import type {
    DownloadProgressEvent,
    FailureAction,
    Leftover,
    Leftovers,
    ModelFailure,
    ModelRow,
    PackInfo,
  } from './types';

  // 设置 › 更多 › 本机模型：状态行 + 听懂/说出来/辅助三组 + 旧副本组。
  // 数据与动作全部由上层经 models_status / pack_status / models_leftovers 与 download_progress 提供；
  // 删除/追加/旧副本都走计划服务与删除守卫（后端），页面不直接碰文件。
  let {
    rows = [],
    progress = {},
    failures = {},
    pack = null,
    leftovers = { totalBytes: 0, items: [] },
    diskFreeBytes = null,
    loading = false,
    loadError = null,
    clock = () => Date.now(),
    /** 深链定位：`models-listen` / `models-speak` / `models-helper` / `models-leftovers` / `model-<id>`。 */
    focus = null,
    /** 控制器产生的下载状态播报（开始/完成/失败/暂停）。 */
    announcement = null,
    onReload,
    onCheck,
    onRepair,
    onDownload,
    onDelete,
    onCancel,
    onSwitchMirror,
    onOpenStorage,
    /** 把声音槽首选设为该模型（TTS 行）。 */
    onSetPreferred,
    /** 应用预置组合（最小包「更改组合」）。 */
    onSetPlan,
    /** 删除一条旧副本；返回释放字节。 */
    onDeleteLeftover,
  }: {
    rows?: ModelRow[];
    progress?: Record<string, DownloadProgressEvent>;
    failures?: Record<string, ModelFailure>;
    pack?: PackInfo | null;
    leftovers?: Leftovers;
    diskFreeBytes?: number | null;
    loading?: boolean;
    loadError?: string | null;
    clock?: () => number;
    focus?: string | null;
    announcement?: { text: string; assertive: boolean; seq: number } | null;
    onReload?: () => Promise<void> | void;
    onCheck?: (id?: string) => Promise<void> | void;
    onRepair?: (id: string) => Promise<void> | void;
    onDownload?: (id: string) => Promise<void> | void;
    onDelete?: (id: string) => Promise<void> | void;
    onCancel?: (id?: string) => Promise<void> | void;
    onSwitchMirror?: (id: string) => Promise<void> | void;
    onOpenStorage?: () => Promise<boolean | void> | boolean | void;
    onSetPreferred?: (slot: 'tts_zh' | 'tts_en', model: string) => Promise<void> | void;
    onSetPlan?: (plan: 'recommended' | 'minimal') => Promise<void> | void;
    onDeleteLeftover?: (id: string) => Promise<number | void> | number | void;
  } = $props();

  type ModelGroup = 'listen' | 'speak' | 'helper';
  /** 深链滚动遵循系统“减少动态效果”。 */
  const scrollBehavior = (): 'auto' | 'smooth' =>
    typeof window !== 'undefined' && window.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches ? 'auto' : 'smooth';
  const LISTEN_IDS = new Set(['vad', 'asr', 'asr_stream', 'punct', 'spk_embed']);
  function groupOf(row: ModelRow): ModelGroup {
    if (row.engine || row.id.startsWith('tts_')) return 'speak';
    if (LISTEN_IDS.has(row.id) || row.id.startsWith('asr') || row.id.startsWith('vad') || row.id.startsWith('punct') || row.id.startsWith('spk')) {
      return 'listen';
    }
    return 'helper';
  }
  const GROUP_TITLE = {
    listen: 'settings.models.group.listen',
    speak: 'settings.models.group.speak',
    helper: 'settings.models.group.helper',
  } as const;

  const groups = $derived.by(() => {
    const out: Record<ModelGroup, ModelRow[]> = { listen: [], speak: [], helper: [] };
    for (const r of rows) out[groupOf(r)].push(r);
    return (['listen', 'speak', 'helper'] as const)
      .map((id) => {
        const sorted = sortRows(out[id]);
        return { id, rows: sorted, visible: sorted.filter((r) => !isFolded(r)), folded: sorted.filter(isFolded) };
      })
      .filter((g) => g.rows.length > 0);
  });

  const installed = $derived(installedTotals(rows));
  const missingBytes = $derived(planMissingBytes(rows));
  /** 修复/下载需要腾出的字节：磁盘提示与红色警告都用这一个来源，避免判定与文案各取一套。 */
  const repairNeed = $derived(repairBytes(rows));
  const freeBytes = $derived(pack?.diskFreeBytes ?? diskFreeBytes);
  const packRecommended = $derived(pack?.pack === 'recommended');
  const packBroken = $derived(pack?.pack === 'broken');
  /** 包型/组合读不到：只如实说「无法确认」，不按推荐、最小或损坏任何一边猜。 */
  const packUnknown = $derived(pack !== null && (pack.pack === 'unknown' || pack.plan === 'unknown'));
  /** 推荐包缺了随包成员也算不完整：只给重装引导，不给下载/修复。 */
  const packIncomplete = $derived(
    packBroken ||
      (packRecommended && rows.some((r) => r.source === 'bundled' && (r.status === 'missing' || r.status === 'corrupt'))),
  );
  /** 同时进行的任务数：后端 `models_cancel()` 取消全部，多于一条时不再伪装成“取消这一行”。 */
  const activeJobs = $derived(rows.filter(rowBusy));
  const planLabel = $derived(pack === null ? '' : packUnknown ? t('settings.models.combo.unknown') : t(`settings.models.combo.${pack.plan}` as const));
  const summaryText = $derived(
    installed.count === 0 ? t('settings.models.summary.empty') : tf('settings.models.summary', { count: String(installed.count), size: formatBytes(installed.bytes) }),
  );
  const diskText = $derived(freeBytes === null ? '' : pack ? tf('settings.models.disk', { size: formatBytes(freeBytes) }) : diskHint(freeBytes, repairNeed));

  let highlighted = $state<string | null>(null);
  let highlightTimer: ReturnType<typeof setTimeout> | undefined;
  let expanded = $state<Record<string, boolean>>({});
  let leftoversOpen = $state(false);
  let appliedFocus: string | null = null;

  async function applyFocus(target: string): Promise<void> {
    if (target.startsWith('model-')) {
      const id = target.slice('model-'.length);
      const g = groups.find((x) => x.rows.some((r) => r.id === id));
      if (g && g.folded.some((r) => r.id === id)) expanded = { ...expanded, [g.id]: true };
    } else if (target === 'models-leftovers') {
      leftoversOpen = true;
    } else if (target.startsWith('models-')) {
      const gid = target.slice('models-'.length);
      if (gid !== 'leftovers') expanded = { ...expanded, [gid]: true };
    }
    highlighted = target;
    if (highlightTimer) clearTimeout(highlightTimer);
    highlightTimer = setTimeout(() => (highlighted = null), 1200);
    await tick();
    document.getElementById(target)?.scrollIntoView?.({ block: 'start', behavior: scrollBehavior() });
    const heading = document.getElementById(`${target}-title`) ?? document.getElementById(target);
    heading?.focus?.({ preventScroll: true });
    if (target === 'models-leftovers') {
      announce(tf('settings.models.located', { group: t('settings.models.group.leftovers'), count: String(leftovers.items.length) }));
      return;
    }
    const g = groups.find((x) => `models-${x.id}` === target);
    if (g) announce(tf('settings.models.located', { group: t(GROUP_TITLE[g.id]), count: String(g.rows.length) }));
  }

  // 深链到达后展开折叠区、滚动、聚焦组标题并播报；同一目标只应用一次。
  // 路由把 focus 消费掉（置 null）后清掉记录：再次从面板点同一个「去下载」时，能重新定位。
  $effect(() => {
    const target = focus;
    if (target === null) {
      appliedFocus = null;
      return;
    }
    const ready = groups.length > 0;
    if (!ready || appliedFocus === target) return;
    appliedFocus = target;
    untrack(() => void applyFocus(target));
  });
  $effect(() => () => {
    if (highlightTimer) clearTimeout(highlightTimer);
  });

  let live = $state({ text: '', assertive: false, seq: 0 });
  $effect(() => {
    const a = announcement;
    if (!a || a.seq === 0) return;
    untrack(() => {
      live = { text: a.text, assertive: a.assertive, seq: a.seq };
    });
  });
  function announce(text: string, assertive = false): void {
    live = { text, assertive, seq: live.seq + 1 };
  }

  let error = $state<string | null>(null);
  let localFail = $state<Record<string, ModelFailure | undefined>>({});
  let speeds = $state<Record<string, number>>({});
  const trackers: Record<string, SpeedTracker> = {};

  // 每来一条进度事件就更新对应模型的速度（平滑）；不读取 speeds，避免自触发。
  $effect(() => {
    const snapshot = progress;
    untrack(() => {
      const next: Record<string, number> = { ...speeds };
      for (const [id, p] of Object.entries(snapshot)) {
        const tr = (trackers[id] ??= new SpeedTracker());
        if (p.state === 'done' || p.state === 'failed') tr.reset();
        next[id] = p.state === 'running' ? tr.push(clock(), p.done_bytes) : 0;
      }
      speeds = next;
    });
  });

  const hintForMissing = $derived(diskHint(freeBytes, repairNeed));

  async function run(fn: (() => Promise<void> | void) | undefined): Promise<boolean> {
    error = null;
    if (!fn) {
      error = t('common.not_ready');
      return false;
    }
    try {
      await fn();
      return true;
    } catch (e) {
      error = friendlyMessage(e);
      return false;
    }
  }

  function rowBusy(row: ModelRow): boolean {
    return row.status === 'downloading' || row.status === 'verifying';
  }

  function isPaused(row: ModelRow): boolean {
    return row.job?.state === 'cancelled' && row.job.done_bytes > 0;
  }

  function canDelete(row: ModelRow): boolean {
    return !row.core && row.source !== 'bundled' && (row.status === 'ready' || row.status === 'corrupt' || isPaused(row));
  }

  async function repair(row: ModelRow): Promise<void> {
    localFail = { ...localFail, [row.id]: undefined };
    const pre = preflightDisk(freeBytes, row.size_bytes ?? 0);
    if (pre) {
      localFail = { ...localFail, [row.id]: pre };
      await focusRowName(row.id);
      return;
    }
    const useDownload = row.status === 'missing' && !!onDownload;
    if (await run(useDownload ? () => onDownload?.(row.id) : onRepair ? () => onRepair(row.id) : undefined)) {
      await focusRowName(row.id);
    }
  }

  /** 后端 `models_cancel()` 取消全部进行中/排队任务；不传行 id，避免假装只停这一行。 */
  async function cancel(): Promise<void> {
    if (await run(onCancel ? () => onCancel() : undefined)) {
      const first = activeJobs[0];
      if (first) await focusRowName(first.id);
    }
  }

  // 删除就地二次确认：第一次点把焦点放到确认按钮；Esc/取消复位并把焦点还给它。
  let confirmDelete = $state<string | null>(null);
  async function askDelete(row: ModelRow): Promise<void> {
    confirmDelete = row.id;
    await tick();
    (document.querySelector(`[data-testid="md-delete-${row.id}"]`) as HTMLElement | null)?.focus();
  }
  function cancelDelete(row: ModelRow): void {
    confirmDelete = null;
    void tick().then(() => (document.querySelector(`[data-testid="md-delete-${row.id}"]`) as HTMLElement | null)?.focus());
  }
  function onDeleteKey(e: KeyboardEvent, row: ModelRow): void {
    if (e.key === 'Escape' && confirmDelete === row.id) {
      e.preventDefault();
      cancelDelete(row);
    }
  }
  function focusAfterDelete(id: string, index: number): void {
    const current = document.querySelector(`[data-testid="md-name-${id}"]`) as HTMLElement | null;
    if (current) {
      current.focus();
      return;
    }
    const names = [...document.querySelectorAll('[data-testid^="md-name-"]')] as HTMLElement[];
    const next = names[index] ?? names[index - 1];
    if (next) next.focus();
    else (document.querySelector('[data-testid="models-listen-title"], [data-testid="models-speak-title"], [data-testid="models-helper-title"]') as HTMLElement | null)?.focus();
  }
  /** 行动作会换掉焦点所在的按钮；完成后把焦点放回行名，键盘用户不丢位置。 */
  async function focusRowName(id: string): Promise<void> {
    await tick();
    (document.querySelector(`[data-testid="md-name-${id}"]`) as HTMLElement | null)?.focus();
  }
  async function remove(row: ModelRow): Promise<void> {
    if (confirmDelete !== row.id) {
      await askDelete(row);
      return;
    }
    confirmDelete = null;
    const index = groups.flatMap((g) => g.rows).findIndex((r) => r.id === row.id);
    if (await run(onDelete ? () => onDelete(row.id) : undefined)) {
      announce(tf('settings.models.announce.deleted', { name: row.name }));
      await tick();
      focusAfterDelete(row.id, index);
    }
  }

  async function act(a: FailureAction, row: ModelRow): Promise<void> {
    if (a === 'retry') {
      await repair(row);
      return;
    }
    // 打开系统存储设置会把前台交给别的应用，这时不要再把焦点抢回来。
    if (a === 'open_storage') {
      error = null;
      if (!onOpenStorage) {
        error = t('common.not_ready');
        return;
      }
      try {
        if ((await onOpenStorage()) === false) error = t('settings.models.storage_open_failed');
      } catch (e) {
        error = friendlyMessage(e);
      }
      return;
    }
    if (await run(onSwitchMirror ? () => onSwitchMirror(row.id) : undefined)) await focusRowName(row.id);
  }

  const failureOf = (row: ModelRow) => localFail[row.id] ?? failures[row.id];

  // ── 旧副本 ──
  let confirmLeftover = $state<string | null>(null);
  async function askLeftover(item: Leftover): Promise<void> {
    confirmLeftover = item.id;
    await tick();
    (document.querySelector(`[data-testid="md-leftover-delete-${item.id}"]`) as HTMLElement | null)?.focus();
  }
  function cancelLeftover(item: Leftover): void {
    confirmLeftover = null;
    void tick().then(() => (document.querySelector(`[data-testid="md-leftover-delete-${item.id}"]`) as HTMLElement | null)?.focus());
  }
  function onLeftoverKey(e: KeyboardEvent, item: Leftover): void {
    if (e.key === 'Escape' && confirmLeftover === item.id) {
      e.preventDefault();
      cancelLeftover(item);
    }
  }
  async function removeLeftover(item: Leftover): Promise<void> {
    if (confirmLeftover !== item.id) {
      await askLeftover(item);
      return;
    }
    confirmLeftover = null;
    if (!onDeleteLeftover) {
      error = t('common.not_ready');
      return;
    }
    error = null;
    const index = leftovers.items.findIndex((x) => x.id === item.id);
    try {
      const freed = await onDeleteLeftover(item.id);
      announce(tf('settings.models.announce.leftover', { size: formatBytes(typeof freed === 'number' ? freed : item.bytes) }));
      await tick();
      focusAfterLeftover(index);
    } catch (e) {
      error = friendlyMessage(e);
      await tick();
      (document.querySelector(`[data-testid="md-leftover-delete-${item.id}"]`) as HTMLElement | null)?.focus();
    }
  }
  /** 删掉一项旧副本后，焦点落到同位置的下一项；没有则回到折叠开关或页标题。 */
  function focusAfterLeftover(index: number): void {
    const buttons = [...document.querySelectorAll('[data-testid^="md-leftover-delete-"]')] as HTMLElement[];
    const next = buttons[index] ?? buttons[index - 1];
    if (next) {
      next.focus();
      return;
    }
    (
      (document.querySelector('[data-testid="md-leftovers-toggle"]') as HTMLElement | null) ??
      (document.getElementById('models-title') as HTMLElement | null)
    )?.focus();
  }

  // ── 组合弹层（最小包）──
  let comboOpen = $state(false);
  let comboChoice = $state<'recommended' | 'minimal'>('recommended');
  let comboBusy = $state(false);
  let comboError = $state<string | null>(null);
  let comboTrigger = $state<HTMLElement | null>(null);
  let comboDialog = $state<HTMLElement | null>(null);

  async function openCombo(): Promise<void> {
    comboChoice = pack?.plan === 'minimal' ? 'minimal' : 'recommended';
    comboError = null;
    comboOpen = true;
    await tick();
    (document.querySelector(`[data-testid="md-plan-option-${comboChoice}"]`) as HTMLElement | null)?.focus();
  }
  function closeCombo(): void {
    comboOpen = false;
    void tick().then(() => {
      // 应用组合后触发按钮可能随状态行消失（如切到推荐包）；回到页标题，不把焦点丢到 body。
      if (comboTrigger?.isConnected) comboTrigger.focus();
      else document.getElementById('models-title')?.focus();
    });
  }
  function comboKeydown(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      e.preventDefault();
      closeCombo();
      return;
    }
    if (e.key !== 'Tab' || !comboDialog) return;
    const els = [...comboDialog.querySelectorAll<HTMLElement>('button:not([disabled]), input:not([disabled])')];
    if (els.length === 0) return;
    const first = els[0]!;
    const last = els[els.length - 1]!;
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  }
  async function applyCombo(): Promise<void> {
    if (!onSetPlan) {
      comboError = t('common.not_ready');
      return;
    }
    comboBusy = true;
    comboError = null;
    const choice = comboChoice;
    const label = t(`settings.models.combo.${choice}` as const);
    try {
      await onSetPlan(choice);
      closeCombo();
      const need = planMissingBytes(rows);
      announce(need > 0 ? tf('settings.models.announce.plan', { plan: label, size: formatBytes(need) }) : tf('settings.models.announce.plan_ready', { plan: label }));
    } catch (e) {
      comboError = friendlyMessage(e);
    } finally {
      comboBusy = false;
    }
  }
</script>

{#snippet rowItem(row: ModelRow)}
  {@const p = progress[row.id]}
  {@const fail = failureOf(row)}
  {@const paused = isPaused(row)}
  {@const busy = rowBusy(row)}
  <li
    id={`model-${row.id}`}
    class="model-row flex flex-col gap-1 rounded border p-3"
    class:highlighted={highlighted === `model-${row.id}`}
    style="border-color: var(--line)"
    data-testid="md-row-{row.id}"
    tabindex="-1"
  >
    <div class="flex flex-wrap items-center gap-2">
      <span class="font-medium" tabindex="-1" data-testid="md-name-{row.id}">{row.name}</span>
      {#if row.in_plan}
        <span class="badge" data-testid="md-in-plan-{row.id}">{t('settings.models.badge.in_plan')}</span>
      {/if}
      {#if row.in_use_slots?.length}
        <span class="badge" data-testid="md-in-use-{row.id}">{t('settings.models.badge.in_use')}</span>
      {/if}
      {#if row.source === 'installed'}
        <span class="badge" data-testid="md-source-downloaded-{row.id}">{t('settings.models.badge.downloaded')}</span>
      {/if}
      {#if !row.in_plan && row.runnable !== false}
        <span class="badge" data-testid="md-optional-{row.id}">{t('settings.models.badge.optional')}</span>
      {/if}
      {#if row.runnable === false}
        <span class="badge" data-testid="md-unsupported-{row.id}">{t('settings.models.badge.unsupported')}</span>
      {/if}
      <span class="ml-auto text-sm" style="color: var(--ink-2)">{formatBytes(row.size_bytes)}</span>
      <span class="badge" data-testid="md-status-{row.id}">{rowStatusLabel(row, p)}</span>
    </div>

    {#if row.note}
      <p class="m-0 text-sm" style="color: var(--ink-2)" data-testid="md-note-{row.id}">{row.note}</p>
    {/if}

    {#if row.languages?.length || row.voice_slots?.length}
      <div class="flex flex-wrap gap-2 text-sm" style="color: var(--ink-2)">
        {#if row.languages?.length}
          <span data-testid="md-langs-{row.id}">{row.languages.map((l) => t(l === 'en' ? 'settings.models.lang.en' : 'settings.models.lang.zh')).join(' / ')}</span>
        {/if}
        {#if row.voice_slots?.length}
          <span data-testid="md-slots-{row.id}">{tf('settings.models.slots', { slots: voiceSlotLabels(row.voice_slots) })}</span>
        {/if}
      </div>
    {/if}

    <div class="flex flex-wrap items-center justify-end gap-2">
      {#if row.runnable === false}
        <span class="text-sm" style="color: var(--ink-2)" data-testid="md-not-runnable-{row.id}">{t('settings.models.not_runnable')}</span>
        {#if canDelete(row)}
          <button
            type="button"
            class="btn"
            data-testid="md-delete-{row.id}"
            aria-describedby={confirmDelete === row.id ? `md-delete-impact-${row.id}` : undefined}
            onclick={() => remove(row)}
            onkeydown={(e) => onDeleteKey(e, row)}
          >{confirmDelete === row.id ? t('settings.models.action.delete_confirm') : t('settings.models.action.delete')}</button>
        {/if}
      {:else if busy}
        {#if activeJobs.length <= 1}
          <button type="button" class="btn" data-testid="md-cancel-{row.id}" onclick={() => cancel()}>{t('settings.models.action.pause')}</button>
        {/if}
      {:else if paused}
        <button type="button" class="btn" data-testid="md-resume-{row.id}" onclick={() => repair(row)}>{t('settings.models.action.resume')}</button>
        {#if canDelete(row)}
          <button
            type="button"
            class="btn"
            data-testid="md-delete-{row.id}"
            aria-describedby={confirmDelete === row.id ? `md-delete-impact-${row.id}` : undefined}
            onclick={() => remove(row)}
            onkeydown={(e) => onDeleteKey(e, row)}
          >{confirmDelete === row.id ? t('settings.models.action.delete_confirm') : t('settings.models.delete_partial')}</button>
        {/if}
      {:else}
        {#if packIncomplete && (row.status === 'missing' || row.status === 'corrupt')}
          <span class="text-sm" style="color: var(--bad)" data-testid="md-pack-broken-{row.id}">{t('settings.models.error.pack_broken')}</span>
        {:else if row.status === 'missing'}
          <button type="button" class="btn" data-testid="md-download-{row.id}" onclick={() => repair(row)}>{t('settings.models.action.download')}</button>
        {:else if row.status === 'corrupt'}
          <button type="button" class="btn" data-testid="md-repair-{row.id}" onclick={() => repair(row)}>{t('settings.models.action.repair')}</button>
        {/if}
        {#if !packIncomplete}
          <button type="button" class="btn" data-testid="md-check-{row.id}" disabled={busy} onclick={() => run(onCheck ? () => onCheck(row.id) : undefined)}>{t('settings.models.action.check')}</button>
        {/if}
        {#if canDelete(row)}
          <button
            type="button"
            class="btn"
            data-testid="md-delete-{row.id}"
            aria-describedby={confirmDelete === row.id ? `md-delete-impact-${row.id}` : undefined}
            onclick={() => remove(row)}
            onkeydown={(e) => onDeleteKey(e, row)}
          >{confirmDelete === row.id ? t('settings.models.action.delete_confirm') : t('settings.models.action.delete')}</button>
        {/if}
        {#if row.voice_slots?.length && onSetPreferred}
          {#each row.voice_slots as slot (slot)}
            {#if !row.in_use_slots?.includes(slot)}
              <button
                type="button"
                class="btn"
                data-testid="md-prefer-{slot}-{row.id}"
                onclick={() => run(() => onSetPreferred?.(slot === 'tts_en' ? 'tts_en' : 'tts_zh', row.id))}
              >{tf('settings.models.set_preferred', { slot: voiceSlotLabel(slot) })}</button>
            {/if}
          {/each}
        {/if}
      {/if}
    </div>

    {#if confirmDelete === row.id}
      <p id="md-delete-impact-{row.id}" class="m-0 text-sm" style="color: var(--bad)" data-testid="md-delete-impact-{row.id}">{deleteImpact(row)}</p>
      <div class="flex justify-end">
        <button type="button" class="btn" data-testid="md-delete-cancel-{row.id}" onclick={() => cancelDelete(row)} onkeydown={(e) => { if (e.key === 'Escape') { e.preventDefault(); cancelDelete(row); } }}>{t('common.cancel')}</button>
      </div>
    {/if}

    {#if row.reason}
      <p class="m-0 text-sm" style="color: var(--bad)" data-testid="md-reason-{row.id}">{row.reason}</p>
    {/if}

    {#if busy && p}
      {@const pct = progressPercent(p)}
      <div class="flex flex-col gap-1">
        <div
          role="progressbar"
          aria-label={tf('settings.models.progress.label', { name: row.name })}
          aria-valuemin="0"
          aria-valuemax="100"
          aria-valuenow={pct ?? undefined}
          aria-valuetext={progressValueText(p, speeds[row.id] ?? 0)}
          class="h-2 w-full overflow-hidden rounded"
          style="background: var(--line)"
          data-testid="md-bar-{row.id}"
        >
          <div class="h-full" style="background: var(--ink); width: {pct ?? 30}%"></div>
        </div>
        <p class="m-0 text-sm" style="color: var(--ink-2)" data-testid="md-progress-{row.id}">
          {progressText(p, speeds[row.id] ?? 0)}{p.mirror ? ` · ${p.mirror}` : ''}
        </p>
      </div>
    {/if}

    {#if fail && !busy}
      {@const view = failureView(fail)}
      <div role="alert" class="flex flex-wrap items-center gap-2" data-testid="md-fail-{row.id}" style="color: var(--bad)">
        <span>{tf('settings.models.fail.named', { name: row.name, text: view.text })}</span>
        {#each view.actions as a (a)}
          <button type="button" class="btn" data-testid="md-fail-{a}-{row.id}" onclick={() => act(a, row)}>{actionLabel(a)}</button>
        {/each}
      </div>
    {/if}
  </li>
{/snippet}

<section id="models-title" tabindex="-1" aria-label={t('settings.models.title')} class="subpage flex flex-col gap-3" data-testid="models-page">
  <p class="m-0 flex items-center gap-1" style="color: var(--ink-2)" data-testid="md-intro">
    {t('settings.models.intro')}<HelpTip text={t('settings.models.intro.tip')} testid="md-intro-tip" />
  </p>

  <p class="sr-only" role="status" aria-live="polite" data-testid="md-live">{live.assertive ? '' : live.text}</p>
  <p class="sr-only" role="alert" aria-live="assertive" data-testid="md-live-assertive">{live.assertive ? live.text : ''}</p>

  <div class="status-line flex flex-wrap items-center gap-3 rounded border p-3" style="border-color: var(--line)" data-testid="md-status-line">
    {#if pack}
      <span class="badge badge-strong" data-testid="md-plan-badge">{planLabel}</span>
    {/if}
    <!-- 包不完整时不能说“模型随应用提供”：那会和下面的「包不完整」横幅自相矛盾。 -->
    {#if packRecommended && !packIncomplete && !packUnknown}
      <span data-testid="md-pack-bundled-note">{t('settings.models.pack_bundled_note')}</span>
    {/if}
    <span class="text-sm" style="color: var(--ink-2)" data-testid="md-summary">{summaryText}</span>
    {#if !packRecommended && !packUnknown}
      {#if missingBytes > 0 && !packIncomplete}
        <span class="text-sm" style="color: var(--ink-2)" data-testid="md-needs-download">{tf('settings.models.needs_download', { size: formatBytes(missingBytes) })}</span>
      {/if}
      {#if pack && !packIncomplete}
        <button type="button" class="btn" bind:this={comboTrigger} data-testid="md-change-combo" onclick={openCombo}>{t('settings.models.change_combo')}</button>
      {/if}
    {/if}
    {#if freeBytes !== null}
      <span class="text-sm" style="color: var(--ink-2)" data-testid="md-disk">{diskText}</span>
    {/if}
    <!-- 后端 `models_cancel()` 取消全部任务：多于一条时只在页面级给一个取消，不挂在单行上骗人。 -->
    {#if activeJobs.length > 1}
      <button type="button" class="btn" aria-label={t('settings.models.action.pause_all')} data-testid="md-cancel-all" onclick={() => cancel()}>{t('settings.models.action.pause_all')}</button>
    {/if}
    <button type="button" class="btn ml-auto" data-testid="md-check-all" onclick={() => run(onCheck ? () => onCheck() : undefined)}>{t('settings.models.check_all')}</button>
  </div>

  {#if packIncomplete}
    <div role="alert" class="rounded border p-3" style="border-color: var(--warn)" data-testid="md-pack-broken">
      <p class="m-0 font-medium">{t('settings.models.banner.pack_incomplete')}</p>
    </div>
  {/if}

  <!-- 有旧清单时刷新失败同样要可见：错误与重试放在列表之上，不只在空列表里出现。 -->
  {#if loadError}
    <div role="alert" class="flex flex-col gap-2" data-testid="md-load-failed" style="color: var(--bad)">
      <p class="m-0">{loadError}</p>
      {#if onReload}
        <button type="button" class="btn self-start" data-testid="md-reload" onclick={() => run(onReload)}>{t('common.retry')}</button>
      {/if}
    </div>
  {/if}

  {#if rows.length === 0}
    {#if loading}
      <p data-testid="md-loading" style="color: var(--ink-2)">{t('settings.models.loading')}</p>
    {:else}
      <p data-testid="md-empty" style="color: var(--ink-2)">{t('settings.models.empty')}</p>
    {/if}
  {:else}
    {#each groups as g (g.id)}
      <section
        id={`models-${g.id}`}
        class="flex scroll-mt-4 flex-col gap-2"
        class:highlighted={highlighted === `models-${g.id}`}
        data-testid={`models-group-${g.id}`}
      >
        <h3 id={`models-${g.id}-title`} class="m-0 text-sm font-medium" style="color: var(--ink-2)" tabindex="-1" data-testid={`models-${g.id}-title`}>
          {t(GROUP_TITLE[g.id])}
        </h3>
        <ul class="m-0 flex list-none flex-col gap-2 p-0" data-testid={`md-list-${g.id}`}>
          {#each g.visible as row (row.id)}
            {@render rowItem(row)}
          {/each}
        </ul>
        {#if g.folded.length > 0}
          <button
            type="button"
            class="btn self-start"
            data-testid={`md-fold-${g.id}`}
            aria-expanded={!!expanded[g.id]}
            aria-controls={`md-fold-list-${g.id}`}
            onclick={() => (expanded = { ...expanded, [g.id]: !expanded[g.id] })}
          >{tf('settings.models.fold', { count: String(g.folded.length) })}</button>
          <div id={`md-fold-list-${g.id}`} hidden={!expanded[g.id]}>
            <ul class="m-0 flex list-none flex-col gap-2 p-0">
              {#each g.folded as row (row.id)}
                {@render rowItem(row)}
              {/each}
            </ul>
          </div>
        {/if}
      </section>
    {/each}

    {#if leftovers.items.length > 0}
      <section id="models-leftovers" class="flex scroll-mt-4 flex-col gap-2" class:highlighted={highlighted === 'models-leftovers'} data-testid="models-group-leftovers">
        <h3 id="models-leftovers-title" class="m-0 text-sm font-medium" style="color: var(--ink-2)" tabindex="-1" data-testid="models-leftovers-title">
          <button
            type="button"
            class="btn"
            data-testid="md-leftovers-toggle"
            aria-expanded={leftoversOpen}
            aria-controls="md-leftovers-list"
            onclick={() => (leftoversOpen = !leftoversOpen)}
          >{tf('settings.models.group.leftovers_toggle', { count: String(leftovers.items.length), size: formatBytes(leftovers.totalBytes) })}</button>
        </h3>
        <p class="m-0 text-sm" style="color: var(--ink-2)">{t('settings.models.group.leftovers_hint')}</p>
        <div id="md-leftovers-list" hidden={!leftoversOpen}>
          <ul class="m-0 flex list-none flex-col gap-2 p-0">
            {#each leftovers.items as item (item.id)}
              <li class="flex flex-wrap items-center gap-2 rounded border p-3" style="border-color: var(--line)" data-testid="md-leftover-{item.id}">
                <span class="font-medium">{item.name}</span>
                <span class="ml-auto text-sm" style="color: var(--ink-2)">{formatBytes(item.bytes)}</span>
                <button
                  type="button"
                  class="btn"
                  data-testid="md-leftover-delete-{item.id}"
                  aria-describedby={confirmLeftover === item.id ? `md-leftover-impact-${item.id}` : undefined}
                  onclick={() => removeLeftover(item)}
                  onkeydown={(e) => onLeftoverKey(e, item)}
                >{confirmLeftover === item.id ? t('settings.models.action.delete_copy_confirm') : t('settings.models.action.delete_copy')}</button>
                {#if confirmLeftover === item.id}
                  <button type="button" class="btn" data-testid="md-leftover-cancel-{item.id}" onclick={() => cancelLeftover(item)} onkeydown={(e) => { if (e.key === 'Escape') { e.preventDefault(); cancelLeftover(item); } }}>{t('common.cancel')}</button>
                {/if}
                {#if confirmLeftover === item.id}
                  <p id="md-leftover-impact-{item.id}" class="m-0 w-full text-sm" style="color: var(--bad)" data-testid="md-leftover-impact-{item.id}">
                    {tf('settings.models.confirm.delete_copy', { size: formatBytes(item.bytes) })}
                  </p>
                {/if}
              </li>
            {/each}
          </ul>
        </div>
      </section>
    {/if}

    {#if rows.every((r) => r.status === 'ready') && !packIncomplete}
      <p class="m-0 text-sm" style="color: var(--ink-2)" data-testid="md-all-ready">{t('settings.models.all_ready')}</p>
    {/if}
    {#if hintForMissing && freeBytes !== null && repairNeed > freeBytes}
      <p class="m-0 text-sm" style="color: var(--bad)" data-testid="md-disk-short">{hintForMissing}</p>
    {/if}
  {/if}

  {#if error}
    <p role="alert" data-testid="md-error" style="color: var(--bad)">{error}</p>
  {/if}
</section>

{#if comboOpen}
  <div class="dialog-backdrop" role="presentation">
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="md-plan-title"
      tabindex="-1"
      class="dialog flex flex-col gap-3 rounded border p-4"
      style="border-color: var(--line-strong); background: var(--bg)"
      bind:this={comboDialog}
      onkeydown={comboKeydown}
      data-testid="md-plan-dialog"
    >
      <h3 id="md-plan-title" class="m-0 text-base font-medium">{t('settings.models.combo.title')}</h3>
      <fieldset class="m-0 flex flex-col gap-2 border-0 p-0">
        <legend class="sr-only">{t('settings.models.combo.title')}</legend>
        <label class="flex items-start gap-2">
          <input type="radio" name="models-plan" value="recommended" bind:group={comboChoice} data-testid="md-plan-option-recommended" />
          <span>{t('settings.models.combo.recommended')}<span class="block text-sm" style="color: var(--ink-2)">{t('settings.models.combo.recommended.desc')}</span></span>
        </label>
        <label class="flex items-start gap-2">
          <input type="radio" name="models-plan" value="minimal" bind:group={comboChoice} data-testid="md-plan-option-minimal" />
          <span>{t('settings.models.combo.minimal')}<span class="block text-sm" style="color: var(--ink-2)">{t('settings.models.combo.minimal.desc')}</span></span>
        </label>
      </fieldset>
      {#if pack?.plan === 'custom'}
        <p class="m-0 text-sm" style="color: var(--ink-2)">{t('settings.models.combo.custom_note')}</p>
      {/if}
      {#if comboError}
        <p role="alert" class="m-0 text-sm" style="color: var(--bad)" data-testid="md-plan-error">{comboError}</p>
      {/if}
      <div class="flex justify-end gap-2">
        <button type="button" class="btn" data-testid="md-plan-cancel" onclick={closeCombo}>{t('common.cancel')}</button>
        <button type="button" class="btn" data-testid="md-plan-apply" disabled={comboBusy} onclick={applyCombo}>{t('settings.models.combo.apply')}</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .badge {
    border: 0;
    border-radius: var(--radius);
    background: var(--surface-2);
    color: var(--ink-2);
    padding: 0 0.5rem;
    font-size: var(--fs-small);
    line-height: 1.5;
  }
  .badge-strong {
    color: var(--ink);
    font-weight: 500;
  }
  .btn {
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    padding: 0.25rem 0.75rem;
    min-height: 28px;
    min-width: 28px;
  }
  .btn:disabled {
    opacity: 0.38;
    pointer-events: none;
  }
  .highlighted {
    border-radius: var(--radius);
    outline: 2px solid var(--ink-2);
    outline-offset: 4px;
  }
  .dialog-backdrop {
    position: fixed;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    background: color-mix(in srgb, var(--ink) 35%, transparent);
    z-index: 50;
  }
  .dialog {
    width: min(36rem, calc(100vw - 2rem));
    max-height: calc(100vh - 2rem);
    overflow: auto;
  }
</style>
