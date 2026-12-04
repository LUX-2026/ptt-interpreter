<script lang="ts">
  import { t, tf, type MessageKey } from '$lib/i18n';
  import { Input } from '$lib/components/ui/input';
  import Button from '$lib/components/Button.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import SettingRow from '../SettingRow.svelte';
  import SysMtStatusRow from '../page/SysMtStatusRow.svelte';
  import ModelPickerButton from '../ai/ModelPickerButton.svelte';
  import { modelListCacheKey, modelListKind } from '../ai/modelList';
  import { realAiServices } from '../ai/services';
  import { providerById, showsEndpoint } from '../ai/providers';
  import { backendEntry } from '../ai/logic';
  import type { AiServices, LocalLlmProbe, TranslateResponseInfo } from '../ai/types';
  import type { ConfigView } from '../types';
  import type { LocalConfigDraft } from '../page/translateSettings';
  import { localProviderOptions, validateLocalDraft } from '../page/translateSettings';
  import ConfigDialog from './ConfigDialog.svelte';

  // 票 09：纯本地配置弹框。所有编辑只改本地草稿；点保存才由父级组一个 llm 补丁提交。
  // 测试连接 / 接口响应读的是**已保存**的配置；有未保存改动时先禁用测试，避免测到旧配置还说通过。
  let {
    open = $bindable(false),
    initial,
    view,
    services = realAiServices,
    langPair = undefined,
    saving = false,
    saveError = null,
    locked = false,
    onsave,
    onclose,
  }: {
    open?: boolean;
    initial: LocalConfigDraft;
    view: ConfigView | null;
    services?: AiServices;
    langPair?: string;
    saving?: boolean;
    saveError?: string | null;
    /** P2-15：会话中 llm.* 只读，保存禁用并说明「下次开始生效」。 */
    locked?: boolean;
    onsave: (draft: LocalConfigDraft) => void;
    onclose: () => void;
  } = $props();

  const clone = (v: LocalConfigDraft): LocalConfigDraft => ({ ...v });
  // 初值只作占位；打开时由 `$effect` 从 `initial` 播种，避免把父级快照固定成组件初值。
  let draft = $state<LocalConfigDraft>({ providerId: 'ollama', baseUrl: '', model: '', sysmtFallback: true });
  let seeded = $state('');
  let localError = $state<MessageKey | null>(null);
  let response = $state<TranslateResponseInfo | null>(null);
  let testState = $state<'idle' | 'running' | 'ok' | 'fail'>('idle');
  let testReason = $state('');
  let probing = $state(false);
  let probe = $state<LocalLlmProbe | null>(null);

  $effect(() => {
    if (!open) {
      seeded = '';
      return;
    }
    const key = JSON.stringify(initial);
    if (seeded === key) return;
    seeded = key;
    draft = clone(initial);
    localError = null;
    testState = 'idle';
    testReason = '';
    probe = null;
    void loadResponse();
  });

  const provider = $derived(providerById(draft.providerId) ?? null);
  const entry = $derived(backendEntry(view, draft.providerId));
  const dirty = $derived(JSON.stringify(draft) !== JSON.stringify(initial));
  const canProbe = $derived(provider?.local === true);
  const canPickModel = $derived(provider !== null && modelListKind(provider.kind) !== null);
  const responseText = $derived.by(() => {
    const r = response;
    if (!r?.grade) return t('settings.v3.response.never');
    const grade = t(`settings.v3.response.${r.grade}` as MessageKey);
    return r.firstTokenMs === null ? grade : tf('settings.v3.response.value', { grade, seconds: (r.firstTokenMs / 1000).toFixed(1) });
  });
  const errorText = $derived(saveError ?? (localError ? t(localError) : null));

  async function loadResponse() {
    try {
      response = await services.translateResponse();
    } catch {
      response = null;
    }
  }

  function chooseProvider(id: string) {
    const p = providerById(id);
    if (!p) return;
    const saved = backendEntry(view, id);
    draft = {
      ...draft,
      providerId: id,
      baseUrl: saved?.baseUrl ?? p.baseUrl,
      model: saved?.model ?? p.model,
    };
    localError = null;
    testState = 'idle';
    probe = null;
  }

  async function runProbe() {
    if (!provider?.local || probing) return;
    probing = true;
    localError = null;
    try {
      probe = await services.probeLocal(provider.kind as 'ollama' | 'lmstudio', draft.baseUrl.trim() || null);
    } catch {
      probe = null;
    } finally {
      probing = false;
    }
  }

  async function runTest() {
    if (testState === 'running' || dirty) return;
    testState = 'running';
    testReason = '';
    try {
      const r = await services.testBackend(draft.providerId);
      testState = r.ok ? 'ok' : 'fail';
      testReason = r.ok ? '' : (r.error?.user_message ?? t('settings.ai.test_failed'));
    } catch {
      testState = 'fail';
      testReason = t('settings.ai.test_failed');
    } finally {
      await loadResponse();
    }
  }

  function save() {
    const problem = validateLocalDraft(draft);
    localError = problem;
    if (problem) return;
    onsave(clone(draft));
  }

  const probeText = $derived(
    probing
      ? t('settings.v3.dialog.probe_checking')
      : probe === null
        ? ''
        : probe.reachable
          ? t('settings.v3.dialog.probe_ok')
          : t('settings.v3.dialog.probe_fail'),
  );
