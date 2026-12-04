<script lang="ts">
  // 设备组「中文声音 / 英文声音」两槽（N-1155）：首页与快捷面板共用。
  // 契约：docs/design/DESIGN.md。
  // - 两行各显示该语言**实际在用的声音 + 更换**；点更换在当前界面内就地展开该语言专属列表。
  // - 每项可试听（voice_preview，只进本机耳机）；点「用这个声音」才写入配置，两槽互不覆盖。
  // - Kokoro 为可选下载：行尾「已下载 / 去下载 / 正在下载 N% / 下载失败 · 重试」，完成后「新声音已就绪」。
  // - 选了 Kokoro 但未下载：行上如实显示 `系统声音` + `去下载`，不改写用户选择，下载完成后自动恢复。
  import '../../styles/panel.css';
  import { onDestroy, onMount } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { commands, events, type ModelRowDto } from '$lib/bindings';
  import {
    actualVoiceName,
    fullVoiceList,
    kokoroState,
    MODEL_IDS,
    modelIdFor,
    needsKokoro,
    previewArgs,
    rowReady,
    selectedVoiceKey,
    slotConfigPatch,
    voiceList,
    type KokoroState,
    type ModelRowLike,
    type VoiceItem,
    type VoiceReadiness,
  } from './voice-slots';

  /** `voice_preview` 的返回（tauri-specta `typedError` 不抛错，而是返回 error 分支，必须显式读）。 */
  type PreviewOutcome = { status: 'ok' } | { status: 'error'; error?: { user_message?: string } };

  let {
    config,
    variant = 'panel',
    onConfig,
    onPreview,
    onTouched,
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
  } = $props();

  let openLang = $state<'zh' | 'en' | null>(null);
  let expanded = $state(false);
  let kokoro = $state<KokoroState>({ kind: 'download' });
  /** 取消后在行上停一会儿的事实：已下载部分保留、下次续传（N-1170）。 */
  let cancelNotice = $state(false);
  let cancelTimer: ReturnType<typeof setTimeout> | undefined;
  /** `models_status` 行（按模型 id）；本地来源是否就绪由它决定。 */
  let modelRows = $state<Record<string, ModelRowLike>>({});
  /** 票 08：状态还没读到 / 读失败时不能按「可用」显示；失败可重试。 */
  let modelsPhase = $state<'loading' | 'ready' | 'failed'>('loading');
  let readyLang = $state<'zh' | 'en' | null>(null);
  let readyTimer: ReturnType<typeof setTimeout> | undefined;
  let offProgress: (() => void) | undefined;
  /** 试听失败的行内原因（key = 声音项 key）。 */
  let previewError = $state<{ key: string; message: string } | null>(null);

  const KOKORO_MODEL = MODEL_IDS.kokoro;
  const VOICE_MODELS: readonly string[] = [MODEL_IDS.kokoro, MODEL_IDS.melo, MODEL_IDS.vctk];

  function applyRow(row: ModelRowDto): void {
    modelRows = { ...modelRows, [row.id]: row as ModelRowLike };
    if (row.id === KOKORO_MODEL) kokoro = kokoroState(row);
  }

  function loadModels(): void {
    modelsPhase = 'loading';
    void commands
      .modelsStatus()
      .then((r) => {
        if (r.status !== 'ok') {
          modelsPhase = 'failed';
          return;
        }
        for (const row of r.data) {
          if (VOICE_MODELS.includes(row.id)) applyRow(row);
        }
        modelsPhase = 'ready';
      })
      .catch(() => (modelsPhase = 'failed'));
  }

  onMount(() => {
    loadModels();
    void events
      .downloadProgress.listen((e) => {
        const data = e.payload.data;
        if (!VOICE_MODELS.includes(data.model)) return;
        if (data.model === KOKORO_MODEL) {
          // 进度事件不携带完整行：就地合成 KokoroState（状态变化必发，200ms 节流）。
          kokoro = stateFromProgress(data, kokoro);
        }
        // 就绪态只由 `done` 点亮（与后端 `ModelStatusDto.ready` 同口径）；其余阶段保持原状。
        if (data.state === 'done') {
          modelRows = { ...modelRows, [data.model]: { status: 'ready', job: null } };
          if (data.model !== KOKORO_MODEL) return;
          readyLang = openLang ?? currentKokoroLang();
          if (readyTimer) clearTimeout(readyTimer);
          readyTimer = setTimeout(() => (readyLang = null), 6000);
        }
      })
      .then((un) => (offProgress = un))
      .catch(() => {});
  });

  onDestroy(() => {
    offProgress?.();
    if (readyTimer) clearTimeout(readyTimer);
    if (cancelTimer) clearTimeout(cancelTimer);
  });

  function stateFromProgress(
    data: { state: string; done_bytes: number; total_bytes: number },
    prev: KokoroState,
  ): KokoroState {
    if (data.state === 'done') return { kind: 'downloaded' };
    if (data.state === 'failed') return { kind: 'failed' };
    if (data.state === 'cancelled') return { kind: 'download' };
    if (data.state === 'queued') return { kind: 'downloading', percent: 0 };
    const total = data.total_bytes ?? 0;
    const done = data.done_bytes ?? 0;
    const percent = total > 0 ? Math.min(99, Math.max(0, Math.round((done / total) * 100))) : 0;
    if (prev.kind === 'downloaded' && data.state === 'running') return prev;
    return { kind: 'downloading', percent };
  }

  function currentKokoroLang(): 'zh' | 'en' | null {
    if (selectedVoiceKey(config, 'zh').startsWith('kokoro-')) return 'zh';
    if (selectedVoiceKey(config, 'en').startsWith('kokoro-')) return 'en';
    return null;
  }

  // 票 08：必需模型只在真实行 ready 时才算可用；状态未读到 / 读失败 = unknown（不显示 ready，
  // 也不把选中的模型音色冒充成系统声音）。Kokoro 就绪只认 `downloaded`（行状态 ready / 进度 done）。
  const readiness = $derived<VoiceReadiness>({
    melo: modelsPhase === 'ready' ? rowReady(modelRows[MODEL_IDS.melo]) : null,
    vctk: modelsPhase === 'ready' ? rowReady(modelRows[MODEL_IDS.vctk]) : null,
    kokoro: kokoro.kind === 'downloaded',
  });
  const kokoroReady = $derived(readiness.kokoro);

  function slotName(lang: 'zh' | 'en'): string {
    const name = actualVoiceName(config, lang, readiness);
    if (name) return name;
    const engine = resolveEngine(lang);
    if ((engine === 'melo' || engine === 'vctk') && readiness[engine] === null) return t('voice.slot.unknown_name');
    return t('voice.slot.system');
  }
  const zhName = $derived(slotName('zh'));
  const enName = $derived(slotName('en'));
  const zhSelected = $derived(selectedVoiceKey(config, 'zh'));
  const enSelected = $derived(selectedVoiceKey(config, 'en'));

  function toggle(lang: 'zh' | 'en'): void {
    openLang = openLang === lang ? null : lang;
    expanded = false;
    previewError = null;
  }

  function choose(lang: 'zh' | 'en', item: VoiceItem): void {
    onConfig(slotConfigPatch(lang, item));
    onTouched?.();
    openLang = null;
    expanded = false;
    previewError = null;
  }

  function preview(lang: 'zh' | 'en', item: VoiceItem): void {
    previewError = null;
    // 状态未知时不发试听请求：给原因，不发一个大概率失败的请求冒充「能用」。
    if ((item.engine === 'melo' || item.engine === 'vctk') && readiness[item.engine] === null) {
      previewError = { key: item.key, message: t('voice.slot.preview_failed') };
      return;
    }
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

  /** 下载 Kokoro：`switchMirror=true` 走换镜像（与设置页「换镜像」同一动作，N-1170）。 */
  function startDownload(switchMirror = false): void {
    cancelNotice = false;
    if (cancelTimer) clearTimeout(cancelTimer);
    kokoro = { kind: 'downloading', percent: 0 };
    void commands
      .modelsDownload([KOKORO_MODEL], switchMirror)
      .then((r) => {
        if (r.status !== 'ok') return;
        const row = r.data.find((x) => x.id === KOKORO_MODEL);
        if (row && row.status === 'ready') applyRow(row);
      })
      .catch(() => {
        kokoro = { kind: 'failed' };
      });
  }

  /** 必需模型的自救：直接按模型 id 备齐（与设置页「下载 / 重试」同一动作）。 */
  function startModel(id: string): void {
    void commands
      .modelsDownload([id], null)
      .then((r) => {
        if (r.status !== 'ok') return;
        const row = r.data.find((x) => x.id === id);
        if (row && rowReady(row)) applyRow(row);
      })
      .catch(() => {});
  }

  function cancelDownload(): void {
    void commands
      .modelsCancel()
      .then(() => {
        kokoro = { kind: 'download' };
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

  /** 选中来源用不了时的自救动作：kokoro = 就地下载流程；melo/vctk = 按模型 id 备齐。 */
  function slotFix(lang: 'zh' | 'en'): 'kokoro' | 'required' | 'unknown' | null {
    const engine = resolveEngine(lang);
    if (engine === 'kokoro') return kokoroReady ? null : 'kokoro';
    if (engine === 'melo' || engine === 'vctk') {
      const state = readiness[engine];
      if (state === null) return 'unknown';
      return state ? null : 'required';
    }
    return null;
  }

  function selectedModelId(lang: 'zh' | 'en'): string | null {
    return modelIdFor(resolveEngine(lang));
  }

  function resolveEngine(lang: 'zh' | 'en') {
    const key = selectedVoiceKey(config, lang);
    if (key.startsWith('kokoro-')) return 'kokoro' as const;
    if (key === 'melo') return 'melo' as const;
    if (key.startsWith('vctk-')) return 'vctk' as const;
    return 'system' as const;
  }
</script>

<div class="voice-slots" class:home={variant === 'home'} data-testid="voice-slots">
  {#each ['zh', 'en'] as const as lang (lang)}
    {@const name = lang === 'zh' ? zhName : enName}
    {@const selected = lang === 'zh' ? zhSelected : enSelected}
    {@const fix = slotFix(lang)}
    {@const fixModel = selectedModelId(lang)}
    <div class="slot" data-testid={`voice-slot-${lang}`}>
      <span class="label" data-testid={`voice-slot-${lang}-label`}>
        {lang === 'zh' ? t('voice.slot.zh') : t('voice.slot.en')} · {name}
      </span>
      {#if readyLang === lang}
        <span class="ready" data-testid={`voice-slot-${lang}-ready`}>{t('voice.slot.ready')}</span>
      {:else if fix === 'kokoro'}
        {#if kokoro.kind === 'downloading'}
          <span class="status" data-testid={`voice-slot-${lang}-progress`}>{downloadLabel(kokoro)}</span>
          <button
            type="button"
            class="link panel-link"
            data-testid={`voice-slot-${lang}-cancel`}
            onclick={cancelDownload}
          >
            {t('voice.slot.cancel')}
          </button>
        {:else if kokoro.kind === 'failed'}
          <span class="status" data-testid={`voice-slot-${lang}-failed`}>{t('voice.slot.download_failed')}</span>
          <button
            type="button"
            class="link panel-link"
            data-testid={`voice-slot-${lang}-retry`}
            onclick={() => startDownload()}
          >
            {t('voice.slot.retry')}
          </button>
          <button
            type="button"
            class="link panel-link"
            data-testid={`voice-slot-${lang}-mirror`}
            onclick={() => startDownload(true)}
          >
            {t('voice.slot.switch_mirror')}
          </button>
        {:else}
          <button
            type="button"
            class="link panel-link"
            data-testid={`voice-slot-${lang}-download`}
            onclick={() => startDownload()}
          >
            {downloadLabel(kokoro)}
          </button>
        {/if}
      {:else if fix === 'required'}
        <button
          type="button"
          class="link panel-link"
          data-testid={`voice-slot-${lang}-download`}
          onclick={() => fixModel && startModel(fixModel)}
        >
          {t('voice.slot.download')}
        </button>
      {:else if fix === 'unknown'}
        <span class="status" data-testid={`voice-slot-${lang}-unknown`}>{t('voice.slot.status_unknown')}</span>
        <button
          type="button"
          class="link panel-link"
          data-testid={`voice-slot-${lang}-models-retry`}
          onclick={loadModels}
        >
          {t('voice.slot.retry')}
        </button>
      {/if}
      {#if cancelNotice}
        <span class="status" data-testid={`voice-slot-${lang}-cancel-kept`}>{t('voice.slot.cancel_kept')}</span>
      {/if}
      <button
        type="button"
        class="link panel-link"
        class:panel-secondary={variant === 'panel'}
        data-testid={`voice-slot-${lang}-change`}
        aria-expanded={openLang === lang}
        onclick={() => toggle(lang)}
      >
        {t('voice.slot.change')}
      </button>
    </div>

    {#if openLang === lang}
      <div class="list" data-testid={`voice-list-${lang}`} role="group" aria-label={lang === 'zh' ? t('voice.slot.zh') : t('voice.slot.en')}>
        {#each (expanded ? fullVoiceList(lang) : voiceList(lang)) as item (item.key)}
          <div class="item" class:current={item.key === selected} data-testid={`voice-item-${lang}-${item.key}`}>
            <span class="name">{item.name}</span>
            {#if needsKokoro(item)}
              {#if kokoro.kind === 'downloading'}
                <span class="status" data-testid={`voice-download-${item.key}`}>{downloadLabel(kokoro)}</span>
                <button
                  type="button"
                  class="link panel-link"
                  data-testid={`voice-cancel-${item.key}`}
                  onclick={cancelDownload}
                >
                  {t('voice.slot.cancel')}
                </button>
              {:else if kokoro.kind === 'failed'}
                <span class="status" data-testid={`voice-download-${item.key}`}>{t('voice.slot.download_failed')}</span>
                <button
                  type="button"
                  class="link panel-link"
                  data-testid={`voice-retry-${item.key}`}
                  onclick={() => startDownload()}
                >
                  {t('voice.slot.retry')}
                </button>
                <button
                  type="button"
                  class="link panel-link"
                  data-testid={`voice-mirror-${item.key}`}
                  onclick={() => startDownload(true)}
                >
                  {t('voice.slot.switch_mirror')}
                </button>
              {:else}
                <button
                  type="button"
                  class="link panel-link"
                  data-testid={`voice-download-${item.key}`}
                  onclick={() => startDownload()}
                >
                  {downloadLabel(kokoro)}
                </button>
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
              onclick={() => choose(lang, item)}
            >
              {t('voice.slot.use')}
            </button>
          </div>
        {/each}
        {#if !expanded}
          <button
            type="button"
            class="link more panel-link"
            data-testid={`voice-expand-${lang}`}
            disabled={!kokoroReady}
            onclick={() => (expanded = true)}
          >
            {lang === 'zh' ? t('voice.slot.expand_zh') : t('voice.slot.expand_en')}
          </button>
        {/if}
      </div>
    {/if}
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
    min-height: 26px;
    padding: 2px 6px;
    border-radius: var(--radius-sm);
  }

  .item.current {
    background: var(--surface-2);
    font-weight: 600;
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
    color: var(--ink-3);
    font-size: var(--fs-small);
    font-variant-numeric: tabular-nums;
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
