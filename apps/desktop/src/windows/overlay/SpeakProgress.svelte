<script lang="ts">
  import { onDestroy } from 'svelte';
  import type { PhaseDto } from '$lib/bindings';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import { region } from './regions';
  import {
    DONE_FADE_MS,
    DONE_VISIBLE_MS,
    escActionFor,
    recordingSeconds,
    speakStage,
    undoRemaining,
    type SpeakAction,
  } from './speakflow';

  // 发言进度条（01 §5，V2-4）：我按住说话 / 常用语现翻 / 快速发言时，字幕窗底部出现一条琥珀色细条，
  // 依次显示“录音中 3.2 秒 → 识别中 → 翻译中 → 合成中 → 播放中”，每步右侧有 [取消]（播放中是 [停止]；确认在字幕窗底部固定区（`mine-fixed`）操作，这里不给按钮）；
  // 发送前的撤回窗口显示“将发送 ▮▮▮” + [撤回 <按键>]：按键提示 = 撤回热键（默认 ⌃⌥N，D34/D58④，不写死“按 Esc”）；
  // 播完后“已发送 ✓”淡出 2 秒、尾部 [重播 ⌃⌥Z] 留 8 秒；播放中点 [停止] 后说明“只送出了前半句”。
  // 阶段来自 `state` 事件（chains store），撤回窗口剩余时间来自 `undo_window` 事件；本组件不判断状态机。
  let {
    phase,
    undoWindow = null,
    micReady = true,
    undoKey = 'Esc',
    cancelKey = null,
    replayKey = null,
    escActs = false,
    onAction,
  }: {
    phase: PhaseDto;
    /** 撤回窗口：开始时刻（`performance.now` 同源）与总时长（毫秒）。 */
    undoWindow?: { at: number; ms: number } | null;
    /** 麦克风是否已出第一个采样块（S1）。后端暂无该信号时保持 true（= 从按键起算）。 */
    micReady?: boolean;
    /** 撤回钮的按键提示（`undoKeyHint`）：= 撤回热键（默认 ⌃⌥N）。 */
    undoKey?: string;
    /** 录音取消热键（`hotkeys.cancel`，默认 ⌃⌥C）；有值时录音阶段按钮写“取消 Esc/⌃⌥C”。 */
    cancelKey?: string | null;
    /** 重播热键（`hotkeys.replay`，默认 ⌃⌥Z）；没设置时尾部只写“重播”。 */
    replayKey?: string | null;
    /** 字幕窗持键（⌃⌥F 聚焦）时 Esc 可直接撤回/取消（01 §5：不使用全局 Esc）。 */
    escActs?: boolean;
    /** 点按钮：由上层调 speak_cancel / speak_undo / stop_playback / replay_last；失败抛出的错误在这里变成一行白话。 */
    onAction: (a: SpeakAction) => Promise<void> | void;
  } = $props();

  const stage = $derived(speakStage(phase, micReady));

  // 动作失败时的白话（N-789）：每个按钮各一句，别让“停止/撤回/重播失败”都说成取消失败。
  const FAILED_KEY: Record<SpeakAction, MessageKey> = {
    cancel: 'overlay.speak.cancel_failed',
    stop: 'overlay.speak.stop_failed',
    undo: 'overlay.speak.undo_failed',
    replay: 'overlay.speak.replay_failed',
  };

  let now = $state(performance.now());
  let startedAt = $state<number | null>(null);
  let error = $state<string | null>(null);
  let busy = $state(false);
  // 收尾：done = 播完（已发送 ✓ + 重播）；stopped = 用户中途停止
  let tail = $state<'done' | 'stopped' | null>(null);
  let fading = $state(false);
  let tailTimers: ReturnType<typeof setTimeout>[] = [];
  let prevStage: string | null = null;
  let stoppedByUser = false;

  function clearTail() {
    for (const id of tailTimers) clearTimeout(id);
    tailTimers = [];
    tail = null;
    fading = false;
  }
  function showTail(kind: 'done' | 'stopped') {
    clearTail();
    tail = kind;
    if (kind === 'done') tailTimers.push(setTimeout(() => (fading = true), DONE_FADE_MS));
    tailTimers.push(setTimeout(clearTail, DONE_VISIBLE_MS));
  }

  // 录音计时：从“就绪”起算；离开录音阶段清零
  $effect(() => {
    if (stage?.timed) {
      if (startedAt === null) startedAt = performance.now();
    } else {
      startedAt = null;
    }
  });
  // 只在需要走秒的阶段起定时器（录音、撤回窗口倒计时）
  $effect(() => {
    if (!(stage?.timed || stage?.id === 'holding')) return;
    const id = setInterval(() => (now = performance.now()), 100);
    return () => clearInterval(id);
  });
  // 阶段一变，旧的错误提示作废；从“播放中”自然走到空闲 = 已发送（用户停止的另说）
  $effect(() => {
    const cur = stage?.id ?? null;
    error = null;
    if (cur !== null) clearTail();
    else if (prevStage === 'playing') {
      if (stoppedByUser) showTail('stopped');
      else showTail('done');
    }
    if (cur === null) stoppedByUser = false;
    prevStage = cur;
  });
  onDestroy(() => {
    error = null;
    clearTail();
  });

  const left = $derived(undoRemaining(undoWindow, now));
  const label = $derived.by(() => {
    if (!stage) return '';
    if (stage.id === 'recording') return tf('overlay.speak.recording', { s: recordingSeconds(startedAt, now) });
    if (stage.id === 'holding') return t('hud.phase.undo');
    return t(stage.labelKey);
  });
  const actionText = $derived.by(() => {
    switch (stage?.action) {
      case 'undo':
        return tf('hud.phase.undo_btn_key', { key: undoKey });
      case 'stop':
        return t('overlay.speak.stop');
      default:
        return (stage?.id === 'recording' || stage?.id === 'preparing') && cancelKey
          ? tf('hud.phase.cancel_key', { key: cancelKey })
          : t('overlay.speak.cancel');
    }
  });
  const actionLabel = $derived(
    stage?.action === 'undo'
      ? t('overlay.speak.undo_label')
      : stage?.action === 'stop'
        ? t('overlay.speak.stop_label')
        : stage?.id === 'recording' || stage?.id === 'preparing'
          ? t('overlay.rec.cancel_label')
          : t('overlay.speak.cancel_label'),
  );
  // 撤回窗口的进度（剩余比例）；没有窗口信息时不画
  const fill = $derived(stage?.id === 'holding' && undoWindow && left !== null && undoWindow.ms > 0 ? Math.round((left / undoWindow.ms) * 100) : null);

  async function act(a: SpeakAction) {
    if (busy) return;
    busy = true;
    error = null;
    const prevStopped = stoppedByUser;
    try {
      // 先记下“用户主动停止”，免得之后被当成“自然播完”；失败则还原
      if (a === 'stop') stoppedByUser = true;
      await onAction(a);
    } catch {
      if (a === 'stop') stoppedByUser = prevStopped;
      // 按动作各给一句白话（N-789）：[停止] 没停住、[撤回] 没撤掉、[重播] 没播出来
      // 都不能说成“没能取消”，否则会误导用户以为取消键坏了。
      error = t(FAILED_KEY[a]);
    } finally {
      busy = false;
    }
  }
  async function run() {
    if (!stage?.action) return;
    await act(stage.action);
  }
  async function replay() {
    await act('replay');
  }

  function onKey(e: KeyboardEvent) {
    if (e.key !== 'Escape' || e.isComposing) return;
    // Esc 只在字幕窗持键时直接撤回/取消（01 §5）；不是持键的 Esc 一律不管
    const a = escActs ? escActionFor(stage?.id) : null;
    if (a && !busy) {
      e.preventDefault();
      void act(a);
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<!-- 常驻的 live 区（内容变了才播报）：阶段文字变化读屏会念；计时数字走动不念（aria-hidden 的视觉文字另放） -->
{#if stage}
  <div
    class="bar"
    data-testid="speak-progress"
    data-stage={stage.id}
    role="group"
    aria-label={t('overlay.speak.region')}
    use:region
  >
    <span class="dot" aria-hidden="true"></span>
    <span class="label" data-testid="speak-progress-label" aria-hidden="true">{label}</span>
    <span class="sr-only" role="status" data-testid="speak-progress-sr">{stage.id === 'recording' ? t('status.recording') : label}</span>
    {#if fill !== null}
      <span class="meter" aria-hidden="true"><span class="meter-fill" style:width="{fill}%"></span></span>
    {/if}
    {#if stage.action}
      <button type="button" class="act" data-testid="speak-progress-action" data-action={stage.action} aria-label={actionLabel} disabled={busy} onclick={run}
        >{actionText}</button
      >
    {/if}
  </div>
  {#if error}<p role="alert" class="err" data-testid="speak-progress-error">{error}</p>{/if}
{:else if tail}
  <div class="bar" data-testid="speak-progress" data-stage={tail} role="group" aria-label={t('overlay.speak.region')} use:region>
    <span class="dot" aria-hidden="true"></span>
    <span class="label" class:fading data-testid="speak-progress-label" role="status"
      >{tail === 'done' ? t('hud.phase.done') : t('hud.phase.stopped_half')}</span
    >
    {#if tail === 'done'}
      <button type="button" class="act" data-testid="speak-progress-replay" disabled={busy} title={t('dock.replay_tip')} onclick={replay}
        >{replayKey ? tf('hud.phase.replay', { key: replayKey }) : t('dock.replay')}</button
      >
    {/if}
  </div>
  {#if error}<p role="alert" class="err" data-testid="speak-progress-error">{error}</p>{/if}
{/if}

<style>
  .bar {
    flex: none;
    box-sizing: border-box;
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    max-width: 100%;
    overflow: hidden;
    padding: 4px 10px;
    border-radius: var(--hud-r);
    /* Amber speak-channel fill + dark ink (>= 4.5:1); HUD stays dark across system themes. */
    background: var(--hud-speak);
    color: var(--hud-on-speak);
    font-size: var(--hud-fs);
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--hud-on-speak);
    flex: none;
  }
  .bar[data-stage='recording'] .dot {
    animation: pulse 1.2s ease-in-out infinite;
  }
  .label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 600;
    /* Tabular numerals keep timer digits from jittering while counting. */
    font-variant-numeric: tabular-nums;
  }
  .label.fading {
    opacity: 0;
    transition: opacity 0.4s;
  }
  .meter {
    flex: none;
    width: 56px;
    height: 4px;
    border-radius: var(--hud-r-2xs);
    background: var(--hud-on-speak-mid);
    overflow: hidden;
  }
  .meter-fill {
    display: block;
    height: 100%;
    background: var(--hud-on-speak);
  }
  .act {
    flex: none;
    min-height: 0;
    height: 24px;
    padding: 0 10px;
    border: 1px solid var(--hud-on-speak);
    border-radius: var(--hud-r-sm);
    background: transparent;
    color: var(--hud-on-speak);
    font-size: var(--hud-fs);
    font-weight: 600;
    white-space: nowrap;
    cursor: pointer;
  }
  .act:hover:not(:disabled) {
    background: var(--hud-on-speak-soft);
  }
  .act:focus-visible {
    outline: 2px solid var(--hud-on-speak);
    outline-offset: 2px;
  }
  .act:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .err {
    margin: 0;
    font-size: var(--hud-fs);
    color: var(--hud-err);
  }
  @keyframes pulse {
    50% {
      opacity: 0.3;
    }
  }
  /* B342：减少动态效果时不呼吸；倒计时条的宽度变化是信息本身，保留但不加过渡 */
  @media (prefers-reduced-motion: reduce) {
    .bar[data-stage='recording'] .dot {
      animation: none;
    }
  }
</style>
