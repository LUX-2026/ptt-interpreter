<script lang="ts">
  import { t, type MessageKey } from '$lib/i18n';
  import type { CloudStatusDto } from '$lib/bindings';
  import { Input } from '$lib/components/ui/input';
  import Button from '$lib/components/Button.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import SettingRow from '../SettingRow.svelte';
  import ConsentCard from '$lib/link/ConsentCard.svelte';
  import ModelPickerButton from '../ai/ModelPickerButton.svelte';
  import { geminiModelChoices } from '../page/cloud.models';
  import { ADC_LOGIN_COMMAND, AUTH_LABEL_KEY, adcState, apiKeyState, type AuthState } from '../page/cloud.logic';
  import {
    doubaoVoiceClones,
    modeLabel,
    modeNote,
    MODE_OPTIONS,
    providerLabel,
    type Provider,
  } from '$lib/link/scheme';
  import type { ConfigView } from '../types';
  import type { CloudConfigDraft } from '../page/translateSettings';
  import { validateCloudDraft } from '../page/translateSettings';
  import ConfigDialog from './ConfigDialog.svelte';

  // 票 09：云端音到音配置弹框。与另外两个方式一样：编辑只写草稿，保存才组一次 link 补丁。
  // 换服务商在这里只是草稿内切换；首次告知卡确认后也只记在草稿里，不提前写配置。
  let {
    open = $bindable(false),
    initial,
    view,
    status = null,
    saving = false,
    saveError = null,
    locked = false,
    onRecheck,
    onsave,
    onclose,
  }: {
    open?: boolean;
    initial: CloudConfigDraft;
    view: ConfigView | null;
    status?: CloudStatusDto | null;
    saving?: boolean;
    saveError?: string | null;
    /** 云端音到音属 `link.*` 热切，恒不锁；保留入参与另外两个弹框同形。 */
    locked?: boolean;
    onRecheck?: () => void;
    onsave: (draft: CloudConfigDraft) => void;
    onclose: () => void;
  } = $props();

  const clone = (v: CloudConfigDraft): CloudConfigDraft => ({
    ...v,
    gemini: { ...v.gemini },
    doubao: { ...v.doubao },
    consented: { ...v.consented },
  });
  // 初值只作占位；打开时由 `$effect` 从 `initial` 播种。
  let draft = $state<CloudConfigDraft>({
    provider: 'gemini',
    gemini: { auth: 'adc', apiKey: '', hasKey: false, project: '', location: 'global', model: '', mode: 'translate' },
    doubao: {
      apiKey: '',
      hasApiKey: false,
      appKey: '',
      hasAppKey: false,
      accessKey: '',
      hasAccessKey: false,
      mode: 's2s',
      voice: '',
    },
    consented: { gemini: false, doubao: false },
  });
  let seeded = $state('');
  let localError = $state<MessageKey | null>(null);
  let editing = $state<Record<string, boolean>>({});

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
    editing = {};
  });

  const provider = $derived<Provider>(draft.provider);
  const isDoubao = $derived(provider === 'doubao');
  const consentNeeded = $derived(draft.consented[provider] !== true);
  const gemini = $derived(draft.gemini);
  const doubao = $derived(draft.doubao);
  const adc = $derived(adcState(status));
  const geminiKeyState = $derived(apiKeyState(gemini.hasKey ? 'saved' : '', status, 'gemini'));
  const doubaoAuthState = $derived<AuthState>(
    doubao.hasApiKey || doubao.apiKey.trim() !== ''
      ? 'logged_in'
      : doubao.hasAppKey || doubao.hasAccessKey || doubao.appKey.trim() !== '' || doubao.accessKey.trim() !== ''
        ? 'logged_in'
        : 'logged_out',
  );
  const authText = $derived(
    isDoubao
      ? t(AUTH_LABEL_KEY[doubaoAuthState] as MessageKey)
      : gemini.auth === 'adc'
        ? t(AUTH_LABEL_KEY[adc] as MessageKey)
        : t(AUTH_LABEL_KEY[geminiKeyState] as MessageKey),
  );
  const showLogin = $derived(!isDoubao && gemini.auth === 'adc' && adc !== 'logged_in');
  const locationOptions = $derived([
    { value: 'global', label: t('settings.cloud.location.global') },
    ...(gemini.location === 'global'
      ? []
      : [{ value: gemini.location, label: t('settings.cloud.location.unsupported_value'), disabled: true }]),
  ]);
  const modeOptions = $derived(
    MODE_OPTIONS[provider].map((m) => ({ value: m, label: t(`scheme.mode.${provider}.${m}` as MessageKey) })),
  );
  const modelChoices = $derived(
    geminiModelChoices(gemini.mode, gemini.model).map((c) => ({
      value: c.value,
      label: c.labelKey ? t(c.labelKey) : c.value,
      detail: c.builtin ? c.value : undefined,
      builtin: c.builtin,
      disabled: c.disabled,
      reason: c.reasonKey ? t(c.reasonKey) : undefined,
    })),
  );
  const activeMode = $derived(isDoubao ? doubao.mode : gemini.mode);
  const modeNoteText = $derived(`${modeLabel(provider, activeMode)}：${modeNote(provider, activeMode)}`);
  const errorText = $derived(saveError ?? (localError ? t(localError) : null));

  function chooseProvider(next: Provider) {
    draft = { ...draft, provider: next };
    localError = null;
  }

  function confirmConsent() {
    draft = { ...draft, consented: { ...draft.consented, [provider]: true } };
    localError = null;
  }

  function cancelConsent() {
    draft = { ...draft, provider: initial.provider };
  }

  function save() {
    const problem = validateCloudDraft(draft);
    localError = problem;
    if (problem) return;
    onsave(clone(draft));
  }
