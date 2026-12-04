<script lang="ts">
  import { tick } from 'svelte';
  import { t } from '$lib/i18n';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import type { QuickController } from '$lib/quick/controller.svelte';
  import type { SettingsTab } from '$lib/quick/navigation';
  import { friendlyError } from './logic';
  import { isReadOnlyWriteError, readOnlyWriteMessage } from '$lib/read-only';
  import { SaveStates, provideSaveStates } from './saveState.svelte';
  import type { ConfigView, LangOption } from './types';
  import SubtitleTab from './tabs/subtitle/SubtitleTab.svelte';
  import KeysTab from './tabs/keys/KeysTab.svelte';
  import LocalServiceSection from './tabs/adv/LocalServiceSection.svelte';
  import SessionMemorySection from './tabs/adv/SessionMemorySection.svelte';
  import GeneralSection from './tabs/adv/GeneralSection.svelte';
  import Fold from './tabs/Fold.svelte';
  import CloudGroup from './page/CloudGroup.svelte';
  import SettingsPage from './page/SettingsPage.svelte';
  import SettingsSearch from './page/SettingsSearch.svelte';
  import { getPath } from './logic';
  import { configKnown } from '$lib/link/readiness';
  import { asProvider, anyCloudScheme, cloudConsent, type Provider } from '$lib/link/scheme';
  import { speakModeBlockedByVmic } from '$lib/speak/vmic';

  // 设置外壳（票 31 / 票 16 / 票 24，主窗口 §4.2 / §4.6.6）：
  // `#/settings` 是**单页三组**（语言与翻译 / 说话方式 / 更多），纵向排列、滚动即到；
  // `#/settings/adv` 是**内部页六分区**（云端实时 / 本机服务 / 会话记忆 / 字幕与识别 / 快捷键 / 通用），没有标签条；
  // 云端、本机服务、会话记忆默认折叠（重的探测只在展开后挂载），字幕与识别 / 快捷键 / 通用默认展开。
  // 页标题与「返回设置」由主窗口给（与其它二级页同一形态）。
  // 旧 6 标签外壳已删除：快捷键与字幕直接复用原标签内容，云端分区复用 CloudGroup。
  // 所有改动即存：控件经 patch（set_config），失败回滚并给一句白话（不 Toast）。
  let {
    config = null,
    languages = [],
    onPatch,
    onSpeakMode,
    controller = undefined,
    tab = null,
    section = null,
    onNavigate = undefined,
    sessionRunning = false,
    cloudStatus = null,
    onRecheckCloud = undefined,
    onConfig = undefined,
    configState = 'ready',
    onRetryConfig = undefined,
  }: {
    /** `get_config` 的结果；null 配合 `configState` 按 unknown 处理（不铺缺省值）。 */
    config?: ConfigView | null;
    languages?: LangOption[];
    /** 写单个配置键（set_config）；可返回新的完整配置。 */
    onPatch?: (path: string, value: unknown, rowId?: string) => Promise<ConfigView | void>;
    /** 发言方式三态（N-1164）：走 `speak_mode_set`（含虚拟麦前置门与旧 trigger 归一），返回新配置。 */
    onSpeakMode?: (mode: 'off' | 'hold' | 'auto') => Promise<ConfigView | void>;
    /** 快捷键 / 字幕外观分区里的快捷操作（字幕找回）。 */
    controller?: QuickController;
    /** 当前设置页：null = 默认单页；`adv` = 高级设置内部页。 */
    tab?: SettingsTab | null;
    /** 当前分区锚点（来自路由）：滚到该分区并高亮 1.2 秒；不存在则停在页顶。 */
    section?: string | null;
    /** 二级页 / 分区跳转：由上层写路由。 */
    onNavigate?: (route: string) => void;
    /** 会话进行中（票 08）：链路类设置在设置页锁定并显示「下次开始生效」。 */
    sessionRunning?: boolean;
    /** `cloud_status`（票 05 只读命令）：云端认证状态。 */
    cloudStatus?: import('$lib/bindings').CloudStatusDto | null;
    /** 重新检查 ADC / 云端配置（不联网）。 */
    onRecheckCloud?: () => void;
    /** 导入 / 恢复推荐成功后把新配置交回上层（主窗口持有 settingsConfig）。 */
    onConfig?: (config: ConfigView) => void;
    /** 票 13：`get_config` 读取态；不是 ready 时整页不按默认值 / 旧值渲染。 */
    configState?: 'loading' | 'ready' | 'failed';
    /** 票 13：读不到配置时的重试入口。 */
    onRetryConfig?: () => void;
  } = $props();

  // 本地视图：优先显示回调返回的新配置，父级换了 config 则以父级为准。
  let view = $derived<ConfigView | null>(config);
  let message = $state<string | null>(null);
  // 票 13：只有「读到真值」才算 ready；null / 读失败都按 unknown 显示统一状态，不铺缺省值。
  const ready = $derived(configKnown(view) && configState === 'ready');

  // 搜索命中「只在豆包/Gemini 下渲染」的项时先切服务商（默认页搜索共用同一个搜索组件）。
  const provider = $derived(asProvider(getPath(view, 'link.cloud.provider')));
  const anyCloud = $derived(anyCloudScheme(view));
  const consent = $derived(cloudConsent(view));
  /** 待确认的服务商切换（首次告知闸门）：确认前不写 provider。 */
  let pendingProvider = $state<Provider | null>(null);

  /**
   * 请求切服务商（设置页下拉与搜索共用）：任一方向已选云端时，换到未同意的服务商先出告知卡。
   * 返回 false = 被闸门拦下（调用方回退下拉 / 中止搜索定位）。
   */
  async function requestProvider(p: Provider): Promise<boolean> {
    if (p === provider) return true;
    if (anyCloud && !consent[p]) {
      pendingProvider = p;
      return false;
    }
    pendingProvider = null;
    return patch('link.cloud.provider', p, 'set-cloud-provider');
  }

  /** 告知确认：先记账，再换服务商（顺序固定，避免「换了 provider 但未同意」的中间态）。 */
  async function confirmProviderSwitch(): Promise<void> {
    const p = pendingProvider;
    if (!p) return;
    pendingProvider = null;
    const ok = await patch(`link.cloud.consent.${p}`, true, 'set-cloud-provider');
    if (ok) await patch('link.cloud.provider', p, 'set-cloud-provider');
  }

  function cancelProviderSwitch(): void {
    pendingProvider = null;
  }

  // 行内保存状态（03 §0.4）：成功「已保存 ✓」，失败「没保存上：原因 [重试]」且控件回滚到保存前的值
  const saves = new SaveStates();
  provideSaveStates(saves);

  // 发言方式（N-1164）：切到「一直说」被虚拟麦前置门拦下时，返回的配置仍是原模式——就地说明原因。
  let speakModeBlocked = $state(false);

  /** 一条保存动作：包上保存状态与失败回滚（patch 与发言方式三态共用）。 */
  async function runSave(attempt: () => Promise<void>, rowId?: string): Promise<boolean> {
    message = null;
    // 只读下写配置被后端拒绝（detail=config_read_only）：给与顶部横幅同一条原因，不静默、不显示泛化错误。
    const reason = (e: unknown) => (isReadOnlyWriteError(e) ? readOnlyWriteMessage() : friendlyError(e, t('common.not_ready')));
    try {
      await saves.run(attempt, reason, rowId);
      return true;
    } catch (e) {
      // 回滚：重设一份等值视图，让以 view 为真源的控件回到保存前的值
      if (view) view = { ...view };
      message = reason(e);
      return false;
    }
  }

  async function patch(path: string, value: unknown, rowId?: string): Promise<boolean> {
    if (!onPatch) {
      message = t('common.not_ready');
      return false;
    }
    return runSave(async () => {
      // 只在有行 id 时带第三个参数，旧调用方（两参数）的断言保持原样
      const r = rowId === undefined ? await onPatch(path, value) : await onPatch(path, value, rowId);
      if (r) view = r;
    }, rowId);
  }

  /** 导入 / 恢复推荐成功后接管新配置：本页立即刷新，主窗口同步 settingsConfig。 */
  function acceptConfig(c: ConfigView): void {
    view = c;
    onConfig?.(c);
  }

  /** 发言方式三态：优先 `speak_mode_set`，接线前退回 `set_config('speak.mode')`。 */
  async function setSpeakMode(mode: 'off' | 'hold' | 'auto', rowId = 'set-speak-mode'): Promise<boolean> {
    if (!onSpeakMode) return patch('speak.mode', mode, rowId);
    speakModeBlocked = false;
    return runSave(async () => {
      const r = await onSpeakMode(mode);
      if (r) view = r;
      const actual = (view?.speak as { mode?: unknown } | undefined)?.mode;
      // 只认后端回报的 auto；其它（含读不到）都表示这次没有切过去（虚拟麦前置门）。
      speakModeBlocked = speakModeBlockedByVmic(mode, actual === 'auto' ? 'auto' : 'off');
    }, rowId);
  }

  // 分区深链：切到分区后滚到锚点并高亮 1.2 秒（03 §0.1 深链；不存在的锚点不做任何事）
  $effect(() => {
    const id = section;
    void tab;
    if (!id) return;
    void tick().then(() => {
      const el = document.getElementById(`sec-${id}`);
      if (!el) return;
      el.scrollIntoView?.({ block: 'start' });
      el.classList.add('settings-section-hl');
      setTimeout(() => el.classList.remove('settings-section-hl'), 1200);
    });
  });
