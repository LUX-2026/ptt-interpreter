<script lang="ts">
  import { tick } from 'svelte';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import SelectField from '$lib/components/SelectField.svelte';
  import Button from '$lib/components/Button.svelte';
  import Settings2 from '@lucide/svelte/icons/settings-2';
  import { LANG_OPTIONS, langEnabled } from '../languages';
  import { getPath, getString } from '../logic';
  import { realAiServices } from '../ai/services';
  import type { AiServices } from '../ai/types';
  import type { ConfigView, LangOption, PatchFn } from '../types';
  import type { CloudStatusDto } from '$lib/bindings';
  import { realTranslateRouteServices, type TranslateRouteServices } from './translateRoute';
  import SettingRow from '../SettingRow.svelte';
  import SettingsGroupSection from './SettingsGroupSection.svelte';
  import MethodSelect from './MethodSelect.svelte';
  import { useSaveStates } from '../saveState.svelte';
  import { sessionLock } from '../lock';
  import type { Direction } from '$lib/link/scheme';
  import { peerDisplay, peerLangCode, peerLangPatch, swapLangPatch } from '$lib/lang/swap';
  import { cloudStatusKnown } from '$lib/link/readiness';
  import {
    cloudConfigured,
    cloudDraft,
    localDraft,
    localMethodState,
    localSavePatch,
    methodOf,
    selectMethodPatch,
    textConfigured,
    textDraft,
    textSavePatch,
    cloudSavePatch,
    type CloudConfigDraft,
    type LocalConfigDraft,
    type TextConfigDraft,
    type TranslateMethod,
  } from './translateSettings';
  import type { SystemMtStatusDto } from '../ai/types';
  import LocalConfigDialog from '../dialogs/LocalConfigDialog.svelte';
  import CloudTextConfigDialog from '../dialogs/CloudTextConfigDialog.svelte';
  import CloudS2SDialog from '../dialogs/CloudS2SDialog.svelte';

  // 组一「语言与翻译」（主窗口 §4.3，票 09 改版）：
  // - 语言对（我说 / 对方说 / 对调）不变；
  // - 翻译方式只剩两行三选一切换 + 三个全局配置按钮；听和说各自选，切换只写本方向的 scheme；
  // - 三种方式各一份全局配置，弹框内只改草稿，保存才一次写入；取消 / Esc / 点遮罩不写任何键。
  let {
    view,
    ready,
    patch,
    languages = [],
    services = realAiServices,
    routeServices = realTranslateRouteServices,
    sessionRunning = false,
    cloudStatus = null,
    onRecheckCloud,
    section = null,
  }: {
    view: ConfigView | null;
    ready: boolean;
    patch: PatchFn;
    languages?: LangOption[];
    services?: AiServices;
    routeServices?: TranslateRouteServices;
    sessionRunning?: boolean;
    cloudStatus?: CloudStatusDto | null;
    /** 云端配置保存后重查 `cloud_status`，让状态点与切换可用性即时刷新。 */
    onRecheckCloud?: () => void | Promise<void>;
    /** 默认页锚点（票 19 PACK 深链）：`lang-pack` = 打开纯本地弹框并定位语言包行。 */
    section?: string | null;
  } = $props();

  const disabled = $derived(!ready);
  const saves = useSaveStates();
  // 票 10 起 `link.*` 已热切：会话进行中方式行照常可切，只多一行「切换在下一句生效」说明。
  const interactive = $derived(ready);
  const list = $derived(languages.length > 0 ? languages : LANG_OPTIONS);

  const METHOD_LABEL: Record<TranslateMethod, MessageKey> = {
    local: 'settings.v3.method.local',
    text: 'settings.v3.method.text',
    cloud: 'settings.v3.method.s2s',
  };
  const CONFIG_LABEL: Record<TranslateMethod, MessageKey> = {
    local: 'settings.v3.config.local',
    text: 'settings.v3.config.text',
    cloud: 'settings.v3.config.cloud',
  };
  const CONFIG_ORDER: readonly TranslateMethod[] = ['local', 'text', 'cloud'];

  // 票 13：cloud_status 没读到 / 读失败 = unknown，不等于「未配置」，更不等于可用。
  const cloudUnknown = $derived(!cloudStatusKnown(cloudStatus));
  // P2-5：纯本地主后端为空 = 运行时会落到系统翻译，按语言包状态判可用性；没读到 = unknown（不冒充未配置）。
  let sysmt = $state<SystemMtStatusDto | null>(null);
  let sysmtSeq = 0;
  async function loadSysmt(): Promise<void> {
    if (getString(view, 'llm.local.primary') !== '') return;
    const my = ++sysmtSeq;
    try {
      const st = await services.systemMtStatus();
      if (my === sysmtSeq) sysmt = st;
    } catch {
      if (my === sysmtSeq) sysmt = null;
    }
  }
  const localState = $derived(localMethodState(view, sysmt === null ? null : sysmt.state === 'installed'));
  const configured = $derived({
    // unknown 不当作未配置：不误禁用默认可用路径（读不到 ≠ 不能用）。
    local: localState !== 'unconfigured',
    text: textConfigured(view),
    cloud: cloudConfigured(view, cloudStatus),
  });
  /** 云端方式的状态点三态：unknown 与「未配置」在文案与视觉上必须可区分。 */
  const cloudDot = $derived(cloudUnknown ? 'unknown' : configured.cloud ? 'configured' : 'unconfigured');
  const dotState = (m: TranslateMethod): string =>
    m === 'local' ? localState : m === 'cloud' ? cloudDot : configured.text ? 'configured' : 'unconfigured';
  /** P2-18：形状也承载状态——实心 = 已配置，空心 = 未配置，斜线 = 无法确认（不只靠颜色）。 */
  const dotShape = (state: string): string => (state === 'configured' ? 'filled' : state === 'unknown' ? 'slash' : 'hollow');
  const dotLabel = (m: TranslateMethod): MessageKey =>
    dotState(m) === 'unknown'
      ? 'settings.v3.config.unknown'
      : dotState(m) === 'configured'
        ? 'settings.v3.config.configured'
        : 'settings.v3.config.unconfigured';
  const methodOptions = $derived(
    CONFIG_ORDER.map((m) => ({
      value: m,
      label: t(METHOD_LABEL[m]),
      disabled: !interactive || !configured[m],
    })),
  );
  const listenMethod = $derived(methodOf(view, 'listen'));
  const speakMethod = $derived(methodOf(view, 'speak'));
  const lock = $derived(sessionLock(sessionRunning));
  /** 弹框保存写到的键都属于会话中不重建的链路类（llm.*）；link.* 云端配置照常可存。 */
  const localLocked = $derived(lock.locked('llm.local.primary'));
  const textLocked = $derived(lock.locked('llm.tasks.translate.primary'));

  let hint = $state<string | null>(null);

  // 系统翻译语言包状态只在「纯本地主后端为空」时需要（决定状态点是与否）；回窗后重读，不沿用旧值。
  $effect(() => {
    const primary = getString(view, 'llm.local.primary');
    void pair;
    if (primary !== '') {
      sysmt = null;
      return;
    }
    void loadSysmt();
    const onFocus = () => void loadSysmt();
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  });

  // 票 19 PACK：`settings?section=lang-pack` = 打开纯本地配置并定位语言包行；
  // 同一次进入只处理一次，用户手动关掉后不再强弹。
  let packSeen = '';
  $effect(() => {
    const id = section;
    if (id !== 'lang-pack' || !ready) return;
    if (packSeen === id) return;
    packSeen = id;
    localError = null;
    localOpen = true;
    void (async () => {
      await tick();
      await tick();
      const el = document.getElementById('set-lang-sysmt-anchor');
      if (!el) return;
      el.scrollIntoView?.({ block: 'center' });
      el.classList.add('settings-section-hl');
      setTimeout(() => el.classList.remove('settings-section-hl'), 1200);
    })();
  });

  function noteDisabled(method: TranslateMethod): void {
    if (!ready) {
      hint = t('common.not_ready');
      return;
    }
    if (method === 'cloud' && cloudUnknown) {
      hint = t('scheme.cloud.unknown');
      return;
    }
    hint = tf('settings.v3.methods.need_config', { name: t(CONFIG_LABEL[method]) });
  }

  async function chooseMethod(direction: Direction, next: TranslateMethod): Promise<void> {
    const current = direction === 'listen' ? listenMethod : speakMethod;
    if (next === current) return;
    if (!interactive) {
      noteDisabled(next);
      return;
    }
    if (!configured[next]) {
      noteDisabled(next);
      return;
    }
    hint = null;
    const p = selectMethodPatch(direction, next);
    const rowId = direction === 'listen' ? 'set-lang-method-listen' : 'set-lang-method-speak';
    await patch(p.path, p.value, rowId);
  }

  // ---- 语言对 ----
  const mine = $derived(getString(view, 'lang.mine', 'zh'));
  const peerBase = $derived(getString(view, 'lang.peer', 'en'));
  // 自动识别只认 per_sentence；旧配置里的 peer='auto' 也按自动识别显示，下一次写入归回真实语言码。
  const peerAuto = $derived(getPath(view, 'lang.per_sentence') === true || peerBase === 'auto');
  const peerValue = $derived(peerDisplay(peerAuto, peerBase));
  const pair = $derived(`${mine}>${peerLangCode(peerBase)}`);

  function options(): { value: string; label: string; disabled?: boolean }[] {
    return list.map((l) => ({
      value: l.code,
      label: langEnabled(l) ? l.name : tf('settings.lang.unverified', { lang: l.name }),
      disabled: !langEnabled(l),
    }));
  }
  const peerOptions = $derived([{ value: 'auto', label: t('settings.v3.value.auto') }, ...options()]);

  async function changePeer(e: Event) {
    const value = e.currentTarget instanceof HTMLSelectElement ? e.currentTarget.value : '';
    await patch('lang', peerLangPatch(value, peerBase).lang, 'set-lang-peer');
  }

  async function swap() {
    await patch('lang', swapLangPatch(mine, peerBase).lang, 'set-lang-swap');
  }

  // ---- 三个配置弹框（全局一套，听说共用） ----
  let localOpen = $state(false);
  let textOpen = $state(false);
  let cloudOpen = $state(false);
  let localSaving = $state(false);
  let textSaving = $state(false);
  let cloudSaving = $state(false);
  let localError = $state<string | null>(null);
  let textError = $state<string | null>(null);
  let cloudError = $state<string | null>(null);

  const localInit = $derived(localDraft(view));
  const textInit = $derived(textDraft(view));
  const cloudInit = $derived(cloudDraft(view));

  function openConfig(which: TranslateMethod): void {
    if (disabled) return;
    hint = null;
    if (which === 'local') {
      localError = null;
      localOpen = true;
    } else if (which === 'text') {
      textError = null;
      textOpen = true;
    } else {
      cloudError = null;
      cloudOpen = true;
    }
  }

  function failReason(rowId: string): string {
    return saves?.map[rowId]?.reason ?? t('common.not_ready');
  }

  async function saveLocal(draft: LocalConfigDraft): Promise<void> {
    if (localSaving) return;
    // P2-15：保存路径统一走会话锁——llm.* 本场不会重建，会中保存不得绕过后端承诺。
    if (localLocked) {
      localError = t('settings.lock.next_time');
      return;
    }
    localSaving = true;
    localError = null;
    try {
      const p = localSavePatch(draft);
      const rowId = 'set-lang-config-local';
      const ok = await patch(p.path, p.value, rowId);
      if (ok === false) {
        localError = failReason(rowId);
        return;
      }
      localOpen = false;
    } catch {
      localError = t('common.not_ready');
    } finally {
      localSaving = false;
    }
  }

  async function saveText(draft: TextConfigDraft): Promise<void> {
    if (textSaving) return;
    if (textLocked) {
      textError = t('settings.lock.next_time');
      return;
    }
    textSaving = true;
    textError = null;
    try {
      const p = textSavePatch(view, draft);
      const rowId = 'set-lang-config-text';
      const ok = await patch(p.path, p.value, rowId);
      if (ok === false) {
        textError = failReason(rowId);
        return;
      }
      textOpen = false;
    } catch {
      textError = t('common.not_ready');
    } finally {
      textSaving = false;
    }
  }

  async function saveCloud(draft: CloudConfigDraft): Promise<void> {
    if (cloudSaving) return;
    cloudSaving = true;
    cloudError = null;
    try {
      const p = cloudSavePatch(draft);
      const rowId = 'set-lang-config-cloud';
      const ok = await patch(p.path, p.value, rowId);
      if (ok === false) {
        cloudError = failReason(rowId);
        return;
      }
      cloudOpen = false;
      void onRecheckCloud?.();
    } catch {
      cloudError = t('common.not_ready');
    } finally {
      cloudSaving = false;
    }
  }
