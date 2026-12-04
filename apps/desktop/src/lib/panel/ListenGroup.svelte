<script lang="ts">
  // 快捷面板 · 听组（票 20 / 票 47 / 快捷面板 §4.2）：字幕与听译文两个并列接收开关 + 暂停朗读 / 未念。
  // N 与暂停原因都来自后端 `subtitle_unread` / `listen_unread_count`，前端不累计、不裁剪。
  import '../../styles/panel.css';
  import { onDestroy, onMount } from 'svelte';
  import { commands, events } from '$lib/bindings';
  import { t, tf } from '$lib/i18n';
  import Switch from '$lib/components/Switch.svelte';
  import Group from '$lib/panel/Group.svelte';
  import SchemePicker from '$lib/link/SchemePicker.svelte';
  import ListenSource from '$lib/listen/ListenSource.svelte';
  import type { ListenSourceView } from '$lib/listen/source';
  import type { CloudStatusDto } from '$lib/bindings';
  import { modeOf, type LinkConfigView, type Provider, type Scheme } from '$lib/link/scheme';

  let {
    on,
    onToggle,
    translateOn = false,
    onToggleTranslate,
    onToggleMinutes,
    subtitleOn = false,
    onToggleSubtitle,
    minutesOn = false,
    unreadDisabledReason = null,
    link = null,
    linkConsent = { gemini: false, doubao: false },
    cloudStatus = null,
    onRetryCloudStatus = undefined,
    config = null,
    onSetLinkScheme,
    onSetLinkProvider,
    onSetLinkMode,
    onConfirmLinkConsent,
    onConfigureLink,
    sessionRunning = false,
    listenSource = null,
    inputs = [],
    roomLegFailed = false,
    onSetListenSource,
    onSetRoomMic,
  }: {
    /** 听译文开着（`listen.voice`，与「在听」派生同源）。 */
    on: boolean;
    onToggle: (on: boolean) => void;
    /** 翻译字幕（`listen.enabled`，手动意愿）：与字幕窗顶栏第一开关同一份真值。 */
    translateOn?: boolean;
    onToggleTranslate?: (on: boolean) => void;
    onToggleMinutes?: (on: boolean) => void;
    /** 字幕窗可见性（`subtitle.enabled`）：只显隐窗口，不启动翻译；总结模式期间置灰但保留位置。 */
    subtitleOn?: boolean;
    onToggleSubtitle?: (on: boolean) => void;
    /** 及时总结开着（`llm.tasks.minutes.enabled`）：字幕开关置灰。 */
    minutesOn?: boolean;
    /** 共享中：未念跳转置灰并就地写原因；null = 可用（总结带打开时照常可用，验收 18a）。 */
    unreadDisabledReason?: 'share' | null;
    /** 双同传方案（票 05）：null = 不渲染方案控件。 */
    link?: LinkConfigView | null;
    linkConsent?: Record<Provider, boolean>;
    cloudStatus?: CloudStatusDto | null;
    /** 票 13：`cloud_status` unknown 时就地重试。 */
    onRetryCloudStatus?: () => void;
    /** 票 76：只读 `link.cloud.*` 模型名，内联「现在用」。 */
    config?: Record<string, unknown> | null;
    onSetLinkScheme?: (next: Scheme) => void;
    onSetLinkProvider?: (next: Provider) => void;
    onSetLinkMode?: (next: string) => void;
    onConfirmLinkConsent?: (provider: Provider, scheme: Scheme | null) => void;
    onConfigureLink?: () => void;
    /** 会话进行中（票 10）：方案类控件（`link.*`）照常可切，写「切换在下一句生效」；只有 `perf.*` 仍需重开应用。 */
    sessionRunning?: boolean;
    /** 听源（ADR-0023 / 票 A4）：与首页同一份 `link.listen.*`；null = 独立测试壳不渲染。 */
    listenSource?: ListenSourceView | null;
    /** 本机输入设备（房间麦按 UID 引用）。 */
    inputs?: readonly { readonly name: string; readonly uid?: string }[];
    /** `both` 房间腿运行时失效（`tray_state.room_leg`，N-1293）：听源行写「只听电脑声音」。 */
    roomLegFailed?: boolean;
    onSetListenSource?: (next: ListenSourceView['source']) => void;
    onSetRoomMic?: (uid: string | null) => void;
  } = $props();

  let unread = $state<{ count: number; firstUttId: number | null; reasons: string[] }>({
    count: 0,
    firstUttId: null,
    reasons: [],
  });
  let off: (() => void) | undefined;

  onMount(() => {
    void commands
      .listenUnreadCount()
      .then((r) => {
        if (r.status === 'ok') {
          unread = {
            count: r.data.count,
            firstUttId: r.data.first_utt_id ?? null,
            reasons: r.data.pause_reasons,
          };
        }
      })
      .catch(() => {});
    void events.subtitleUnread
      .listen(({ payload }) => {
        unread = {
          count: payload.data.count,
          firstUttId: payload.data.first_utt_id ?? null,
          reasons: payload.data.pause_reasons,
        };
      })
      .then((fn) => {
        off = fn;
      })
      .catch(() => {});
  });

  onDestroy(() => off?.());

  // 关翻译字幕时若听译文 / 总结还在跑：不直接关，就地确认「一起关」（字幕窗 §8.2 / 面板 §4.2）。
  let confirmTranslateOff = $state(false);
  function toggleTranslate(v: boolean): void {
    if (!v && (on || minutesOn)) {
      confirmTranslateOff = true;
      return;
    }
    onToggleTranslate?.(v);
  }
  function turnOffAll(): void {
    confirmTranslateOff = false;
    onToggleTranslate?.(false);
    onToggle(false);
    if (minutesOn) onToggleMinutes?.(false);
  }

  const deviceUnavailable = $derived(unread.reasons.includes('device_unavailable'));
  const volumeZero = $derived(unread.reasons.includes('output_volume_zero'));
  const unreadPaused = $derived(unread.reasons.includes('unread'));
  const paused = $derived(deviceUnavailable || volumeZero || unreadPaused);

  /** 打开/切到字幕窗；N>0 时视口定位由字幕窗按最早未念句完成（不播放、不弹窗）。 */
  function openUnread() {
    if (unreadDisabledReason !== null || unread.count === 0) return;
    void commands.openWindow('overlay').catch(() => {});
  }

  function recheck() {
    void commands.quickRun('cmd.listen.recheck', null).catch(() => {});
  }

  function resume() {
    void commands.listenVoiceResume().catch(() => {});
  }
