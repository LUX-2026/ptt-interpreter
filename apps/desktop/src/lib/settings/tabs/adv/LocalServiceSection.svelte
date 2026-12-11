<script lang="ts">
  import { untrack } from 'svelte';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import Alert from '$lib/components/Alert.svelte';
  import AutoOverrideField from '$lib/components/AutoOverrideField.svelte';
  import Badge from '$lib/components/Badge.svelte';
  import Button from '$lib/components/Button.svelte';
  import Card from '$lib/components/Card.svelte';
  import HelpTip from '$lib/components/HelpTip.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import SettingRow from '../../SettingRow.svelte';
  import { friendlyError } from '../../logic';
  import { getPath } from '../../logic';
  import type { ConfigView, PatchFn } from '../../types';
  import {
    detectedTier,
    deviceOptions,
    effectiveTier,
    perfOverride,
    perfPatch,
    rejectedLine,
    tierDefault,
    tierOverride,
    tierRestorePatch,
    ttsOutOverride,
    ttsOutPatch,
    ttsOutRestorePatch,
    type PerfKey,
  } from '../../perf/logic';
  import { realAutoServices } from '../../perf/services';
  import type { AutoDevices, AutoServices, AutoTier, TierLetter } from '../../perf/types';
  import { memoryBand } from '../../ai/memory';
  import type { MemoryBand } from '../../ai/types';
  import { backendEntry } from '../../ai/logic';
  import { LOCAL_PROVIDERS, providerById } from '../../ai/providers';
  import { realAiServices } from '../../ai/services';
  import type { AiServices, LlmModelsResult, LocalLlmProbe } from '../../ai/types';
  import { localGuideKey, localProbeView } from '$lib/wizard/flow';

  // 高级设置·本机服务（票 24）：本机探测、已有模型、三色内存条、强制本机；
  // 并承接旧 CapabilitySection 的有效行（能力等级、按档开关、旁听输出设备）与「本地失败也不上云」。
  // 这里只检查与判断，不下载模型、不改后端地址/模型（那些在「设置 · 语言与翻译」）。
  let {
    view = null,
    ready = false,
    patch,
    ai = realAiServices,
    perf = realAutoServices,
  }: {
    view?: ConfigView | null;
    ready?: boolean;
    patch: PatchFn;
    ai?: AiServices;
    perf?: AutoServices;
  } = $props();

  type LocalId = 'ollama' | 'lmstudio';
  const disabled = $derived(!ready);
  let error = $state<string | null>(null);

  // ---- 本机后端选择：票 14 起优先跟纯本地主后端 `llm.local.primary`，旧配置回退云端文字路由主后端；
  //      都没有就挑一个已保存的本机后端，最后回落 Ollama ----
  let pickedId = $state<LocalId | null>(null);
  const defaultId = $derived.by<LocalId>(() => {
    const localPrimary = getPath(view, 'llm.local.primary');
    if (localPrimary === 'ollama' || localPrimary === 'lmstudio') return localPrimary;
    const textPrimary = getPath(view, 'llm.tasks.translate.primary');
    if (textPrimary === 'ollama' || textPrimary === 'lmstudio') return textPrimary;
    const raw = getPath(view, 'llm.backends');
    const ids = raw !== null && typeof raw === 'object' && !Array.isArray(raw) ? Object.keys(raw as Record<string, unknown>) : [];
    if (ids.includes('ollama')) return 'ollama';
    if (ids.includes('lmstudio')) return 'lmstudio';
    return 'ollama';
  });
  const localId = $derived<LocalId>(pickedId ?? defaultId);
  const entry = $derived(backendEntry(view, localId));
  const backendOptions = LOCAL_PROVIDERS.map((p) => ({ value: p.id, label: p.display }));

  // ---- 本机探测 ----
  let probe = $state<LocalLlmProbe | null>(null);
  let probing = $state(false);
  let probeSeq = 0;
  const probeUrl = $derived.by(() => {
    const saved = backendEntry(view, localId)?.baseUrl.trim() ?? '';
    const fallback = providerById(localId)?.baseUrl ?? '';
    return saved !== '' && saved !== fallback ? saved : null;
  });
  const localView = $derived(probe ? localProbeView(probe) : null);
  const stateKey = $derived((localView ? `settings.ai.local.state.${localView.state}` : 'settings.ai.local.state.unknown') as MessageKey);
  const stateTone = $derived<'ok' | 'warn' | 'bad' | 'neutral'>(
    localView?.ready ? 'ok' : localView === null || localView.state === 'unknown' ? 'neutral' : 'warn',
  );
  const guideKey = $derived(localGuideKey(localId, localView?.action ?? null));

  async function runProbe(id: LocalId, url: string | null) {
    const seq = ++probeSeq;
    probing = true;
    try {
      const r = await ai.probeLocal(id, url);
      if (seq === probeSeq) probe = r;
    } catch {
      if (seq === probeSeq) probe = null;
    } finally {
      if (seq === probeSeq) probing = false;
    }
  }

  $effect(() => {
    const id = localId;
    const url = probeUrl;
    if (!ready) return;
    untrack(() => void runProbe(id, url));
  });

  // ---- 模型列表（只按已保存后端；未保存不冒充有列表）----
  let models = $state<LlmModelsResult | null>(null);
  let modelsLoading = $state(false);
  let modelsFailed = $state(false);
  let listSeq = 0;
  const listKey = $derived(`${localId}|${entry ? 1 : 0}|${entry?.baseUrl ?? ''}|${entry?.model ?? ''}`);

  async function loadModels() {
    if (!entry) {
      models = null;
      modelsFailed = false;
      modelsLoading = false;
      return;
    }
    const seq = ++listSeq;
    modelsLoading = true;
    modelsFailed = false;
    try {
      const r = await ai.listModels(localId);
      if (seq === listSeq) models = r;
    } catch {
      if (seq === listSeq) {
        models = null;
        modelsFailed = true;
      }
    } finally {
      if (seq === listSeq) modelsLoading = false;
    }
  }

  $effect(() => {
    void listKey;
    if (!ready) return;
    untrack(() => void loadModels());
  });

  // ---- 三色内存条与强制本机 ----
  let memory = $state<{ memGb: number | null; headroomGb: number | null } | null>(null);
  let memoryChecked = $state(false);
  let riskOpen = $state(false);
  const selectedModel = $derived(entry?.model.trim() || localView?.model || '');
  const modelSizeB = $derived(probe?.models.find((m) => m.name === selectedModel)?.size_b ?? null);
  const band = $derived(
    memoryBand({
      memGb: memory?.memGb ?? null,
      headroomGb: memory?.headroomGb ?? null,
      modelSizeB,
    }),
  );
  const BAND_COLOR: Record<MemoryBand, string> = { green: 'var(--ok)', yellow: 'var(--warn)', red: 'var(--bad)' };
  const forced = $derived(((getPath(view, 'perf.forced') as string[] | null) ?? []).includes('local_llm'));
  const memoryUnknown = $derived(modelSizeB !== null && memoryChecked && band === null);

  async function loadMemory() {
    if (!ai.memoryInfo) return;
    try {
      memory = await ai.memoryInfo();
    } catch {
      memory = null;
    } finally {
      memoryChecked = true;
    }
  }

  $effect(() => {
    if (!ready) return;
    untrack(() => void loadMemory());
  });

  // ---- 旧 CapabilitySection：能力等级 / 按档开关 / 旁听输出设备 ----
  let auto = $state<AutoTier | null>(null);
  let devices = $state<AutoDevices | null>(null);
  const override = $derived(tierOverride(view));
  const autoTierLetter = $derived<TierLetter | null>(auto?.source === 'auto' ? auto.tier : null);
  const tier = $derived<TierLetter | null>(effectiveTier(view, autoTierLetter));
  const detected = $derived(detectedTier(view));
  const TIER_NAME = { A: 'auto.tier.a', B: 'auto.tier.b', C: 'auto.tier.c' } as const;
  const tierName = (v: TierLetter): string => t(TIER_NAME[v]);
  const tierOptions = (['A', 'B', 'C'] as const).map((v) => ({ value: v as TierLetter, label: tierName(v) }));
  const BOOL_KEYS = ['denoise', 'draft_asr'] as const;
  const PERF_ROW = {
    denoise: 'set-adv-cap-perf-denoise',
    draft_asr: 'set-adv-cap-perf-draft-asr',
  } as const;
  const UNAVAILABLE: ReadonlySet<string> = new Set(['denoise', 'draft_asr']);
  const perfLabel = { denoise: t('auto.perf.denoise'), draft_asr: t('auto.perf.draft_asr') } as const;
  const diarText = {
    high: t('auto.perf.diar.high'),
    mid: t('auto.perf.diar.mid'),
    low: t('auto.perf.diar.low'),
    off: t('auto.perf.diar.off'),
  } as Record<string, string>;
  const diarOptions = Object.entries(diarText).map(({ 0: value, 1: label }) => ({ value, label }));
  const boolOptions = [
    { value: true, label: t('auto.on') },
    { value: false, label: t('auto.off') },
  ];
  const onOff = (v: boolean | string | undefined): string => (v === undefined ? '' : v ? t('auto.on') : t('auto.off'));
  const ttsOut = $derived(ttsOutOverride(view));
  const defOf = (k: PerfKey): boolean | string | undefined => (tier ? tierDefault(view, tier, k) : undefined);
  const diarDef = $derived(defOf('diarization'));
  const diarOv = $derived(perfOverride(view, tier, 'diarization'));

  $effect(() => {
    if (!ready) return;
    untrack(() => {
      void (async () => {
        auto = await perf.autoTier().catch(() => null);
        devices = (await perf.devices?.().catch(() => null)) ?? null;
      })();
    });
  });

  async function save(path: string, value: unknown, rowId: string) {
    error = null;
    try {
      await patch(path, value, rowId);
    } catch (e) {
      error = friendlyError(e, t('common.not_ready'));
    }
  }

  function inner(p: Record<string, unknown> | null, key: 'perf' | 'devices'): Record<string, unknown> | null {
    if (!p) return null;
    const v = p[key];
    return v && typeof v === 'object' ? (v as Record<string, unknown>) : null;
  }

  async function confirmForce() {
    const current = ((getPath(view, 'perf.forced') as string[] | null) ?? []).filter((x) => x !== 'local_llm');
    await save('perf', { forced: [...current, 'local_llm'] }, 'set-adv-local-memory');
    riskOpen = false;
  }

  const modelsMessage = $derived(
    !entry
      ? t('settings.adv.local.models.save_first')
      : modelsFailed
        ? t('settings.adv.local.models.failed')
        : models === null
          ? null
          : models.state === 'empty' || (models.state === 'ok' && models.models.length === 0)
            ? t('settings.adv.local.models.empty')
            : models.state !== 'ok'
              ? t('settings.adv.local.models.failed')
              : null,
  );