</script>

<div class="flex flex-col gap-4" data-testid="settings-shell">
  {#if !ready}
    <!-- 票 13：读不到配置 = unknown；不渲染三组默认值，只给同一句事实 + 重试。 -->
    <Alert
      tone={configState === 'failed' ? 'warn' : 'info'}
      role="status"
      data-testid={configState === 'failed' ? 'settings-load-failed' : 'settings-notready'}
    >
      {t('config.read_unknown')}
      {#snippet actions()}
        {#if onRetryConfig}
          <Button size="sm" variant="secondary" onclick={onRetryConfig}>{t('common.retry')}</Button>
        {/if}
      {/snippet}
    </Alert>
  {:else}
  {#if message}
    <Alert tone="warn" data-testid="settings-message">{message}</Alert>
  {/if}

  {#if tab === 'adv'}
    <!-- 高级设置内部页（主窗口 §4.6.6 / 票 16 / 票 24）：固定六分区，无标签条；
         云端 / 本机服务 / 会话记忆默认折叠，字幕与识别 / 快捷键 / 通用默认展开。 -->
    <div class="flex flex-col gap-4" data-testid="settings-adv-page" data-section-count="6">
      {#if sessionRunning}
        <!-- P2-1：与行级同一口径（link.* 热切「下一句生效」）；llm.* / perf.* 由行内 applies 与锁文案说明。 -->
        <p class="m-0 px-1 text-small" style="color: var(--ink-2)" role="status" data-testid="settings-session-note">{t('settings.lock.hot_switch')}</p>
      {/if}
      <Fold secKey="link-cloud" title={t('settings.v3.group.cloud')} forceOpen={section === 'link-cloud'} remember testid="set-adv-link-cloud">
        <CloudGroup
          {view}
          {ready}
          {patch}
          {sessionRunning}
          status={cloudStatus}
          onRecheck={onRecheckCloud}
          {onNavigate}
          {pendingProvider}
          onRequestProvider={requestProvider}
          onConfirmProvider={confirmProviderSwitch}
          onCancelProvider={cancelProviderSwitch}
        />
      </Fold>

      <Fold secKey="local" title={t('settings.adv.section.local')} forceOpen={section === 'local'} testid="set-adv-local">
        <LocalServiceSection {view} {ready} {patch} />
      </Fold>

      <Fold secKey="memory" title={t('settings.adv.section.memory')} forceOpen={section === 'memory'} testid="set-adv-memory">
        <SessionMemorySection {view} {ready} {patch} {languages} />
      </Fold>

      <Fold secKey="subtitle" title={t('settings.adv.section.subtitle')} forceOpen={section === 'subtitle'} defaultOpen testid="set-adv-subtitle">
        <SubtitleTab {view} {ready} {patch} {section} {controller} {onNavigate} />
      </Fold>

      <Fold secKey="keys" title={t('settings.v3.more.shortcuts')} forceOpen={section === 'keys'} defaultOpen testid="set-adv-keys">
        <KeysTab {view} />
      </Fold>

      <Fold secKey="general" title={t('settings.adv.section.general')} forceOpen={section === 'general'} defaultOpen testid="set-adv-general">
        <GeneralSection {view} {ready} {patch} {controller} onConfig={acceptConfig} />
      </Fold>
    </div>
  {:else}
    <div class="flex flex-col gap-4" data-testid="settings-simple-wrap">
      <SettingsSearch
        tab="simple"
        {provider}
        onProvider={requestProvider}
        {onNavigate}
        onTab={() => onNavigate?.('settings/adv')}
      />
      <SettingsPage
        {view}
        {ready}
        {patch}
        {languages}
        {onNavigate}
        onSpeakMode={setSpeakMode}
        {speakModeBlocked}
        {sessionRunning}
        {cloudStatus}
        {onRecheckCloud}
        {section}
      />
    </div>
  {/if}
  {/if}
</div>

<style>
  /* 深链高亮（03 §0.1）：分区边框闪一下，reduced-motion 下不做动画仅保留描边 */
  :global(.settings-section-hl) {
    outline: 2px solid var(--focus-ring);
    outline-offset: 4px;
    border-radius: var(--radius);
  }
  /* 票 08 设置搜索命中高亮（1.2 秒后由脚本移除）。 */
  :global(.settings-search-hl) {
    outline: 2px solid var(--focus-ring);
    outline-offset: 4px;
    border-radius: var(--radius);
  }
</style>