</script>

<SettingsGroupSection title={t('settings.v3.group.language')} testid="settings-group-language">
  <SettingRow title={t('settings.v3.row.mine')} testid="set-lang-mine" path="lang.mine" applies="next">
    <SelectField
      class="w-40"
      aria-label={t('settings.v3.row.mine')}
      data-testid="set-lang-mine-select"
      {disabled}
      value={mine}
      options={options()}
      onchange={(e) => void patch('lang.mine', e.currentTarget.value, 'set-lang-mine')}
    />
  </SettingRow>

  <SettingRow title={t('settings.v3.row.peer')} testid="set-lang-peer" path="lang.peer,lang.per_sentence" applies="next">
    <SelectField
      class="w-40"
      aria-label={t('settings.v3.row.peer')}
      data-testid="set-lang-peer-select"
      {disabled}
      value={peerValue}
      options={peerOptions}
      onchange={(e) => void changePeer(e)}
    />
  </SettingRow>

  <SettingRow title={t('settings.v3.row.swap')} testid="set-lang-swap">
    <Button size="sm" variant="secondary" data-testid="set-lang-swap-btn" {disabled} onclick={swap}>{t('settings.v3.row.swap')}</Button>
  </SettingRow>

  <div class="border-t border-[var(--line)] pt-3" data-testid="set-lang-methods">
    <h3 class="m-0 text-title-sm font-medium">{t('settings.v3.methods.title')}</h3>
    <p class="m-0 mt-1 mb-2 text-small" style="color: var(--ink-2)" data-testid="set-lang-methods-note">
      {t('settings.v3.methods.note')}
    </p>
    {#if sessionRunning}
      <p class="m-0 mb-2 text-small" style="color: var(--ink-2)" role="status" data-testid="set-lang-methods-lock">
        {t('settings.lock.hot_switch')}
      </p>
    {/if}
    {#if view !== null && cloudUnknown}
      <!-- 票 13：读不到 ≠ 未配置；云端方式先不可选，给同一句 unknown + 重试，恢复后回真实态。 -->
      <p class="m-0 mb-2 text-small" style="color: var(--ink-2)" role="status" data-testid="set-lang-cloud-unknown">
        <span>{t('scheme.cloud.unknown')}</span>
        {#if onRecheckCloud}
          <button type="button" class="cloud-retry" data-testid="set-lang-cloud-retry" onclick={() => void onRecheckCloud?.()}>
            {t('common.retry')}
          </button>
        {/if}
      </p>
    {/if}

    <!-- 票 10：link.* 热切，保存后立即按新 scheme 重建对应链路；会话中切换在下一句生效。 -->
    <SettingRow title={t('settings.v3.methods.listen')} testid="set-lang-method-listen" path="link.listen.scheme" applies="next">
      {#snippet descriptionSnippet()}
        {#if view !== null && dotState(listenMethod) === 'unconfigured'}
          <!-- P2-16/17：文字用 ink-2，警告语义交给行首状态点；文案补对象，和上方 cloud unknown 行区分。 -->
          <span class="unconfigured-note" data-testid="set-lang-method-listen-warning">
            <span class="warn-dot" aria-hidden="true" data-testid="set-lang-method-listen-warning-dot"></span>
            {tf('settings.v3.methods.current_unconfigured_named', { name: t(METHOD_LABEL[listenMethod]) })}
          </span>
        {/if}
      {/snippet}
      <MethodSelect
        label={t('settings.v3.methods.listen')}
        options={methodOptions}
        value={listenMethod}
        onchange={(v) => void chooseMethod('listen', v)}
        ondisabled={noteDisabled}
      />
    </SettingRow>

    <SettingRow title={t('settings.v3.methods.speak')} testid="set-lang-method-speak" path="link.speak.scheme" applies="next">
      {#snippet descriptionSnippet()}
        {#if view !== null && dotState(speakMethod) === 'unconfigured'}
          <span class="unconfigured-note" data-testid="set-lang-method-speak-warning">
            <span class="warn-dot" aria-hidden="true" data-testid="set-lang-method-speak-warning-dot"></span>
            {tf('settings.v3.methods.current_unconfigured_named', { name: t(METHOD_LABEL[speakMethod]) })}
          </span>
        {/if}
      {/snippet}
      <MethodSelect
        label={t('settings.v3.methods.speak')}
        options={methodOptions}
        value={speakMethod}
        onchange={(v) => void chooseMethod('speak', v)}
        ondisabled={noteDisabled}
      />
    </SettingRow>

    <div class="configs" data-testid="set-lang-configs">
      {#each CONFIG_ORDER as m (m)}
        <button
          type="button"
          class="config-btn"
          data-testid={`set-lang-config-${m}`}
          aria-label={`${t(CONFIG_LABEL[m])} · ${t(dotLabel(m))}`}
          disabled={disabled}
          onclick={() => openConfig(m)}
        >
          <Settings2 size={15} aria-hidden="true" />
          <span class="config-name">{t(CONFIG_LABEL[m])}</span>
          <span
            class="dot"
            class:on={dotState(m) === 'configured'}
            class:unknown={dotState(m) === 'unknown'}
            role="img"
            aria-label={t(dotLabel(m))}
            data-testid={`set-lang-config-${m}-dot`}
            data-configured={dotState(m) === 'configured' ? 'true' : dotState(m) === 'unknown' ? 'unknown' : 'false'}
            data-shape={dotShape(dotState(m))}
          ></span>
        </button>
      {/each}
    </div>

    {#if hint}
      <p class="m-0 mt-2 text-small" style="color: var(--ink-2)" role="status" data-testid="set-lang-method-hint">
        {hint}
      </p>
    {/if}
  </div>
</SettingsGroupSection>

<LocalConfigDialog
  bind:open={localOpen}
  initial={localInit}
  view={view}
  {services}
  langPair={pair}
  saving={localSaving}
  saveError={localError}
  locked={localLocked}
  onsave={saveLocal}
  onclose={() => (localError = null)}
/>
<CloudTextConfigDialog
  bind:open={textOpen}
  initial={textInit}
  view={view}
  {services}
  {routeServices}
  saving={textSaving}
  saveError={textError}
  locked={textLocked}
  onsave={saveText}
  onclose={() => (textError = null)}
/>
<CloudS2SDialog
  bind:open={cloudOpen}
  initial={cloudInit}
  view={view}
  status={cloudStatus}
  saving={cloudSaving}
  saveError={cloudError}
  locked={false}
  onRecheck={onRecheckCloud}
  onsave={saveCloud}
  onclose={() => (cloudError = null)}
/>

<style>
  .configs {
    display: grid;
    gap: 8px;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    padding-top: 4px;
  }
  @media (max-width: 560px) {
    .configs {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .config-btn {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    min-height: 34px;
    padding: 0 10px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: var(--surface-2);
    color: var(--ink);
    font: inherit;
    font-size: var(--fs-small, 12px);
    text-align: left;
    cursor: pointer;
  }
  .config-btn:hover:not(:disabled) {
    background: var(--surface);
    border-color: var(--accent);
  }
  .config-btn:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .config-btn:disabled {
    color: var(--ink-3);
    cursor: not-allowed;
  }
  .config-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .cloud-retry {
    /* P2-19：行内文字按钮的命中区不小于 28×28，不靠视觉放大。 */
    display: inline-flex;
    align-items: center;
    min-height: 28px;
    margin-left: 6px;
    padding: 0 6px;
    border: 0;
    border-radius: var(--radius-sm, 4px);
    background: transparent;
    color: var(--accent);
    font: inherit;
    font-size: var(--fs-small, 12px);
    cursor: pointer;
  }
  .cloud-retry:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  /* 行内「当前方式还没配置」：文字用正文色，警告语义由行首小点承担（P2-16/17）。 */
  .unconfigured-note {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--ink-2);
  }
  .warn-dot {
    flex: none;
    width: 6px;
    height: 6px;
    border-radius: 2px;
    background: var(--state-warn);
  }
  /* 状态点只表示「已配置 / 未配置 / 暂时无法确认」，不承担按钮可用性（无论状态都可点进去改）。
     P2-18：6px 方形（圆角 2px），实心 / 空心 / 斜线三种形状各自可辨，不只靠颜色。 */
  .dot {
    flex: none;
    width: 6px;
    height: 6px;
    margin-left: auto;
    border-radius: 2px;
    background: transparent;
    box-shadow: inset 0 0 0 1px var(--ink-3);
  }
  .dot.on {
    background: var(--ok);
    box-shadow: none;
  }
  /* 票 13 / P2-18：unknown = 空心 + 斜线，和空心「未配置」、实心「已配置」都能区分。 */
  .dot.unknown {
    background: linear-gradient(
      135deg,
      transparent 42%,
      var(--ink-3) 42%,
      var(--ink-3) 58%,
      transparent 58%
    );
    box-shadow: inset 0 0 0 1px var(--ink-3);
  }
</style>