</script>

<ConfigDialog
  bind:open
  title={t('settings.v3.dialog.local_title')}
  subtitle={t('settings.v3.method.local.note')}
  testid="set-lang-dialog-local"
  {saving}
  saveDisabled={saving}
  {locked}
  error={errorText}
  onsave={save}
  {onclose}
>
  <SettingRow
    title={t('settings.v3.text.title')}
    testid="set-lang-provider"
    path="llm.local.primary"
  >
    <SelectField
      id="set-lang-provider-select"
      class="w-56"
      aria-label={t('settings.v3.text.title')}
      data-testid="set-lang-provider-select"
      value={draft.providerId}
      options={localProviderOptions(draft.providerId)}
      onchange={(e) => chooseProvider(e.currentTarget.value)}
    />
  </SettingRow>

  {#if provider?.kind === 'system_mt'}
    <!-- 票 19 PACK 深链锚点：从字幕横幅「下载语言包」进来时定位到这一行。 -->
    <div id="set-lang-sysmt-anchor">
      <SysMtStatusRow {services} {langPair} />
    </div>
  {:else if provider}
    <SettingRow title={t('settings.ai.base_url')} testid="set-lang-base-url" path={`llm.backends.${draft.providerId}`}>
      <Input
        class="w-72 max-w-full"
        aria-label={t('settings.ai.base_url')}
        data-testid="set-lang-base-url-input"
        bind:value={draft.baseUrl}
        oninput={() => (localError = null)}
        onkeydown={(e) => {
          if (e.key === 'Enter') {
            e.preventDefault();
            save();
          }
        }}
      />
    </SettingRow>
    <SettingRow
      title={t('settings.ai.model')}
      description={t('settings.ai.model.hint_local')}
      testid="set-lang-model"
      path={`llm.backends.${draft.providerId}`}
    >
      <Input
        class="w-64 max-w-full"
        aria-label={t('settings.ai.model')}
        data-testid="set-lang-model-input"
        bind:value={draft.model}
        oninput={() => (localError = null)}
        onkeydown={(e) => {
          if (e.key === 'Enter') {
            e.preventDefault();
            save();
          }
        }}
      />
      {#if canPickModel && provider.local}
        <ModelPickerButton
          {services}
          backend={draft.providerId}
          cacheKey={modelListCacheKey(draft.providerId, entry?.baseUrl ?? '')}
          local
          onPick={(name) => (draft.model = name)}
        />
      {/if}
    </SettingRow>
    {#if showsEndpoint(provider)}
      <SettingRow title={t('settings.v3.dialog.probe')} testid="set-lang-probe">
        {#snippet descriptionSnippet()}
          <span data-testid="set-lang-probe-result">{probeText}</span>
        {/snippet}
        <Button
          size="sm"
          variant="secondary"
          data-testid="set-lang-probe-btn"
          disabled={probing || !canProbe}
          loading={probing}
          onclick={runProbe}
        >{t('settings.v3.dialog.probe')}</Button>
      </SettingRow>
    {/if}
  {/if}

  {#if provider?.kind !== 'system_mt'}
    <SettingRow title={t('settings.v3.row.test')} testid="set-lang-test">
      {#snippet descriptionSnippet()}
        {#if dirty}
          <span data-testid="set-lang-test-dirty">{t('settings.v3.dialog.test_saved_only')}</span>
        {:else}
          <span role="status" aria-live="polite" data-testid="set-lang-test-result">
            {#if testState === 'running'}
              {t('settings.v3.test.running')}
            {:else if testState === 'ok'}
              {t('settings.v3.test.ok')}
            {:else if testState === 'fail'}
              {testReason}
            {/if}
          </span>
        {/if}
      {/snippet}
      <Button
        size="sm"
        variant="secondary"
        data-testid="set-lang-test-btn"
        disabled={dirty || testState === 'running'}
        loading={testState === 'running'}
        onclick={runTest}
      >{t('settings.v3.row.test')}</Button>
    </SettingRow>
  {/if}

  <SettingRow title={t('settings.v3.row.response')} testid="set-lang-response">
    {#snippet descriptionSnippet()}
      <span data-testid="set-lang-response-value">{responseText}</span>
    {/snippet}
  </SettingRow>

  <SettingRow
    title={t('settings.tr.sysmt_fallback.row')}
    description={t('settings.tr.sysmt_fallback.desc')}
    testid="set-translate-sysmt-fallback"
    path="llm.local.system_mt_fallback"
  >
    <Switch
      label={t('settings.tr.sysmt_fallback.row')}
      checked={draft.sysmtFallback}
      onchange={(v) => (draft.sysmtFallback = v)}
    />
  </SettingRow>
</ConfigDialog>
