<script lang="ts">
  import type { CloudStatusDto } from '$lib/bindings';
  import { t } from '$lib/i18n';
  import type { ConfigView, LangOption, PatchFn, SpeakModeFn } from '../types';
  import LanguageGroup from './LanguageGroup.svelte';
  import SpeakGroup from './SpeakGroup.svelte';
  import MoreGroup from './MoreGroup.svelte';

  // 设置页单页分组（主窗口 §4.2，D3）：搜索 → 语言与翻译 → 说话方式 → 更多；
  // 云端技术项已下沉到高级设置 `#/settings/adv` 的云端分区，默认页只在语言与翻译组保留一行状态。
  let {
    view,
    ready,
    patch,
    onSpeakMode,
    speakModeBlocked = false,
    languages = [],
    onNavigate,
    sessionRunning = false,
    cloudStatus = null,
    onRecheckCloud = undefined,
    section = null,
  }: {
    view: ConfigView | null;
    ready: boolean;
    patch: PatchFn;
    /** 发言方式三态（N-1164）；缺省回落到 `patch('speak.mode')`。 */
    onSpeakMode?: SpeakModeFn;
    /** 切「一直说」被虚拟麦前置门拦下：就地说明原因。 */
    speakModeBlocked?: boolean;
    languages?: LangOption[];
    onNavigate?: (route: string) => void;
    /** 会话进行中：票 10 起 `link.*` 热切、照常可改，文案「切换在下一句生效」；只有 `perf.*` 仍需重开应用。 */
    sessionRunning?: boolean;
    /** `cloud_status`（票 05 只读命令）：默认页只读它显示云端实时「未配置 / 已配置」。 */
    cloudStatus?: CloudStatusDto | null;
    /** 云端配置保存后重查 `cloud_status`（票 09：状态点即时刷新）。 */
    onRecheckCloud?: () => void | Promise<void>;
    /** 默认页锚点（票 19 PACK 深链）：`lang-pack` = 打开纯本地弹框并定位语言包行。 */
    section?: string | null;
  } = $props();

  // 搜索框由 SettingsShell 在默认单页顶部渲染（票 16：高级设置是内部页，不再挂第二个搜索框）；本页只负责三组内容。
</script>

<div class="flex flex-col gap-4" data-testid="settings-page" data-group-count="3">
  <!-- 票 08 / P2-1：会话进行中与行级同一口径（link.* 热切「下一句生效」）；被锁的 llm.* / perf.* 由行级 applies 与锁文案各自说明。 -->
  {#if sessionRunning}
    <p class="m-0 px-1 text-small" style="color: var(--ink-2)" role="status" data-testid="settings-session-note">{t('settings.lock.hot_switch')}</p>
  {/if}
  <LanguageGroup {view} {ready} {patch} {languages} {sessionRunning} {cloudStatus} {onRecheckCloud} {section} />
  <SpeakGroup {view} {ready} {patch} {onSpeakMode} {speakModeBlocked} />
  <MoreGroup {view} {ready} {patch} {onNavigate} />
</div>
