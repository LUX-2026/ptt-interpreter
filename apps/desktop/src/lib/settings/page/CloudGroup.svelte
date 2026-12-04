<script lang="ts">
  import { t, tf, type MessageKey } from '$lib/i18n';
  import type { CloudStatusDto } from '$lib/bindings';
  import { Input } from '$lib/components/ui/input';
  import Button from '$lib/components/Button.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import SettingRow from '../SettingRow.svelte';
  import NumberField from '../NumberField.svelte';
  import Fold from '../tabs/Fold.svelte';
  import CapabilityMatrix from './CapabilityMatrix.svelte';
  import GlossaryProjection from './GlossaryProjection.svelte';
  import ConsentCard from '$lib/link/ConsentCard.svelte';
  import ModelPickerButton from '../ai/ModelPickerButton.svelte';
  import { geminiModelChoices } from './cloud.models';
  import { getPath, getString } from '../logic';
  import { sessionLock } from '../lock';
  import { CLOUD_RANGES } from './cloud.ranges';
  import {
    anyCloudScheme,
    asProvider,
    cloudConsent,
    doubaoVoiceClones,
    modeLabel,
    modeNote,
    MODE_OPTIONS,
    providerLabel,
  } from '$lib/link/scheme';
  import type { Provider } from '$lib/link/capabilities';
  import type { ConfigView, PatchFn } from '../types';
  import {
    ADC_LOGIN_COMMAND,
    AUTH_LABEL_KEY,
    adcState,
    apiKeyState,
  } from './cloud.logic';

  // 云端实时组（票 08 / 批 D）：必填（服务商 / 认证 / 凭据 / 项目 / 区域 / 模型）在最上，高级折叠默认收起；
  // 能力矩阵与词表投递预览由单一真源驱动；票 10 起 `link.*` 会话中照常可改并显示「切换在下一句生效」，只有 `perf.*` 仍需重开应用。
  // 批 D：换服务商走首次告知闸门（确认前不写 provider）；已选云端但未记账时服务商行常驻同一张告知卡。
  let {
    view,
    ready,
    patch,
    sessionRunning = false,
    status = null,
    onRecheck,
    onNavigate,
    pendingProvider = null,
    onRequestProvider,
    onConfirmProvider,
    onCancelProvider,
  }: {
    view: ConfigView | null;
    ready: boolean;
    patch: PatchFn;
    sessionRunning?: boolean;
    status?: CloudStatusDto | null;
    onRecheck?: () => void;
    onNavigate?: (route: string) => void;
    /** 待确认的服务商切换（由设置外壳持有，搜索切服务商也走同一闸门）。 */
    pendingProvider?: Provider | null;
    /** 请求切服务商：返回 false = 被告知闸门拦下（下拉回退，卡片就地展开）。 */
    onRequestProvider?: (next: Provider) => Promise<boolean>;
    onConfirmProvider?: () => void;
    onCancelProvider?: () => void;
  } = $props();

  const lock = $derived(sessionLock(sessionRunning));
  const disabled = $derived(!ready);
  const provider = $derived<Provider>(asProvider(getPath(view, 'link.cloud.provider')));
  const anyCloud = $derived(anyCloudScheme(view));
  const consent = $derived(cloudConsent(view));
  const consentNeeded = $derived(anyCloud && consent[provider] !== true);
  const mode = $derived(
    provider === 'doubao'
      ? getString(view, 'link.cloud.doubao.mode', 's2s')
      : getString(view, 'link.cloud.gemini.mode', 'translate'),
  );
  const auth = $derived(getString(view, 'link.cloud.gemini.auth', 'adc'));
  const adc = $derived(adcState(status));
  const geminiKey = $derived(getString(view, 'link.cloud.gemini.api_key'));
  const keyState = $derived(apiKeyState(geminiKey, status, 'gemini'));
  const model = $derived(getString(view, 'link.cloud.gemini.model'));
  const modelMissing = $derived(mode === 'live' && model.trim() === '');
  const modelChoices = $derived(
    geminiModelChoices(mode, model).map((c) => ({
      value: c.value,
      label: c.labelKey ? t(c.labelKey) : c.value,
      detail: c.builtin ? c.value : undefined,
      builtin: c.builtin,
      disabled: c.disabled,
      reason: c.reasonKey ? t(c.reasonKey) : undefined,
    })),
  );
  const location = $derived(getString(view, 'link.cloud.gemini.location', 'global'));
  const fallbackLocal = $derived(getPath(view, 'link.cloud.fallback_local') !== false);
  const voice = $derived(getString(view, 'link.cloud.doubao.voice'));
  const keepalive = $derived(numOrNull('link.cloud.keepalive_ms'));

  const providerLocked = $derived(lock.locked('link.cloud.provider'));
  const authLocked = $derived(lock.locked('link.cloud.gemini.auth'));
  const keyLocked = $derived(lock.locked('link.cloud.gemini.api_key'));

  let draftKey = $state('');
  let editingKey = $state(false);
  // 豆包三行凭据同一套交互：永不回显真实值，只显示「已保存」；输入即覆盖。
  let drafts = $state<Record<string, string>>({});
  let editing = $state<Record<string, boolean>>({});
  let saved = $state<Record<string, boolean>>({});

  const locationOptions = $derived([
    { value: 'global', label: t('settings.cloud.location.global') },
    ...(location === 'global'
      ? []
      : [
          {
            value: location,
            label: tf('settings.cloud.location.unsupported_value', { value: location }),
            disabled: true,
          },
        ]),
  ]);
  const voiceOptions = $derived([
    { value: '', label: t('settings.cloud.voice.clone') },
    { value: 'zh_female_vv_uranus_bigtts', label: t('settings.cloud.voice.female') },
    { value: 'zh_male_jingqiangkanye_emo_mars_bigtts', label: t('settings.cloud.voice.male') },
    ...(voice !== '' &&
    voice !== 'zh_female_vv_uranus_bigtts' &&
    voice !== 'zh_male_jingqiangkanye_emo_mars_bigtts'
      ? [{ value: voice, label: voice }]
      : []),
  ]);

  function numOrNull(path: string): number | null {
    const v = getPath(view, path);
    return typeof v === 'number' ? v : null;
  }

  async function chooseProvider(next: Provider, el: HTMLSelectElement): Promise<void> {
    if (next === provider) return;
    const ok = onRequestProvider ? await onRequestProvider(next) : await patch('link.cloud.provider', next, 'set-cloud-provider');
    // 被闸门拦下（或保存失败）：下拉回到原值，告知卡就地展开在服务商行下。
    if (ok === false) el.value = provider;
  }

  async function save(path: string, value: unknown, rowId: string): Promise<void> {
    if (lock.locked(path)) return;
    await patch(path, value, rowId);
  }

  // 从内置推荐里选模型：写既有键即存；失败时视图不变，输入框仍显示真值（壳给统一错误提示）。
  async function pickModel(name: string): Promise<void> {
    await save('link.cloud.gemini.model', name, 'set-cloud-model');
  }

  // 票 08：凭据只由显式「保存」/ Enter 写入；失焦不保存，取消才能真的丢弃草稿。
  async function saveKey(): Promise<void> {
    if (lock.locked('link.cloud.gemini.api_key')) return;
    const k = draftKey.trim();
    if (k === '') return;
    const ok = await patch('link.cloud.gemini.api_key', k, 'set-cloud-key');
    if (ok !== false) {
      draftKey = '';
      editingKey = false;
    }
  }

  function cancelKey(): void {
    draftKey = '';
    editingKey = false;
  }

  // 豆包凭据（API Key / App Key / Access Key 三选一，或后两者成对）：统一保存与回显规则。
  async function saveSecret(path: string, rowId: string): Promise<void> {
    if (lock.locked(path)) return;
    const value = (drafts[path] ?? '').trim();
    if (value === '') return;
    const ok = await patch(path, value, rowId);
    if (ok !== false) {
      drafts[path] = '';
      editing[path] = false;
      saved[path] = true;
    }
  }

  // 常驻授权：配置已是云端但当前服务商未记账（导入 / 旧配置）。确认 = 补记账；改用本地 = 写回本地方案。
  async function confirmStanding(): Promise<void> {
    await patch(`link.cloud.consent.${provider}`, true, 'set-cloud-provider');
  }
  async function cancelStanding(): Promise<void> {
    for (const direction of ['listen', 'speak'] as const) {
      if (getString(view, `link.${direction}.scheme`, 'local') === 'cloud') {
        await patch(`link.${direction}.scheme`, 'local', 'set-cloud-provider');
      }
    }
  }

  const authText = $derived(
    provider === 'doubao'
      ? t(AUTH_LABEL_KEY[keyState] as MessageKey)
      : auth === 'adc'
        ? t(AUTH_LABEL_KEY[adc] as MessageKey)
        : t(AUTH_LABEL_KEY[keyState] as MessageKey),
  );
  const showLogin = $derived(provider !== 'doubao' && auth === 'adc' && adc !== 'logged_in');
  const schemeText = $derived(
    tf('settings.cloud.scheme.value', {
      listen: t(getString(view, 'link.listen.scheme', 'local') === 'cloud' ? 'scheme.cloud' : 'scheme.local'),
      speak: t(getString(view, 'link.speak.scheme', 'local') === 'cloud' ? 'scheme.cloud' : 'scheme.local'),
    }),
  );
