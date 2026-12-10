<script lang="ts">
  // 引导第 1 步「怎么翻译？」：在线（Key，三阶段验证）/ 这台电脑上的 AI。不内置任何密钥（D58⑥）。
  // “稍后再填”在页脚（文字链），说明性文字收进 HelpTip（N-804）。
  import './wizard.css';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import { rovingKeydown } from '$lib/a11y/roving';
  import Button from '$lib/components/Button.svelte';
  import HelpTip from '$lib/components/HelpTip.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import { Input } from '$lib/components/ui/input';
  import ConsentCard from '$lib/link/ConsentCard.svelte';
  import { ADC_LOGIN_COMMAND } from '$lib/settings/page/cloud.logic';
  import {
    KEY_FAIL_KEY,
    keyStateOf,
    normalizeKeyInput,
    KEY_MIN_LEN,
    localActionLabelKey,
    localGuideKey,
    realtimeCredentialProblem,
    type KeyState,
    type LocalProbeView,
  } from './flow';
  import { translateLine, wizardTranslateName } from '$lib/settings/ai/logic';
  import { CLOUD_PROVIDERS, DEFAULT_PROVIDER_ID, LOCAL_PROVIDERS, keyHintHost, providerById, showsEndpoint } from '$lib/settings/ai/providers';
  import type { AdcState, RealtimeAuth, RealtimeProvider, RealtimeSaved } from './types';

  export type TrChoice = 'cloud' | 'local' | 'system_mt' | 'realtime' | 'later';
  /** 系统翻译语言包：检查中 / 三态 / 读取失败。 */
  export type SystemMtView = 'checking' | 'installed' | 'supported' | 'unsupported' | 'error';

  export interface RealtimeKeys {
    geminiKey: string;
    doubaoApiKey: string;
    doubaoAppKey: string;
    doubaoAccessKey: string;
  }

  /** 第 3 步「云端同传」的展开内容（只读事实 + 用户草稿；凭据不回显真实值）。 */
  export interface RealtimeView {
    provider: RealtimeProvider;
    auth: RealtimeAuth;
    project: string;
    keys: RealtimeKeys;
    saved: RealtimeSaved;
    adc: AdcState;
    /** 该服务商已确认过首次告知（配置里已记账或本次已点确认）。 */
    consent: boolean;
    /** 豆包 s2s 且未选固定音色：告知卡多一行克隆事实。 */
    clones: boolean;
  }

  const EMPTY_KEYS: RealtimeKeys = { geminiKey: '', doubaoApiKey: '', doubaoAppKey: '', doubaoAccessKey: '' };
  const EMPTY_SAVED: RealtimeSaved = { gemini: false, doubaoApi: false, doubaoApp: false, doubaoAccess: false };

  let {
    choice,
    keyValue,
    keySaved = false,
    keyVerified,
    keyBusy,
    keyFail,
    onChoose,
    onKey,
    onOpenSite,
    onKeyRetry = undefined,
    providerId = DEFAULT_PROVIDER_ID,
    onProvider,
    localProviderId = 'ollama',
    onLocalProvider,
    localProbe = null,
    localProbing = false,
    onLocalRecheck,
    baseUrl = '',
    model = '',
    onBaseUrl,
    onModel,
    fieldError = null,
    systemMtState = 'checking',
    systemMtDetail = null,
    systemMtBusy = false,
    systemMtOutcome = null,
    onSystemMtPrepare = undefined,
    onSystemMtRetry = undefined,
    realtime = {
      provider: 'gemini',
      auth: 'adc',
      project: '',
      keys: EMPTY_KEYS,
      saved: EMPTY_SAVED,
      adc: 'unknown',
      consent: false,
      clones: false,
    },
    onRealtimeChange = undefined,
    onRealtimeConfirm = undefined,
    onRealtimeDecline = undefined,
    onRealtimeRetry = undefined,
  }: {
    choice: TrChoice | null;
    keyValue: string;
    /** 该服务商配置里已有 Key（只知有没有）；留空 = 保留已保存 Key。 */
    keySaved?: boolean;
    keyVerified: boolean | null;
    keyBusy: boolean;
    keyFail: 'connect' | 'auth' | 'empty_result' | null;
    onChoose: (c: TrChoice) => void;
    onKey: (raw: string) => void;
    onOpenSite: () => void;
    /** 验证失败 / 20s 超时后的「重试」：复用同一个 verifyKey，保留当前 Key / 地址 / 模型。 */
    onKeyRetry?: () => void;
    /** 当前在线服务商（与设置页同一份清单）。 */
    providerId?: string;
    onProvider?: (id: string) => void;
    /** 当前本机服务商（Ollama / LM Studio），与设置页同一份清单。 */
    localProviderId?: string;
    onLocalProvider?: (id: string) => void;
    /** 本机 AI 真实探测结果（`local_llm_probe`）；null = 还没结果。 */
    localProbe?: LocalProbeView | null;
    /** 正在探测。 */
    localProbing?: boolean;
    /** 「重新检测」：按当前所选本机后端重探。 */
    onLocalRecheck?: () => void;
    /** OpenAI 兼容 / 本机后端的地址与模型名（常显；本机后端不需要 Key）。 */
    baseUrl?: string;
    model?: string;
    onBaseUrl?: (v: string) => void;
    onModel?: (v: string) => void;
    /** 地址 / 模型名校验原因（与设置页同一套文案）。 */
    fieldError?: string | null;
    /** 系统翻译语言包三态（由窗口读 `system_mt_status` 后传入）。 */
    systemMtState?: SystemMtView;
    /** 两个方向状态不同时的分向说明（发言 / 旁听），相同时为 null。 */
    systemMtDetail?: string | null;
    systemMtBusy?: boolean;
    systemMtOutcome?: 'installed' | 'cancelled' | 'unsupported' | 'failed' | null;
    onSystemMtPrepare?: () => void;
    onSystemMtRetry?: () => void;
    /** 云端同传：服务商 / 登录方式 / 项目 / 凭据草稿与已保存事实。 */
    realtime?: RealtimeView;
    onRealtimeChange?: (patch: Partial<Pick<RealtimeView, 'provider' | 'auth' | 'project' | 'keys'>>) => void;
    /** 首次告知确认（只记在本次向导，点下一步时随配置落盘）。 */
    onRealtimeConfirm?: () => void;
    /** 告知卡「改用本地」：回到本机 AI 选项。 */
    onRealtimeDecline?: () => void;
    /** 重新读 ADC / 已保存凭据状态（用户刚在终端登录 Google）。 */
    onRealtimeRetry?: () => void;
  } = $props();

  let guideOpen = $state(false);

  const provider = $derived(providerById(providerId) ?? providerById(DEFAULT_PROVIDER_ID)!);
  const keyHost = $derived(keyHintHost(provider, baseUrl));
  const ks: KeyState = $derived(
    keyStateOf({ key: keyValue, busy: keyBusy, verified: keyVerified, reason: keyFail ?? undefined }),
  );
  const canVerify = $derived(keyValue.length >= KEY_MIN_LEN);
  /** 只读事实：选谁显示谁（不要求测试通过）；未选 / 稍后为「还没设置」。 */
  const activeProviderId = $derived(
    choice === 'local'
      ? localProviderId
      : choice === 'system_mt'
        ? 'system_mt'
        : choice === 'realtime'
          ? realtime.provider
          : providerId,
  );
  const currentLine = $derived(translateLine(wizardTranslateName(choice, activeProviderId)));
  const rtProblem = $derived(realtimeCredentialProblem(realtime));
  const rtHintKey = $derived(
    rtProblem === 'project'
      ? 'wizard.tr.realtime_need_project'
      : rtProblem === 'adc'
        ? 'wizard.tr.realtime_need_adc'
        : rtProblem === 'key'
          ? 'wizard.tr.realtime_need_key'
          : null,
  );
  const rtAdcKey = $derived(
    realtime.adc === 'logged_in'
      ? 'wizard.tr.realtime_adc_ok'
      : realtime.adc === 'expired'
        ? 'wizard.tr.realtime_adc_expired'
        : realtime.adc === 'logged_out'
          ? 'wizard.tr.realtime_adc_missing'
          : 'wizard.tr.realtime_adc_unknown',
  );
  /** 本机后端的产品名（「还没安装 Ollama」这类短句用；产品名不随界面语言变化）。 */
  const localApp = $derived(localProviderId === 'lmstudio' ? 'LM Studio' : 'Ollama');
  const localActionKey = $derived(localActionLabelKey(localProbe?.action ?? null));
  const localGuide = $derived(
    localProviderId === 'lmstudio' || localProviderId === 'ollama'
      ? localGuideKey(localProviderId, localProbe?.action ?? null)
      : null,
  );
  const localStateLine = $derived.by(() => {
    if (!localProbe) return '';
    switch (localProbe.state) {
      case 'ready':
        return t('wizard.tr.local.state.ready');
      case 'not_installed':
        return tf('wizard.tr.local.state.not_installed', { app: localApp });
      case 'not_running':
        return tf('wizard.tr.local.state.not_running', { app: localApp });
      case 'no_model':
        return tf('wizard.tr.local.state.no_model', { app: localApp });
      case 'loading':
        return t('wizard.tr.local.state.loading');
      default:
        return t('wizard.tr.local.state.unknown');
    }
  });

  function onInput(e: Event) {
    const raw = (e.currentTarget as HTMLInputElement).value;
    onKey(normalizeKeyInput(raw));
  }
  const onText = (fn?: (v: string) => void) => (e: Event) => fn?.((e.currentTarget as HTMLInputElement).value);

  /** 云端同传：只把用户改的字段交给上层，已保存凭据事实不由子组件改写。 */
  function rtSet(patch: Partial<Pick<RealtimeView, 'provider' | 'auth' | 'project'>>): void {
    onRealtimeChange?.(patch);
  }
  const onRtKey = (field: keyof RealtimeKeys) => (e: Event) => {
    onRealtimeChange?.({ keys: { ...realtime.keys, [field]: (e.currentTarget as HTMLInputElement).value } });
  };
  const rtSaved = (field: keyof RealtimeKeys): boolean => {
    switch (field) {
      case 'geminiKey':
        return realtime.saved.gemini;
      case 'doubaoApiKey':
        return realtime.saved.doubaoApi;
      case 'doubaoAppKey':
        return realtime.saved.doubaoApp;
      default:
        return realtime.saved.doubaoAccess;
    }
  };

  function changeLocal(e: Event) {
    guideOpen = false;
    onLocalProvider?.((e.currentTarget as HTMLSelectElement).value);
  }

  /** 「去安装 / 查看启动方法 / 去下载模型」就地展开说明；「重新检测 / 等待」直接重探。 */
  function onLocalAction() {
    const a = localProbe?.action ?? null;
    if (a === 'recheck' || a === 'wait' || a === null) {
      onLocalRecheck?.();
      return;
    }
    guideOpen = !guideOpen;
  }

  // 票 10：四个单选卡片是垂直 radiogroup，↑/↓ 循环、Home/End 到首尾；只有选中项在 Tab 序列里。
  const TR_CHOICES = ['cloud', 'local', 'system_mt', 'realtime'] as const;
  const selectedChoice = $derived(TR_CHOICES.find((c) => c === choice) ?? 'cloud');
  function onChoiceKeydown(e: KeyboardEvent): void {
    rovingKeydown(e, 'vertical', (i) => {
      const next = TR_CHOICES[i];
      if (next) onChoose(next);
    });
  }
