<script lang="ts">
  import { onDestroy, onMount, tick as svelteTick, untrack } from 'svelte';
  import LiveRegion from '$lib/a11y/LiveRegion.svelte';
  import { MediaFlag } from '$lib/a11y/mediaFlag.svelte';
  import { rovingKeydown } from '$lib/a11y/roving';
  import { t, tf } from '$lib/i18n';  import { chains } from '$lib/stores/chains.svelte';
  import { getHudDriver } from '$lib/window/hud';
  import SpeakProgress from './SpeakProgress.svelte';
  import SubtitleRow from './SubtitleRow.svelte';
  import { undoKeyHint, type SpeakAction } from './speakflow';
  import { appearance, oldRowAlpha } from './appearance';
  import { DEFAULT_OVERLAY_CFG, FONT_SIZE_RANGE, FONT_SIZE_RAW_RANGE, type OverlayCfg, type SubtitleShow } from './config';
  import { fontForWidth, cplForWidth, measuredWidth, subtitleBandHeight } from './scale';
  import { OVERLAY_DEFAULT } from '$lib/layout';
  import { commands } from '$lib/bindings';
  import type { AppErrorDto, LinkStateData, OverlayModeChangedData, RecordChangedData } from '$lib/bindings';
  import { badgeText, DEFAULT_LINK_CONFIG, type LinkConfigView, type RuntimeLinkState } from '$lib/link/scheme';
  import { capabilitiesFor } from '$lib/link/capabilities';
  import { asProvider } from '$lib/link/scheme';
  import { errorText } from '$lib/quick/errors';
  import { noopFeed, overlayStore, type OverlayStore, type SubtitleFeed } from './store.svelte';
  import { trayPatch } from '$lib/pill/signals';
  import { noopPillApi, PillLive } from '$lib/pill/live.svelte';
  import { startRegionReporter } from './regions';
  import { idleHint } from './idleHint';
  import { deriveTopStatus, topStatusTone } from './topbar';
  // 票 153：听状态快照（权限 / 来源腿 / 流）只经这一个派生入口，不另读第二份权限信号。
  import { listenStatusOf, type BackendTray } from '$lib/stores/shared-derived';
  import { selectedTermIn, termIssue, addToGlossaryErrorText } from '$lib/glossary/selection';

  // 字幕事件经 feed 接入（生产入口 main.ts 注入 tauriSubtitleFeed，默认空操作便于测试）；文案不承诺“他人看不到”。
  // 读屏（X-12）：字幕区**不再**自带 aria-live（原生 live 区对每次 DOM 变化都念、不节流、草稿也会念）；
  // 改由 lib/a11y/LiveRegion 按策略播报（只念定稿、同一句只念一次、合并节流、积压只念最新几句），开关是 `ui.announce_subtitles`。
  // 字幕区本身仍留在无障碍树里（用户可以逐行回看，行内的 [编辑译文]/[未朗读 ▶] 也要能用键盘到达），不整块 aria-hidden。
  // 语种不符提示用后端 `lang_hint`（30s 冷却，只提示不自动切换），因此不另挂前端 LangGuard（按文字系连续计数的那套，
  // 留给纪要面板），两处同提示会重复。
  import LangMismatchNotice from '$lib/minutes-panel/LangMismatchNotice.svelte';
  import { swapLangs } from '$lib/lang/swap';
  import HudHealthNotice from '$lib/quick/HudHealthNotice.svelte';
  import OutputPauseNotice from '$lib/quick/OutputPauseNotice.svelte';
  import LiveStoppedNotice from './LiveStoppedNotice.svelte';
  import { outputPauseView } from '$lib/quick/outputPause';
  import { outputStopped } from '$lib/stores/tray-facts';
  import HudToastHost from '$lib/quick/HudToastHost.svelte';
  import OverlayChrome from './OverlayChrome.svelte';
  import Mic from '@lucide/svelte/icons/mic';
  import MicOff from '@lucide/svelte/icons/mic-off';
  import Radio from '@lucide/svelte/icons/radio';
  import Send from '@lucide/svelte/icons/send';
  import SubtitleTopBar from './SubtitleTopBar.svelte';
  import SummaryBand from './SummaryBand.svelte';
  import { realOverlayMinutes, type OverlayMinutesApi } from './minutes';
  import OverlayContent from './OverlayContent.svelte';
  import MineFixed from './MineFixed.svelte';
  import DeviceLostNotice from './DeviceLostNotice.svelte';
  import OverlayNotices from './OverlayNotices.svelte';
  import DisclosureAsk from './DisclosureAsk.svelte';
  import ResizeGrip from './ResizeGrip.svelte';
  import DisplayPopover from './DisplayPopover.svelte';
  import TopBar from './TopBar.svelte';
  import { HandleReveal } from './reveal.svelte';
  import type { OverlayQuick } from './quick';
  import type { OverlayCollapse } from './collapse';
  import type { SubtitleEvent } from '$lib/a11y/announcer';
  import type { OverlayFit, OverlayFrame } from './fit';
  // `quick`（生产入口 main.ts 注入）：暂停/继续、字号、持久化的“显示内容”、一行反馈、“听不到声音”提示、状态胶囊的真实信号。
  // 未注入时（单元测试默认）：显示内容只在本窗口内存里切换，胶囊只读本窗口的 chains（无真实信号 → 保守的“待命”）。
  let {
    store = overlayStore,
    cfg: cfgProp = DEFAULT_OVERLAY_CFG,
    feed = noopFeed,
    tickMs = 250,
    quick = undefined,
    fit = undefined,
    collapse = undefined,
    frame = undefined,
    minutes = realOverlayMinutes,
    link = DEFAULT_LINK_CONFIG,
  }: {
    store?: OverlayStore;
    cfg?: OverlayCfg;
    feed?: SubtitleFeed;
    tickMs?: number;
    quick?: OverlayQuick;
    /** 双同传方案（票 05）：未注入 `quick` 时由测试直接给；生产从 `quick.settings.link` 读。 */
    link?: LinkConfigView;
    /** 及时总结数据口（默认真实 `minutes_*` 命令；测试注入替身）。 */
    minutes?: OverlayMinutesApi;
    /** 窗口临时撑高（生产入口注入；测试默认不接）：提示需要的高度超过窗口时长高，消失后恢复（UI设计 §22.5）。 */
    fit?: OverlayFit;
    /** 形态 A/B 的窗口尺寸（生产入口注入；测试默认不接）。 */
    collapse?: OverlayCollapse;
    /** 重置大小/回到默认位置/形态 D 的窗口动作（生产入口注入；测试默认不接）。 */
    frame?: OverlayFrame;
  } = $props();
  const cfg: OverlayCfg = $derived(quick ? quick.settings.cfg : cfgProp);
  const qs = $derived(quick?.controller.state);
  // 票 134 6.1：管线阶段（idle/listening/translating/speaking）由 Rust 在 `TrayState.phase` 只派生一次，
  // 这里与托盘 tooltip 读同一份；四态沿用 `status.*` 的既有叫法。
  const PHASE_LABEL = {
    idle: 'status.idle',
    listening: 'status.listening',
    translating: 'status.translating',
    speaking: 'status.speaking',
  } as const;
  const phaseWord = $derived(t(PHASE_LABEL[qs?.tray?.phase ?? 'idle']));
  // 票 133：系统默认输入被同传箱麦克风占用（由 Rust 轮询；`normal` 缺省无字段）。
  // 占用中只给这一行安静提示；没在用（stuck）时主窗口另给一次性横幅，这一行始终保留。
  const defaultInput = $derived(qs?.tray?.default_input ?? null);
  // 票 134 6.3：空态遇到「缺模型」时，把唯一一句引导换成缺项事实 + 直达下载入口（后端给的 `cmd`）。
  const modelBanner = $derived.by(() => {
    const b = qs?.tray?.banner;
    return b?.kind === 'model' ? b : null;
  });
  // 方案标识（ADR-0020 票 05）：配置立即反映；运行中方向以 `link_state` 为准（降级回本地显示本地）。
  const linkView = $derived(quick ? quick.settings.link : link);
  let liveLink = $state<RuntimeLinkState>({});
  const schemeLabel = $derived(badgeText(linkView, liveLink));
  // 票 26：云端方案没有说话人分离（能力矩阵 speaker=no）时如实说明，且不编号、不显示假名字。
  const cloudNoDiar = $derived.by(() => {
    const l = liveLink.listen;
    if (!l || l.scheme !== 'cloud' || l.phase === 'stopped') return false;
    return capabilitiesFor(asProvider(l.provider), l.mode ?? '').caps.speaker.state === 'no';
  });
  const noNums: ReadonlyMap<string, number> = new Map();
  let namesFetchedAt = 0;
  async function refreshNames() {
    if (!quick) return;
    const m = await quick.rowOps.knownNames().catch(() => new Map());
    store.setKnown(m);
  }
  function namesSoon() {
    const now = Date.now();
    if (now - namesFetchedAt < 800) return;
    namesFetchedAt = now;
    void refreshNames();
  }
  /** 2026-11-25：点击穿透与「锁定」档彻底移除——字幕窗任何位置都可点，恒为展开形态。 */
  const locked = false;
  const collapsed = $derived(cfg.collapsed);
  const listenState = $derived(qs?.tray?.listen ?? 'off');
  /** 一键全停中（输出被锁）：内容区显示「已全停…[恢复]」。 */
  // 票 11：全停不依赖 meeting_active（结束记录后也要常显「已全停 + 恢复」）。
  const stoppedNow = $derived(outputStopped(qs?.tray));
  const hotkeys = $derived(qs?.tray?.hotkeys ?? {});

  // 状态胶囊与“记录中”（07 §A0 的 12 行判定）：真实信号在 quick.pill（audio_levels/mic_voiced/mute_state/…），
  // 这里只把 tray_state 快照、speak 链相位、撤回窗口汇总推进去。没有 quick（测试）时用一个不订阅任何事件的本地实例。
  // quick 在窗口生命周期内不会被换掉，所以这里只取一次
  const pill = untrack(() => quick?.pill) ?? new PillLive(noopPillApi);
  $effect(() => {
    const p = trayPatch(qs?.tray);
    const phase = chains.ready ? chains.speak : 'unknown';
    const undoOpen = p.undoOpen === true || store.undoWindow !== null;
    untrack(() => pill.patch({ ...p, phase, undoOpen }));
  });

  /** 旁听侧翻译降级（事实来自 `listen_health.translate_broken` / tray 快照，本窗不数失败句）。 */
  const translateBroken = $derived(qs?.translateBroken ?? false);
  /** 票 153：听状态快照（没加载时用空快照，等价旧行为）。 */
  const listenStatus = $derived(
    listenStatusOf((qs?.tray as BackendTray | undefined) ?? { health: 'ok', ai_unconfigured: false }),
  );
  /** 兜底且来源腿在收：此时系统腿的 perm_lost/capture_failed 不得把麦克风一起停掉（Ruling 4）。 */
  const micFallbackHealthy = $derived(listenStatus.micFallback && listenStatus.captureOk);
  /** 明确不能用（权限/设备/来源腿静音或中断）：与面板同一判据 `!captureOk || micDenied`；
   *  同时保留既有 health 事件通道（`perm_lost` / `capture_failed` 是另一条腿的事实）。 */
  const restricted = $derived(
    qs?.health === 'capture_failed' ||
      (!micFallbackHealthy &&
        (qs?.health === 'perm_lost' ||
          !listenStatus.captureOk ||
          qs?.tray?.pill?.micPerm === 'denied')),
  );
  /** 系统腿没在收、房间麦在收且未越静音阈值：HUD 戴「只收麦克风」，不置受限。 */
  const micOnly = $derived(micFallbackHealthy && !restricted);
  /** 系统声音权限缺失 / 被撤：窗内受限表面（事实 + 唯一动作「去授权」，帧 L2-09）；兜底时不切麦克风。 */
  const permRestricted = $derived(
    listenStatus.permissionMissing || (qs?.health === 'perm_lost' && !micOnly),
  );
  /** 常驻受限行的文案：权限缺失「听不到系统声音」，兜底「系统声音没在录，现在只收麦克风」。 */
  const restrictedLineKey = $derived(
    micOnly ? 'overlay.restricted.mic_fallback' : 'overlay.restricted.fact',
  );
  /** 发言方式（`speak.mode`，底栏三态唯一真值；off/hold/auto）。 */
  const speakMode = $derived(qs?.tray?.speak_mode ?? 'off');
  /** 底栏「自动发送」（仅按住模式）：`speak.confirm` 的反面，与设置页同一份配置真值。 */
  const autoSend = $derived(quick ? !quick.settings.speakConfirm : false);
  /** 顶栏只读状态位：能不能用 > 在不在记 > 在不在听，同屏最多两项。 */
  const topInput = $derived({
    runEnabled: qs?.tray?.run_enabled !== false,
    listenOn: listenState !== 'off',
    recordOn: pill.rec,
    translateBroken,
    restricted,
    // 与 restricted 互斥（兜底时 captureOk 为真）；顶栏最多仍是两段。
    micOnly,
  });
  const topSlots = $derived(deriveTopStatus(topInput));
  /** 状态点的颜色与状态文字同源（A · Console：一个点 + 一句话）。 */
  const topTone = $derived(topStatusTone(topInput));
  /** 顶栏「翻译字幕」开关的有效值（intent 或听译文/总结强制打开）；面板「翻译字幕」仍读 intent。 */
  const translateEffective = $derived(!!quick && (quick.settings.listenEnabled || quick.settings.listenVoice || quick.settings.minutesEnabled));
  /** 在听结论（运行关 / 受限 = 没在听；否则按消费者开关）：与「在听 · 原因」同一真值。 */
  const listenActive = $derived(qs?.tray?.run_enabled !== false && !restricted && (translateEffective || pill.rec));
  /** 降级时旁听句只显原文（译文不再上屏）。 */
  const rowShow = (want: SubtitleShow, thisRow: 'listen' | 'speak') => (translateBroken && thisRow === 'listen' ? 'orig' : want);

  // 及时总结（2026-11-25）：不再是整窗模式，而是内容区上方的一条总结带（字幕窗 §4 / §6.2）。
  // 真值就是顶栏「总结」开关（`llm.tasks.minutes.enabled`）；打开时字幕照常可见。
  const minutesOn = $derived(!!quick && quick.settings.minutesEnabled);
  /** 已上屏的定稿句数（每 3 条给 SummaryBand 一个刷新触发）。 */
  const finalCount = $derived(store.view.rows.filter((r) => r.stage === 'final').length);

  // 云端同传降级（票 06）：底栏上方按方向各一行；措辞由 `link.cloud.fallback_local` 决定（已回本地 / 已停），
  // `E_LINK_AUDIO` 不换源、单独措辞；AUTH 的出路按当前 provider 分派（豆包不得弹 Gemini 的 gcloud 提示）。
  const cloudDegrades = $derived(store.cloudDegradeList);
  const fallbackLocal = $derived(quick ? quick.settings.fallbackLocal : true);
  const geminiAuth = $derived(quick?.settings.geminiAuth ?? 'adc');
  const provider = $derived(quick ? quick.settings.link.provider : 'gemini');
  /** 降级行的主句：音频失败不换源，另写；其余按 fallback_local 措辞。 */
  function degradeLine(d: { code: string; direction: 'listen' | 'speak' }): string {
    if (d.code === 'E_LINK_AUDIO') {
      return d.direction === 'speak'
        ? t('overlay.clouddegrade.audio.speak')
        : t('overlay.clouddegrade.audio.listen');
    }
    if (d.direction === 'speak') {
      return fallbackLocal ? t('overlay.clouddegrade.local.speak') : t('overlay.clouddegrade.stopped.speak');
    }
    return fallbackLocal ? t('overlay.clouddegrade.local') : t('overlay.clouddegrade.stopped');
  }
  const CLOUD_DEGRADE_REASON: Record<string, string> = {
    E_LINK_AUTH: t('overlay.clouddegrade.reason.auth'),
    E_LINK_UNCONFIGURED: t('overlay.clouddegrade.reason.unconfigured'),
    E_LINK_OFFLINE: t('overlay.clouddegrade.reason.offline'),
    E_LINK_RATE: t('overlay.clouddegrade.reason.rate'),
    E_LINK_DROP: t('overlay.clouddegrade.reason.drop'),
    E_LINK_AUDIO: t('overlay.clouddegrade.reason.audio'),
  };
  const degradeReason = (code: string): string => CLOUD_DEGRADE_REASON[code] ?? t('overlay.clouddegrade.reason.default');

  const view = $derived(store.view);
  /** 底部固定区：永远只显示「我说的」当前一句（票 05；送出后移入滚动区带小对勾）。 */
  const mine = $derived(store.mine);
  /** 滚动区里同一条不许重复出现：固定区正在显示的那句从消息列表里剔除。 */
  const scrollRows = $derived(view.rows.filter((r) => r.id !== mine.utt));
  /** 卡 13：按会话内全部定稿句算发言人编号（≥5 句且 ≥2 人；未达门槛显示「对方」）。 */
  const speakerNums = $derived(view.speakerNums);
  const failedRow = (id: string) => mine.failedRows.some((f) => f.id === id);
  async function retryMine(id: string): Promise<void> {
    if (!quick) return;
    const f = mine.failedRows.find((x) => x.id === id);
    const raw = f?.raw ?? (mine.utt === id ? mine.raw : '');
    const dst = f?.translated ?? (mine.utt === id ? mine.translated : '');
    store.mineRetrying(id);
    try {
      await quick.controller.api.speakRetry(Number(id), raw === '' ? null : raw, dst === '' ? null : dst);
    } catch {
      store.speakFailed(id, f?.retryable ?? true);
      quick.controller.toasts.push(t('overlay.mine.retry_failed'), { tone: 'warn' });
    }
  }
  function abandonMine(id: string): void {
    store.mineAbandon(id);
  }
  /** 待确认：发送（票 06）。成功后撤掉按钮，状态由相位转成「发送中」。 */
  async function sendConfirm(id: string): Promise<void> {
    const c = store.confirm;
    if (!quick || !c || c.id !== id) return;
    try {
      await quick.controller.api.confirmSend(Number(id), c.translated === '' ? null : c.translated);
      store.confirmEnd(id, 'sent');
    } catch (e) {
      quick.controller.toasts.push(errorText(e as AppErrorDto), { tone: 'warn' });
    }
  }
  /** 待确认：放弃（不发送、不进记录）；成功后这一句从界面消失。 */
  async function discardConfirm(id: string): Promise<void> {
    if (!quick || store.confirm?.id !== id) return;
    try {
      await quick.controller.api.confirmDiscard(Number(id));
      store.confirmEnd(id, 'cancelled');
      store.mineAbandon(id);
    } catch (e) {
      quick.controller.toasts.push(errorText(e as AppErrorDto), { tone: 'warn' });
    }
  }
  /** 关闭态一次性三选一（票 11）：先收起面板，再交给后端；`always` 由后端写 `speak.mode=hold`。 */
  function offChoice(choice: 'once' | 'always' | 'keep'): void {
    store.speakOffPrompt(false);
    void quick?.controller.api.speakOffChoice(choice);
  }
  /** 字幕窗聚焦时的确认键盘：Enter 发送 / Esc 放弃；输入控件与按钮交给原生行为，不做全局 Enter/Esc。 */  function confirmKeydown(e: KeyboardEvent): void {
    if (displayOpen) return;
    if (e.defaultPrevented || e.isComposing) return;
    // 只用裸 Enter/Esc：⌃⌥Y/N 等组合键归后端全局热键，前端不重复消费。
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const el = e.target instanceof HTMLElement ? e.target : null;
    if (el?.closest('input, textarea, select, button, a, [contenteditable="true"]')) return;
    const c = store.confirm;
    if (!c) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      void sendConfirm(c.id);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      void discardConfirm(c.id);
    }
  }
  /** 顶栏「N 条未送出」：滚到最近的失败行（不在当前屏内时先进入回看，历史里能找到）。 */
  async function gotoLatestFailed(): Promise<void> {
    const f = mine.failedRows[mine.failedRows.length - 1];
    if (!f) return;
    if (!scrollRows.some((r) => r.id === f.id)) store.wheel();
    await svelteTick();
    listEl?.querySelector<HTMLElement>(`[data-utt="${f.id}"]`)?.scrollIntoView?.({ block: 'nearest' });
  }
  /** 翻译字幕的有效开关（听译文/总结会强制打开；与顶栏同一真值）。 */
  const translateOn = $derived(
    !!quick && (quick.settings.listenEnabled || quick.settings.listenVoice || quick.settings.minutesEnabled),
  );
  /** 空态引导：只在「没有历史 + 翻译字幕关闭」时出现两行（见 idleHint.ts）；字幕打开或有历史后不再显示。 */
  const idle = $derived(view.rows.length === 0 && !translateOn ? idleHint(hotkeys.hold, hotkeys.confirm_send) : null);
  let width = $state(0);
  let height = $state(0);
  // Switch bottom bar to compact icon-only controls (32px hit target) when window height < 200px.
  const compactBottom = $derived(height > 0 && height < 200);
  // 顶栏闲置自动隐藏（字幕窗 §5.8，票 07）：鼠标停 1.5s 后四个开关整条淡出，移动即恢复；
  // 发言链路进行中/待确认、或空态（窗口已开但尚无任何字幕行）时强制可见（票 21：空态正是用户找开关的时候）。
  const TOPBAR_AUTO_HIDE_MS = 1500;
  let topbarIdle = $state(false);
  let topbarTimer: ReturnType<typeof setTimeout> | null = null;
  const topbarForced = $derived(chains.speak !== 'idle' || store.confirm !== null || view.rows.length === 0);
  function revealTopbar(): void {
    topbarIdle = false;
    if (topbarTimer) clearTimeout(topbarTimer);
    topbarTimer = setTimeout(() => {
      if (!topbarForced) topbarIdle = true;
    }, TOPBAR_AUTO_HIDE_MS);
  }
  $effect(() => {
    if (topbarForced) {
      if (topbarTimer) clearTimeout(topbarTimer);
      topbarIdle = false;
    } else {
      revealTopbar(); // 强制可见结束后恢复闲置计时（与鼠标刚移开同口径）
    }
  });
  // 字号随窗宽等比缩放（字幕窗 §7，票 07）：参考宽度 = 默认窗宽，参考字号 = 用户设置。
  // 未测量宽度（width=0，测试环境）时原样用设置值。
  const effFontSize = $derived(
    fontForWidth(cfg.fontSize, width, OVERLAY_DEFAULT.w, FONT_SIZE_RANGE[0], FONT_SIZE_RANGE[1]),
  );
  const effFontSizeRaw = $derived(
    fontForWidth(cfg.fontSizeRaw, width, OVERLAY_DEFAULT.w, FONT_SIZE_RAW_RANGE[0], FONT_SIZE_RAW_RANGE[1]),
  );
  // 行数按宽度算（字幕窗 §7，验收 44）：宽度 + 实际字号决定每行可容纳的全角字数；
  // 默认窗宽下恰好等于 `subtitle.max_cpl`，字号被夹到 12/48 后随宽度增减。未测宽时用设置值。
  const effCpl = $derived(
    cplForWidth(cfg.maxCpl, width, OVERLAY_DEFAULT.w, effFontSize, cfg.fontSize),
  );
  // 模型只认这些派生值：折行、预留行高、分页都随窗口宽度变化（不是固定 cfg.max_cpl）。
  const modelCfg = $derived({ ...cfg, maxCpl: effCpl });
  let shellEl: HTMLElement | undefined = $state();
  let chrome: OverlayChrome | undefined = $state();
  // 系统偏好是响应式的（会议中途改了“增强对比度/降低透明度/减少动态效果”要立刻跟上，P3-v2-14-3/B342）
  const contrastMore = new MediaFlag('(prefers-contrast: more)');
  const reduceMotion = new MediaFlag('(prefers-reduced-motion: reduce)');
  const reduceTransparency = new MediaFlag('(prefers-reduced-transparency: reduce)');
  onDestroy(() => {
    contrastMore.dispose();
    reduceMotion.dispose();
    reduceTransparency.dispose();
  });
  const animMs = $derived(reduceMotion.current ? 0 : cfg.finalizeAnimMs);
  let listEl: HTMLElement | undefined = $state();
  // 票 22 / U-19：只有字幕正文有选区时，底栏才出现「加入热词」；取消选区立即消失、不占位。
  let selTerm = $state('');
  let selMenu = $state(false);
  const selIssue = $derived(termIssue(selTerm));
  // 票 10：云端腿随 `hotwords.*` 变化热重建，划词加词后两句都如实写「下一句起生效」；
  // 缺目标译名的词对 Gemini 不投递，浮条按词表投递预览同一口径就地说明。
  const cloudGemini = $derived(
    linkView.provider === 'gemini' && (linkView.listenScheme === 'cloud' || linkView.speakScheme === 'cloud'),
  );
  /** 选区覆盖到的字幕行 id：浮条打开期间交给 model 钉住，行移出 DOM 才不会连选区一起销毁。 */  function selectedRowIds(): string[] {
    const sel = window.getSelection();
    if (!sel || sel.rangeCount === 0) return [];
    const range = sel.getRangeAt(0);
    const rows = listEl ? Array.from(listEl.querySelectorAll<HTMLElement>('[data-utt]')) : [];
    const ids: string[] = [];
    for (const el of rows) {
      const id = el.dataset.utt;
      if (id !== undefined && id !== '' && range.intersectsNode(el)) ids.push(id);
    }
    return ids;
  }
  function refreshSelection() {
    const next = selectedTermIn(window.getSelection(), listEl ?? null);
    // path-review-1201/10：有有效选区时钉住被选行；取消选区立即释放，滚动淘汰恢复原样。
    store.holdRows(next === '' ? [] : selectedRowIds());
    if (next !== selTerm) {
      selTerm = next;
      selMenu = false;
    }
  }
  $effect(() => {
    document.addEventListener('selectionchange', refreshSelection);
    return () => {
      document.removeEventListener('selectionchange', refreshSelection);
      store.holdRows([]);
    };
  });
  let live: { push: (ev: SubtitleEvent) => boolean; reset: () => void } | undefined = $state();
  const announceOn = $derived(quick ? quick.settings.announce : true);
  /** 小条里显示的最新一句译文（只读）。 */
  const latestText = $derived.by(() => {
    const last = [...view.rows].reverse().find((r) => r.stage === 'final');
    return last ? (last.transText !== '' ? last.transText : last.rawText) : '';
  });

  // Aa 显示设置弹层（DisplayPopover，01 §2.6）：弹层状态由手柄条的 Popover 持有（可绑定）；显示内容的临时选择只在本窗口内存里
  // （没注入 quick 时），注入了就写 `subtitle.show`（重开后保持）。
  let displayOpen = $state(false);
  // 底栏展开层开/关走同一套取键/还键与撑高逻辑（原由把手条的 Popover 通知）。
  let prevDisplayOpen = false;
  $effect(() => {
    const open = displayOpen;
    if (open !== prevDisplayOpen) {
      prevDisplayOpen = open;
      chrome?.popoverChanged(open);
    }
  });
  let showOverride = $state<SubtitleShow | null>(null);
  const show = $derived<SubtitleShow>(showOverride ?? cfg.show);
  function pickShow(m: SubtitleShow) {
    if (quick) void quick.settings.setShow(m);
    else showOverride = m;
  }
  /** 重置大小/回到默认位置：先撤掉临时撑高（否则会把“撑高后的高度”当成当前大小），再动窗口。 */
  async function resetWindow(kind: 'size' | 'pos') {
    if (!frame) return;
    await fit?.release();
    await (kind === 'size' ? frame.resetSize() : frame.resetPosition());
  }

  // ---- 降级链（01 §2.9，D48）：①字幕窗 → ②顶部字幕条（形态 D）。`overlay_mode_changed` 是运行期降级，不写 `subtitle.mode`；
  // ③主窗口字幕区（9a）/④通知中心（7）不在这里，收到时按 ① 处理（保持字幕窗原样）。
  let barMode = $state(false);
  function onModeChanged(p: OverlayModeChangedData) {
    barMode = p.mode === 'bar';
  }
  $effect(() => {
    const on = barMode;
    untrack(
      () =>
        void (async () => {
          // 先把临时撑高还原，再切窗口形态（否则会把“撑高后的高度”当成形态基座）
          await fit?.release();
          await frame?.topBar(on);
        })(),
    );
  });
  /** 条上点文字复制整句：条高 44 放不下 toast，就地显示“已复制”。 */
  let barCopied = $state(false);
  async function copyBar() {
    if (latestText === '') return;
    try {
      await navigator.clipboard.writeText(latestText);
      barCopied = true;
      setTimeout(() => (barCopied = false), 1500);
    } catch {
      // 剪贴板不可用：静默
    }
  }

  // ---- `overlay_relocated`（G15）：记忆的显示器不在，已回落主屏 → 一次 toast；10 秒内重复的（事件+旧通路）只出一次
  let lastRelocated = 0;
  function onRelocated() {
    const now = Date.now();
    if (!quick || now - lastRelocated < 10_000) return;
    lastRelocated = now;
    quick.controller.toasts.push(t('overlay.moved_to_main'));
  }

  // ---- WB-12：首次因系统声音自动出窗的一次性轻提示（后端写 `ui.auto_caption_hint_seen` 后发一次事件）。
  let autoHint = $state(false);
  let autoHintTimer: ReturnType<typeof setTimeout> | null = null;
  function onAutoCaptionHint() {
    autoHint = true;
    if (autoHintTimer) clearTimeout(autoHintTimer);
    autoHintTimer = setTimeout(() => {
      autoHint = false;
      autoHintTimer = null;
    }, 6000);
  }

  // ---- 锁定态顶边热区（G48/G51，01 §2.8-2）：Rust 判定指针进出顶边 6px 并发 `overlay_handle_reveal{on}`；前端临时出完整手柄条，
  // 量到矩形并上报（手柄条 ∪ 解锁条）后确认一次 `setHandleState(true)`；指针离开 ≥600ms 且淡出完成 → 恰一次 `setHandleState(false)`。
  let flushRegions: () => Promise<void> = async () => {};
  const reveal = new HandleReveal(
    () => getHudDriver(),
    async () => {
      await svelteTick();
      await flushRegions();
    },
    () => reduceMotion.current,
  );
  // 解锁（或切到别的档位）后不再有“临时手柄条”
  $effect(() => {
    if (!locked) untrack(() => reveal.reset());
  });
  /** Aa 弹层开着时不撑高以外的事：窗口至少要放得下弹层（见 neededHeight）。 */
  let popoverOpen = $state(false);

  $effect(() => {
    const c = modelCfg; // 派生后的 cfg（含按宽度重算的每行字数）
    untrack(() => store.setCfg(c)); // setCfg 内部会读写 rev，不能被本 effect 追踪
  });

  // 形态 A/B 的窗口尺寸（只在注入了 collapse 驱动时；失败静默）
  $effect(() => {
    const c = collapsed;
    if (barMode) return; // 形态 D 自己管窗口；退出后本 effect 因 barMode 变化重跑，再还原 A/B
    untrack(() => void collapse?.apply(c));
  });

  // 进入回看时滚到底部（最新的在下面）
  $effect(() => {
    if (view.reviewing) {
      void svelteTick().then(() => {
        if (listEl) listEl.scrollTop = listEl.scrollHeight;
      });
    }
  });

  // 面板「未念 N 句」的回放定位：N 从无到有时，把视口定位到最早一句未念（该句带「未念 ▶」），不播放。
  let lastUnreadFirst: number | null = null;
  $effect(() => {
    const id = store.unread.firstUttId;
    if (id === null) {
      lastUnreadFirst = null;
      return;
    }
    if (id === lastUnreadFirst) return;
    lastUnreadFirst = id;
    void svelteTick().then(() => {
      listEl
        ?.querySelector<HTMLElement>(`[data-utt="${id}"]`)
        ?.scrollIntoView?.({ block: 'nearest' });
    });
  });

  // 窗口临时撑高：除字幕区外所有行的高度 + 字幕带需要的高度。
  // 提示/反馈出现或消失时重算；需求没超过窗口就不动（OverlayFit 决定撑还是恢复）。小条形态不撑高。
  // 字幕带高度随字号与消息行数自适应（字幕窗 §7），下限两行译文、上限见 scale.MAX_BAND_H。
  const bandHeight = $derived(
    subtitleBandHeight(view.rows, {
      fontSize: effFontSize,
      fontSizeRaw: effFontSizeRaw,
      showRaw: show !== 'trans',
      showTrans: show !== 'orig',
    }),
  );
  // 订阅失败的可见降级：状态通道（chains）或字幕通道（feed）没连上时给一行白话，不静默；
  // 带 [重试] / [打开主窗口]（X-09），不是只有一行字的死胡同。
  let degraded = $state<string | null>(null);
  let retrying = $state(false);
  async function connect() {
    degraded = null;
    // 两条通道并行连；各自失败各给一句，都成功则撤掉提示
    const [state, subs] = await Promise.allSettled([chains.init(), store.attach(feed)]);
    const msgs: string[] = [];
    if (state.status === 'rejected') msgs.push(t('overlay.degraded'));
    if (subs.status === 'rejected') msgs.push(t('overlay.feed_failed'));
    degraded = msgs.length > 0 ? msgs.join(' ') : null;
  }
  async function retryConnect() {
    if (retrying) return;
    retrying = true;
    try {
      await connect();
    } finally {
      retrying = false;
    }
  }

  // 发言进度条（X-10）与录音取消 ×（S5）：阶段来自 chains.speak（state 事件），按钮走 speak_cancel / speak_undo / stop_playback
  const recording = $derived(chains.speak === 'capturing' || chains.speak === 'locked');
  // 淡出（01 §2.5，D33）：只在“无新内容”时淡，且**只淡底板**（`appearance(..., faded)`：不低于 70%，文字与手柄条状态区保持 100%）。
  // 有提示栏（一行反馈/听不到声音/积压/落后/降级/性能/语种）、回看、编辑中（model.idle 已管）、弹层打开、发言进行中时不淡出。
  const busy = $derived(
    !!quick?.controller.toasts.current ||
      !!quick?.controller.state.notice ||
      !!outputPauseView(quick?.controller.state.tray) ||
      view.reviewing ||
      store.catchupRate !== null ||
      store.perf !== null ||
      store.langHint !== null ||
      store.busy !== null ||
      store.notice !== null ||
      store.confirm !== null ||
      degraded !== null ||
      autoHint ||
      popoverOpen ||
      recording,
  );
  const faded = $derived(view.idle === 'faded' && !busy);
  const look = $derived(appearance(cfg, contrastMore.current, reduceTransparency.current, faded));
  const oldAlpha = $derived(oldRowAlpha(Math.max(0.7, look.opacity)));
  async function speakAction(a: SpeakAction): Promise<void> {
    if (!quick) return;
    if (a === 'cancel') await quick.controller.api.speakCancel();
    else if (a === 'stop') await quick.controller.api.stopPlayback();
    else if (a === 'replay') await quick.speak.replayLast();
    else {
      await quick.controller.api.speakUndo();
      store.clearUndoWindow();
      quick.controller.toasts.push(t('meeting.undo.retracted'));
    }
  }
  // 窗口离开撤回阶段后，旧的倒计时信息作废
  $effect(() => {
    if (chains.speak !== 'holding') store.clearUndoWindow();
  });

  // 手柄条折叠预算（01 §2.4 B-P2）：窄窗先收纪要徽章（<480 一律收；480–559 且“记录中”也在时收）
  const narrowForBadge = $derived(width > 0 && width < 480);
  const midForBadge = $derived(width > 0 && width < 560);
  // 会议结束（旁听回到 off）：纪要徽章的上一场数据作废，下一场没开纪要时不会带出旧数字
  $effect(() => {
    if (listenState === 'off') untrack(() => store.clearMinutes());
  });

  // ---- 手柄条动作（全部走真实命令；没有 quick 时是空操作，测试里单独注入）----
  const run = (id: string) => void quick?.controller.run(id);

  // 票 10：底栏发言三态是互斥 radiogroup，←/→ 循环、Home/End 到首尾；只有选中项在 Tab 序列里。
  const SPEAK_MODE_CMDS = ['cmd.speak_mode.off', 'cmd.speak_mode.hold', 'cmd.speak_mode.auto'] as const;
  function onSpeakModeKeydown(e: KeyboardEvent): void {
    rovingKeydown(e, 'horizontal', (i) => {
      const cmd = SPEAK_MODE_CMDS[i];
      if (cmd) run(cmd);
    });
  }

  /** ✕：收起字幕（UX-4）= 只清显示，不停采集/记录（WB-9）；随后给一行可撤销「字幕已收起 · 撤销」。 */
  async function hideOverlay() {
    if (!quick) return;
    const res = await quick.controller.run('cmd.overlay.hide');
    if (!res?.ok) return;
    quick.controller.toasts.push('', {
      extra: [{ label: t('overlay.collapsed.undo_line'), run: () => void quick.controller.run('cmd.overlay.show') }],
    });
  }
  // 行内「听」（2026-11-22）：每句译文都能点一次，只合成到本机耳机（不重发、不写虚拟麦）。
  // 「未念 ▶」是同一控制器件的未播状态；起播成功后由后端 `subtitle_unread.spoken_utt_id` 清除。
  async function replayUtt(id: string) {
    const n = Number(id);
    const row = view.rows.find((r) => r.id === id);
    const text = (row?.fullTrans || row?.transText || '').trim();
    if (!quick) {
      store.replay(id);
      return;
    }
    if (!Number.isFinite(n) || !row || text === '') {
      quick.controller.toasts.push(t('overlay.listen.failed'), { tone: 'warn' });
      return;
    }
    try {
      await quick.controller.api.subtitleListen(n, row.chain, text);
    } catch {
      quick.controller.toasts.push(t('overlay.listen.failed'), { tone: 'warn' });
    }
  }

  // 行内「听」合成/播放失败（后端 `tts_listen_failed`）：就地一行白话，不改这一行文字、不清未念。
  $effect(() => {
    if (store.listenFailedUtt === null) return;
    store.clearListenFailed();
    quick?.controller.toasts.push(t('overlay.listen.failed'), { tone: 'warn' });
  });

  // 记录开关：把会话 id 交给 rowOps（选词加热词等仍要会话）。字幕行本身不做改名 / 编辑 / 重试（spec §5.1）。
  // 票 26：记录开始/结束时刷新已确认名字（历史页改名后回到记录中，后续句子用新名字）。
  function onRecordChanged(p: RecordChangedData) {
    quick?.rowOps.setSessionId(p.on ? (p.record_id ?? null) : null);
    void refreshNames();
  }
  /** 票 22：把字幕选区加到某一侧（对方说=peer / 我说=mine）；同词已存在时后端幂等，这里给“已经在热词里了”。 */
  async function addSelected(side: 'peer' | 'mine') {
    if (!quick || selTerm === '' || selIssue !== null) return;
    const term = selTerm;
    try {
      const r = await quick.rowOps.addHotword(term, side);
      quick.controller.toasts.push(t(r === 'added' ? 'settings.hot.added' : 'settings.hot.exists'));
      selMenu = false;
    } catch (e) {
      // 满额等后端拒绝：就地说明原因（含「去设置里的术语表删一个词再加」），不静默丢弃。
      quick.controller.toasts.push(addToGlossaryErrorText(e), { tone: 'warn' });
    }
  }

  function neededHeight(): number {
    if (!shellEl) return 0;
    const cs = getComputedStyle(shellEl);
    const gap = parseFloat(cs.rowGap) || 0;
    const pad = (parseFloat(cs.paddingTop) || 0) + (parseFloat(cs.paddingBottom) || 0);
    // display:contents 的包装（常驻 live 区）本身没有盒子，取它的子元素；高度为 0 的空行不占 gap
    const flat = (el: Element): HTMLElement[] =>
      [...el.children].flatMap((c) => (getComputedStyle(c).display === 'contents' ? flat(c) : [c as HTMLElement]));
    const rows = flat(shellEl).filter((c) => !c.contains(listEl ?? null) && c.offsetHeight > 0);
    const chromeH = rows.reduce((s, c) => s + c.offsetHeight, 0) + gap * rows.length;
    const base = pad + chromeH + bandHeight;
    // 弹层（Aa/胶囊）开着：窗口至少要放得下 手柄条底边 + 弹层 + 一点空隙，否则弹层会被窗口边缘裁掉
    const pop = document.querySelector<HTMLElement>('.hud-pop');
    const bar = shellEl.querySelector<HTMLElement>('[data-testid="subtitle-topbar"]');
    // 底栏展开层在 shell 内、已计入 rows；只有 portal 里的弹层（行菜单/说话人）需要额外撑高
    if (popoverOpen && pop && bar && !shellEl.contains(pop)) {
      const top = shellEl.getBoundingClientRect().top;
      return Math.max(base, bar.getBoundingClientRect().bottom - top + 6 + pop.offsetHeight + 8);
    }
    return base;
  }
  $effect(() => {
    if (!fit || collapsed || barMode) return;
    void bandHeight; // 字号/行数变化 → 字幕带需要的高度变化 → 重新撑高或恢复
    void displayOpen;
    void popoverOpen;
    void degraded;
    void qs?.notice;
    void quick?.controller.toasts.current;
    void store.langHint;
    void view.reviewing;
    void store.perf;
    void store.catchupRate;
    void store.busy;
    void store.notice;
    void store.confirm;
    void store.cloudDegrades;
    void chains.speak;
    void defaultInput; // 默认输入行出现/消失 → 需要多撑一行
    // 弹层内容在 portal 里，开关当拍还没挂上：等一帧再量
    void svelteTick().then(() => {
      if (!popoverOpen || typeof requestAnimationFrame !== 'function') return void fit.request(neededHeight());
      requestAnimationFrame(() => void fit.request(neededHeight()));
    });
    void autoHint;
  });
  onDestroy(() => void fit?.release());

  // 设置页改了字幕相关配置（说话人标记样式、读屏播报…）后没有“配置已变”事件：鼠标移入字幕窗时（至多 3 秒一次）重读一次，
  // 这样用户从设置页回到会议，下一次碰字幕窗就生效，不必重开字幕窗。
  let lastRefresh = 0;
  function refreshSettings() {
    if (!quick) return;
    const now = Date.now();
    if (now - lastRefresh < 3000) return;
    lastRefresh = now;
    void quick.settings.load();
  }

  // 场景变化（套用/撤销/已改动）后重读配置：字幕外观、显示内容、字号可能随之变化
  $effect(() => {
    if (!quick) return;
    void qs?.sceneId;
    void qs?.sceneDirty;
    untrack(() => void quick.settings.load());
  });

  onMount(() => {
    store.onNamesStale = namesSoon;
    void refreshNames();
    // 读屏播报：定稿句交给 LiveRegion 的策略（见 lib/a11y/announcer.ts）
    store.announce = (ev) => void live?.push(ev);
    void connect();
    let detachQuick: (() => void) | null = null;
    let detachConfig: (() => void) | null = null;
    let detachOverlay: (() => void) | null = null;
    let detachPill: (() => void) | null = null;
    let detachReveal: (() => void) | null = null;
    let disposed = false;
    // 交互区上报：手柄条/解锁条/提示区/弹层的矩形整体替换上报（01 §2.8-7）
    const reporter = startRegionReporter(getHudDriver());
    flushRegions = () => reporter.flush();
    void getHudDriver()
      .onHandleReveal((on) => reveal.onReveal(on))
      .then((u) => {
        if (disposed) u();
        else detachReveal = u;
      })
      .catch(() => {});
    void pill.attach().then((u) => {
      if (disposed) u();
      else detachPill = u;
    });
    if (quick) {
      void quick.settings.load();
      // N-044：设置页改配置即时反映到字幕窗（鼠标移入重读仍保留，作为事件丢失时的兜底）
      void quick
        .watchConfig()
        .then((u) => {
          if (disposed) u();
          else detachConfig = u;
        })
        .catch(() => {});
      // B438：attach 自己吞了订阅错误，但仍补 catch——任何意外都不能变成未处理的拒绝
      void quick.controller
        .attach()
        .then((u) => {
          if (disposed) u();
          else detachQuick = u;
        })
        .catch(() => {});
      // ⌃⌥F → 取键并聚焦手柄条；打字入口已删除（票 speak-inline/08），字幕窗不再展开坞。
      void quick
        .watchOverlayEvents({
          onFocusHandle: () => void chrome?.focusHandle(),
          onRelocated,
          onModeChanged,
          onRecordChanged,
          onResetPosition: () => void resetWindow('pos'),
          onMinutesSeen: () => store.markMinutesSeen(),
          onAutoCaptionHint: () => onAutoCaptionHint(),
          onSpeakOffReopen: () => store.speakOffPrompt(true),
          onMinutesMode: (on) => {
            // 总结打开时把收起的小条/形态恢复成可读的展开形态（用户手动打开的意图优先）；
            // 内容本身由总结带承载，不再整窗切换。
            if (on && collapsed) void quick?.settings.setCollapsed(false);
          },
          onLinkState: (p: LinkStateData) => {
            if (p.direction === 'listen' || p.direction === 'speak') {
              liveLink = { ...liveLink, [p.direction]: p };
            }
          },
          // fix-04：断线后自动重建成功 → 一行非模态轻提示（4 秒自动消失），不打断字幕。
          // 与降级提示互斥：后端只在重建成功时发 `link_recovered`，阶梯耗尽只走 `degraded`。
          onLinkRecovered: () => {
            quick.controller.toasts.push(t('overlay.link_recovered'));
          },
        })
        .then((u) => {
          if (disposed) u();
          else detachOverlay = u;
        })
        .catch(() => {});
    }
    const timer = setInterval(() => store.tick(), tickMs);
    // 窗宽 <480px 自动隐藏原文；无 ResizeObserver（测试环境）时不测宽。
    // 用 border-box 逻辑宽：contentRect 不含 shell 的 px-4，直接当窗宽会把默认 720 算成 688（验收 P2）。
    const ro =
      typeof ResizeObserver !== 'undefined' && shellEl
        ? new ResizeObserver((es) => {
            width = measuredWidth(es[0]);
            const box = Array.isArray(es[0]?.borderBoxSize) ? es[0].borderBoxSize[0] : es[0]?.borderBoxSize;
            height = typeof box?.blockSize === 'number' ? box.blockSize : (es[0]?.contentRect?.height ?? 0);
          })
        : null;
    if (ro && shellEl) ro.observe(shellEl);
    return () => {
      store.announce = null;
      store.onNamesStale = null;
      disposed = true;
      detachQuick?.();
      detachConfig?.();
      detachOverlay?.();
      detachPill?.();
      detachReveal?.();
      reveal.dispose();
      reporter.stop();
      ro?.disconnect();
      clearInterval(timer);
      if (topbarTimer) clearTimeout(topbarTimer);
      store.detach();
      chains.dispose();
      if (!quick) pill.dispose();
    };
  });
