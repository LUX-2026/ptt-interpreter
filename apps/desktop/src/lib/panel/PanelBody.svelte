<script lang="ts">
  // 快捷面板 8 段主体（票 47 / 快捷面板 §3）：运行 → 设备 → 听 → 说 → 记 → 语言 → 术语表 → 出口。
  // 票 56（§8 / U-25）：运行 + 设备固定在上、出口固定在底部，中间 5 段在面板内部纵向滚动；
  // 面板高度上限 = 屏幕可用高度的 70%（maxHeight 由宿主算好传入，Infinity = 不限）。
  // 只负责按固定顺序装配与把内容高度报给窗口；数据与动作全部由宿主注入（测试可直接挂本组件）。
  import { onMount, tick } from 'svelte';
  import { t } from '$lib/i18n';
  import type { SharedDerivedState } from '$lib/stores/shared-derived';
  import type { CloudStatusDto, DeviceWarningDto } from '$lib/bindings';
  import type { LinkConfigView, Provider, Scheme } from '$lib/link/scheme';
  import { speakBlockedByListenSource, type ListenSource, type ListenSourceView } from '$lib/listen/source';
  import DeviceGroup from './DeviceGroup.svelte';
  import ExitGroup from './ExitGroup.svelte';
  import { fitPanelHeight, frameHeightOf, measurePanelFit } from './fit';
  import GlossaryGroup from './GlossaryGroup.svelte';
  import LanguageGroup from './LanguageGroup.svelte';
  import ListenGroup from './ListenGroup.svelte';
  import RecordGroup from './RecordGroup.svelte';
  import RunGroup from './RunGroup.svelte';
  import SpeakGroup from './SpeakGroup.svelte';
  import type { GlossaryLike } from './panel-model';
  import { groupMuted } from './panel-model';

  let {
    derived,
    recording = false,
    /** 面板重新显示计数（宿主订阅窗口获焦 / visibilitychange）；每次隐藏→可见递增（票 29）。 */
    displaySeq = 0,
    minutesOn = false,
    translateOn = false,
    subtitleOn = false,
    listenVoiceOn = false,
    speakMode = 'off',
    /** journey 审查：确认卡只在真正发言后出现；宿主据 `speak_mic_state` 置位。 */
    speakAttempted = false,
    mic,
    ttsOut,
    config = null,
    /** 票 13：`get_config` 读取态；不是 ready 时整块配置区换成 unknown + 重试。 */
    configState = 'ready',
    onRetryConfig = undefined,
    link = null,
    linkConsent = { gemini: false, doubao: false },
    cloudStatus = null,
    onRetryCloudStatus = undefined,
    inputName,
    outputName,
    inputs = [],
    outputs = [],
    mine = 'zh',
    peer = 'en',
    tables = [],
    hotkeys = {},
    deviceTouched = false,
    warnings = [],
    undoVisible = false,
    undoNotice = false,
    permissionDenied = false,
    micDenied = false,
    phaseLine = null,
    toast = '',
    maxHeight = Number.POSITIVE_INFINITY,
    onToggleRun,
    onGoFix,
    onSetInput,
    onSetOutput,
    onSetConfig,
    onPreviewVoice,
    onOpenModels,
    onToggleTranslate,
    onToggleSubtitle,
    onToggleListenVoice,
    onSetLinkScheme,
    onSetLinkProvider,
    onSetLinkMode,
    onConfirmLinkConsent,
    onConfigureLink,
    onSetSpeakMode,
    onOpenPhrases,
    onToggleRecord,
    onToggleMinutes,
    onSetLang,
    onSwapLang,
    onToggleGlossary,
    onOpenGlossarySettings,
    onOpenMain,
    onOpenLast = () => {},
    onQuit,
    onInstallVmic,
    onVmicAcknowledge,
    vmicStatus = null,
    onFixWarnings,
    onHeight,
    listenSource = null,
    onSetListenSource,
    onSetRoomMic,
  }: {
    derived: SharedDerivedState;
    recording?: boolean;
    /** 面板重新显示计数；每次隐藏→可见递增，内容区据此重新定位记录组（票 29）。 */
    displaySeq?: number;
    minutesOn?: boolean;
    /** 翻译字幕（`listen.enabled` 手动意愿）。 */
    translateOn?: boolean;
    /** 字幕窗可见性（`subtitle.enabled`）：不是翻译字幕的有效值。 */
    subtitleOn?: boolean;
    listenVoiceOn?: boolean;
    /** journey 审查：`speak_mic_state` 出现过 = 真正发过言；确认卡据此出现。 */
    speakAttempted?: boolean;
    /** 发言方式（`speak.mode`，面板三态分段控件同一份真值）。 */
    speakMode?: 'off' | 'hold' | 'auto';
    mic?: string | null;
    ttsOut?: string | null;
    /** 同一份配置；两槽声音从这里解析实际在用的声音。 */
    config?: Record<string, unknown> | null;
    /** 票 13：配置读取态；loading / failed 时不能按缺省值 / 旧值渲染配置区。 */
    configState?: 'loading' | 'ready' | 'failed';
    onRetryConfig?: () => void;
    /** 双同传方案（票 05）：两方向各自独立，读写 `link.*`；null = 不渲染方案控件（独立测试壳）。 */
    link?: LinkConfigView | null;
    /** 首次告知按服务商记账（`link.cloud.consent.*`）。 */
    linkConsent?: Record<Provider, boolean>;
    cloudStatus?: CloudStatusDto | null;
    /** 票 13：`cloud_status` unknown 时在方案处就地重试。 */
    onRetryCloudStatus?: () => void;
    inputName: string;
    outputName: string;
    inputs?: { name: string; uid?: string }[];
    outputs?: { name: string; uid?: string }[];
    mine?: string;
    peer?: string;
    tables?: readonly GlossaryLike[];
    hotkeys?: { hold?: string; toggle?: string };
    /** 运行关着时改过设备（设备组尾提示）。 */
    deviceTouched?: boolean;
    /** 设备设反提醒（票 07）：与设备状态页同一判据与文案，会中面板也可见。 */
    warnings?: readonly DeviceWarningDto[] | null;
    undoVisible?: boolean;
    /** 停运行时字幕有内容且记录关着：撤销行追加「这次的字幕不会保存」（WB-1 修订）。 */
    undoNotice?: boolean;
    /** 权限明确被拒（票 76）：运行组给同一句重启提示 + 同一个重启动作。 */
    permissionDenied?: boolean;
    /** 只有麦克风被拒（票 132 PERM-3）：说组置灰并写明原因，旁听不受影响。 */
    micDenied?: boolean;
    /** 链路卡住 ≥5 秒的只读事实（票 76）。 */
    phaseLine?: string | null;
    toast?: string;
    /** 面板最大高度（屏幕可用高度的 70%，逻辑像素）；Infinity = 不限（浏览器演示 / 测试）。 */
    maxHeight?: number;
    onToggleRun: (enabled: boolean) => void;
    onGoFix?: () => void;
    onSetInput: (name: string | null) => void;
    onSetOutput: (name: string | null) => void;
    /** 写入声音槽（patch 只含该语言的 voice.* 键）。 */
    onSetConfig: (patch: Record<string, unknown>) => void;
    onPreviewVoice: (args: { lang: 'zh' | 'en'; engine: string; voice: string | null }) => void;
    /** 深链到主窗口模型页「说出来」组。 */
    onOpenModels?: (anchor: string) => void;
    /** 翻译字幕（`listen.enabled`）：与字幕窗顶栏第一开关同一份真值。 */
    onToggleTranslate?: (on: boolean) => void;
    /** 字幕窗可见性（`subtitle.enabled`）：只显隐窗口，不启动翻译。 */
    onToggleSubtitle: (on: boolean) => void;
    onToggleListenVoice: (on: boolean) => void;
    /** 方案按方向独立写入（`link.listen.scheme` / `link.speak.scheme`）。 */
    onSetLinkScheme?: (direction: 'listen' | 'speak', next: Scheme) => void;
    onSetLinkProvider?: (next: Provider) => void;
    onSetLinkMode?: (next: string) => void;
    /** 首次告知确认（provider 记账；scheme=cloud 时同时切该方向）。 */
    onConfirmLinkConsent?: (direction: 'listen' | 'speak', provider: Provider, scheme: Scheme | null) => void;
    onConfigureLink?: () => void;
    onSetSpeakMode: (mode: 'off' | 'hold' | 'auto') => void;
    /** 票 76：打开常用语列表（设置二级页）。 */
    onOpenPhrases?: () => void;
    onToggleRecord: (on: boolean) => void;
    onToggleMinutes: (on: boolean) => void;
    onSetLang: (which: 'mine' | 'peer', value: string) => void;
    onSwapLang: () => void;
    onToggleGlossary: (id: string, on: boolean) => void;
    onOpenGlossarySettings: () => void;
    onOpenMain: () => void;
    /** 出口「上次会议」：带 session id 直达该场（票 06 / WB-13）。 */
    onOpenLast?: (sessionId: number) => void;
    onQuit: () => void;
    onInstallVmic: () => void;
    /** 首次发言一次性确认卡：确认后写 `devices.virtual_mic_ack`。 */
    onVmicAcknowledge?: () => void;
    /** 后端四态快照；null = 未接线/读不到，不显示确认卡。 */
    vmicStatus?: import('$lib/vmic/logic').VmicStatus | null;
    /** 设备设反提醒的出口（打开系统声音设置）；按动作串分别打开输出页/输入页，只跳转不替用户改设备。 */
    onFixWarnings?: (action: string) => void;
    /** 内容高度（窗口据此收缩，票 47；上限与滚动归票 56）。 */
    onHeight?: (height: number) => void;
    /** 听源（ADR-0023 / 票 A4）：与首页同一份 `link.listen.*`；null = 独立测试壳不渲染。 */
    listenSource?: ListenSourceView | null;
    onSetListenSource?: (next: ListenSource) => void;
    onSetRoomMic?: (uid: string | null) => void;
  } = $props();

  let root = $state<HTMLElement | null>(null);
  let scrollerEl = $state<HTMLElement | null>(null);
  /** 固定区上下两块（运行 + 设备 / 出口）：窗口高度必须连它们一起算（item 194）。 */
  let pinTopEl = $state<HTMLElement | null>(null);
  let pinBottomEl = $state<HTMLElement | null>(null);
  let fadeBelow = $state(false);
  /** 上次定位时的显示计数；-1 = 本次记录开始后还没定位过（票 29）。 */
  let revealedAtSeq = -1;
  // 会话进行中（票 22）：复用共享派生的既有真值（记录 / 在听 / 一直说），不新起本地布尔。
  // 与主窗 `sessionActive(recording | listen 链 | speak 链)` 同义：本场已按旧链路参数建连，改了下次才生效。
  const sessionActiveNow = (d: SharedDerivedState): boolean => d.recording || d.listen.active || d.onAir;

  /** 滚动区底部淡出：还有内容在下方时显示（与字幕窗总结带同款渐变，票 21）。 */
  function updateFade(): void {
    const el = scrollerEl;
    fadeBelow = !!el && el.clientHeight > 0 && el.scrollTop + el.clientHeight < el.scrollHeight - 1;
  }

  /**
   * 把「内容高度」报给窗口（item 194）：占位阶段不报，就绪后按固定区 + 滚动区内容量。
   * 不能报 `<main>` 自己的盒子——它被 `max-height: …100vh` 夹在当前窗口高度上，
   * 报一次占位矮值就把窗口钉死在那，之后再也长不高（听源所在分组被切在窗外）。
   * 再加上 `.panel` 自己的竖向内边距与边框（{@link frameHeightOf}）：三块之外那 22px 也要装进窗口。
   */
  function reportHeight(): void {
    const height = fitPanelHeight(
      configState === 'ready',
      measurePanelFit(pinTopEl, scrollerEl, pinBottomEl),
    );
    if (height !== null) onHeight?.(height + frameHeightOf(root));
  }

  // 配置就绪这一刻内容才真正出现：补量一次（占位阶段 reportHeight 自己不上报）。
  $effect(() => {
    if (configState !== 'ready') return;
    queueMicrotask(reportHeight);
  });

  // 上下两块固定区的盒子变了（字号、换行、设备名变长）也要重算窗口高度：
  // 它们不在滚动区里，滚动区的 ResizeObserver 看不到这种变化。
  $effect(() => {
    const top = pinTopEl;
    const bottom = pinBottomEl;
    if (!top || !bottom) return;
    reportHeight();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(reportHeight);
    ro.observe(top);
    ro.observe(bottom);
    return () => ro.disconnect();
  });

  // 票 21：记录中打开面板时把记录组带到视口顶部，保证「停止记录」首屏可见且不从半截分组开始。
  // 票 29：面板 hide 不销毁；每次由隐藏变可见（displaySeq 递增）都要重新定位，不能只滚一次。
  $effect(() => {
    const seq = displaySeq;
    if (!recording) {
      revealedAtSeq = -1;
      return;
    }
    if (revealedAtSeq === seq || !scrollerEl) return;
    revealedAtSeq = seq;
    void tick().then(() => {
      scrollerEl
        ?.querySelector<HTMLElement>('[data-testid="panel-record-group"]')
        ?.scrollIntoView?.({ block: 'start' });
      updateFade();
    });
  });

  onMount(() => {
    if (!root) return;
    reportHeight();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(reportHeight);
    ro.observe(root);
    return () => ro.disconnect();
  });

  // 内容增减 / 宽度变化后重算底部淡出与窗口高度；滚动手势由 onscroll 直接更新。
  // 用 `$effect` 盯 `scrollerEl`：配置就绪前滚动区还不存在，挂 `onMount` 会永远挂不上。
  $effect(() => {
    const el = scrollerEl;
    if (!el) return;
    updateFade();
    reportHeight();
    if (typeof ResizeObserver === 'undefined' || typeof MutationObserver === 'undefined') return;
    const ro = new ResizeObserver(() => {
      updateFade();
      reportHeight();
    });
    ro.observe(el);
    const mo = new MutationObserver(() => {
      updateFade();
      reportHeight();
    });
    mo.observe(el, { childList: true, subtree: true, characterData: true });
    return () => {
      ro.disconnect();
      mo.disconnect();
    };
  });
