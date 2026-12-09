<script lang="ts">
  import { onMount } from 'svelte';
  import CaseSensitive from '@lucide/svelte/icons/case-sensitive';
  import NotebookText from '@lucide/svelte/icons/notebook-text';
  import { t, tf } from '$lib/i18n';
  import IconButton from '$lib/components/hud/IconButton.svelte';
  import Switch from '$lib/components/hud/Switch.svelte';
  import { region } from './regions';
  import { switchesFitWhenWide, topbarStatusSqueezed, type TopSlot, type TopStatusTone } from './topbar';

  // 字幕窗顶栏（docs/design/DESIGN.md §4、§8）：标题 + 在听原因 + 四个开关 + 收起。
  // 四开关与快捷面板、设置页同一份真值（listen.enabled / listen.voice / llm.tasks.minutes.enabled / 记录运行时），
  // 任一处改动经 config://changed / tray_state 回到本组件。窗宽不足时四开关收进「⋯」，不换行。
  let {
    title,
    schemeLabel = '',
    phaseLine = null,
    phaseWord = '',
    translateOn,
    voiceOn,
    minutesOn,
    recordOn,
    narrow,
    switchesIdle = false,
    listenActive = true,
    statusTone = 'mute',
    sceneName = null,
    sceneFlash = false,
    displayOpen = false,
    displayDisabled = false,
    minutesBadge = null,
    slots = [],
    onTranslate,
    onVoice,
    onMinutes,
    onRecord,
    onCollapse,
    onTurnOffAll,
    failedCount = 0,
    onFailed,
    onDisplay,
    onIconMinutes,
    onFocusIn,
  }: {
    title: string;
    /** 方案标识（ADR-0020 票 05）：唯一一处常驻方案结论，固定宽、只读。 */
    schemeLabel?: string;
    /** 链路阶段只读事实（票 76）：≥5 秒才出现；null = 不显示。 */
    phaseLine?: string | null;
    /** 管线阶段（票 134 6.1）：与托盘 tooltip 同一个 `TrayState.phase` 的既有文案。 */
    phaseWord?: string;
    /** 翻译字幕的**有效值**（intent 或听译文/总结强制打开）。 */
    translateOn: boolean;
    voiceOn: boolean;
    minutesOn: boolean;
    recordOn: boolean;
    /** 窗宽不足：四开关收进「⋯」。 */
    narrow: boolean;
    /** 闲置淡出：**只**作用于四个开关（含窄窗的「⋯」），标题 / 在听 / 失败计数 / 收起保持可见。 */
    switchesIdle?: boolean;
    /** 运行总闸与受限的合成结论：运行关 / 受限时，即使开关有意愿也写「没在听」（字幕窗 §8.3 / U-18）。 */
    listenActive?: boolean;
    /** 状态点的语义档（票 13）：与状态文字同一份事实，只做装饰、不读屏。 */
    statusTone?: TopStatusTone;
    /** 循环切换场景/预设后的确认角标（1.5 秒，只读；字幕窗 §2.0）。 */
    sceneName?: string | null;
    sceneFlash?: boolean;
    /** 底栏展开层（显示内容 + 未念计数）开/关；既有入口迁到唯一顶栏。 */
    displayOpen?: boolean;
    /** 受限（权限/采集失败）时显示内容置灰但保留位置（旧手柄条行为）。 */
    displayDisabled?: boolean;
    /** 纪要徽章（H9/N-401）：null = 不显示；数字 = 自上次点开后的新增条数。 */
    minutesBadge?: number | null;
    /** 降级 / 受限等只读事实（不含在听原因；原因由四开关派生，避免第二份真值）。 */
    slots?: TopSlot[];
    onTranslate: (on: boolean) => void;
    onVoice: (on: boolean) => void;
    onMinutes: (on: boolean) => void;
    onRecord: (on: boolean) => void;
    onCollapse: () => void;
    /** 依赖（听译文/总结）开着时点关翻译字幕 → 一起关。 */
    onTurnOffAll: () => void;
    /** 降入滚动区的我方失败句数（>0 时顶栏保留可见计数，点它滚到最近的失败行）。 */
    failedCount?: number;
    onFailed?: () => void;
    /** 点 Aa：切换底栏展开层（状态由宿主持有，避免两份）。 */
    onDisplay?: () => void;
    onIconMinutes?: () => void;
    /** 键盘焦点进入顶栏：外部据此取消闲置淡出（`:focus-within` 之外的 JS 侧兜底）。 */
    onFocusIn?: () => void;
  } = $props();

  let overflowOpen = $state(false);
  let confirmClose = $state(false);
  let overflowBtnEl = $state<HTMLButtonElement | null>(null);
  /** Esc / 取消关掉「一起关」确认后，焦点回到触发它的翻译字幕开关。 */
  let confirmReturnEl: HTMLElement | null = null;
  // 内容放不下时（状态文字被挤扁）由顶栏自己把四开关收进「⋯」；宿主窄阈值（<620）仍是硬窄下限。
  // 等价判定比固定的宽阈值更稳：720 空闲只显示「没在听」时四开关仍可直接看到，状态变长才收起。
  let autoNarrow = $state(false);
  let topbarEl = $state<HTMLElement | null>(null);
  let statusTextEl = $state<HTMLElement | null>(null);
  let switchesEl = $state<HTMLElement | null>(null);
  let spacerEl = $state<HTMLElement | null>(null);
  // 宽态下四开关整行的自然宽；收起后量不到，用最近一次宽态测量值恢复。
  let switchesWideWidth = 0;
  const effectiveNarrow = $derived(narrow || autoNarrow);
  // 窗宽恢复后关掉「⋯」弹层，避免留下孤儿浮层
  $effect(() => {
    if (!effectiveNarrow) overflowOpen = false;
  });

  const reasons = $derived(
    [
      translateOn ? t('overlay.switch.translate') : null,
      voiceOn ? t('overlay.switch.voice') : null,
      minutesOn ? t('overlay.switch.minutes') : null,
      recordOn ? t('overlay.switch.record') : null,
    ].filter((x): x is string => x !== null),
  );
  // 只读降级 / 受限事实：在听原因已由四开关派生，这里不再重复「记录中 / 在听」，
  // 只保留旧顶栏里「能不能用」的那一项（翻译服务断了 / 受限）。
  const facts = $derived(slots.filter((s) => s.kind === 'unusable'));

  /** 量一次顶栏：宽态下状态被挤扁 → 收进「⋯」；窄态下换回四开关仍放得下 → 恢复宽态。 */
  function measureTopbar(): void {
    const bar = topbarEl;
    const text = statusTextEl;
    if (!bar || !text) return;
    if (!effectiveNarrow) {
      const w = switchesEl?.getBoundingClientRect().width ?? 0;
      if (w > 0) switchesWideWidth = w;
      if (topbarStatusSqueezed(text.clientWidth, text.scrollWidth)) autoNarrow = true;
      return;
    }
    // 宿主已判定硬窄，或还没量到四开关的自然宽（首帧 / 测试环境无布局）时不恢复。
    if (narrow || switchesWideWidth <= 0 || !switchesEl || !spacerEl) return;
    const overflowButtonWidth = switchesEl.getBoundingClientRect().width;
    const spacerWidth = spacerEl.getBoundingClientRect().width;
    if (overflowButtonWidth <= 0) return;
    if (switchesFitWhenWide({ overflowButtonWidth, switchesWidth: switchesWideWidth, spacerWidth })) {
      autoNarrow = false;
    }
  }

  // 顶栏内容或宽度一变就重新量：状态原因、方案标识、阶段行、失败计数、场景 / 纪要徽章。
  $effect(() => {
    void title;
    void reasons;
    void schemeLabel;
    void phaseLine;
    void phaseWord;
    void failedCount;
    void sceneName;
    void sceneFlash;
    void minutesBadge;
    void topbarEl;
    void statusTextEl;
    void switchesEl;
    void spacerEl;
    if (topbarEl) measureTopbar();
  });

  onMount(() => {
    if (!topbarEl || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => measureTopbar());
    ro.observe(topbarEl);
    // 字体晚到会改变文字自然宽；就绪后再量一次（无 FontFaceSet 的环境直接跳过）。
    document.fonts?.ready.then(
      () => measureTopbar(),
      () => {},
    );
    return () => ro.disconnect();
  });

  function toggleDisplay(): void {
    onDisplay?.();
  }

  function clickTranslate(): void {
    if (translateOn) {
      // 听译文 / 总结还在跑：不直接关，就地确认「一起关」（字幕窗 §8.2）。
      if (voiceOn || minutesOn) {
        confirmReturnEl = document.activeElement instanceof HTMLElement ? document.activeElement : null;
        confirmClose = true;
        return;
      }
      onTranslate(false);
    } else {
      onTranslate(true);
    }
  }

  function turnOffAll(): void {
    confirmClose = false;
    onTurnOffAll();
  }

  /** 取消「一起关」：关掉确认并把焦点还给翻译字幕开关（票 15 键盘走查）。 */
  function cancelConfirm(): void {
    confirmClose = false;
    confirmReturnEl?.focus();
  }

  /** Esc 取消是对整组控件的键盘约定（APG）：不穿透到窗级快捷键。 */
  function onConfirmKeydown(e: KeyboardEvent): void {
    if (e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    cancelConfirm();
  }

  /** 「⋯」展开层 Esc 收起并把焦点还给触发键（票 15 键盘走查；Esc 不穿透到窗级快捷键）。 */
  function onOverflowKeydown(e: KeyboardEvent): void {
    if (e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    overflowOpen = false;
    overflowBtnEl?.focus();
  }
</script>

{#snippet switches()}
  <label class="sw" data-testid="translate-switch">
    <Switch data-handle-item checked={translateOn} label={t('overlay.switch.translate')} onchange={clickTranslate} />
    <span>{t('overlay.switch.translate')}</span>
  </label>
  <label class="sw" data-testid="voice-switch">
    <Switch data-handle-item checked={voiceOn} label={t('overlay.switch.voice')} onchange={(v: boolean) => onVoice(v)} />
    <span>{t('overlay.switch.voice')}</span>
  </label>
  <label class="sw" data-testid="minutes-switch">
    <Switch data-handle-item checked={minutesOn} label={t('overlay.switch.minutes')} onchange={(v: boolean) => onMinutes(v)} />
    <span>{t('overlay.switch.minutes')}</span>
  </label>
  <label class="sw" data-testid="record-switch">
    <Switch data-handle-item checked={recordOn} label={t('overlay.switch.record')} onchange={(v: boolean) => onRecord(v)} />
    <span>{t('overlay.switch.record')}</span>
  </label>
{/snippet}

<div
  class="topbar"
  bind:this={topbarEl}
  data-testid="subtitle-topbar"
  data-narrow={effectiveNarrow ? 'narrow' : 'full'}
  data-tauri-drag-region="deep"
  use:region
  role="toolbar"
  aria-orientation="horizontal"
  aria-label={t('overlay.topbar.label')}
  onfocusin={() => onFocusIn?.()}
>
  <span class="title" data-testid="subtitle-title">{title}</span>
  {#if sceneFlash && sceneName}
    <!-- 循环切换场景/预设后的确认角标（`hotkeys.scene_next`，1.5 秒；只读，不改变顶栏高度） -->
    <span class="scene-badge" role="status" aria-live="polite" data-testid="scene-badge">{sceneName}</span>
  {/if}
  <span class="status" data-testid="subtitle-top-status" role="status" aria-live="polite">
    <span
      class="status-dot"
      data-testid="topbar-status-dot"
      data-tone={statusTone}
      aria-hidden="true"
    ></span>
    <span class="status-text" bind:this={statusTextEl}
      >{#if listenActive && reasons.length > 0}{t('overlay.status.listening')} · {reasons.join('、')}{:else}{t(
          'overlay.status.not_listening'
        )}{/if}</span
    >
  </span>
  {#if phaseWord}
    <!-- 票 134 6.1：管线阶段（与托盘 tooltip 同源）；只读，不参与 Tab 顺序。 -->
    <span class="phase" data-testid="hud-phase">{phaseWord}</span>
  {/if}
  {#each facts as fact (fact.kind)}
    <span class="fact" class:bad={fact.kind === 'unusable'} data-testid="topbar-fact" data-kind={fact.kind}>{fact.text}</span>
  {/each}
  {#if phaseLine}
    <span class="phase" data-testid="subtitle-phase-line" role="status">{phaseLine}</span>
  {/if}
  {#if schemeLabel && !narrow}
    <!-- 方案标识：固定宽胶囊，文案变化不抖动；只读、不可点（ADR-0020 票 05）。
         票 21：硬窄（<620）时收进「⋯」，把顶栏宽度还给标题与在听。 -->
    <span class="scheme" data-testid="subtitle-scheme-badge" title={schemeLabel}>{schemeLabel}</span>
  {/if}
  {#if failedCount > 0}
    <!-- 失败句被新句顶替降入滚动区后，顶栏仍保留可见计数；点它滚到最近的失败行（§5.5） -->
    <button type="button" class="failed-count" data-testid="mine-failed-count" onclick={() => onFailed?.()}>
      {tf('overlay.mine.failed_count', { n: String(failedCount) })}
    </button>
  {/if}
  <span class="spacer" bind:this={spacerEl}></span>

  <!-- 闲置时只有这一层淡出（四开关 / 窄窗的「⋯」）；其余状态位留在外层，不随闲置消失。 -->
  <span
    class="switches"
    bind:this={switchesEl}
    data-testid="topbar-switches"
    data-idle={switchesIdle ? 'true' : 'false'}
    class:idle={switchesIdle}
  >
    {#if effectiveNarrow}
      <button
        type="button"
        class="icon"
        data-handle-item
        bind:this={overflowBtnEl}
        data-testid="topbar-overflow"
        aria-label={t('overlay.topbar.more')}
        aria-expanded={overflowOpen}
        onclick={() => (overflowOpen = !overflowOpen)}
        >⋯</button
      >
    {:else}
      {@render switches()}
    {/if}
  </span>
  {#if minutesBadge !== null}
    <IconButton
      icon={NotebookText}
      label={minutesBadge > 0 ? tf('minutes.badge_aria', { n: String(minutesBadge) }) : t('minutes.title')}
      badge={minutesBadge}
      data-handle-item
      data-testid="handle-minutes"
      onclick={() => onIconMinutes?.()}
    />
  {/if}
  <!-- Aa = 底栏展开层（显示内容 + 未念计数）。既有入口迁到唯一顶栏，不再占第二条工具栏。 -->
  <IconButton
    icon={CaseSensitive}
    label={t('hud.display')}
    aria-expanded={displayOpen}
    disabled={displayDisabled}
    data-handle-item
    data-testid="handle-display"
    onclick={toggleDisplay}
  />
  <button
    type="button"
    class="icon collapse-btn"
    data-handle-item
    data-testid="collapse-button"
    aria-label={t('overlay.topbar.collapse')}
    title={t('overlay.topbar.collapse')}
    onclick={onCollapse}>{t('overlay.topbar.collapse')}</button
  >
</div>

{#if effectiveNarrow && overflowOpen}
  <!-- Esc 收起是对整组开关的键盘约定（与 InlineConfirm 同族）；容器本身不可交互。 -->
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <div
    class="hud-pop overflow"
    class:idle={switchesIdle}
    data-testid="topbar-overflow-menu"
    role="group"
    aria-label={t('overlay.topbar.more')}
    onkeydown={onOverflowKeydown}
  >
    {#if schemeLabel && narrow}
      <!-- 票 21：硬窄下方案标识收纳到这里，仍是只读事实，不占顶栏宽度。
           自动窄（autoNarrow）时徽标仍留在行内，这里不再重复列一次。 -->
      <span class="overflow-scheme" data-testid="topbar-overflow-scheme">{schemeLabel}</span>
    {/if}
    {@render switches()}
  </div>
{/if}

{#if confirmClose}
  <div
    class="hud-pop confirm"
    data-testid="switch-confirm"
    role="alertdialog"
    tabindex="-1"
    aria-label={t('overlay.switch.confirm')}
    onkeydown={onConfirmKeydown}
  >
    <span>{t('overlay.switch.confirm')}</span>
    <button type="button" class="act" data-testid="switch-confirm-all" onclick={turnOffAll}>{t('overlay.switch.confirm_all')}</button>
    <button type="button" class="act" data-testid="switch-confirm-cancel" onclick={cancelConfirm}>{t('common.cancel')}</button>
  </div>
{/if}

<style>
  .topbar {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-width: 0;
    flex-wrap: nowrap;
    padding-bottom: 2px;
    font-size: var(--hud-fs);
    color: var(--hud-ink-2);
    /* A · Console：顶栏是内容列的表头，用一条细线与正文分开；不额外占高度。 */
    box-shadow: 0 1px 0 var(--hud-line);
    /* 展开时极轻地淡入上移（D8：状态出现，不做装饰动画；减少动效时全局规则清零）。 */
    animation: topbar-in var(--dur) var(--ease);
  }
  @keyframes topbar-in {
    from {
      opacity: 0;
      transform: translateY(4px);
    }
  }
  .title {
    flex: none;
    color: var(--hud-ink-2);
    letter-spacing: 0.04em;
    white-space: nowrap;
  }
  .status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    color: var(--hud-ink);
  }
  .status-text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* 状态点：与文字同一事实（在听 / 受限 / 翻译断了 / 没在听）；只做图形，不读屏。 */
  .status-dot {
    flex: none;
    width: 6px;
    height: 6px;
    border-radius: var(--hud-r-2xs);
    background: var(--hud-ink-3);
  }
  /* 「在听」用中性 ink（R15）：teal 只属于译文与焦点环，不借作状态色。 */
  .status-dot[data-tone='on'] {
    background: var(--hud-ink);
  }
  .status-dot[data-tone='warn'] {
    background: var(--hud-warn);
  }
  .status-dot[data-tone='bad'] {
    background: var(--hud-bad);
  }
  /* 循环切换确认角标：只读、单行省略；不参与 Tab 顺序，不改变顶栏高度。 */
  .scene-badge {
    display: inline-block;
    flex: none;
    max-width: 9em;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    padding: 0 var(--space-2);
    border-radius: var(--hud-r-pill);
    background: var(--hud-tr-soft);
    color: var(--hud-ink);
    font-size: var(--hud-fs-2xs);
    line-height: 20px;
  }
  /* 降级 / 受限只读事实：与在听同一行，但不抢四开关宽度。 */
  .fact {
    flex: none;
    max-width: 12rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--hud-ink-2);
  }
  .fact.bad {
    /* 状态色不用于文字（令牌 §2.3）：颜色由状态点承担，事实文字保持中性。 */
    color: var(--hud-ink-2);
  }
  /* 阶段行只读、单行；不抢「在听」与方案标识的宽度。 */
  .phase {
    flex: none;
    max-width: 12rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--hud-ink-3);
  }
  /* 固定宽胶囊：文案从「本地方案」换到「旁听 · Gemini · 翻译」时宽度不变，顶栏不抖。 */
  .scheme {
    flex: none;
    inline-size: 8.75rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: center;
    color: var(--hud-ink-2);
    /* 只读元信息：用近实底的小表面，不用描边胶囊抢四开关的注意力。 */
    background: var(--hud-pop-bg);
    border-radius: var(--hud-r-sm);
    padding: 0 var(--space-2);
    line-height: 20px;
  }
  .spacer {
    flex: 1 1 auto;
    min-width: 0;
  }
  /* 闲置淡出只作用于四开关（含「⋯」与窄窗展开层），保留占位避免上下跳；
     标题 / 在听 / 失败计数 / 收起在容器之外，保持 100% 可见（字幕窗 §5.8）。 */
  .switches {
    display: inline-flex;
    align-items: center;
    gap: var(--space-2);
    min-width: 0;
    flex: none;
    transition: opacity var(--dur) var(--ease);
  }
  .switches.idle,
  .overflow.idle {
    opacity: 0;
    pointer-events: none;
  }
  /* 字幕窗 §4 / 验收 8：键盘焦点落在顶栏任一开关或收起按钮时，四个开关必须恢复可见并保持可见；
     焦点移出 .switches 后才回到 idle 的淡出态。 */
  .topbar:focus-within .switches.idle,
  .switches.idle:focus-within,
  .overflow.idle:focus-within {
    opacity: 1;
    pointer-events: auto;
  }
  @media (prefers-reduced-motion: reduce) {
    .switches {
      transition: none;
    }
    .topbar {
      animation: none;
    }
  }
  .failed-count {
    flex: none;
    min-height: 0;
    height: 20px;
    padding: 0 var(--space-2);
    border: 0;
    border-radius: var(--hud-r-sm);
    background: var(--hud-bad-soft);
    color: var(--hud-err);
    font-size: var(--hud-fs);
    white-space: nowrap;
    cursor: pointer;
    transition: background-color var(--dur) var(--ease);
  }
  .failed-count:hover {
    background: var(--hud-hover);
  }
  .failed-count:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  .sw {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex: none;
    white-space: nowrap;
    color: var(--hud-ink-2);
    transition: color var(--dur) var(--ease);
  }
  .sw:hover {
    color: var(--hud-ink);
  }
  .icon {
    flex: none;
    min-height: 0;
    height: 24px;
    padding: 0 var(--space-2);
    border: 0;
    border-radius: var(--hud-r-sm);
    background: transparent;
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
    cursor: pointer;
    transition:
      background-color var(--dur) var(--ease),
      color var(--dur) var(--ease);
  }
  .icon:hover {
    background: var(--hud-hover);
    color: var(--hud-ink);
  }
  .icon:active {
    background: var(--hud-active);
  }
  .icon:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  /* 类名不与 Tailwind 的 .collapse（visibility: collapse）撞名；否则按钮被全局样式藏起来。
     收起是可用但安静的动作：ink-2 保证可见可读，悬停才升到 ink。 */
  .collapse-btn {
    color: var(--hud-ink-2);
  }
  .overflow,
  .confirm {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    padding: var(--space-2);
    border-radius: var(--hud-r);
    background: var(--hud-pop-bg);
  }
  /* 窄窗「⋯」顶部的方案标识：整行只读，不与开关挤在同一行。 */
  .overflow-scheme {
    flex: 1 0 100%;
    overflow: hidden;
    color: var(--hud-ink-2);
    font-size: var(--hud-fs-2xs);
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .act {
    min-height: 0;
    height: 24px;
    padding: 0 var(--space-2);
    border: 0;
    border-radius: var(--hud-r-sm);
    background: var(--hud-hover);
    color: var(--hud-ink);
    font-size: var(--hud-fs);
    cursor: pointer;
  }
  .act:hover {
    background: var(--hud-active);
  }
</style>