</script>

<svelte:window
  onkeydown={(e) => {
    // 底栏展开层里（滑块/分段控件）按 Esc 也能收起；手柄条自己的 Esc 处理不受影响
    if (e.key === 'Escape' && displayOpen) displayOpen = false;
    confirmKeydown(e);
  }}
/>
<!-- 字幕窗固定深色（UI设计 §2），不跟随系统主题 -->
<div
  data-testid="overlay-shell"
  role="presentation"
  bind:this={shellEl}
  class="shell relative flex h-full flex-col gap-2 rounded-xl px-4 py-3"
  class:collapsed
  class:bar={barMode}
  class:compact={compactBottom}
  style="{look.panelStyle} {look.textStyle} {look.safeStyle} --sub-fs: {effFontSize}px; --sub-fs-raw: {effFontSizeRaw}px;"
  onmouseenter={() => {
    store.pointer(true);
    revealTopbar();
    refreshSettings();
  }}
  onmouseleave={() => store.pointer(false)}
  onpointermove={revealTopbar}
  onfocusin={revealTopbar}
>
  {#if barMode}
    <TopBar
      text={latestText}
      tone={pill.state.tone}
      statusText={pill.state.text}
      copied={barCopied}
      fontSize={cfg.barFont}
      {hotkeys}
      oncopy={() => void copyBar()}
      onsettings={() => void quick?.controller.navigate('settings/overlay')}
      onhide={() => void hideOverlay()}
    />
  {:else}
    <OverlayChrome
      bind:this={chrome}
      state={pill.state}
      announce={pill.announce}
      {collapsed}
      {latestText}
      {hotkeys}
      onhide={() => void hideOverlay()}
      onexpand={() => void quick?.settings.setCollapsed(false)}
      onpopoverchange={(open) => {
        popoverOpen = open;
        reveal.setPinned(open);
      }}
    >
      <!-- 唯一顶栏（D2）：标题「字幕」+ 只读在听 + 四开关 + 方案标识 + 收起；
           旧把手条的标题/状态已移除，其纪要徽章 / Aa 既有入口并入本栏。 -->
      <!-- 闲置 >1.5s 只有四个开关整条淡出、鼠标移动或键盘焦点进入即恢复；发言中/待确认强制可见。 -->
      <SubtitleTopBar
        title={t('overlay.region')}
        schemeLabel={schemeLabel}
        phaseLine={store.phaseLine.text}
        {phaseWord}
        translateOn={translateEffective}
        voiceOn={!!quick && quick.settings.listenVoice}
        minutesOn={!!quick && quick.settings.minutesEnabled}
        recordOn={pill.rec}
        narrow={width > 0 && width < 620}
        switchesIdle={topbarIdle}
        listenActive={listenActive}
        statusTone={topTone}
        sceneName={qs?.sceneName ?? null}
        sceneFlash={qs?.flashScene ?? false}
        {displayOpen}
        displayDisabled={restricted}
        minutesBadge={!minutesOn && listenState !== 'off' && !(narrowForBadge || (midForBadge && pill.rec)) ? store.minutesBadge : null}
        slots={topSlots}
        onTranslate={(on) => void quick?.settings.setListenEnabled(on)}
        onVoice={(on) => void quick?.settings.setListenVoice(on)}
        onMinutes={(on) => void quick?.settings.setMinutes(on)}
        onRecord={() => run('cmd.record.toggle')}
        onCollapse={() => void hideOverlay()}
        onTurnOffAll={() => void quick?.settings.turnOffListenConsumers()}
        failedCount={mine.failedRows.length}
        onFailed={() => void gotoLatestFailed()}
        onDisplay={() => {
          displayOpen = !displayOpen;
          if (displayOpen) void quick?.settings.load();
        }}
        onIconMinutes={() => {
          store.markMinutesSeen();
          void quick?.controller.navigate('minutes');
        }}
        onFocusIn={revealTopbar}
      />
    </OverlayChrome>
  {/if}
  <LiveRegion bind:this={live} enabled={announceOn} />
  {#if !collapsed && !barMode}
    <OverlayNotices>
      {#if autoHint}
        <!-- WB-12：首次因系统声音自动出窗的一次性轻提示，不新增控件行 -->
        <span class="row" data-testid="auto-caption-hint" role="status">{t('overlay.auto_caption_hint')}</span>
      {/if}
      {#if view.reviewing}
        <span class="row" data-testid="review-hint">
          {t('overlay.reviewing')}
          <button type="button" data-testid="back-latest" class="link" onclick={() => store.backToLatest()}>{t('overlay.back_latest')}</button>
        </span>
      {/if}
      {#if quick}
        <HudHealthNotice controller={quick.controller} empty={view.rows.length === 0} />
        {#if defaultInput}
          <div class="row warn" role="status" data-testid="default-input-notice" data-state={defaultInput.state}>
            <span
              >{t(
                defaultInput.original === 'gone'
                  ? 'overlay.default_input_gone'
                  : defaultInput.original === 'unknown'
                    ? 'overlay.default_input_unknown'
                    : 'overlay.default_input',
              )}</span
            >
            <button
              type="button"
              class="hud-btn"
              data-variant="quiet"
              data-testid="default-input-restore"
              onclick={() => void quick?.controller.run('cmd.auto_default.restore')}
              >{t(
                defaultInput.original === 'gone' || defaultInput.original === 'unknown'
                  ? 'overlay.default_input_open_settings'
                  : 'overlay.default_input_restore',
              )}</button
            >
          </div>
        {/if}
        <!-- N-140：一键全停/静音我的发言的常驻提示（含“原声也没出去”）与恢复入口 -->
        <OutputPauseNotice controller={quick.controller} skipPanic={view.rows.length === 0} />
        <!-- 票 06：一直说降级/失败/半句丢弃 —— 固定区如实说明停止原因 +「重新开一直说」 -->
        <LiveStoppedNotice controller={quick.controller} />
        <!-- 01 §3.4 开场说明询问（disclosure_ask）：非模态，不依赖输入坞是否展开 -->
        <DisclosureAsk />
      {/if}
      {#if degraded}
        <div role="status" data-testid="overlay-degraded" class="row warn">
          <span>{degraded}</span>
          <button type="button" class="hud-btn" data-variant="quiet" data-testid="degraded-retry" disabled={retrying} onclick={() => void retryConnect()}>{t('overlay.degraded.retry')}</button>
          {#if quick}
            <button type="button" class="hud-btn" data-variant="quiet" data-testid="degraded-open-main" onclick={() => void quick.controller.navigate('home')}
              >{t('overlay.degraded.open_main')}</button
            >
          {/if}
        </div>
      {/if}
      {#if store.perf}
        <!-- perf_warning（diar_degraded…）：后端给的白话原样显示，只提示、不改设置；12 秒后自动撤下 -->
        <div role="status" data-testid="overlay-perf" data-kind={store.perf.kind} class="row warn">
          <span>{store.perf.text}</span>
          <button type="button" class="hud-btn" data-variant="quiet" data-testid="perf-dismiss" onclick={() => store.dismissPerf()}>{t('overlay.perf.dismiss')}</button>
        </div>
      {/if}
    </OverlayNotices>
    {#if quick}<HudToastHost toasts={quick.controller.toasts} />{/if}
    <!-- lang_hint 只在没有“听不到声音”问题时占这一行（UI设计 §22.4） -->
    <LangMismatchNotice
      visible={store.langHint !== null && !qs?.notice}
      swap={store.langHint?.swap === true}
      onSwap={async () => {
        await swapLangs();
        store.dismissLangHint();
      }}
      onDismiss={() => store.dismissLangHint()}
    />
    <OverlayContent>
      {#if minutesOn}
        <SummaryBand api={minutes} translateBroken={translateBroken} finalCount={finalCount} />
      {/if}
      <section
        bind:this={listEl}
        aria-label={t('overlay.region')}
        data-testid="subtitles"
        data-reviewing={view.reviewing}
        class="subs flex-1 text-lg"
        class:review={view.reviewing}
        class:empty={view.rows.length === 0}
        style:overflow={view.reviewing ? 'auto' : 'hidden'}
        onwheel={() => store.wheel()}
      >
        {#if cloudNoDiar}
          <p class="no-diar-note" data-testid="no-diar-note">{t('overlay.speaker.cloud_no_diar')}</p>
        {/if}
        {#if view.rows.length === 0}
          <div data-testid="subtitle-empty" class="empty">
            {#if permRestricted || micOnly}
              <!-- L2-09：事实 + 唯一动作「去授权」；不假装在听、不叠第二句解释。
                   票 153：兜底时只陈述“系统声音没在录”，不把麦克风在收说成没在听。 -->
              <div class="restricted" data-testid="subtitle-restricted">
                <p class="m-0" data-testid="subtitle-restricted-fact">{t(restrictedLineKey)}</p>
                <button
                  type="button"
                  class="restricted-action"
                  data-testid="subtitle-restricted-action"
                  onclick={() => void quick?.controller.openPermSettings('system_audio')}
                  >{t('overlay.restricted.action')}</button
                >
              </div>
            {:else if stoppedNow}
              <!-- 01 §2.7「已全停」：内容区居中「已全停：…[恢复]」（有字幕行时由上方提示条承载） -->
              {#if quick}<OutputPauseNotice controller={quick.controller} centered />{/if}
              <span data-testid="subtitle-empty-stopped" class="sr-only">{t('hud.stopped')}</span>
            {:else if listenState === 'paused'}
              <!-- 01 §2.7「暂停」：说明为什么没有字幕 + [继续旁听] -->
              <p class="m-0" data-testid="subtitle-empty-paused">{t('hud.paused')}</p>
              <button type="button" class="hud-btn" data-variant="quiet" data-testid="subtitle-empty-continue" onclick={() => run('cmd.listen.pause_toggle')}>{t('overlay.listen.resume_label')}</button>
            {:else}
              {#if modelBanner}
                <!-- 票 134 6.3：缺模型时空态只留一句事实 + 一个直达下载入口；不叠第二句引导、不放权限动作。 -->
                <p class="m-0" data-testid="subtitle-empty-model-text">{t('overlay.empty.model_missing')}</p>
                <button
                  type="button"
                  class="empty-action"
                  data-testid="subtitle-empty-model-action"
                  data-target={modelBanner.action.cmd}
                  onclick={() => run(modelBanner.action.cmd)}
                >{modelBanner.action.label}</button>
              {:else if idle}
                <!-- 票 76：两句空态引导都是可点动作，不是只读说明。 -->
                <button
                  type="button"
                  class="empty-action"
                  data-testid="subtitle-empty-action-listen"
                  onclick={() => void quick?.settings.setListenEnabled(true)}
                >{idle.main}</button>
                <button
                  type="button"
                  class="empty-action sub"
                  data-testid="subtitle-empty-action-keys"
                  onclick={() => void commands.quickOpenMain('settings/keys')}
                >{idle.sub}</button>
              {/if}
            {/if}
          </div>
        {:else}
          {#if permRestricted || micOnly}
            <!-- 已有消息时权限被撤 / 麦克风兜底：不静默丢弃旧内容，只在正文上方留事实 + 去授权 -->
            <div class="row warn restricted-banner" data-testid="subtitle-restricted-banner" role="status">
              <span>{t(restrictedLineKey)}</span>
              <button
                type="button"
                class="restricted-action"
                data-testid="subtitle-restricted-banner-action"
                onclick={() => void quick?.controller.openPermSettings('system_audio')}
                >{t('overlay.restricted.action')}</button
              >
            </div>
          {/if}
          {#each scrollRows as row (row.id)}
            <SubtitleRow
              {row}
              speakerNums={cloudNoDiar ? noNums : speakerNums}
              noDiar={cloudNoDiar}
              nameOverride={cloudNoDiar ? null : (store.knownName(row.speaker)?.name ?? null)}
              nameSource={cloudNoDiar ? null : (store.knownName(row.speaker)?.source ?? null)}
              show={rowShow(show, row.chain)}
              {animMs}
              oldAlpha={oldAlpha}
              speakerStyle={cfg.speakerStyle}
              sent={row.chain === 'speak' && mine.sentIds.has(row.id)}
              failed={row.chain === 'speak' && failedRow(row.id)}
              onretry={(id) => void retryMine(id)}
              onreplay={(id) => void replayUtt(id)}
            />
          {/each}
        {/if}
      </section>
    </OverlayContent>
    <!-- 设备提示（字幕窗 §4 `device-lost`）：会中拔掉正在用的麦克风 → 固定区上方一行 + 去设置；设备回来即消失。 -->
    <DeviceLostNotice />
    {#if store.offPrompt}
      <!-- 票 11：关闭态按发言热键 → 一次性三选一（不自动外发、不改模式，除非用户选「以后都翻译」）。 -->
      <div class="off-prompt" data-testid="off-prompt" role="group" aria-label={t('overlay.off_prompt.title')}>
        <span class="off-title">{t('overlay.off_prompt.title')}</span>
        <span class="off-actions">
          <button type="button" class="hud-btn" data-variant="quiet" data-testid="off-once" onclick={() => offChoice('once')}>
            {t('overlay.off_prompt.once')}
          </button>
          <button type="button" class="hud-btn" data-variant="quiet" data-testid="off-always" onclick={() => offChoice('always')}>
            {t('overlay.off_prompt.always')}
          </button>
          <button type="button" class="hud-btn" data-variant="quiet" data-testid="off-keep" onclick={() => offChoice('keep')}>
            {t('overlay.off_prompt.keep')}
          </button>
        </span>
      </div>
    {/if}
    <!-- 底部固定区（票 05）：松手即出现「我说的」这一句，不随消息滚动；送出后移入滚动区。 -->
    <MineFixed
      view={mine}
      phase={chains.speak}
      confirm={store.confirm ? { forced: store.confirm.forced } : null}
      sendKey={hotkeys.confirm_send ?? null}
      discardKey={hotkeys.confirm_discard ?? null}
      busy={store.busy?.reason === 'processing' || store.busy?.reason === 'await_confirm' ? t('overlay.mine.busy_processing') : null}
      notice={store.notice?.text ?? null}
      onretry={(id) => void retryMine(id)}
      onabandon={abandonMine}
      onsend={(id) => void sendConfirm(id)}
      ondiscard={(id) => void discardConfirm(id)}
    />
    {#if quick}
      <SpeakProgress
        phase={chains.speak}
        undoWindow={store.undoWindow}
        micReady={store.micReady}
        undoKey={undoKeyHint(hotkeys.confirm_discard)}
        cancelKey={hotkeys.cancel ?? '⌃⌥C'}
        replayKey={hotkeys.replay ?? null}
        onAction={speakAction}
      />
    {/if}
    <!-- 云端同传降级（票 06，`cloud-degrade`）：底栏上方一行；不弹模态、不遮挡字幕正文；
         同一失败连续发生只刷新同一条；点开看原因与出路；重试成功（cloud+live）后消失；不自动切回云端。 -->
    {#each cloudDegrades as d (d.direction)}
      <div
        class="cloud-degrade"
        data-testid="cloud-degrade"
        data-code={d.code}
        data-direction={d.direction}
        role="status"
      >
        <button
          type="button"
          class="cloud-degrade-line"
          data-testid="cloud-degrade-line"
          aria-expanded={d.expanded}
          onclick={() => store.toggleCloudDegrade(d.direction)}
          >{degradeLine(d)}</button
        >
        {#if d.expanded}
          <span class="cloud-degrade-reason" data-testid="cloud-degrade-reason">{degradeReason(d.code)}</span>
          {#if d.code === 'E_LINK_AUTH'}
            {#if provider === 'gemini' && geminiAuth === 'adc'}
              <button type="button" class="hud-btn" data-variant="quiet" data-testid="cloud-degrade-fix" onclick={() => run('cmd.window.cloud')}
                >{t('overlay.clouddegrade.relogin')}</button
              >
              <span class="cloud-degrade-hint" data-testid="cloud-degrade-adc-hint">{t('overlay.clouddegrade.adc_hint')}</span>
              <button
                type="button"
                class="hud-btn" data-variant="quiet"
                data-testid="cloud-degrade-retry"
                onclick={() => run(d.direction === 'speak' ? 'cmd.link.retry.speak' : 'cmd.link.retry')}
                >{t('overlay.clouddegrade.retry')}</button
              >
            {:else}
              <!-- 豆包 / Gemini API Key：凭据由用户填写，绝不显示 gcloud 重登提示。 -->
              <button type="button" class="hud-btn" data-variant="quiet" data-testid="cloud-degrade-fix" onclick={() => run('cmd.window.cloud')}
                >{t('overlay.clouddegrade.fill_key')}</button
              >
            {/if}
          {:else if d.code === 'E_LINK_UNCONFIGURED'}
            <!-- 凭据从未填写：只给「去填写 Key」，不走重登/重试（与 E_LINK_AUTH 的服务端拒绝区分）。 -->
            <button type="button" class="hud-btn" data-variant="quiet" data-testid="cloud-degrade-fix" onclick={() => run('cmd.window.cloud')}
              >{t('overlay.clouddegrade.fill_key')}</button
            >
          {:else if d.code === 'E_LINK_AUDIO'}
            <!-- spec/errors.md：E_LINK_AUDIO 的出口是设备状态页（耳机输出 / 虚拟麦克风）。 -->
            <button type="button" class="hud-btn" data-variant="quiet" data-testid="cloud-degrade-devices" onclick={() => run('cmd.window.main')}
              >{t('overlay.clouddegrade.to_devices')}</button
            >
            {#if !fallbackLocal}
              <button
                type="button"
                class="hud-btn" data-variant="quiet"
                data-testid="cloud-degrade-to-local"
                onclick={() => void quick?.settings.setSchemeLocal(d.direction)}
                >{t('overlay.clouddegrade.to_local')}</button
              >
            {/if}
          {:else}
            <button
              type="button"
              class="hud-btn" data-variant="quiet"
              data-testid="cloud-degrade-retry"
              onclick={() => run(d.direction === 'speak' ? 'cmd.link.retry.speak' : 'cmd.link.retry')}
              >{t('overlay.clouddegrade.retry')}</button
            >
            {#if !fallbackLocal}
              <!-- fallback_local=false 不自动回本地：spec/errors.md 要求所有 E_LINK_* 都给「回本地」出口。 -->
              <button
                type="button"
                class="hud-btn" data-variant="quiet"
                data-testid="cloud-degrade-to-local"
                onclick={() => void quick?.settings.setSchemeLocal(d.direction)}
                >{t('overlay.clouddegrade.to_local')}</button
              >
            {/if}
          {/if}
        {/if}
      </div>
    {/each}
    <!-- §4：底栏常驻只有发言三态（按住说话 / 一直说 / 关闭）；不需要时（收起/小条）整条不出现、不占位。
         一直说短按不开启（验收 36），长按 0.5 秒生效；开着时单击关闭。总结模式保留原位（验收 32）。 -->
    <div class="bottom-bar" class:compact={compactBottom} data-compact={compactBottom ? 'true' : undefined} data-testid="bottom-bar" role="toolbar">
      <div
        class="speak-mode"
        data-testid="speak-mode"
        role="radiogroup"
        aria-label={t('overlay.speakmode.label')}
        tabindex="-1"
        onkeydown={onSpeakModeKeydown}
      >
        <button
          type="button"
          class="mode-btn"
          class:on={speakMode === 'off'}
          role="radio"
          aria-checked={speakMode === 'off'}
          aria-label={t('overlay.speakmode.off')}
          title={t('overlay.speakmode.off')}
          tabindex={speakMode === 'off' ? 0 : -1}
          data-testid="speak-mode-off"
          onclick={() => run('cmd.speak_mode.off')}
        >
          {#if compactBottom}<MicOff size={15} aria-hidden="true" />{:else}{t('overlay.speakmode.off')}{/if}
        </button>
        <button
          type="button"
          class="mode-btn"
          class:on={speakMode === 'hold'}
          role="radio"
          aria-checked={speakMode === 'hold'}
          aria-label={t('overlay.speakmode.hold')}
          title={t('overlay.speakmode.hold')}
          tabindex={speakMode === 'hold' ? 0 : -1}
          data-testid="speak-mode-hold"
          onclick={() => run('cmd.speak_mode.hold')}
        >
          {#if compactBottom}<Mic size={15} aria-hidden="true" />{:else}{t('overlay.speakmode.hold')}{/if}
        </button>
        <button
          type="button"
          class="mode-btn"
          class:on={speakMode === 'auto'}
          role="radio"
          aria-checked={speakMode === 'auto'}
          aria-label={t('overlay.speakmode.auto')}
          title={t('overlay.speakmode.auto')}
          tabindex={speakMode === 'auto' ? 0 : -1}
          data-testid="speak-mode-auto"
          onclick={() => run('cmd.speak_mode.auto')}
        >
          {#if compactBottom}<Radio size={15} aria-hidden="true" />{:else}{t('overlay.speakmode.auto')}{/if}
        </button>
      </div>
      {#if speakMode === 'hold'}
        <!-- 仅在按住模式出现：预先勾好「自动发送」= 写 send confirm 的反面（speak.confirm=false）。 -->
        <label
          class="auto-send"
          class:on={autoSend}
          title={autoSend ? t('overlay.bottom.auto_send_on') : t('overlay.bottom.auto_send')}
          data-testid="auto-send"
        >
          <input
            type="checkbox"
            checked={autoSend}
            onchange={(e) => void quick?.settings.setAutoSend(e.currentTarget.checked)}
          />
          {#if compactBottom}
            <Send size={14} aria-hidden="true" />
            <span class="sr-only">{autoSend ? t('overlay.bottom.auto_send_on') : t('overlay.bottom.auto_send')}</span>
          {:else}
            <span>{autoSend ? t('overlay.bottom.auto_send_on') : t('overlay.bottom.auto_send')}</span>
          {/if}
        </label>
      {/if}
    </div>
    {#if selTerm !== ''}
      <!-- 票 22 / U-19：底栏只在字幕正文有选区时出现「加入热词」；取消选区立即消失、不占位。
           mousedown 阻止默认，避免点按钮时先清掉正文选区（否则按钮在 click 前就消失）。 -->
      <div
        class="hud-pop glossary-bar"
        data-testid="glossary-bar"
        role="toolbar"
        tabindex="-1"
        aria-label={t('glossary.selection.add')}
        onmousedown={(e) => e.preventDefault()}
      >
        {#if selIssue === 'too_long'}
          <span class="glossary-hint" role="status" data-testid="glossary-too-long">{t('glossary.selection.too_long')}</span>
        {:else if !selMenu}
          <button type="button" class="hud-btn" data-variant="quiet" data-testid="glossary-add" onclick={() => (selMenu = true)}>
            {t('glossary.selection.add')}
          </button>
        {:else}
          <button type="button" class="hud-btn" data-variant="quiet" data-testid="glossary-peer" onclick={() => void addSelected('peer')}>
            {t('glossary.selection.peer')}
          </button>
          <button type="button" class="hud-btn" data-variant="quiet" data-testid="glossary-mine" onclick={() => void addSelected('mine')}>
            {t('glossary.selection.mine')}
          </button>
          {#if cloudGemini}
            <span class="glossary-hint" role="status" data-testid="glossary-cloud-hint">{t('glossary.proj.hint')}</span>
          {/if}
        {/if}
      </div>
    {/if}
    {#if displayOpen}
      <!-- 底栏展开层（UX-17）：未念计数 + 显示内容切换；关掉即不存在、不占位 -->
      <div class="hud-pop bottom-expand" data-testid="bottom-expand" role="region" aria-label={t('hud.display')}>
        {#if store.unread.count > 0}
          <span class="bottom-unread" data-testid="bottom-unread">{tf('overlay.unspoken.count', { n: String(store.unread.count) })}</span>
        {/if}
        <DisplayPopover
          {show}
          fontSize={cfg.fontSize}
          opacity={cfg.opacity}
          rec={pill.rec}
          writable={!!quick}
          saveFailed={quick?.settings.saveFailed ?? false}
          onshow={pickShow}
          onfont={(px) => void quick?.settings.setFontSize(px)}
          onopacity={(pct) => void quick?.settings.setOpacity(pct / 100)}
          onrec={() => run('cmd.record.toggle')}
          oncollapse={() => {
            displayOpen = false;
            void quick?.settings.setCollapsed(true);
          }}
          onresetpos={() => void resetWindow('pos')}
          onresetsize={() => void resetWindow('size')}
          onmore={() => {
            displayOpen = false;
            void quick?.controller.navigate('settings/overlay');
          }}
          onretry={() => void quick?.settings.retryFailed()}
        />
      </div>
    {/if}
    {#if !collapsed && !barMode && quick}<ResizeGrip />{/if}
  {/if}
</div>

<style>
  .shell {
    color: var(--hud-ink);
    overflow: hidden;
  }
  .shell.compact {
    padding-top: 6px;
    padding-bottom: 6px;
    gap: 4px;
  }
  .shell.compact .subs {
    min-height: 1.5em;
  }
  .shell.collapsed,
  .shell.bar {
    padding-top: 4px;
    padding-bottom: 4px;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    font-size: var(--hud-fs);
    color: var(--hud-ink-2);
  }
  .row.warn {
    color: var(--hud-warn);
  }
  /* 云端同传降级（票 06）：底栏上方一行状态位，可点开；不遮挡正文、不弹模态。 */
  .cloud-degrade {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    font-size: var(--hud-fs);
    color: var(--hud-warn);
    border-radius: var(--hud-r-sm);
    background: var(--hud-warn-soft);
    padding: 2px var(--space-2);
  }
  .cloud-degrade-line {
    border: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    padding: 0;
    cursor: pointer;
    text-align: left;
  }
  .cloud-degrade-line:focus-visible {
    outline: 2px solid var(--hud-ink);
    border-radius: var(--hud-r-sm);
  }
  .cloud-degrade-reason,
  .cloud-degrade-hint {
    font-size: var(--hud-fs);
    color: var(--hud-ink-2);
  }
  /* 顶栏闲置淡出已下沉到 SubtitleTopBar 的开关容器（只藏四个开关，状态/标题/收起不藏；
     字幕窗 §5.8，验收 P1-2）。这里不再有整条包裹层。 */
  /* 消息区保底一行可见：总结带无论展开与否都不能把字幕挤没（字幕窗 §6.2） */
  .subs {
    min-height: 4.2em;
  }
  /* 字幕窗 §5.8：新句在底、旧句从顶部被裁掉（底部对齐，不裁底部）；行不压缩。 */
  .subs:not(.empty) {
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
  }
  .subs:not(.empty) > :global(*) {
    flex: none;
  }
  /* 回看是滚动容器：`justify-content:flex-end` 会让列向内容从顶部溢出、起始侧无法滚到
     （验收 P1-3）。回看改用 flex-start；进入回看时 JS 仍滚到底部显示最新句。 */
  .subs.review {
    justify-content: flex-start;
  }
  /* 顶部约一行渐隐，提示上面还有旧句；回看（滚动）时不加遮罩，避免遮住自己滚上去的内容。
     渐隐高度跟随译文字号（验收 P2-1）：1.4em 相对 --sub-fs，拖宽放大字号时同步变高。 */
  .subs:not(.empty):not(.review) {
    -webkit-mask-image: linear-gradient(
      to bottom,
      transparent 0,
      var(--hud-mask-opaque) calc(var(--sub-fs) * 1.4),
      var(--hud-mask-opaque) 100%
    );
    mask-image: linear-gradient(
      to bottom,
      transparent 0,
      var(--hud-mask-opaque) calc(var(--sub-fs) * 1.4),
      var(--hud-mask-opaque) 100%
    );
  }
  /* 空态 / 受限：内容在正文区居中（帧 L2-01、L2-09） */
  .subs.empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    text-align: center;
  }
  /* 票 30：空态不画外层卡片框，说明与单个动作直接落在背景上；不填底色，避免在 0.7 透明度下压低文字对比度。 */
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    max-width: 34em;
    padding: 0 8px;
    color: var(--hud-ink-2);
  }
  /* 第一个动作是主入口（开始看对方）：细线小表面 + ink 文字；第二个是次要的键位说明，退回文字动作。 */
  .empty-action {
    min-height: 28px;
    padding: 3px 12px;
    border: 1px solid var(--hud-line);
    border-radius: var(--hud-r-sm);
    background: var(--hud-fill-faint);
    color: var(--hud-ink);
    font: inherit;
    font-size: var(--hud-fs-body);
    cursor: pointer;
    transition:
      background-color var(--dur) var(--ease),
      border-color var(--dur) var(--ease);
  }
  .empty-action:hover {
    background: var(--hud-hover);
  }
  .empty-action:active {
    background: var(--hud-active);
  }
  .empty-action.sub {
    min-height: 24px;
    margin-top: 0;
    padding: 2px 8px;
    border-color: transparent;
    background: transparent;
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
  }
  .empty-action.sub:hover {
    background: transparent;
    color: var(--hud-ink);
    text-decoration: underline;
  }
  /* HUD 行内文字按钮的皮肤统一在 styles/hud.css `.hud-btn[data-variant='quiet']`（票 15）。 */
  .link {
    background: none !important;
    border: 0;
    padding: 0;
    min-height: 0;
    color: inherit;
    text-decoration: underline;
    cursor: pointer;
  }
  /* L2-09 受限：事实 + 唯一动作；旧消息保留时作为正文上方的一行，不遮内容 */
  .restricted {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: center;
    gap: var(--space-2);
  }
  /* 票 26：云端无 diarization 的事实说明；一行弱化小字，不抢字幕 */
  .no-diar-note {
    margin: 0 0 4px;
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
    line-height: 1.4;
  }
  .restricted-banner {
    padding: 4px 10px;
    border-radius: var(--hud-r);
    background: var(--hud-warn-soft);
    color: var(--hud-ink);
  }
  /* L2-09 唯一出口：实心主操作，不能再是正文同型文字 */
  .restricted-action {
    min-height: 0;
    height: 28px;
    padding: 0 var(--space-3);
    white-space: nowrap;
    border: 0;
    border-radius: var(--hud-r-sm);
    background: var(--hud-accent-primary);
    color: var(--hud-on-accent-primary);
    font-size: var(--hud-fs-body);
    font-weight: 500;
    cursor: pointer;
    transition: background-color var(--dur) var(--ease);
  }
  .restricted-action:hover {
    background: color-mix(in srgb, var(--hud-accent-primary) 88%, black);
  }
  .restricted-action:active {
    background: color-mix(in srgb, var(--hud-accent-primary) 82%, black);
  }
  .restricted-action:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  /* §4 底栏：两个紧凑常驻入口；状态色只做底，文字仍用 ink（状态色不当正文） */
  .bottom-bar {
    display: flex;
    flex-shrink: 0;
    align-items: center;
    gap: var(--space-1);
    padding-top: 2px;
    /* 固定区与正文之间的一条细线；用阴影画，不额外占高度。 */
    box-shadow: 0 -1px 0 var(--hud-line);
  }
  .bottom-bar.compact .mode-btn {
    width: 32px;
    height: 32px;
    padding: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }
  .bottom-bar.compact .auto-send {
    min-width: 32px;
    min-height: 32px;
    justify-content: center;
  }
  /* 发言方式三态分段控件（唯一真值 speak.mode；off/hold/auto 互斥） */
  .speak-mode {
    display: inline-flex;
    align-items: center;
    padding: 2px;
    border-radius: var(--hud-r-sm);
    background: var(--hud-fill-faint);
  }
  .mode-btn {
    min-height: 0;
    height: 22px;
    padding: 0 var(--space-2);
    border: 0;
    border-radius: var(--hud-r-sm);
    background: transparent;
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
    white-space: nowrap;
    cursor: pointer;
    transition:
      background-color var(--dur) var(--ease),
      color var(--dur) var(--ease);
  }
  .mode-btn:hover {
    color: var(--hud-ink);
  }
  .mode-btn:active {
    background: var(--hud-fill-faint);
  }
  .mode-btn.on {
    background: var(--hud-active);
    color: var(--hud-ink);
  }
  .mode-btn:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  /* 底栏「自动发送」勾选：仅按住模式渲染；勾上即跳过确认（写 speak.confirm=false） */
  .auto-send {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0 var(--space-1);
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
    white-space: nowrap;
    cursor: pointer;
    transition: color var(--dur) var(--ease);
  }
  .auto-send:hover {
    color: var(--hud-ink);
  }
  .auto-send input {
    margin: 0;
    accent-color: var(--hud-speak);
  }
  /* 票 11：开着「自动发送」时必须有看得见的状态（同一勾选框，点文字/勾都能关）。 */
  .auto-send.on {
    color: var(--hud-speak);
  }
  .auto-send input:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  /* 票 11：关闭态一次性三选一（固定区样式，不另开窗口） */
  .off-prompt {
    flex: none;
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
    padding: 6px 10px;
    border-radius: var(--hud-r);
    background: var(--hud-speak-soft);
    border-right: 2px solid var(--hud-speak);
  }
  .off-title {
    font-size: var(--hud-fs);
    font-weight: 600;
    color: var(--hud-speak);
  }
  .off-actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1);
  }
  /* 底栏展开层（UX-17）：只在需要时渲染，进文档流、关闭即不占位 */
  .bottom-expand {
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
    padding: var(--space-2);
    border: 1px solid var(--hud-line);
    border-radius: var(--hud-r);
    background: var(--hud-pop-bg);
  }
  .bottom-unread {
    font-size: var(--hud-fs);
    color: var(--hud-ink-2);
  }
  /* 票 22：选词加入热词的底栏。只在有选区时进文档流，不需要时不占位。 */
  .glossary-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1);
    padding: var(--space-1) var(--space-2);
    border: 1px solid var(--hud-line);
    border-radius: var(--hud-r);
    background: var(--hud-pop-bg);
  }
  .glossary-hint {
    font-size: var(--hud-fs);
    color: var(--hud-warn);
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
</style>
