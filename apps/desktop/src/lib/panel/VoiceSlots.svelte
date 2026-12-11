<script lang="ts">
  // 设备组「中文声音 / 英文声音」两槽（N-1155 / 票 08）：首页与快捷面板共用。
  // 契约：spec/ipc/04-settings-subpages.md「声音槽」。
  // - 候选只来自后端 `models_status.voice_slots`（计划内或已可用、语言匹配、本机可运行）。
  // - 多候选按 `models.preferences` 选中；换声音走 `models_set_preference`，与模型页「设为首选」同一条路径。
  // - 当前模型缺失/损坏：系统声音 + 原因 + [去下载]（深链 models-speak）+ [改用系统声音]。
  // - 候选外但可运行的模型不出现在下拉里，改为「启用本地声音」并说明下载量。
  // - 本机不可运行只给原因，不提供下载。
  import '../../styles/panel.css';
  import { onDestroy, onMount } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { commands, events, type ModelRowDto } from '$lib/bindings';
  import { formatBytes } from '$lib/settings/models/logic';
  import {
    blockedRows,
    candidateRows,
    currentVoiceId,
    enableableRows,
    inUseRow,
    kokoroState,
    needsKokoro,
    preferenceArgs,
    previewArgs,
    rowReady,
    voiceItemsFor,
    voicePatch,
    type KokoroState,
    type VoiceItem,
    type VoiceModelRow,
  } from './voice-slots';

  /** `voice_preview` 的返回（tauri-specta `typedError` 不抛错，而是返回 error 分支，必须显式读）。 */
  type PreviewOutcome = { status: 'ok' } | { status: 'error'; error?: { user_message?: string } };

  let {
    config,
    variant = 'panel',
    onConfig,
    onPreview,
    onTouched,
    onOpenModels = () => {},
  }: {
    config: Record<string, unknown> | null;
    /** `home` 行距更大、`panel` 更紧凑；两者同一套令牌。 */
    variant?: 'home' | 'panel';
    onConfig: (patch: Record<string, unknown>) => void;
    onPreview: (args: { lang: 'zh' | 'en'; engine: string; voice: string | null }) =>
      | PreviewOutcome
      | void
      | Promise<PreviewOutcome | void>;
    /** 运行关着时改过设备（组尾提示），与设备选择同口径。 */
    onTouched?: () => void;
    /** 深链到模型页「说出来」组（`models-speak`）。 */
    onOpenModels?: (anchor: string) => void;
  } = $props();

  let openLang = $state<'zh' | 'en' | null>(null);
  let expanded = $state(false);
  /** 取消后在行上停一会儿的事实：已下载部分保留、下次续传（N-1170）。 */
  let cancelNotice = $state(false);
  let cancelTimer: ReturnType<typeof setTimeout> | undefined;
  /** `models_status` 行（含计划成员、候选、在用与下载态）。 */
  let rows = $state<VoiceModelRow[]>([]);
  /** 状态还没读到 / 读失败时不能按「可用」显示；失败可重试。 */
  let phase = $state<'loading' | 'ready' | 'failed'>('loading');
  let readyLang = $state<'zh' | 'en' | null>(null);
  let readyTimer: ReturnType<typeof setTimeout> | undefined;
  let offProgress: (() => void) | undefined;
  /** 试听失败的行内原因（key = 声音项 key）。 */
  let previewError = $state<{ key: string; message: string } | null>(null);
  /** 选中/下载失败的行内原因：失败时列表不收起，并说明下一步。 */
  let slotError = $state<{ lang: 'zh' | 'en'; kind: 'save' | 'download'; message: string } | null>(null);
  /** 打开列表的那个「更换」按钮，关闭/失败后把焦点还回去。 */
  let openTrigger = $state<HTMLElement | null>(null);

  function setRows(next: readonly ModelRowDto[]): void {
    rows = next.map((r) => ({ ...r })) as VoiceModelRow[];
  }

  function loadModels(): void {
    phase = 'loading';
    void commands
      .modelsStatus()
      .then((r) => {
        if (r.status !== 'ok') {
          phase = 'failed';
          return;
        }
        setRows(r.data);
        phase = 'ready';
      })
      .catch(() => (phase = 'failed'));
  }

  onMount(() => {
    loadModels();
    void events
      .downloadProgress.listen((e) => {
        const data = e.payload.data;
        // 只更新声音相关的行；行不存在（非 TTS）忽略。
        const idx = rows.findIndex((r) => r.id === data.model);
        if (idx < 0) return;
        const prev = rows[idx]!;
        if (data.state === 'done') {
          rows = rows.map((r) => (r.id === data.model ? { ...r, status: 'ready', job: null } : r));
          void loadModels();
          if (prev.engine) {
            readyLang = openLang ?? currentEngineLang(prev.engine);
            if (readyTimer) clearTimeout(readyTimer);
            readyTimer = setTimeout(() => (readyLang = null), 8000);
          }
          return;
        }
        const state = data.state === 'verifying' ? 'verifying' : data.state === 'cancelled' ? 'cancelled' : 'downloading';
        rows = rows.map((r) =>
          r.id === data.model
            ? {
                ...r,
                status: state === 'verifying' ? 'verifying' : state === 'cancelled' ? r.status : 'downloading',
                job: {
                  state: data.state,
                  done_bytes: data.done_bytes,
                  total_bytes: data.total_bytes,
                },
              }
            : r,
        );
      })
      .then((un) => (offProgress = un))
      .catch(() => {});
  });

  onDestroy(() => {
    offProgress?.();
    if (readyTimer) clearTimeout(readyTimer);
    if (cancelTimer) clearTimeout(cancelTimer);
  });

  function currentEngineLang(engine: string): 'zh' | 'en' | null {
    if (engine === 'vctk') return 'en';
    // melo/kokoro 两语皆可：优先当前展开的槽。
    if (openLang) return openLang;
    return inUseRow(rows, 'zh')?.engine === engine ? 'zh' : 'en';
  }

  const zhCandidates = $derived(candidateRows(rows, 'zh'));
  const enCandidates = $derived(candidateRows(rows, 'en'));
  const zhInUse = $derived(inUseRow(rows, 'zh'));
  const enInUse = $derived(inUseRow(rows, 'en'));
  const zhEnableable = $derived(enableableRows(rows, 'zh'));
  const enEnableable = $derived(enableableRows(rows, 'en'));
  const zhBlocked = $derived(blockedRows(rows, 'zh'));
  const enBlocked = $derived(blockedRows(rows, 'en'));

  /** 正在下载的声音模型（任意语言）。 */
  const activeRow = $derived(
    rows.find((r) => {
      const s = kokoroState(r);
      return r.engine && (s.kind === 'downloading' || s.kind === 'failed');
    }) ?? null,
  );
  const activeState = $derived(activeRow ? kokoroState(activeRow) : null);

  function itemName(row: VoiceModelRow, lang: 'zh' | 'en'): string {
    const id = currentVoiceId(config, lang, row.engine ?? '');
    const items = voiceItemsFor(row, lang, false);
    return (id ? items.find((i) => i.voice === id)?.name : undefined) ?? items[0]?.name ?? row.name ?? '';
  }

  function slotName(lang: 'zh' | 'en'): string {
    const inUse = lang === 'zh' ? zhInUse : enInUse;
    if (phase === 'loading') return t('voice.slot.loading');
    if (!inUse || !rowReady(inUse)) return t('voice.slot.system');
    return itemName(inUse, lang);
  }

  const zhName = $derived(slotName('zh'));
  const enName = $derived(slotName('en'));

  function focusTrigger(): void {
    if (openTrigger?.isConnected) openTrigger.focus();
  }

  function toggle(lang: 'zh' | 'en', trigger: HTMLElement | null = null): void {
    if (openLang === lang) {
      openLang = null;
      focusTrigger();
    } else {
      openTrigger = trigger;
      openLang = lang;
    }
    expanded = false;
    previewError = null;
    slotError = null;
  }

  async function choose(lang: 'zh' | 'en', item: VoiceItem): Promise<void> {
    const row = rows.find((r) => r.id === item.model);
    if (!row) return;
    slotError = null;
    // 先写计划偏好（后端校验候选并同批写 voice engine），再写音色 id；两条都成功才关闭。
    try {
      const r = await commands.modelsSetPreference(preferenceArgs(lang, row).slot, row.id);
      if (r.status !== 'ok') {
        slotError = { lang, kind: 'save', message: t('voice.slot.save_failed') };
        focusTrigger();
        return;
      }
      setRows(r.data);
    } catch {
      // 偏好失败仍写音色没有意义；列表保持打开，就地说明并归还焦点。
      slotError = { lang, kind: 'save', message: t('voice.slot.save_failed') };
      focusTrigger();
      return;
    }
    onConfig(voicePatch(lang, item));
    onTouched?.();
    openLang = null;
    expanded = false;
    previewError = null;
    focusTrigger();
  }

  function useSystem(lang: 'zh' | 'en'): void {
    onConfig({ voice: { [lang === 'zh' ? 'zh_engine' : 'en_engine']: 'system' } });
    onTouched?.();
    // 后端 `in_use_slots` 以运行期引擎为准：切到系统声音后重读，行上不再冒充本地声音在用。
    void loadModels();
  }

  function preview(lang: 'zh' | 'en', item: VoiceItem): void {
    previewError = null;
    let r: PreviewOutcome | void | Promise<PreviewOutcome | void>;
    try {
      r = onPreview(previewArgs(lang, item));
    } catch {
      previewError = { key: item.key, message: t('voice.slot.preview_failed') };
      return;
    }
    if (r && typeof (r as Promise<unknown>).then === 'function') {
      void (r as Promise<PreviewOutcome | void>)
        .then((res) => {
          if (res && res.status === 'error') {
            previewError = {
              key: item.key,
              message: res.error?.user_message ?? t('voice.slot.preview_failed'),
            };
          }
        })
        .catch(() => {
          previewError = { key: item.key, message: t('voice.slot.preview_failed') };
        });
    }
  }

  /** 下载声音模型：与模型页「下载」同一条命令。 */
  function startDownload(id: string, lang: 'zh' | 'en', switchMirror = false): void {
    cancelNotice = false;
    slotError = null;
    if (cancelTimer) clearTimeout(cancelTimer);
    rows = rows.map((r) =>
      r.id === id ? { ...r, status: 'downloading', job: { state: 'queued', done_bytes: 0, total_bytes: r.size_bytes ?? 0 } } : r,
    );
    void commands
      .modelsDownload([id], switchMirror)
      .then((r) => {
        if (r.status === 'ok') {
          setRows(r.data);
        } else {
          // 后端拒绝下载：不能停在“正在下载”的假状态，行上说明并让重试可再点。
          slotError = { lang, kind: 'download', message: t('voice.slot.download_failed') };
          void loadModels();
        }
      })
      .catch(() => {
        slotError = { lang, kind: 'download', message: t('voice.slot.download_failed') };
        void loadModels();
      });
  }

  function cancelDownload(): void {
    void commands
      .modelsCancel()
      .then(() => {
        void loadModels();
        // 取消不是失败：明确告诉用户已下载的部分还在，下次接着下（N-1170）。
        cancelNotice = true;
        if (cancelTimer) clearTimeout(cancelTimer);
        cancelTimer = setTimeout(() => (cancelNotice = false), 10_000);
      })
      .catch(() => {});
  }

  function downloadLabel(state: KokoroState): string {
    switch (state.kind) {
      case 'downloaded':
        return t('voice.slot.downloaded');
      case 'downloading':
        return tf('voice.slot.downloading', { n: String(state.percent) });
      case 'failed':
        return t('voice.slot.download_failed');
      case 'download':
        return t('voice.slot.download');
    }
  }

  /** 槽说明：没有可用候选 / 未下载 / 本机不可运行。 */
  function slotReason(lang: 'zh' | 'en'): string | null {
    if (phase !== 'ready') return null;
    const inUse = lang === 'zh' ? zhInUse : enInUse;
    const blocked = lang === 'zh' ? zhBlocked : enBlocked;
    const candidates = lang === 'zh' ? zhCandidates : enCandidates;
    if (inUse && !rowReady(inUse)) return t('voice.slot.not_downloaded');
    if (!inUse && candidates.length === 0) {
      if (blocked.length > 0) return t('voice.slot.not_runnable');
      return t('voice.slot.no_local');
    }
    return null;
  }

  /** 该槽是否需要「去下载 + 改用系统声音」两个动作。 */
  function needsFallbackActions(lang: 'zh' | 'en'): boolean {
    const inUse = lang === 'zh' ? zhInUse : enInUse;
    const candidates = lang === 'zh' ? zhCandidates : enCandidates;
    const blocked = lang === 'zh' ? zhBlocked : enBlocked;
    if (phase !== 'ready') return false;
    if (inUse && !rowReady(inUse)) return true;
    return !inUse && candidates.length === 0 && blocked.length === 0;
  }

  /** 当前配置的引擎；已经在用系统声音时不再重复给「改用系统声音」。 */
  function engineOf(lang: 'zh' | 'en'): string | null {
    const voice = config?.voice;
    if (!voice || typeof voice !== 'object') return null;
    const value = (voice as Record<string, unknown>)[lang === 'zh' ? 'zh_engine' : 'en_engine'];
    return typeof value === 'string' ? value : null;
  }

  function showUseSystem(lang: 'zh' | 'en'): boolean {
    return needsFallbackActions(lang) && engineOf(lang) !== 'system';
  }