</script>

<Group id="listen" title={t('panel.listen.title')}>
  {#if link}
    <!-- 方案决定后面所有接收行为，放在听组最前；切换后就地说明后果（票 06 / L3）。 -->
    <SchemePicker
      direction="listen"
      scheme={link.listenScheme}
      provider={link.provider}
      mode={modeOf(link)}
      consented={linkConsent}
      anyCloudActive={link.listenScheme === 'cloud' || link.speakScheme === 'cloud'}
      status={cloudStatus}
      {config}
      onScheme={(next) => {
        // 面板 compact 只有本地 / 云端二选一，不会产生 text；出现也只当本地处理。
        if (next !== 'text') onSetLinkScheme?.(next);
      }}
      onProvider={(next) => onSetLinkProvider?.(next)}
      onMode={(next) => onSetLinkMode?.(next)}
      onConfirm={(provider, scheme) => onConfirmLinkConsent?.(provider, scheme)}
      onConfigure={() => onConfigureLink?.()}
      onRetryStatus={onRetryCloudStatus}
      {sessionRunning}
      compact
    />
  {/if}

  {#if listenSource && onSetListenSource && onSetRoomMic}
    <!-- 听源：与首页同一控件、同一份 `link.listen.*`（红线 12）。 -->
    <ListenSource view={listenSource} {inputs} {roomLegFailed} onSetSource={onSetListenSource} onSetRoomMic={onSetRoomMic} />
  {/if}
  <div class="row" data-testid="panel-translate-row">
    <span class="label">{translateOn ? t('panel.translate.close') : t('panel.translate.open')}</span>
    <Switch
      checked={translateOn}
      controlled
      label={t('panel.translate.switch_aria')}
      onchange={toggleTranslate}
    />
  </div>

  {#if confirmTranslateOff}
    <div class="confirm" data-testid="panel-translate-confirm" role="alertdialog" aria-label={t('overlay.switch.confirm')}>
      <span>{t('overlay.switch.confirm')}</span>
      <button type="button" class="link panel-link" data-testid="panel-translate-confirm-all" onclick={turnOffAll}>
        {t('overlay.switch.confirm_all')}
      </button>
      <button type="button" class="link panel-link" data-testid="panel-translate-confirm-cancel" onclick={() => (confirmTranslateOff = false)}>
        {t('common.cancel')}
      </button>
    </div>
  {/if}

  <div class="row" data-testid="panel-subtitle-row">
    <span class="label">{subtitleOn ? t('panel.subtitle.close') : t('panel.subtitle.open')}</span>
    <Switch
      checked={subtitleOn}
      controlled
      label={t('panel.subtitle.switch_aria')}
      onchange={(v: boolean) => onToggleSubtitle?.(v)}
    />
  </div>

  <div class="row" data-testid="panel-listen-row">
    <span class="label">{on ? t('panel.listen.close') : t('panel.listen.open')}</span>
    <Switch
      checked={on}
      controlled
      label={t('panel.listen.switch_aria')}
      onchange={(v: boolean) => onToggle(v)}
    />
  </div>

  {#if paused}
    <p class="status" data-testid="panel-listen-status">
      {#if deviceUnavailable}
        <span>{t('panel.listen.device_unavailable')}</span>
        <button type="button" class="link panel-link" data-testid="panel-listen-recheck" onclick={recheck}>
          {t('panel.listen.recheck')}
        </button>
      {:else if volumeZero}
        <span>{t('panel.listen.volume_zero')}</span>
        <span class="hint">{t('panel.listen.volume_fix')}</span>
      {:else if unreadPaused}
        <span>{t('panel.listen.paused')}</span>
        <button type="button" class="link panel-link" data-testid="panel-listen-resume" onclick={resume}>
          {t('panel.listen.resume')}
        </button>
      {/if}
    </p>
  {/if}

  {#if unread.count > 0}
    <p class="unread-row">
      {#if unreadDisabledReason === null}
        <button type="button" class="unread" data-testid="panel-listen-unread" onclick={openUnread}>
          {tf('panel.listen.unread', { n: String(unread.count) })}
        </button>
      {:else}
        <span class="unread disabled" data-testid="panel-listen-unread-disabled">
          {tf('panel.listen.unread', { n: String(unread.count) })}
        </span>
        <span class="hint" data-testid="panel-listen-unread-reason">
          {t('panel.listen.unread.share')}
        </span>
      {/if}
    </p>
  {/if}
</Group>

<style>
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 28px;
  }

  .label {
    font-size: var(--fs-body);
  }

  .status,
  .unread-row,
  .confirm {
    margin: 0;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }

  .confirm {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }

  /* 命中区与皮肤在 styles/panel.css 的 .panel-link（票 18）；这里只留本组布局差异。 */
  .link {
    margin-left: 6px;
  }

  .unread:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }

  .unread {
    /* 票 15：未念计数也是可点行，命中区 ≥ 令牌 §四 28×28。 */
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 28px;
    min-height: 28px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--ink);
    font: inherit;
    font-size: var(--fs-small);
    cursor: pointer;
  }

  .unread.disabled {
    color: var(--ink-3);
  }

  .hint {
    color: var(--ink-3);
    font-size: var(--fs-small);
  }
</style>
