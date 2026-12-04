<script lang="ts">
  import { onMount } from 'svelte';
  import { t, tf, tOr, type MessageKey } from '$lib/i18n';
  import { Input } from '$lib/components/ui/input';
  import Button from '$lib/components/Button.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import Segmented from '$lib/components/Segmented.svelte';
  import SettingRow from '../SettingRow.svelte';
  import ModelPickerButton from '../ai/ModelPickerButton.svelte';
  import { modelListCacheKey } from '../ai/modelList';
  import { realAiServices } from '../ai/services';
  import { providerById } from '../ai/providers';
  import { backendEntry, nowUsingLine, providerForDisplay, testFailKey } from '../ai/logic';
  import { pickMixBackends } from '../tabs/translate/route';
  import { realTranslateRouteServices, type TranslateRouteServices } from '../page/translateRoute';
  import type { AiServices, LlmTestResult, TranslateResponseInfo } from '../ai/types';
  import type { ConfigView } from '../types';
  import type { TranslateRouteDto } from '$lib/bindings';
  import type { TextConfigDraft } from '../page/translateSettings';
  import { textProviderOptions, validateTextDraft, textSavePatch } from '../page/translateSettings';
  import type { FailureStrategy } from '../page/translateLayers';
  import ConfigDialog from './ConfigDialog.svelte';

  // 票 09：云端文字配置弹框。草稿隔离：Key 输入框失焦不保存，只有「保存」才组一个 llm 补丁。
  let {
    open = $bindable(false),
    initial,
    view,
    services = realAiServices,
    routeServices = realTranslateRouteServices,
    saving = false,
    saveError = null,
    locked = false,
    onsave,
    onclose,
  }: {
    open?: boolean;
    initial: TextConfigDraft;
    view: ConfigView | null;
    services?: AiServices;
    routeServices?: TranslateRouteServices;
    saving?: boolean;
    saveError?: string | null;
    /** P2-15：会话中 llm.* 只读，保存禁用并说明「下次开始生效」。 */
    locked?: boolean;
    onsave: (draft: TextConfigDraft) => void;
    onclose: () => void;
  } = $props();

  const clone = (v: TextConfigDraft): TextConfigDraft => ({ ...v });
  // 初值只作占位；打开时由 `$effect` 从 `initial` 播种。
  let draft = $state<TextConfigDraft>({
    providerId: 'openai',
    baseUrl: '',
    model: '',
    hasKey: false,
    apiKey: '',
    failure: 'single',
    sysmtFallback: true,
  });
  let seeded = $state('');
  let localError = $state<MessageKey | null>(null);
  let editingKey = $state(false);
  let response = $state<TranslateResponseInfo | null>(null);
  let testState = $state<'idle' | 'running' | 'ok' | 'fail'>('idle');
  let testResult = $state<LlmTestResult | null>(null);
  let keyState = $state<'saved' | 'verifying' | 'valid' | 'invalid' | 'failed'>('saved');
  let keyReason = $state('');
  let verifyGen = 0;
  let route = $state<TranslateRouteDto | null>(null);
  let routeNotice = $state<string | null>(null);
  let switchingBack = $state(false);
  let alive = false;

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
    editingKey = false;
    testState = 'idle';
    testResult = null;
    keyState = 'saved';
    keyReason = '';
    void loadResponse();
    if (initial.hasKey) void autoVerify(initial.providerId);
  });

  const entry = $derived(backendEntry(view, draft.providerId));
  const dirty = $derived(JSON.stringify(draft) !== JSON.stringify(initial));
  const hasSavedKey = $derived(draft.hasKey || entry?.hasKey === true);
  const keyInput = $derived(draft.apiKey.trim() !== '');
  const showMask = $derived(hasSavedKey && !editingKey && !keyInput);
  const mixed = $derived(pickMixBackends(view));
  const failureOptions = $derived([
    { value: 'single', label: t('settings.v3.fail.single'), disabled: false },
    { value: 'cloud_primary', label: t('settings.v3.fail.cloud_primary'), disabled: mixed === null },
    { value: 'local_primary', label: t('settings.v3.fail.local_primary'), disabled: mixed === null },
  ]);
  const responseText = $derived.by(() => {
    const r = response;
    if (!r?.grade) return t('settings.v3.response.never');
    const grade = t(`settings.v3.response.${r.grade}` as MessageKey);
    return r.firstTokenMs === null ? grade : tf('settings.v3.response.value', { grade, seconds: (r.firstTokenMs / 1000).toFixed(1) });
  });
  const testReason = $derived(testResult?.error?.user_message ?? t('settings.ai.test_failed'));
  const testHint = $derived(tOr(`settings.ai.hint.${testResult?.error?.code ?? ''}`, 'settings.ai.hint.default'));
  const keyStateText = $derived(
    keyState === 'invalid'
      ? tf('settings.v3.key.state.invalid_reason', { reason: keyReason })
      : keyState === 'failed'
        ? tf('settings.v3.key.state.failed', { reason: keyReason })
        : t(`settings.v3.key.state.${keyState}` as MessageKey),
  );
  const routeFallback = $derived(
    route?.configured === true && route.on_fallback === true && route.backend !== null ? route : null,
  );
  const routeActualProvider = $derived(routeFallback?.backend ? providerForDisplay(view, routeFallback.backend) : null);
  const routeText = $derived(
    routeFallback && routeActualProvider
      ? routeFallback.reason
        ? tf('settings.v3.route.actual', {
            provider: routeActualProvider.display,
            reason: tOr(`settings.v3.route.reason.${routeFallback.reason}`, 'settings.v3.route.reason.unknown'),
          })
        : tf('settings.v3.route.actual_no_reason', { provider: routeActualProvider.display })
      : '',
  );
  const currentText = $derived(
    routeActualProvider
      ? tf('translate.now', { provider: routeActualProvider.display })
      : nowUsingLine(view),
  );
  const errorText = $derived(saveError ?? (localError ? t(localError) : null));

  async function loadResponse() {
    try {
      response = await services.translateResponse();
    } catch {
      response = null;
    }
  }

  async function loadRoute() {
    try {
      const r = await routeServices.routeStatus();
      if (alive) route = r;
    } catch {
      if (alive) route = null;
    }
  }

  async function switchBack() {
    if (switchingBack) return;
    switchingBack = true;
    routeNotice = null;
    try {
      const r = await routeServices.switchBack();
      routeNotice = t(r.switched_back > 0 ? 'settings.v3.route.switched_back' : 'settings.v3.route.already_primary');
      await loadRoute();
    } catch {
      routeNotice = t('settings.v3.route.switch_failed');
      await loadRoute();
    } finally {
      switchingBack = false;
    }
  }

  onMount(() => {
    alive = true;
    void loadResponse();
    void loadRoute();
    let off: (() => void) | undefined;
    try {
      off = routeServices.onRouteSwitch(() => void loadRoute());
    } catch {
      off = undefined;
    }
    return () => {
      alive = false;
      off?.();
    };
  });

  async function autoVerify(id: string) {
    const gen = ++verifyGen;
    keyState = 'verifying';
    keyReason = '';
    try {
      const r = await services.testBackend(id);
      if (gen !== verifyGen) return;
      if (r.ok) {
        keyState = 'valid';
      } else if (r.error?.code === 'E_TR_AUTH') {
        keyState = 'invalid';
        keyReason = r.error.user_message ?? t('settings.v3.test.auth');
      } else {
        keyState = 'failed';
        keyReason = r.error?.user_message ?? t('settings.ai.test_failed');
      }
    } catch {
      if (gen !== verifyGen) return;
      keyState = 'failed';
      keyReason = t('settings.ai.test_failed');
    } finally {
      if (gen === verifyGen) void loadResponse();
    }
  }

  function chooseProvider(id: string) {
    const p = providerById(id) ?? providerForDisplay(view, id);
    const saved = backendEntry(view, id);
    draft = {
      ...draft,
      providerId: id,
      baseUrl: saved?.baseUrl ?? p.baseUrl,
      model: saved?.model ?? p.model,
      hasKey: saved?.hasKey ?? false,
      apiKey: '',
    };
    editingKey = false;
    localError = null;
    testState = 'idle';
    testResult = null;
    verifyGen += 1;
    keyState = 'saved';
    keyReason = '';
  }

  async function runTest() {
    if (testState === 'running' || dirty || !hasSavedKey) return;
    verifyGen += 1;
    testState = 'running';
    testResult = null;
    try {
      const r = await services.testBackend(draft.providerId);
      testResult = r;
      testState = r.ok ? 'ok' : 'fail';
      if (r.ok) {
        keyState = 'valid';
        keyReason = '';
      } else if (r.error?.code === 'E_TR_AUTH') {
        keyState = 'invalid';
        keyReason = r.error.user_message ?? t('settings.v3.test.auth');
      } else {
        keyState = 'failed';
        keyReason = r.error?.user_message ?? t('settings.ai.test_failed');
      }
    } catch {
      testResult = null;
      testState = 'fail';
      keyState = 'failed';
      keyReason = t('settings.ai.test_failed');
    } finally {
      await loadResponse();
    }
  }

  function save() {
    const problem = validateTextDraft(view, draft);
    localError = problem;
    if (problem) return;
    onsave(clone(draft));
  }

  /** 供测试与父级确认保存补丁只组一次；真实写入由父级完成。 */
  export function previewPatch(): { path: string; value: Record<string, unknown> } {
    return textSavePatch(view, draft);
  }