</script>

<ConfigDialog
  bind:open
  title={t('settings.v3.dialog.cloud_title')}
  subtitle={t('settings.v3.method.s2s.note')}
  testid="set-lang-dialog-cloud"
  {saving}
  saveDisabled={saving}
  {locked}
  error={errorText}
  onsave={save}
  {onclose}
>
  <SettingRow title={t('settings.cloud.provider')} testid="set-lang-s2s-provider" path="link.cloud.provider">
    <SelectField
      id="set-s2s-provider-select"
      class="w-40"
      aria-label={t('settings.cloud.provider')}
      data-testid="set-s2s-provider-select"
      value={provider}
      options={[
        { value: 'gemini', label: t('scheme.provider.gemini') },
        { value: 'doubao', label: t('scheme.provider.doubao') },
      ]}
      onchange={(e) => chooseProvider(e.currentTarget.value as Provider)}
    />
  </SettingRow>

  {#if consentNeeded}
    <div class="border-b border-[var(--line)] py-2" data-testid="set-s2s-consent-wrap">
      <ConsentCard
        provider={provider}
        testid="set-s2s-consent"
        showClone={provider === 'doubao' && doubaoVoiceClones(view)}
        cancelLabel={t('common.cancel')}
        onConfirm={confirmConsent}
        onCancel={cancelConsent}
      />
    </div>
  {/if}

  <SettingRow
    title={t('settings.cloud.auth')}
    description={t('settings.cloud.auth.desc')}
    testid="set-lang-s2s-auth"
    path={isDoubao ? 'link.cloud.doubao' : 'link.cloud.gemini.auth'}
  >
    {#snippet descriptionSnippet()}
      <span style="color: var(--ink-2)" data-testid="set-s2s-auth-state">{authText}</span>
    {/snippet}
    {#if isDoubao}
      <!-- 豆包凭据是三选一（API Key）或成对（App Key + Access Key），只显示事实，不替用户做选择。 -->
      <span class="text-small" style="color: var(--ink-2)">{t('settings.cloud.key.desc')}</span>
    {:else}
      <SelectField
        class="w-32"
        aria-label={t('settings.cloud.auth')}
        data-testid="set-s2s-auth-select"
        value={gemini.auth}
        options={[
          { value: 'adc', label: 'ADC' },
          { value: 'api_key', label: 'API Key' },
        ]}
        onchange={(e) => (draft.gemini.auth = e.currentTarget.value as 'adc' | 'api_key')}
      />
    {/if}
  </SettingRow>

  {#if !isDoubao && showLogin}
    <div class="flex flex-col gap-2 border-b border-[var(--line)] py-2" role="note" data-testid="set-s2s-adc-hint">
      <p class="m-0 text-small" style="color: var(--ink-2)">{t('settings.cloud.auth.login_hint')}</p>
      <code class="select-all self-start rounded border border-[var(--line-strong)] bg-[var(--surface-2)] px-1.5 py-0.5 text-small" data-testid="set-s2s-adc-command">{ADC_LOGIN_COMMAND}</code>
      <Button size="sm" variant="secondary" data-testid="set-s2s-recheck" disabled={!onRecheck} onclick={() => onRecheck?.()}>
        {t('settings.cloud.recheck')}
      </Button>
    </div>
  {/if}

  {#if isDoubao}
    <SettingRow title={t('settings.cloud.doubao_key')} testid="set-lang-s2s-doubao-key" path="link.cloud.doubao.api_key">
      {#if (doubao.hasApiKey || doubao.apiKey.trim() !== '') && !editing.doubaoKey}
        <span class="select-none font-mono tracking-[0.15em]" aria-label={t('settings.v3.key.mask_aria')} data-testid="set-s2s-doubao-key-mask">••••••••</span>
        <Button size="sm" variant="secondary" data-testid="set-s2s-doubao-key-edit" onclick={() => (editing.doubaoKey = true)}>
          {t('settings.v3.key.edit')}
        </Button>
      {:else}
        {#if !doubao.hasApiKey}
          <span class="text-small" style="color: var(--ink-2)" data-testid="set-s2s-doubao-key-missing">{t('settings.v3.key.missing')}</span>
        {/if}
        <Input
          class="w-64 max-w-full"
          type="password"
          autocomplete="off"
          spellcheck="false"
          aria-label={t('settings.cloud.doubao_key')}
          placeholder={t('settings.ai.key.placeholder')}
          data-testid="set-s2s-doubao-key-input"
          bind:value={doubao.apiKey}
          oninput={() => (localError = null)}
        />
        {#if editing.doubaoKey}
          <Button size="sm" variant="ghost" data-testid="set-s2s-doubao-key-cancel" onclick={() => ((editing.doubaoKey = false), (doubao.apiKey = ''))}>
            {t('common.cancel')}
          </Button>
        {/if}
      {/if}
    </SettingRow>
    <SettingRow title={t('settings.cloud.doubao_appkey')} testid="set-lang-s2s-doubao-appkey" path="link.cloud.doubao.app_key">
      {#if (doubao.hasAppKey || doubao.appKey.trim() !== '') && !editing.appKey}
        <span class="select-none font-mono tracking-[0.15em]" aria-label={t('settings.v3.key.mask_aria')} data-testid="set-s2s-appkey-mask">••••••••</span>
        <Button size="sm" variant="secondary" data-testid="set-s2s-appkey-edit" onclick={() => (editing.appKey = true)}>
          {t('settings.v3.key.edit')}
        </Button>
      {:else}
        <Input
          class="w-64 max-w-full"
          type="password"
          autocomplete="off"
          spellcheck="false"
          aria-label={t('settings.cloud.doubao_appkey')}
          placeholder={t('settings.ai.key.placeholder')}
          data-testid="set-s2s-appkey-input"
          bind:value={doubao.appKey}
          oninput={() => (localError = null)}
        />
      {/if}
    </SettingRow>
    <SettingRow title={t('settings.cloud.doubao_accesskey')} testid="set-lang-s2s-doubao-accesskey" path="link.cloud.doubao.access_key">
      {#if (doubao.hasAccessKey || doubao.accessKey.trim() !== '') && !editing.accessKey}
        <span class="select-none font-mono tracking-[0.15em]" aria-label={t('settings.v3.key.mask_aria')} data-testid="set-s2s-accesskey-mask">••••••••</span>
        <Button size="sm" variant="secondary" data-testid="set-s2s-accesskey-edit" onclick={() => (editing.accessKey = true)}>
          {t('settings.v3.key.edit')}
        </Button>
      {:else}
        <Input
          class="w-64 max-w-full"
          type="password"
          autocomplete="off"
          spellcheck="false"
          aria-label={t('settings.cloud.doubao_accesskey')}
          placeholder={t('settings.ai.key.placeholder')}
          data-testid="set-s2s-accesskey-input"
          bind:value={doubao.accessKey}
          oninput={() => (localError = null)}
        />
      {/if}
    </SettingRow>
  {:else if gemini.auth === 'api_key'}
    <SettingRow title={t('settings.cloud.gemini_key')} testid="set-lang-s2s-gemini-key" path="link.cloud.gemini.api_key">
      {#if (gemini.hasKey || gemini.apiKey.trim() !== '') && !editing.geminiKey}
        <span class="select-none font-mono tracking-[0.15em]" aria-label={t('settings.v3.key.mask_aria')} data-testid="set-s2s-gemini-key-mask">••••••••</span>
        <Button size="sm" variant="secondary" data-testid="set-s2s-gemini-key-edit" onclick={() => (editing.geminiKey = true)}>
          {t('settings.v3.key.edit')}
        </Button>
      {:else}
        {#if !gemini.hasKey}
          <span class="text-small" style="color: var(--ink-2)" data-testid="set-s2s-gemini-key-missing">{t('settings.v3.key.missing')}</span>
        {/if}
        <Input
          class="w-64 max-w-full"
          type="password"
          autocomplete="off"
          spellcheck="false"
          aria-label={t('settings.cloud.gemini_key')}
          placeholder={t('settings.ai.key.placeholder')}
          data-testid="set-s2s-gemini-key-input"
          bind:value={gemini.apiKey}
          oninput={() => (localError = null)}
        />
        {#if editing.geminiKey}
          <Button size="sm" variant="ghost" data-testid="set-s2s-gemini-key-cancel" onclick={() => ((editing.geminiKey = false), (gemini.apiKey = ''))}>
            {t('common.cancel')}
          </Button>
        {/if}
      {/if}
    </SettingRow>
  {/if}

  {#if !isDoubao}
    <SettingRow title={t('settings.cloud.project')} testid="set-lang-s2s-project" path="link.cloud.gemini.project">
      <Input
        class="w-64 max-w-full"
        aria-label={t('settings.cloud.project')}
        data-testid="set-s2s-project-input"
        bind:value={gemini.project}
        oninput={() => (localError = null)}
      />
    </SettingRow>
    <SettingRow
      title={t('settings.cloud.location')}
      description={t('settings.cloud.location.desc')}
      testid="set-lang-s2s-location"
      path="link.cloud.gemini.location"
    >
      <SelectField
        class="w-48"
        aria-label={t('settings.cloud.location')}
        data-testid="set-s2s-location-select"
        value={gemini.location}
        options={locationOptions}
        onchange={(e) => (draft.gemini.location = e.currentTarget.value)}
      />
    </SettingRow>
    <SettingRow
      title={t('settings.cloud.model')}
      description={t('settings.cloud.model.desc')}
      testid="set-lang-s2s-model"
      path="link.cloud.gemini.model"
    >
      <Input
        class="w-64 max-w-full"
        aria-label={t('settings.cloud.model')}
        data-testid="set-s2s-model-input"
        bind:value={gemini.model}
        oninput={() => (localError = null)}
      />
      <ModelPickerButton
        presets={modelChoices}
        hint={t('settings.cloud.model.builtin_hint')}
        onPick={(name) => (draft.gemini.model = name)}
      />
    </SettingRow>
  {/if}

  <SettingRow
    title={t('settings.cloud.mode')}
    testid="set-lang-s2s-mode"
    path={`link.cloud.${provider}.mode`}
  >
    {#snippet descriptionSnippet()}
      <span data-testid="set-s2s-mode-note">{providerLabel(provider)} {modeNoteText}</span>
    {/snippet}
    <SelectField
      class="w-40"
      aria-label={t('settings.cloud.mode')}
      data-testid="set-s2s-mode-select"
      value={activeMode}
      options={modeOptions}
      onchange={(e) => {
        if (isDoubao) draft.doubao.mode = e.currentTarget.value;
        else draft.gemini.mode = e.currentTarget.value;
        localError = null;
      }}
    />
  </SettingRow>
</ConfigDialog>