</script>

<section class="flex flex-col gap-3" data-testid="wizard-step-3">
  <div role="radiogroup" aria-label={t('wizard.tr.title')} class="flex flex-col gap-2" tabindex="-1" onkeydown={onChoiceKeydown}>
    <button
      type="button"
      role="radio"
      aria-checked={choice === 'cloud'}
      tabindex={selectedChoice === 'cloud' ? 0 : -1}
      class="opt {choice === 'cloud' ? 'on' : ''}"
      onclick={() => onChoose('cloud')}
      data-testid="wizard-tr-cloud"
    >
      <span class="rad" aria-hidden="true"></span>
      <span class="flex min-w-0 flex-col">
        <b class="text-title-sm">{t('wizard.tr.cloud')}</b>
        <span class="text-small text-[var(--ink-2)]">{t('wizard.tr.cloud_desc')}</span>
      </span>
    </button>

    {#if choice === 'cloud'}
      <div class="ml-9 flex flex-col gap-1.5" data-testid="wizard-tr-key-box">
        <div class="flex items-center gap-2">
          <label class="text-small text-[var(--ink-2)]" for="wiz-provider">{t('wizard.tr.provider')}</label>
          <SelectField
            id="wiz-provider"
            class="h-9 w-56"
            aria-label={t('wizard.tr.provider')}
            data-testid="wizard-provider"
            value={providerId}
            options={CLOUD_PROVIDERS.map((p) => ({ value: p.id, label: p.display }))}
            onchange={(e) => onProvider?.(e.currentTarget.value)}
          />
        </div>
        {#if showsEndpoint(provider)}
          <!-- OpenAI 兼容：地址与模型名常显、可改；默认值是 DeepSeek，开箱即用不变。 -->
          <label class="text-small text-[var(--ink-2)]" for="wiz-base-url">{t('settings.ai.base_url')}</label>
          <Input
            id="wiz-base-url"
            autocomplete="off"
            spellcheck={false}
            value={baseUrl}
            oninput={onText(onBaseUrl)}
            class="h-9 border-[var(--line-strong)] bg-[var(--surface)] text-body"
            data-testid="wizard-base-url"
          />
          <label class="text-small text-[var(--ink-2)]" for="wiz-model">{t('settings.ai.model')}</label>
          <Input
            id="wiz-model"
            autocomplete="off"
            spellcheck={false}
            value={model}
            oninput={onText(onModel)}
            class="h-9 border-[var(--line-strong)] bg-[var(--surface)] text-body"
            data-testid="wizard-model"
          />
          {#if fieldError}
            <span class="text-small" style="color: var(--bad)" role="alert" data-testid="wizard-field-error">{fieldError}</span>
          {/if}
        {/if}
        <div class="flex items-center gap-1">
          <label class="text-small text-[var(--ink-2)]" for="wiz-key">{t('wizard.tr.key_label')}</label>
          <HelpTip
            text={keyHost ? tf('wizard.tr.get_key_desc_host', { host: keyHost }) : t('wizard.tr.get_key_desc_generic')}
            label={t('wizard.tr.get_key')}
            testid="wizard-key-help"
          />
          {#if keyHost}
            <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onOpenSite} data-testid="wizard-key-site">{t('wizard.tr.get_key_open')}</Button>
            <span class="text-small text-[var(--ink-2)]">{keyHost}</span>
          {/if}
        </div>
        <Input
          id="wiz-key"
          type="password"
          autocomplete="off"
          spellcheck={false}
          placeholder={t('wizard.tr.key_ph')}
          value={keyValue}
          oninput={onInput}
          aria-invalid={ks.kind === 'fail' ? 'true' : undefined}
          class="h-9 border-[var(--line-strong)] bg-[var(--surface)] text-body"
          data-testid="wizard-key-input"
        />
        <div class="min-h-5 text-small" aria-live="polite" data-testid="wizard-key-status" data-key-state={ks.kind}>
          {#if ks.kind === 'empty' && keySaved}
            <span class="text-[var(--ink-2)]">{t('wizard.tr.key_saved')}</span>
          {:else if ks.kind === 'empty' || ks.kind === 'typing'}
            <span class="text-[var(--ink-2)]">{canVerify ? '' : t('wizard.tr.key_hint')}</span>
          {:else if ks.kind === 'busy'}
            <span class="text-[var(--ink-2)]">{t('wizard.tr.verifying')}</span>
          {:else if ks.kind === 'ok'}
            <span class="text-[var(--ink-2)]">{t('wizard.tr.verified')}</span>
          {:else if ks.kind === 'fail'}
            <span class="flex flex-wrap items-center gap-2">
              <span class="text-[var(--bad)]">{t(KEY_FAIL_KEY[ks.reason] as MessageKey)}</span>
              {#if onKeyRetry}
                <Button size="sm" variant="secondary" data-testid="wizard-key-retry" onclick={() => onKeyRetry?.()}>
                  {t('common.retry')}
                </Button>
              {/if}
            </span>
          {/if}
        </div>
      </div>
    {/if}

    <button
      type="button"
      role="radio"
      aria-checked={choice === 'local'}
      tabindex={selectedChoice === 'local' ? 0 : -1}
      class="opt {choice === 'local' ? 'on' : ''}"
      onclick={() => onChoose('local')}
      data-testid="wizard-tr-local"
    >
      <span class="rad" aria-hidden="true"></span>
      <span class="flex min-w-0 flex-col">
        <b class="text-title-sm">{t('wizard.tr.local')}</b>
        <span class="text-small text-[var(--ink-2)]">{t('wizard.tr.local_desc')}</span>
      </span>
    </button>

    {#if choice === 'local'}
      <div class="ml-9 flex flex-col gap-2" data-testid="wizard-tr-local-box">
        <div class="flex items-center gap-2">
          <label class="text-small text-[var(--ink-2)]" for="wiz-local-provider">{t('wizard.tr.provider')}</label>
          <SelectField
            id="wiz-local-provider"
            class="h-9 w-56"
            aria-label={t('wizard.tr.provider')}
            data-testid="wizard-local-provider"
            value={localProviderId}
            options={LOCAL_PROVIDERS.map((p) => ({ value: p.id, label: p.display }))}
            onchange={changeLocal}
          />
        </div>
        <div class="flex flex-col gap-1" data-testid="wizard-local-probe" data-state={localProbing ? 'probing' : (localProbe?.state ?? 'unknown')}>
          {#if localProbing}
            <p class="m-0 text-small text-[var(--ink-2)]" role="status" data-testid="wizard-local-probing">
              {t('wizard.tr.local.probing')}
            </p>
          {:else}
            <p class="m-0 text-body" role="status" data-testid="wizard-local-state">
              <strong>{localStateLine}</strong>
              {#if localProbe?.ready && localProbe.model}
                <span class="text-small text-[var(--ink-2)]"> · {tf('wizard.tr.local.current_model', { model: localProbe.model })}</span>
              {/if}
            </p>
            <div class="flex flex-wrap items-center gap-1">
              {#if localActionKey}
                <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onLocalAction} data-testid="wizard-local-action">{t(localActionKey as MessageKey)}</Button>
              {/if}
              {#if localProbe?.action !== 'wait'}
                <Button size="sm" variant="ghost" class="wizard-quiet" onclick={() => onLocalRecheck?.()} data-testid="wizard-local-recheck">
                  {t('wizard.tr.local.action.recheck')}
                </Button>
              {/if}
            </div>
            {#if guideOpen && localGuide}
              <p class="m-0 text-small text-[var(--ink-2)]" data-testid="wizard-local-guide">{t(localGuide as MessageKey)}</p>
            {/if}
          {/if}
        </div>
      </div>
    {/if}

    <button
      type="button"
      role="radio"
      aria-checked={choice === 'system_mt'}
      tabindex={selectedChoice === 'system_mt' ? 0 : -1}
      class="opt {choice === 'system_mt' ? 'on' : ''}"
      onclick={() => onChoose('system_mt')}
      data-testid="wizard-tr-system-mt"
    >
      <span class="rad" aria-hidden="true"></span>
      <span class="flex min-w-0 flex-col">
        <b class="text-title-sm">{t('wizard.tr.system_mt')}</b>
        <span class="text-small text-[var(--ink-2)]">{t('wizard.tr.system_mt_desc')}</span>
      </span>
    </button>

    {#if choice === 'system_mt'}
      <div class="ml-9 flex flex-col gap-1.5" data-testid="wizard-tr-sysmt-box">
        <p class="m-0 text-small text-[var(--ink-2)]" data-testid="wizard-sysmt-state" data-state={systemMtState}>
          {#if systemMtState === 'checking'}
            {t('settings.ai.sysmt.status.checking')}
          {:else if systemMtState === 'installed'}
            {t('settings.ai.sysmt.status.installed')}
          {:else if systemMtState === 'supported'}
            {systemMtOutcome === 'failed' ? t('settings.ai.sysmt.status.failed') : t('settings.ai.sysmt.status.supported')}
          {:else if systemMtState === 'unsupported'}
            {t('settings.ai.sysmt.status.unsupported')}
          {:else}
            {t('settings.ai.sysmt.status_failed')}
          {/if}
        </p>
        {#if systemMtState === 'supported'}
          <Button
            size="sm"
            class="w-fit"
            data-testid="wizard-sysmt-download"
            disabled={systemMtBusy}
            loading={systemMtBusy}
            onclick={() => onSystemMtPrepare?.()}>{t('settings.ai.sysmt.download')}</Button
          >
          <span class="text-small text-[var(--ink-2)]" data-testid="wizard-sysmt-note" data-waiting={systemMtBusy}
            >{systemMtBusy ? t('settings.ai.sysmt.waiting_note') : t('settings.ai.sysmt.download_note')}</span
          >
        {:else if systemMtState === 'unsupported'}
          <span class="text-small text-[var(--ink-2)]" data-testid="wizard-sysmt-unsupported">{t('settings.ai.sysmt.outcome.unsupported')}</span>
        {:else if systemMtState === 'error'}
          <Button size="sm" variant="secondary" class="w-fit" data-testid="wizard-sysmt-retry-status" onclick={() => onSystemMtRetry?.()}
            >{t('common.retry')}</Button
          >
        {/if}
        {#if systemMtDetail}
          <span class="text-small text-[var(--ink-2)]" data-testid="wizard-sysmt-directions">{systemMtDetail}</span>
        {/if}
        {#if systemMtOutcome}
          <span
            class="text-small"
            role="status"
            style:color={systemMtOutcome === 'unsupported' || systemMtOutcome === 'failed' ? 'var(--bad)' : 'var(--ink-2)'}
            data-testid="wizard-sysmt-outcome"
            data-outcome={systemMtOutcome}
          >{t(`settings.ai.sysmt.outcome.${systemMtOutcome}` as MessageKey)}</span>
        {/if}
        <span class="text-small text-[var(--ink-2)]">{t('wizard.tr.system_mt_hint')}</span>
      </div>
    {/if}

    <button
      type="button"
      role="radio"
      aria-checked={choice === 'realtime'}
      tabindex={selectedChoice === 'realtime' ? 0 : -1}
      class="opt {choice === 'realtime' ? 'on' : ''}"
      onclick={() => onChoose('realtime')}
      data-testid="wizard-tr-realtime"
    >
      <span class="rad" aria-hidden="true"></span>
      <span class="flex min-w-0 flex-col">
        <b class="text-title-sm">{t('wizard.tr.realtime')}</b>
        <span class="text-small text-[var(--ink-2)]">{t('wizard.tr.realtime_desc')}</span>
      </span>
    </button>

    {#if choice === 'realtime'}
      <div class="ml-9 flex flex-col gap-1.5" data-testid="wizard-tr-realtime-box">
        <div class="flex items-center gap-2">
          <label class="text-small text-[var(--ink-2)]" for="wiz-rt-provider">{t('wizard.tr.provider')}</label>
          <SelectField
            id="wiz-rt-provider"
            class="h-9 w-56"
            aria-label={t('wizard.tr.provider')}
            data-testid="wizard-rt-provider"
            value={realtime.provider}
            options={[
              { value: 'gemini', label: t('scheme.provider.gemini') },
              { value: 'doubao', label: t('scheme.provider.doubao') },
            ]}
            onchange={(e) => rtSet({ provider: e.currentTarget.value === 'doubao' ? 'doubao' : 'gemini' })}
          />
        </div>

        {#if realtime.provider === 'gemini'}
          <div class="flex items-center gap-2">
            <label class="text-small text-[var(--ink-2)]" for="wiz-rt-auth">{t('wizard.tr.realtime_auth')}</label>
            <SelectField
              id="wiz-rt-auth"
              class="h-9 w-56"
              aria-label={t('wizard.tr.realtime_auth')}
              data-testid="wizard-rt-auth"
              value={realtime.auth}
              options={[
                { value: 'adc', label: t('wizard.tr.realtime_auth_adc') },
                { value: 'api_key', label: t('wizard.tr.realtime_auth_key') },
              ]}
              onchange={(e) => rtSet({ auth: e.currentTarget.value === 'api_key' ? 'api_key' : 'adc' })}
            />
          </div>

          {#if realtime.auth === 'adc'}
            <div class="flex flex-wrap items-center gap-2 text-small" data-testid="wizard-rt-adc" data-state={realtime.adc}>
              <span style:color={realtime.adc === 'logged_in' ? 'var(--ink-2)' : 'var(--bad)'}>{t(rtAdcKey)}</span>
              {#if realtime.adc !== 'logged_in'}
                <Button size="sm" variant="secondary" data-testid="wizard-rt-recheck" onclick={() => onRealtimeRetry?.()}>
                  {t('settings.cloud.recheck')}
                </Button>
              {/if}
            </div>
            {#if realtime.adc !== 'logged_in'}
              <p class="m-0 text-small text-[var(--ink-2)]">{t('settings.cloud.auth.login_hint')}</p>
              <code class="w-fit select-all rounded-[var(--radius-sm)] border border-[var(--line-strong)] bg-[var(--surface-2)] px-2 py-0.5 text-small" data-testid="wizard-rt-adc-command"
                >{ADC_LOGIN_COMMAND}</code
              >
            {/if}
          {:else}
            <div class="flex items-center gap-2">
              <label class="text-small text-[var(--ink-2)]" for="wiz-rt-gemini-key">{t('settings.cloud.gemini_key')}</label>
              {#if rtSaved('geminiKey') && realtime.keys.geminiKey === ''}
                <span class="text-small text-[var(--ink-2)]" data-testid="wizard-rt-gemini-key-saved">{t('common.saved')}</span>
              {/if}
            </div>
            <Input
              id="wiz-rt-gemini-key"
              type="password"
              autocomplete="off"
              spellcheck={false}
              placeholder={rtSaved('geminiKey') ? t('wizard.tr.realtime_key_saved') : t('settings.ai.key.placeholder')}
              value={realtime.keys.geminiKey}
              oninput={onRtKey('geminiKey')}
              class="h-9 border-[var(--line-strong)] bg-[var(--surface)] text-body"
              data-testid="wizard-rt-gemini-key"
            />
          {/if}

          <div class="flex items-center gap-1">
            <label class="text-small text-[var(--ink-2)]" for="wiz-rt-project">{t('settings.cloud.project')}</label>
            <HelpTip
              text={t('wizard.tr.realtime_project_tip')}
              label={t('settings.cloud.project')}
              testid="wizard-rt-project-help"
            />
          </div>
          <Input
            id="wiz-rt-project"
            autocomplete="off"
            spellcheck={false}
            placeholder={t('wizard.tr.realtime_project_ph')}
            value={realtime.project}
            oninput={onText((v) => rtSet({ project: v }))}
            class="h-9 border-[var(--line-strong)] bg-[var(--surface)] text-body"
            data-testid="wizard-rt-project"
          />
        {:else}
          <div class="flex items-center gap-2">
            <label class="text-small text-[var(--ink-2)]" for="wiz-rt-doubao-key">{t('settings.cloud.doubao_key')}</label>
            {#if rtSaved('doubaoApiKey') && realtime.keys.doubaoApiKey === ''}
              <span class="text-small text-[var(--ink-2)]" data-testid="wizard-rt-doubao-key-saved">{t('common.saved')}</span>
            {/if}
          </div>
          <Input
            id="wiz-rt-doubao-key"
            type="password"
            autocomplete="off"
            spellcheck={false}
            placeholder={rtSaved('doubaoApiKey') ? t('wizard.tr.realtime_key_saved') : t('settings.ai.key.placeholder')}
            value={realtime.keys.doubaoApiKey}
            oninput={onRtKey('doubaoApiKey')}
            class="h-9 border-[var(--line-strong)] bg-[var(--surface)] text-body"
            data-testid="wizard-rt-doubao-key"
          />
          <div class="flex items-center gap-2">
            <label class="text-small text-[var(--ink-2)]" for="wiz-rt-doubao-appkey">{t('settings.cloud.doubao_appkey')}</label>
            {#if rtSaved('doubaoAppKey') && realtime.keys.doubaoAppKey === ''}
              <span class="text-small text-[var(--ink-2)]" data-testid="wizard-rt-doubao-appkey-saved">{t('common.saved')}</span>
            {/if}
          </div>
          <Input
            id="wiz-rt-doubao-appkey"
            type="password"
            autocomplete="off"
            spellcheck={false}
            placeholder={rtSaved('doubaoAppKey') ? t('wizard.tr.realtime_key_saved') : t('settings.ai.key.placeholder')}
            value={realtime.keys.doubaoAppKey}
            oninput={onRtKey('doubaoAppKey')}
            class="h-9 border-[var(--line-strong)] bg-[var(--surface)] text-body"
            data-testid="wizard-rt-doubao-appkey"
          />
          <div class="flex items-center gap-2">
            <label class="text-small text-[var(--ink-2)]" for="wiz-rt-doubao-accesskey">{t('settings.cloud.doubao_accesskey')}</label>
            {#if rtSaved('doubaoAccessKey') && realtime.keys.doubaoAccessKey === ''}
              <span class="text-small text-[var(--ink-2)]" data-testid="wizard-rt-doubao-accesskey-saved">{t('common.saved')}</span>
            {/if}
          </div>
          <Input
            id="wiz-rt-doubao-accesskey"
            type="password"
            autocomplete="off"
            spellcheck={false}
            placeholder={rtSaved('doubaoAccessKey') ? t('wizard.tr.realtime_key_saved') : t('settings.ai.key.placeholder')}
            value={realtime.keys.doubaoAccessKey}
            oninput={onRtKey('doubaoAccessKey')}
            class="h-9 border-[var(--line-strong)] bg-[var(--surface)] text-body"
            data-testid="wizard-rt-doubao-accesskey"
          />
        {/if}

        <span class="text-small text-[var(--ink-2)]">{t('wizard.tr.realtime_key_note')}</span>
        {#if !realtime.consent}
          <ConsentCard
            provider={realtime.provider}
            testid="wizard-rt-consent"
            showClone={realtime.provider === 'doubao' && realtime.clones}
            onConfirm={() => onRealtimeConfirm?.()}
            onCancel={() => onRealtimeDecline?.()}
          />
        {/if}
        {#if rtHintKey}
          <span class="text-small" style:color="var(--ink-2)" data-testid="wizard-rt-hint">{t(rtHintKey)}</span>
        {/if}
      </div>
    {/if}
  </div>

  <p class="m-0 text-small text-[var(--ink-2)]" data-testid="wizard-current-translate">{currentLine}</p>
</section>

<style>
  .opt {
    display: flex;
    align-items: flex-start;
    gap: 12px;
    width: 100%;
    padding: 12px 14px;
    text-align: left;
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    color: var(--ink);
    cursor: pointer;
    transition:
      background-color var(--dur) var(--ease),
      border-color var(--dur) var(--ease);
  }
  .opt:hover {
    background: var(--surface-2);
    border-color: var(--line-strong);
  }
  .opt:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  /* 选中只在底色叠白，不引入彩色（令牌 §2.4）。 */
  .opt.on,
  .opt.on:hover {
    border-color: var(--line-strong);
    background: var(--accent-soft);
  }
  .rad {
    flex: none;
    width: 16px;
    height: 16px;
    margin-top: 3px;
    border: 2px solid var(--line-strong);
    border-radius: 50%;
    transition:
      border-color var(--dur) var(--ease),
      background-color var(--dur) var(--ease);
  }
  .opt.on .rad {
    border-color: var(--ink);
    background: radial-gradient(var(--ink) 45%, transparent 50%);
  }
</style>