</script>

<div class="voice-slots" class:home={variant === 'home'} data-testid="voice-slots">
  {#each ['zh', 'en'] as const as lang (lang)}
    {@const name = lang === 'zh' ? zhName : enName}
    {@const inUse = lang === 'zh' ? zhInUse : enInUse}
    {@const reason = slotReason(lang)}
    {@const enableable = lang === 'zh' ? zhEnableable : enEnableable}
    {@const candidates = lang === 'zh' ? zhCandidates : enCandidates}
    <div class="slot" data-testid={`voice-slot-${lang}`} data-in-use={inUse?.id ?? ''}>
      <span class="label" data-testid={`voice-slot-${lang}-label`}>
        {lang === 'zh' ? t('voice.slot.zh') : t('voice.slot.en')} · {name}
      </span>
      {#if readyLang === lang}
        <span class="ready" role="status" data-testid={`voice-slot-${lang}-ready`}>{t('voice.slot.ready_return')}</span>
      {:else if phase === 'failed'}
        <span class="status" role="status" data-testid={`voice-slot-${lang}-unknown`}>{t('voice.slot.status_unknown')}</span>
        <button type="button" class="link panel-link" data-testid={`voice-slot-${lang}-models-retry`} onclick={loadModels}>
          {t('voice.slot.retry')}
        </button>
      {:else}
        {#if reason}
          <span class="status reason" role="status" data-testid={`voice-slot-${lang}-reason`}>{reason}</span>
        {/if}
        {#if slotError?.lang === lang}
          <span
            class="status error"
            role="status"
            data-testid={`voice-slot-${lang}-${slotError.kind}-error`}
          >{slotError.message}</span>
        {/if}
        {#if needsFallbackActions(lang)}
          <button
            type="button"
            class="link panel-link"
            data-testid={`voice-slot-${lang}-download`}
            onclick={() => onOpenModels('models-speak')}
          >
            {t('voice.slot.download')}
          </button>
          {#if showUseSystem(lang)}
            <button
              type="button"
              class="link panel-link"
              data-testid={`voice-slot-${lang}-system`}
              onclick={() => useSystem(lang)}
            >
              {t('voice.slot.use_system')}
            </button>
          {/if}
        {/if}
        {#if activeRow && activeState && candidates.concat(enableable).some((r) => r.id === activeRow.id)}
          {#if activeState.kind === 'downloading'}
            <!-- 同一个下载任务同时出现在两槽；只在第一槽挂 live region，避免读屏重复播报。 -->
            <span class="status" role={lang === 'zh' ? 'status' : undefined} data-testid={`voice-slot-${lang}-progress`}>{downloadLabel(activeState)}</span>
            <button type="button" class="link panel-link" data-testid={`voice-slot-${lang}-cancel`} onclick={cancelDownload}>
              {t('voice.slot.cancel')}
            </button>
          {:else if activeState.kind === 'failed'}
            <span class="status" role={lang === 'zh' ? 'status' : undefined} data-testid={`voice-slot-${lang}-failed`}>{t('voice.slot.download_failed')}</span>
            <button
              type="button"
              class="link panel-link"
              data-testid={`voice-slot-${lang}-retry`}
              onclick={() => activeRow && startDownload(activeRow.id, lang)}
            >
              {t('voice.slot.retry')}
            </button>
            <button
              type="button"
              class="link panel-link"
              data-testid={`voice-slot-${lang}-mirror`}
              onclick={() => activeRow && startDownload(activeRow.id, lang, true)}
            >
              {t('voice.slot.switch_mirror')}
            </button>
          {/if}
        {/if}
      {/if}
      {#if cancelNotice && lang === 'zh'}
        <span class="status" role="status" data-testid={`voice-slot-${lang}-cancel-kept`}>{t('voice.slot.cancel_kept')}</span>
      {/if}
      <button
        type="button"
        class="link panel-link"
        class:panel-secondary={variant === 'panel'}
        data-testid={`voice-slot-${lang}-change`}
        aria-expanded={openLang === lang}
        aria-controls={`voice-list-region-${lang}`}
        aria-label={tf('voice.slot.change_named', { slot: lang === 'zh' ? t('voice.slot.zh') : t('voice.slot.en') })}
        onclick={(e) => toggle(lang, e.currentTarget as HTMLElement)}
      >
        {t('voice.slot.change')}
      </button>
    </div>

    <div id={`voice-list-region-${lang}`}>
      {#if openLang === lang}
      <div class="list" data-testid={`voice-list-${lang}`} role="group" aria-label={lang === 'zh' ? t('voice.slot.zh') : t('voice.slot.en')}>
        {#each candidates.flatMap((row) => voiceItemsFor(row, lang, expanded)) as item (item.key)}
          <div class="item" class:current={item.model === inUse?.id} data-testid={`voice-item-${lang}-${item.key}`}>
            <span class="name">{item.name}</span>
            {#if needsKokoro(item)}
              {@const state = kokoroState(rows.find((r) => r.id === item.model))}
              {#if state.kind === 'downloading'}
                <span class="status">{downloadLabel(state)}</span>
              {:else if state.kind === 'failed'}
                <span class="status">{t('voice.slot.download_failed')}</span>
              {/if}
            {/if}
            <button
              type="button"
              class="link panel-link"
              data-testid={`voice-preview-${lang}-${item.key}`}
              onclick={() => preview(lang, item)}
            >
              {t('voice.slot.preview')}
            </button>
            {#if previewError?.key === item.key}
              <span class="error" data-testid={`voice-preview-error-${item.key}`}>{previewError.message}</span>
            {/if}
            <button
              type="button"
              class="link use panel-link"
              data-testid={`voice-use-${lang}-${item.key}`}
              onclick={() => void choose(lang, item)}
            >
              {t('voice.slot.use')}
            </button>
          </div>
        {/each}
        {#each enableable as row (row.id)}
          <div class="item enable" data-testid={`voice-enable-${lang}-${row.id}`}>
            <span class="name">{t('voice.slot.enable_local')} · {row.name ?? row.id}</span>
            {#if row.size_bytes}<span class="status" data-testid={`voice-enable-size-${lang}-${row.id}`}>{formatBytes(row.size_bytes)}</span>{/if}
            <button
              type="button"
              class="link panel-link"
              data-testid={`voice-enable-download-${lang}-${row.id}`}
              onclick={() => onOpenModels('models-speak')}
            >
              {t('voice.slot.download')}
            </button>
          </div>
        {/each}
        {#if !expanded && candidates.some((r) => r.engine === 'kokoro')}
          <button
            type="button"
            class="link more panel-link"
            data-testid={`voice-expand-${lang}`}
            onclick={() => (expanded = true)}
          >
            {lang === 'zh' ? t('voice.slot.expand_zh') : t('voice.slot.expand_en')}
          </button>
        {/if}
        {#if candidates.length === 0 && enableable.length === 0}
          <p class="status reason" role="status" data-testid={`voice-list-${lang}-empty`}>
            {t('voice.slot.open_empty')}
          </p>
        {/if}
      </div>
      {/if}
    </div>
  {/each}
</div>

<style>
  .voice-slots {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .slot {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    min-height: 28px;
  }

  .voice-slots.home .slot {
    min-height: 34px;
  }

  .label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    color: var(--ink);
    font-size: var(--fs-small);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .voice-slots:not(.home) .slot {
    gap: 2px 8px;
  }

  .voice-slots:not(.home) .label {
    flex: 0 0 100%;
  }

  /* 声音行的状态（如「暂时无法确认这个声音是否可用」）独立成整行：标签一行、状态一行，
     重试 / 更换留在控件行，不在窄面板里和按钮挤同一行。 */
  .voice-slots:not(.home) .slot > .status {
    flex: 0 0 100%;
    min-width: 0;
    white-space: normal;
  }

  .voice-slots.home .label {
    font-size: var(--fs-body, 13px);
  }

  .ready {
    flex: none;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }

  /* 命中区与皮肤在 styles/panel.css 的 .panel-link（票 18）；这里只留本组件布局差异。 */
  .link {
    flex: none;
  }

  .list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-height: min(380px, 34vh);
    overflow-y: auto;
    margin: 2px 0 4px;
    padding: 4px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--raised);
  }

  .item {
    display: flex;
    align-items: center;
    gap: 8px;
    /* 最小点击区硬线 28（令牌 §四），不再压到 26。 */
    min-height: 28px;
    padding: 2px 6px;
    border-radius: var(--radius-sm);
  }

  .item.current {
    background: var(--surface-2);
    font-weight: 600;
  }

  .item.enable {
    color: var(--ink-2);
  }

  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    color: var(--ink);
    font-size: var(--fs-small);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .status {
    flex: none;
    color: var(--ink-2);
    font-size: var(--fs-small);
    font-variant-numeric: tabular-nums;
  }

  .reason {
    color: var(--ink-2);
  }

  .error {
    flex: none;
    color: var(--danger-ink);
    font-size: var(--fs-small);
  }

  .use {
    color: var(--ink-2);
  }

  .more {
    align-self: flex-start;
    padding: 4px 6px;
  }

  .more:disabled {
    color: var(--ink-3);
    cursor: default;
  }
</style>