</script>

<ConfigDialog
  bind:open
  title={t('settings.v3.dialog.text_title')}
  subtitle={t('settings.v3.method.text.note')}
  testid="set-lang-dialog-text"
  {saving}
  saveDisabled={saving}
  {locked}
  error={errorText}
  onsave={save}
  {onclose}
>
  <div class="border-b border-[var(--line)] py-2 text-small" style="color: var(--ink-2)" data-testid="set-lang-current">
    {currentText}
  </div>
  {#if routeFallback}
    <div class="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--line)] py-2" data-testid="set-lang-route">
      <span class="min-w-0 text-small" style="color: var(--ink-2)" data-testid="set-lang-route-actual">{routeText}</span>
      <Button size="sm" variant="secondary" data-testid="set-lang-route-switch-back" disabled={switchingBack} loading={switchingBack} onclick={switchBack}>
        {t('settings.v3.route.switch_back')}
      </Button>
    </div>
  {/if}
  {#if routeNotice}
    <p class="m-0 border-b border-[var(--line)] py-2 text-small" style="color: var(--ink-2)" role="status" data-testid="set-lang-route-notice">
      {routeNotice}
    </p>
  {/if}

  <SettingRow title={t('settings.v3.row.provider')} testid="set-lang-provider" path="llm.tasks.translate.primary">
    <SelectField
      id="set-lang-provider-select"
      class="w-56"
      aria-label={t('settings.v3.row.provider')}
      data-testid="set-lang-provider-select"
      value={draft.providerId}
      options={textProviderOptions(draft.providerId)}
      onchange={(e) => chooseProvider(e.currentTarget.value)}
    />
  </SettingRow>

  <SettingRow title={t('settings.ai.base_url')} testid="set-lang-base-url" path="llm.backends">
    <Input
      class="w-72 max-w-full"
      aria-label={t('settings.ai.base_url')}
      data-testid="set-lang-base-url-input"
      bind:value={draft.baseUrl}
      oninput={() => (localError = null)}
    />
  </SettingRow>
  <SettingRow
    title={t('settings.ai.model')}
    description={t('settings.ai.model.hint')}
    testid="set-lang-model"
    path="llm.backends"
  >
    <Input
      class="w-64 max-w-full"
      aria-label={t('settings.ai.model')}
      data-testid="set-lang-model-input"
      bind:value={draft.model}
      oninput={() => (localError = null)}
    />
    <ModelPickerButton
      {services}
      backend={draft.providerId}
      cacheKey={modelListCacheKey(draft.providerId, entry?.baseUrl ?? '')}
      onPick={(name) => (draft.model = name)}
    />
  </SettingRow>

  <SettingRow title={t('settings.v3.row.key')} testid="set-lang-key" path="llm.backends">
    {#snippet descriptionSnippet()}
      {#if keyInput}
        <span style="color: var(--ink-2)" data-testid="set-lang-key-state">{t('settings.v3.dialog.key_pending')}</span>
      {:else if hasSavedKey}
        <span style="color: var(--ink-2)" data-testid="set-lang-key-state" data-state={keyState}>{keyStateText}</span>
        <span class="ml-1 select-none font-mono tracking-[0.15em]" aria-label={t('settings.v3.key.mask_aria')} data-testid="set-lang-key-mask">••••••••</span>
      {:else}
        <span style="color: var(--ink-2)" data-testid="set-lang-key-state">{t('settings.v3.key.state.unset')}</span>
      {/if}
    {/snippet}
    {#if editingKey || !hasSavedKey}
      <Input
        class="w-64 max-w-full"
        type="password"
        autocomplete="off"
        spellcheck="false"
        aria-label={t('settings.v3.row.key')}
        placeholder={t('settings.ai.key.placeholder')}
        data-testid="set-lang-key-input"
        bind:value={draft.apiKey}
        oninput={() => (localError = null)}
      />
      {#if editingKey}
        <Button size="sm" variant="ghost" data-testid="set-lang-key-cancel" onclick={() => ((editingKey = false), (draft.apiKey = ''))}>
          {t('common.cancel')}
        </Button>
      {/if}
    {:else if showMask}
      <Button size="sm" variant="secondary" data-testid="set-lang-key-edit" onclick={() => (editingKey = true)}>
        {t('settings.v3.key.edit')}
      </Button>
    {/if}
  </SettingRow>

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
            {t(testFailKey(testResult?.error?.code) as MessageKey)}
          {/if}
        </span>
        {#if testState === 'fail'}
          <span class="block" data-testid="set-lang-test-reason">{tf('settings.ai.test.fail', { reason: testReason })}</span>
          <span class="block" data-testid="set-lang-test-hint">{testHint}</span>
        {/if}
      {/if}
    {/snippet}
    <Button
      size="sm"
      variant="secondary"
      data-testid="set-lang-test-btn"
      disabled={dirty || !hasSavedKey || testState === 'running'}
      loading={testState === 'running'}
      onclick={runTest}
    >{t('settings.v3.row.test')}</Button>
  </SettingRow>

  <SettingRow title={t('settings.v3.row.response')} testid="set-lang-response">
    {#snippet descriptionSnippet()}
      <span data-testid="set-lang-response-value">{responseText}</span>
    {/snippet}
  </SettingRow>

  <SettingRow
    title={t('settings.v3.fail.row')}
    description={mixed ? '' : t('settings.v3.fail.missing')}
    testid="set-translate-mix"
    path="llm.tasks.translate.mode,llm.tasks.translate.primary,llm.tasks.translate.fallback"
  >
    <Segmented
      label={t('settings.v3.fail.row')}
      options={failureOptions}
      value={draft.failure}
      onchange={(v) => (draft.failure = v as FailureStrategy)}
      data-testid="set-translate-mix-seg"
    />
  </SettingRow>

  <SettingRow
    title={t('settings.tr.sysmt_fallback.row')}
    description={t('settings.tr.sysmt_fallback.desc')}
    testid="set-translate-sysmt-fallback"
    path="llm.fallback.system_mt"
  >
    <Switch
      label={t('settings.tr.sysmt_fallback.row')}
      checked={draft.sysmtFallback}
      onchange={(v) => (draft.sysmtFallback = v)}
    />
  </SettingRow>
</ConfigDialog>