</script>

{#snippet secretControls(path: string, testid: string, label: string)}
  {@const value = getString(view, path)}
  {@const expired = apiKeyState(value, status, 'doubao') === 'expired'}
  {#if (value !== '' || saved[path]) && !editing[path]}
    <span
      class="select-none font-mono tracking-[0.15em]"
      aria-label={t('settings.v3.key.mask_aria')}
      data-testid={`${testid}-mask`}>••••••••</span
    >
    <span class="text-small" style="color: var(--ink-2)" data-testid={`${testid}-saved`}>
      {expired ? t('settings.cloud.auth.expired') : t('common.saved')}
    </span>
    <Button
      size="sm"
      variant="secondary"
      data-testid={`${testid}-edit`}
      disabled={disabled || lock.locked(path)}
      onclick={() => (editing[path] = true)}
    >
      {t('settings.v3.key.edit')}
    </Button>
  {:else}
    {#if value === '' && !saved[path]}
      <span class="text-small" style="color: var(--ink-2)" data-testid={`${testid}-missing`}>{t('settings.v3.key.missing')}</span>
    {:else if expired}
      <span class="text-small" style="color: var(--ink-2)" data-testid={`${testid}-expired`}>{t('settings.cloud.auth.expired')}</span>
    {/if}
    <Input
      class="w-64 max-w-full"
      type="password"
      autocomplete="off"
      spellcheck="false"
      aria-label={label}
      placeholder={t('settings.ai.key.placeholder')}
      data-testid={`${testid}-input`}
      value={drafts[path] ?? ''}
      disabled={disabled || lock.locked(path)}
      oninput={(e) => (drafts[path] = e.currentTarget.value)}
      onkeydown={(e) => {
        if (e.key === 'Enter') {
          e.preventDefault();
          void saveSecret(path, testid);
        }
      }}
    />
    <Button size="sm" variant="secondary" data-testid={`${testid}-save`} disabled={disabled || lock.locked(path)} onclick={() => void saveSecret(path, testid)}>
      {t('common.save')}
    </Button>
    {#if editing[path]}
      <Button
        size="sm"
        variant="ghost"
        data-testid={`${testid}-cancel`}
        onclick={() => ((editing[path] = false), (drafts[path] = ''))}
      >
        {t('common.cancel')}
      </Button>
    {/if}
  {/if}
{/snippet}

<div class="flex flex-col" data-testid="settings-group-cloud">
  {#if sessionRunning}
    <p class="lockline" role="status" data-testid="settings-cloud-lock">{t('settings.lock.hot_switch')}</p>
  {/if}
  <p class="group-desc" data-testid="settings-cloud-group-desc">{t('settings.cloud.group_desc')}</p>

  <SettingRow
    title={t('settings.cloud.provider')}
    description={t('settings.cloud.provider.desc')}
    testid="set-cloud-provider"
    path="link.cloud.provider"
    applies="next"
  >
    <SelectField
      class="w-40"
      aria-label={t('settings.cloud.provider')}
      data-testid="set-cloud-provider-select"
      disabled={disabled || providerLocked}
      value={provider}
      options={[
        { value: 'gemini', label: t('scheme.provider.gemini') },
        { value: 'doubao', label: t('scheme.provider.doubao') },
      ]}
      onchange={(e) => void chooseProvider(e.currentTarget.value as Provider, e.currentTarget as HTMLSelectElement)}
    />
  </SettingRow>

  {#if pendingProvider}
    <div class="gate" data-testid="set-cloud-consent-wrap">
      <ConsentCard
        provider={pendingProvider}
        testid="set-cloud-consent"
        showClone={pendingProvider === 'doubao' && doubaoVoiceClones(view)}
        cancelLabel={t('scheme.consent.keep')}
        onConfirm={() => onConfirmProvider?.()}
        onCancel={() => onCancelProvider?.()}
      />
    </div>
  {:else if consentNeeded}
    <div class="gate" data-testid="set-cloud-consent-wrap">
      <ConsentCard
        provider={provider}
        testid="set-cloud-consent"
        standing
        showClone={provider === 'doubao' && doubaoVoiceClones(view)}
        onConfirm={() => void confirmStanding()}
        onCancel={() => void cancelStanding()}
      />
    </div>
  {/if}

  {#if provider === 'doubao'}
    <SettingRow
      title={t('settings.cloud.doubao_key')}
      description={t('settings.cloud.key.desc')}
      testid="set-cloud-doubao-key"
      path="link.cloud.doubao.api_key"
      applies="next"
    >
      {@render secretControls('link.cloud.doubao.api_key', 'set-cloud-doubao-key', t('settings.cloud.doubao_key'))}
    </SettingRow>
    <SettingRow
      title={t('settings.cloud.doubao_appkey')}
      description={t('settings.cloud.key.desc')}
      testid="set-cloud-doubao-appkey"
      path="link.cloud.doubao.app_key"
      applies="next"
    >
      {@render secretControls('link.cloud.doubao.app_key', 'set-cloud-doubao-appkey', t('settings.cloud.doubao_appkey'))}
    </SettingRow>
    <SettingRow
      title={t('settings.cloud.doubao_accesskey')}
      description={t('settings.cloud.key.desc')}
      testid="set-cloud-doubao-accesskey"
      path="link.cloud.doubao.access_key"
      applies="next"
    >
      {@render secretControls('link.cloud.doubao.access_key', 'set-cloud-doubao-accesskey', t('settings.cloud.doubao_accesskey'))}
    </SettingRow>
    <SettingRow
      title={t('settings.cloud.voice')}
      description={t('settings.cloud.voice.desc')}
      help={t('settings.cloud.voice.help')}
      testid="set-cloud-voice"
      path="link.cloud.doubao.voice"
      applies="next"
    >
      <SelectField
        class="w-44"
        aria-label={t('settings.cloud.voice')}
        data-testid="set-cloud-voice-select"
        disabled={disabled || lock.locked('link.cloud.doubao.voice')}
        value={voice}
        options={voiceOptions}
        onchange={(e) => void save('link.cloud.doubao.voice', e.currentTarget.value, 'set-cloud-voice')}
      />
    </SettingRow>
  {:else}
    <SettingRow
      title={t('settings.cloud.auth')}
      description={t('settings.cloud.auth.desc')}
      testid="set-cloud-auth"
      path="link.cloud.gemini.auth"
      applies="next"
    >
      <span class="text-small" style="color: var(--ink)" data-testid="set-cloud-auth-state">{authText}</span>
      <SelectField
        class="w-32"
        aria-label={t('settings.cloud.auth')}
        data-testid="set-cloud-auth-select"
        disabled={disabled || authLocked}
        value={auth}
        options={[
          { value: 'adc', label: 'ADC' },
          { value: 'api_key', label: 'API Key' },
        ]}
        onchange={(e) => void save('link.cloud.gemini.auth', e.currentTarget.value, 'set-cloud-auth')}
      />
    </SettingRow>

    {#if showLogin}
      <!-- ADC 未登录/失效：不需要用户懂 ADC，只给一行可复制的命令与「重新检查」。 -->
      <div class="hint" role="note" data-testid="set-cloud-adc-hint">
        <p class="hint-text">{t('settings.cloud.auth.login_hint')}</p>
        <code class="cmd" data-testid="set-cloud-adc-command">{ADC_LOGIN_COMMAND}</code>
        <Button size="sm" variant="secondary" data-testid="set-cloud-recheck" disabled={disabled || !onRecheck} onclick={() => onRecheck?.()}>
          {t('settings.cloud.recheck')}
        </Button>
      </div>
    {/if}

    {#if auth === 'api_key'}
      <SettingRow
        title={t('settings.cloud.gemini_key')}
        description={t('settings.cloud.key.desc')}
        testid="set-cloud-key"
        path="link.cloud.gemini.api_key"
        applies="next"
      >
        {#if geminiKey !== '' && !editingKey}
          <span class="select-none font-mono tracking-[0.15em]" aria-label={t('settings.v3.key.mask_aria')} data-testid="set-cloud-key-mask">••••••••</span>
          <Button size="sm" variant="secondary" data-testid="set-cloud-key-edit" disabled={disabled || keyLocked} onclick={() => (editingKey = true)}>
            {t('settings.v3.key.edit')}
          </Button>
        {:else}
          {#if geminiKey === ''}
            <span class="text-small" style="color: var(--ink-2)" data-testid="set-cloud-key-missing">{t('settings.v3.key.missing')}</span>
          {/if}
          <Input
            class="w-64 max-w-full"
            type="password"
            autocomplete="off"
            spellcheck="false"
            aria-label={t('settings.cloud.gemini_key')}
            placeholder={t('settings.ai.key.placeholder')}
            data-testid="set-cloud-key-input"
            bind:value={draftKey}
            disabled={disabled || keyLocked}
            onkeydown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                void saveKey();
              }
            }}
          />
          <Button size="sm" variant="secondary" data-testid="set-cloud-key-save" disabled={disabled || keyLocked} onclick={() => void saveKey()}>
            {t('common.save')}
          </Button>
          <Button size="sm" variant="ghost" data-testid="set-cloud-key-cancel" disabled={disabled || keyLocked} onclick={cancelKey}>
            {t('common.cancel')}
          </Button>
        {/if}
      </SettingRow>
    {/if}

    <SettingRow title={t('settings.cloud.project')} testid="set-cloud-project" path="link.cloud.gemini.project" applies="next">
      <Input
        class="w-64 max-w-full"
        aria-label={t('settings.cloud.project')}
        data-testid="set-cloud-project-input"
        value={getString(view, 'link.cloud.gemini.project')}
        disabled={disabled || lock.locked('link.cloud.gemini.project')}
        onblur={(e) => void save('link.cloud.gemini.project', e.currentTarget.value.trim(), 'set-cloud-project')}
      />
    </SettingRow>

    <SettingRow title={t('settings.cloud.location')} description={t('settings.cloud.location.desc')} help={t('settings.cloud.location.help')} testid="set-cloud-location" path="link.cloud.gemini.location" applies="next">
      <SelectField
        class="w-48"
        aria-label={t('settings.cloud.location')}
        data-testid="set-cloud-location-select"
        disabled={disabled || lock.locked('link.cloud.gemini.location')}
        value={location}
        options={locationOptions}
        onchange={(e) => void save('link.cloud.gemini.location', e.currentTarget.value, 'set-cloud-location')}
      />
    </SettingRow>

    <SettingRow title={t('settings.cloud.model')} description={t('settings.cloud.model.desc')} testid="set-cloud-model" path="link.cloud.gemini.model" applies="next">
      {#if modelMissing}
        <span class="missing" data-testid="set-cloud-model-missing">{t('scheme.reason.model')}</span>
      {/if}
      <Input
        class="w-64 max-w-full"
        aria-label={t('settings.cloud.model')}
        data-testid="set-cloud-model-input"
        value={model}
        disabled={disabled || lock.locked('link.cloud.gemini.model')}
        onblur={(e) => void save('link.cloud.gemini.model', e.currentTarget.value.trim(), 'set-cloud-model')}
      />
      <ModelPickerButton
        presets={modelChoices}
        hint={t('settings.cloud.model.builtin_hint')}
        disabled={disabled || lock.locked('link.cloud.gemini.model')}
        onPick={(name) => void pickModel(name)}
      />
    </SettingRow>
  {/if}

  <SettingRow
    title={t('settings.cloud.fallback')}
    description={t('settings.cloud.fallback.desc')}
    testid="set-cloud-fallback"
    path="link.cloud.fallback_local"
  >
    <Switch
      checked={fallbackLocal}
      controlled
      label={t('settings.cloud.fallback')}
      data-testid="set-cloud-fallback-switch"
      disabled={disabled}
      onchange={(on) => void patch('link.cloud.fallback_local', on, 'set-cloud-fallback')}
    />
  </SettingRow>

  <SettingRow title={t('settings.cloud.scheme.label')} description={t('settings.cloud.scheme.desc')} testid="set-cloud-scheme">
    <span class="text-small" style="color: var(--ink-2)" data-testid="set-cloud-scheme-value">
      {schemeText}{sessionRunning ? ` · ${t('settings.lock.hot_switch')}` : ''}
    </span>
  </SettingRow>

  <Fold secKey="cloud-advanced" title={t('settings.cloud.advanced')} testid="set-cloud-advanced" forceOpen={false}>
    <SettingRow title={t('settings.cloud.mode')} testid="set-cloud-mode" path={`link.cloud.${provider}.mode`} applies="next">
      <!-- 票 27：每个模式一句对照，不再只列名字（与首页 / 面板的模式说明同源）。 -->
      {#snippet descriptionSnippet()}
        {#each (['gemini', 'doubao'] as const) as p (p)}
          {#each MODE_OPTIONS[p] as m (m)}
            <span class="block" data-testid={`set-cloud-mode-note-${p}-${m}`}>
              {providerLabel(p)} {modeLabel(p, m)}：{modeNote(p, m)}
            </span>
          {/each}
        {/each}
      {/snippet}
      <SelectField
        class="w-40"
        aria-label={t('settings.cloud.mode')}
        data-testid="set-cloud-mode-select"
        disabled={disabled || lock.locked(`link.cloud.${provider}.mode`)}
        value={mode}
        options={MODE_OPTIONS[provider].map((m) => ({ value: m, label: t(`scheme.mode.${provider}.${m}` as MessageKey) }))}
        onchange={(e) => void save(`link.cloud.${provider}.mode`, e.currentTarget.value, 'set-cloud-mode')}
      />
    </SettingRow>
    {#if provider === 'gemini'}
      <SettingRow title={t('settings.cloud.keepalive')} description={t('settings.cloud.keepalive.desc')} help={t('settings.cloud.keepalive.help')} testid="set-cloud-keepalive" path="link.cloud.keepalive_ms" applies="next">
        <NumberField
          value={keepalive}
          min={CLOUD_RANGES.keepalive.minimum}
          max={CLOUD_RANGES.keepalive.maximum}
          step={1000}
          nullable
          inputClass="w-28"
          ariaLabel={t('settings.cloud.keepalive')}
          testid="set-cloud-keepalive-input"
          disabled={disabled || lock.locked('link.cloud.keepalive_ms')}
          onSave={(n) => patch('link.cloud.keepalive_ms', n, 'set-cloud-keepalive')}
        />
      </SettingRow>
    {/if}
  </Fold>

  <CapabilityMatrix highlight={`${provider === 'doubao' ? 'doubao' : 'gemini'} ${mode}`} />
  <GlossaryProjection {view} {provider} {mode} {onNavigate} />
</div>

<style>
  .lockline {
    margin: 0;
    padding: 6px 0;
    border-bottom: 1px solid var(--line);
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .group-desc {
    margin: 0;
    padding: 6px 0;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .gate {
    padding: 8px 0;
    border-bottom: 1px solid var(--line);
  }
  .hint {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 8px 0;
    border-bottom: 1px solid var(--line);
  }
  .hint-text {
    margin: 0;
    flex-basis: 100%;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .cmd {
    padding: 3px 6px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    color: var(--ink);
    font-size: var(--fs-small, 12px);
    user-select: all;
  }
  .missing {
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
</style>