</script>

<main
  class="panel"
  data-testid="panel-shell"
  aria-label={t('panel.aria')}
  style:max-height={Number.isFinite(maxHeight) ? `min(${maxHeight}px, 100vh)` : '100vh'}
  bind:this={root}
>
  {#if configState !== 'ready'}
    <!-- 票 13：配置读不到 = unknown；不渲染按缺省值填出来的各组，只留一句事实 + 重试。 -->
    <div class="config-unknown" role="status" data-testid="panel-config-unknown">
      <span>{configState === 'loading' ? t('common.loading') : t('config.read_unknown')}</span>
      {#if configState === 'failed' && onRetryConfig}
        <button type="button" class="config-retry" data-testid="panel-config-retry" onclick={onRetryConfig}>
          {t('common.retry')}
        </button>
      {/if}
    </div>
  {:else}
  <!-- 固定区上部（§8 / U-25）：运行与设备两组在任意滚动位置都不滚出视野。 -->
  <div class="pin" data-testid="panel-fixed-top" bind:this={pinTopEl}>
    <RunGroup
      runEnabled={derived.runEnabled}
      state={derived}
      {undoVisible}
      {undoNotice}
      {permissionDenied}
      {phaseLine}
      onToggleRun={onToggleRun}
      onGoFix={onGoFix}
    />

    <DeviceGroup
      runEnabled={derived.runEnabled}
      {deviceTouched}
      {inputName}
      {outputName}
      {inputs}
      {outputs}
      {mic}
      {ttsOut}
      {config}
      {warnings}
      onSetInput={onSetInput}
      onSetOutput={onSetOutput}
      onSetConfig={onSetConfig}
      onPreviewVoice={onPreviewVoice}
      onFixWarnings={onFixWarnings}
      {onOpenModels}
    />
  </div>

  <!-- 滚动区（§8 / U-25）：听 → 说 → 记 → 语言 → 术语表；只在需要时出现纵向滚动条，永不横向滚动。 -->
  <div class="scroll-wrap" data-testid="panel-scroll-wrap">
    <div class="scroller" data-testid="panel-scroll" bind:this={scrollerEl} onscroll={updateFade}>
    <div
      class="muted-wrap"
      class:muted={groupMuted(derived.runEnabled, 'listen')}
      inert={groupMuted(derived.runEnabled, 'listen')}
    >
      <ListenGroup
        on={listenVoiceOn}
        onToggle={onToggleListenVoice}
        {translateOn}
        onToggleTranslate={onToggleTranslate}
        {subtitleOn}
        onToggleSubtitle={onToggleSubtitle}
        {minutesOn}
        onToggleMinutes={onToggleMinutes}
        {link}
        {linkConsent}
        {cloudStatus}
        {onRetryCloudStatus}
        {config}
        onSetLinkScheme={(next) => onSetLinkScheme?.('listen', next)}
        onSetLinkProvider={onSetLinkProvider}
        onSetLinkMode={onSetLinkMode}
        onConfirmLinkConsent={(provider, scheme) => onConfirmLinkConsent?.('listen', provider, scheme)}
        onConfigureLink={onConfigureLink}
        sessionRunning={sessionActiveNow(derived)}
        unreadDisabledReason={derived.conclusion.level === 'sharing' ? 'share' : null}
        {listenSource}
        {inputs}
        roomLegFailed={derived.roomLegFailed}
        {onSetListenSource}
        {onSetRoomMic}
      />
    </div>

    <div
      class="muted-wrap"
      class:muted={groupMuted(derived.runEnabled, 'speak')}
      inert={groupMuted(derived.runEnabled, 'speak')}
    >
      <SpeakGroup
        mode={speakMode}
        {displaySeq}
        {micDenied}
        {speakAttempted}
        holdKeys={hotkeys.hold}
        toggleKeys={hotkeys.toggle}
        vmicMissing={derived.vmicMissing}
        {link}
        {linkConsent}
        {cloudStatus}
        {onRetryCloudStatus}
        {config}
        onSetLinkScheme={(next) => onSetLinkScheme?.('speak', next)}
        onSetLinkProvider={onSetLinkProvider}
        onSetLinkMode={onSetLinkMode}
        onConfirmLinkConsent={(provider, scheme) => onConfirmLinkConsent?.('speak', provider, scheme)}
        onConfigureLink={onConfigureLink}
        sessionRunning={sessionActiveNow(derived)}
        onSetMode={onSetSpeakMode}
        onInstall={onInstallVmic}
        {vmicStatus}
        {onVmicAcknowledge}
        {onOpenPhrases}
        roomBlocked={listenSource !== null && speakBlockedByListenSource(listenSource.source)}
      />
    </div>

    <div
      class="muted-wrap"
      class:muted={groupMuted(derived.runEnabled, 'record')}
      inert={groupMuted(derived.runEnabled, 'record')}
    >
      <RecordGroup {recording} {minutesOn} onToggleRecord={onToggleRecord} onToggleMinutes={onToggleMinutes} />
    </div>

    <div
      class="muted-wrap"
      class:muted={groupMuted(derived.runEnabled, 'language')}
      inert={groupMuted(derived.runEnabled, 'language')}
    >
      <LanguageGroup {mine} {peer} onSetLang={onSetLang} onSwap={onSwapLang} />
    </div>

    <div
      class="muted-wrap"
      class:muted={groupMuted(derived.runEnabled, 'glossary')}
      inert={groupMuted(derived.runEnabled, 'glossary')}
    >
      <GlossaryGroup {tables} onToggleTable={onToggleGlossary} onOpenSettings={onOpenGlossarySettings} />
    </div>

    {#if toast}
      <p class="toast" role="status" data-testid="panel-toast">{toast}</p>
    {/if}
    </div>
    {#if fadeBelow}
      <!-- 票 21：与字幕窗总结带同款底部渐变，提示下面还有内容；滚到底自动消失。 -->
      <div class="scroll-fade" data-testid="panel-scroll-fade" aria-hidden="true"></div>
    {/if}
  </div>
  {/if}

  <!-- 固定区底部（§8 / U-25）：出口始终可达，不被内容挤出。 -->
  <div class="pin pin-bottom" data-testid="panel-fixed-bottom" bind:this={pinBottomEl}>
    <ExitGroup {onOpenMain} {onOpenLast} {onQuit} />
  </div>
</main>

<style>
  .panel {
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    width: 100%;
    min-height: 1px;
    /* 滚动条沟宽（票 15）：固定区与滚动区共用同一右内边距，行尾控件右缘对齐。 */
    --panel-scrollbar-w: 8px;
    /* 上限 = min(70% 可用高, 100vh)（style:max-height）：即使窗口 setSize 被拒 / 失败停在
       默认高度，也不会把出口切在窗口外；超出时内部滚动，不撑高窗口。 */
    overflow: hidden;
    padding: 10px 12px;
    background: var(--surface);
    color: var(--ink);
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    /* 面板出现时极轻地淡入（D8：只表达“出现了”；减少动效由全局规则清零）。 */
    animation: panel-in var(--dur) var(--ease);
  }
  @keyframes panel-in {
    from {
      opacity: 0;
    }
  }

  /* 票 13：读不到配置时的唯一内容——一行事实 + 重试，不铺缺省值。 */
  .config-unknown {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 12px;
    padding: 8px 10px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--surface-2);
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .config-retry {
    padding: 0;
    border: 0;
    background: transparent;
    color: var(--accent);
    font: inherit;
    font-size: var(--fs-small, 12px);
    cursor: pointer;
  }
  .config-retry:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }

  /* 固定区：运行 + 设备（上）与出口（下）不参与滚动。 */
  /* 类名避开 Tailwind 工具类（fixed = position: fixed），只表达「固定区」。 */
  .pin {
    flex: 0 0 auto;
    /* 与滚动区为滚动条保留的沟对齐（票 15）：否则固定区行尾会比滚动区多出 8px。 */
    margin-right: var(--panel-scrollbar-w);
  }

  /* 出口组不再是 .panel 的直接子元素，补回它与上方内容之间的分隔线（与 8 段组间线一致）。 */
  .pin-bottom {
    border-top: 1px solid var(--line);
  }

  /* 滚动区（§8 / U-25）：只纵向、按需出滚条；320 宽下不横向滚动。 */
  .scroll-wrap {
    position: relative;
    display: flex;
    flex: 1 1 auto;
    min-height: 0;
  }

  .scroller {
    flex: 1 1 auto;
    min-height: 0;
    overflow-x: hidden;
    overflow-y: auto;
    overscroll-behavior: contain;
    /* 滚动条出现/消失不挤动内容（面板较窄，避免行尾控件左右跳）。 */
    scrollbar-gutter: stable;
  }

  /* 底部淡出（票 21）：与字幕窗总结带同款语言——绝对定位、1.5em、渐变到面板底色，不拦点击。 */
  .scroll-fade {
    pointer-events: none;
    position: absolute;
    right: var(--panel-scrollbar-w);
    bottom: 0;
    left: 0;
    height: 1.5em;
    background: linear-gradient(to bottom, transparent, var(--surface));
  }

  /* 滚动条只在内容超出时出现；颜色走令牌，不用裸色值。 */
  .scroller::-webkit-scrollbar {
    width: var(--panel-scrollbar-w);
  }

  .scroller::-webkit-scrollbar-track {
    background: transparent;
  }

  .scroller::-webkit-scrollbar-thumb {
    border-radius: var(--radius);
    background: var(--line-strong);
  }

  /* 运行关：整段可见但置灰、不可操作；设备组与出口组不套这一层（U-07 / 出口始终可达）。
     inert 同时挡住鼠标、键盘焦点与辅助技术（§8「禁用行不响应且不可聚焦」）；
     pointer-events 作为旧 WebView 的兜底。 */
  .muted-wrap.muted {
    opacity: 0.38;
    pointer-events: none;
  }

  .toast {
    margin: 8px 0 0;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }

  /* Switch to whole-panel scrolling when viewport height <= 560px so the middle 5 groups
     retain at least ~96px even when the fixed top/bottom sections show VoiceSlots warnings. */
  @media (max-height: 560px) {
    .panel {
      overflow-y: auto;
    }

    .scroll-wrap {
      flex: 0 0 auto;
    }

    .scroller {
      flex: 0 0 auto;
      overflow: visible;
    }

    /* 整块面板滚动时没有「滚动区底部」，不显示淡出层。 */
    .scroll-fade {
      display: none;
    }

    /* 整块面板滚动时由面板自己留滚动条，固定区不再额外让位。 */
    .pin {
      margin-right: 0;
    }
  }
</style>