</script>

<div class="flex flex-col gap-4" data-testid="local-service-section">
  <p class="m-0 flex items-center gap-1 text-small" style="color: var(--ink-2)">
    {t('settings.adv.local.intro')}<HelpTip text={t('settings.adv.local.intro.tip')} testid="local-intro-tip" />
  </p>
  {#if error}
    <Alert tone="warn" data-testid="auto-error">{error}</Alert>
  {/if}

  <Card title={t('settings.ai.local.title')} description={t('settings.adv.local.card.desc')}>
    <SettingRow title={t('settings.adv.local.backend.row')} description={t('settings.adv.local.backend.desc')} testid="set-adv-local-backend">
      <SelectField
        class="w-48"
        aria-labelledby="lbl-set-adv-local-backend"
        data-testid="set-adv-local-backend-select"
        value={localId}
        options={backendOptions}
        disabled={disabled}
        onchange={(e) => {
          const v = e.currentTarget.value;
          pickedId = v === 'lmstudio' ? 'lmstudio' : 'ollama';
        }}
      />
    </SettingRow>

    <SettingRow title={t('settings.adv.local.status.row')} testid="set-adv-local-status">
      <Badge tone={stateTone} data-testid="set-adv-local-status-badge">{t(stateKey)}</Badge>
      <Button size="sm" variant="ghost" data-testid="set-adv-local-recheck" disabled={disabled || probing} onclick={() => void runProbe(localId, probeUrl)}>
        {t('settings.ai.local.recheck')}
      </Button>
    </SettingRow>
    <p class="m-0 px-3.5 pb-2 text-small" style="color: var(--ink-2)" role="status" data-testid="set-adv-local-hint">
      {probing && !probe ? t('settings.ai.local.checking') : probe?.hint || (probe ? '' : t('settings.adv.local.status.not_yet'))}
    </p>
    {#if guideKey && localView?.action !== 'recheck'}
      <p class="m-0 px-3.5 pb-3 text-small" style="color: var(--ink-2)" data-testid="set-adv-local-guide">{t(guideKey as MessageKey)}</p>
    {/if}

    <SettingRow title={t('settings.adv.local.models.row')} description={t('settings.adv.local.models.desc')} testid="set-adv-local-models">
      <Button size="sm" variant="ghost" data-testid="set-adv-local-models-refresh" disabled={disabled || !entry || modelsLoading} onclick={() => void loadModels()}>
        {t('settings.adv.local.models.refresh')}
      </Button>
    </SettingRow>
    {#if models?.state === 'ok' && models.models.length > 0}
      <ul class="m-0 flex list-none flex-col gap-1 px-3.5 pb-3" data-testid="set-adv-local-models-list">
        {#each models.models as m (m.id)}
          <li class="flex items-center justify-between gap-3 text-body">
            <span class="min-w-0 break-all">{m.id}</span>
            {#if m.load}
              <span class="shrink-0 text-small" style="color: var(--ink-2)">
                {m.load === 'loaded'
                  ? t('settings.ai.model.list.loaded')
                  : m.load === 'loading'
                    ? t('settings.ai.model.list.loading_state')
                    : t('settings.ai.model.list.unloaded')}
              </span>
            {/if}
          </li>
        {/each}
      </ul>
    {:else if modelsMessage}
      <p class="m-0 px-3.5 pb-3 text-small" style="color: var(--ink-2)" role="status" data-testid="set-adv-local-models-message">
        {modelsMessage}
      </p>
    {/if}
  </Card>

  <Card title={t('settings.adv.local.memory.card')} description={t('settings.adv.local.memory.card_desc')}>
    <SettingRow title={t('settings.adv.local.memory.row')} description={t('settings.adv.local.memory.desc')} testid="set-adv-local-memory">
      {#if band}
        <div class="flex flex-wrap items-center gap-2" data-testid="set-adv-local-memory-band" data-band={band}>
          <span class="inline-block h-2.5 w-2.5 shrink-0 rounded-full" aria-hidden="true" style:background={BAND_COLOR[band]}></span>
          <span class="text-body">{t(`settings.ai.memory.${band}` as MessageKey)}</span>
          {#if forced}
            <Badge tone="warn" data-testid="set-adv-local-memory-forced">{t('settings.ai.memory.forced')}</Badge>
          {:else if band === 'red'}
            <Button size="sm" variant="ghost" data-testid="set-adv-local-memory-force" onclick={() => (riskOpen = true)}>{t('settings.ai.memory.force')}</Button>
          {/if}
        </div>
      {:else if memoryUnknown}
        <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="set-adv-local-memory-unknown">{t('settings.ai.memory.unknown')}</p>
      {:else}
        <p class="m-0 text-small" style="color: var(--ink-2)">{t('settings.adv.local.memory.wait')}</p>
      {/if}
    </SettingRow>
    {#if riskOpen}
      <Alert tone="warn" data-testid="set-adv-local-memory-risk">
        <span>{t('settings.ai.memory.risk')}</span>
        <div class="mt-2 flex flex-wrap gap-2">
          <Button size="sm" data-testid="set-adv-local-memory-force-ok" onclick={() => void confirmForce()}>{t('settings.ai.memory.force_ok')}</Button>
          <Button size="sm" variant="ghost" data-testid="set-adv-local-memory-force-cancel" onclick={() => (riskOpen = false)}>{t('common.cancel')}</Button>
        </div>
      </Alert>
    {/if}
  </Card>

  <Card title={t('auto.tier.title')} description={t('auto.tier.desc')}>
    <SettingRow title={t('auto.tier.label')} testid="set-adv-cap-tier" path="perf.tier_override">
      <AutoOverrideField
        testid="auto-tier"
        labelledby="lbl-set-adv-cap-tier"
        autoValue={autoTierLetter}
        autoLabel={autoTierLetter ? tierName(autoTierLetter) : undefined}
        autoReason={auto?.source === 'auto' ? auto.reason : t('auto.tier.reason_default')}
        options={tierOptions}
        {override}
        disabled={disabled}
        hint={t('auto.tier.hint')}
        onChange={(v) =>
          void save('perf', inner(v === null ? tierRestorePatch() : { perf: { tier_override: v } }, 'perf'), 'set-adv-cap-tier')}
      />
    </SettingRow>
    {#if detected}
      <p class="m-0 mt-2 text-small" style="color: var(--ink-2)" data-testid="auto-detected-tier">
        {tf('auto.detected', { tier: tierName(detected) })}{#if override}<span class="ml-1">{tf('auto.detected.override', { tier: tierName(override) })}</span>{/if}
      </p>
    {/if}
    <div class="mt-2 flex flex-col">
      {#each BOOL_KEYS as k (k)}
        {@const def = defOf(k)}
        {@const ov = perfOverride(view, tier, k)}
        <SettingRow title={UNAVAILABLE.has(k) ? `${perfLabel[k]}${t('auto.perf.unavailable')}` : perfLabel[k]} testid={PERF_ROW[k]} path={`perf.${k}`}>
          <AutoOverrideField
            testid={`auto-perf-${k}`}
            labelledby={`lbl-${PERF_ROW[k]}`}
            autoValue={typeof def === 'boolean' ? def : null}
            autoLabel={onOff(def)}
            autoReason={tier ? tf('auto.perf.reason', { tier: tierName(tier) }) : ''}
            options={boolOptions}
            override={typeof ov === 'boolean' ? ov : null}
            disabled={disabled || tier === null || UNAVAILABLE.has(k)}
            onChange={(v) => tier && void save('perf', inner(perfPatch(view, tier, k, v), 'perf'), PERF_ROW[k])}
          />
        </SettingRow>
      {/each}
      <SettingRow title={t('auto.perf.diarization')} testid="set-adv-cap-perf-diarization" path="perf.diarization">
        <AutoOverrideField
          testid="auto-perf-diarization"
          labelledby="lbl-set-adv-cap-perf-diarization"
          autoValue={typeof diarDef === 'string' ? diarDef : null}
          autoLabel={typeof diarDef === 'string' ? (diarText[diarDef] ?? diarDef) : undefined}
          autoReason={tier ? tf('auto.perf.reason', { tier: tierName(tier) }) : ''}
          options={diarOptions}
          override={typeof diarOv === 'string' ? diarOv : null}
          disabled={disabled || tier === null}
          onChange={(v) => tier && void save('perf', inner(perfPatch(view, tier, 'diarization', v), 'perf'), 'set-adv-cap-perf-diarization')}
        />
      </SettingRow>
    </div>
    <p class="m-0 mt-3 flex items-center gap-1 text-small" style="color: var(--ink-2)" data-testid="auto-next-start">
      {t('auto.next_start_note')}<HelpTip text={t('auto.next_start_note.tip')} testid="auto-next-start-tip" />
    </p>
  </Card>

  <Card title={t('auto.dev.title')} description={t('auto.dev.desc')}>
    <SettingRow title={t('auto.dev.label')} testid="set-adv-cap-device" path="devices.tts_out,devices.tts_out_uid">
      <AutoOverrideField
        testid="auto-dev-tts-out"
        labelledby="lbl-set-adv-cap-device"
        autoValue={devices?.autoSelected?.name ?? null}
        autoReason={devices ? (devices.autoSelected ? t('auto.dev.reason') : t('auto.dev.none_picked')) : t('auto.dev.reason')}
        options={deviceOptions(devices, ttsOut)}
        override={ttsOut}
        disabled={disabled}
        hint={devices ? undefined : t('auto.dev.no_list')}
        onChange={(v) => void save('devices', inner(v === null ? ttsOutRestorePatch() : ttsOutPatch(devices, v), 'devices'), 'set-adv-cap-device')}
      />
    </SettingRow>
    {#if devices && devices.rejected.length > 0}
      <div class="mt-2 text-small" style="color: var(--ink-2)" data-testid="auto-dev-rejected">
        <p class="m-0 font-medium">{t('auto.dev.rejected_title')}</p>
        <ul class="m-0 mt-1 list-disc pl-4">
          {#each devices.rejected as r (r.id)}
            <li>{rejectedLine(r)}</li>
          {/each}
        </ul>
      </div>
    {/if}
  </Card>

  <SettingRow title={t('settings.tr.never_cloud.row')} description={t('settings.tr.never_cloud.desc')} help={t('settings.tr.never_cloud.help')} testid="set-adv-local-never-cloud" path="llm.never_cloud_fallback">
    <Switch
      label={t('settings.tr.never_cloud.row')}
      checked={getPath(view, 'llm.never_cloud_fallback') === true}
      controlled
      disabled={disabled}
      data-testid="set-adv-local-never-cloud-switch"
      onchange={(v) => void save('llm.never_cloud_fallback', v, 'set-adv-local-never-cloud')}
    />
  </SettingRow>
</div>
