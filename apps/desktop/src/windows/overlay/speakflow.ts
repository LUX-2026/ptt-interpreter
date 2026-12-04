// 发言进度条的纯逻辑（X-10/S1/S5）：由 `state` 事件的 speak 阶段派生“现在在哪一步、能做什么”。
// UI设计 §5“发言进度条”：录音中 3.2s → 识别中 → 翻译中 → 合成中 → 播放中，每个阶段右侧有 [取消]（播放阶段为 [停止]）；
// 撤回窗口（holding）显示“将发送 · 按 Esc 撤回”。事实来源在 Rust，这里不判断状态机，只翻译成一行界面。
import type { PhaseDto } from '$lib/bindings';
import type { MessageKey } from '$lib/i18n';

export type SpeakAction = 'cancel' | 'undo' | 'stop' | 'replay';

export interface SpeakStage {
  id: 'preparing' | 'recording' | 'recognizing' | 'translating' | 'confirming' | 'synthesizing' | 'holding' | 'playing';
  /** 阶段文案键（录音/准备中另带计时，见 `recordingSeconds`）。 */
  labelKey: MessageKey;
  /** 右侧按钮；等确认阶段不给按钮——确认已在字幕窗底部固定区（`mine-fixed`）完成。 */
  action: SpeakAction | null;
  /** 该阶段计时从就绪起算（只有录音）。 */
  timed: boolean;
}

/**
 * 当前阶段；`idle`（或未知阶段）返回 null = 不显示进度条。
 * `micReady=false`：按键已按下但麦克风还没出第一个采样块（S1）——显示“准备中”，计时不走、仍可取消。
 */
export function speakStage(phase: PhaseDto, micReady = true): SpeakStage | null {
  switch (phase) {
    case 'capturing':
    case 'locked':
      return micReady
        ? { id: 'recording', labelKey: 'overlay.speak.recording', action: 'cancel', timed: true }
        : { id: 'preparing', labelKey: 'overlay.speak.preparing', action: 'cancel', timed: false };
    case 'recognizing':
      return { id: 'recognizing', labelKey: 'overlay.speak.recognizing', action: 'cancel', timed: false };
    case 'translating':
      return { id: 'translating', labelKey: 'overlay.speak.translating', action: 'cancel', timed: false };
    case 'await_confirm':
      return { id: 'confirming', labelKey: 'overlay.speak.confirming', action: null, timed: false };
    case 'synthesizing':
      return { id: 'synthesizing', labelKey: 'overlay.speak.synthesizing', action: 'cancel', timed: false };
    case 'holding':
      return { id: 'holding', labelKey: 'hud.phase.undo', action: 'undo', timed: false };
    case 'outputting':
      return { id: 'playing', labelKey: 'overlay.speak.playing', action: 'stop', timed: false };
    default:
      return null;
  }
}

/** 录音已进行的秒数（一位小数）；没开始/时钟倒退按 0。 */
export function recordingSeconds(startedAt: number | null, now: number): string {
  if (startedAt === null) return '0.0';
  return (Math.max(0, now - startedAt) / 1000).toFixed(1);
}

/** 撤回窗口剩余毫秒（≥0）；没有窗口信息返回 null。 */
export function undoRemaining(win: { at: number; ms: number } | null, now: number): number | null {
  if (!win) return null;
  return Math.max(0, win.ms - (now - win.at));
}

/** 撤回钮的按键提示（D34/D58④）：= 撤回热键（默认 ⌃⌥N）；全册不写死“按 Esc”，也不再有持键分支。 */
export function undoKeyHint(hotkey: string | undefined | null): string {
  return hotkey && hotkey !== '' ? hotkey : '⌃⌥N';
}

/** 哪些阶段 Esc 可以直接作用于发言进度条（仅字幕窗持键时）：撤回窗口=撤回；录音/识别/翻译/合成=取消。 */
export function escActionFor(stageId: SpeakStage['id'] | undefined): SpeakAction | null {
  switch (stageId) {
    case 'holding':
      return 'undo';
    case 'recording':
    case 'preparing':
    case 'recognizing':
    case 'translating':
    case 'synthesizing':
      return 'cancel';
    default:
      return null;
  }
}

/** 一句话播完后的“已发送 ✓ + [重播]”窗口（8 秒，01 §3.9）。 */
export const DONE_VISIBLE_MS = 8000;
/** 其中“已发送 ✓”字样淡出时间（01 §3.4：2 秒淡出；重播钮保留到 8 秒）。 */
export const DONE_FADE_MS = 2000;
