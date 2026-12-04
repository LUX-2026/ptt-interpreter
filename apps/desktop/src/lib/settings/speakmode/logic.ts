// 发言工作模式（spec/audio-pipeline.md §15）的纯逻辑：取值归一、确认窗口秒数的范围。不碰 IPC、不做平台判断。

export type SpeakModeId = 'hold' | 'auto';

/** 与后端 `speak_mode_state` 事件 data 同形（bindings 的 SpeakModeStateData）。 */
export interface SpeakModeView {
  mode: string;
  auto_confirm_s: number | null;
}

export const SPEAK_MODE_DEFAULT: SpeakModeView = { mode: 'hold', auto_confirm_s: 0 };

/** 发出前确认窗口的有效范围（0 = 关闭；开启时 0.5–5 秒）与默认开启值。 */
export const CONFIRM_MIN = 0.5;
export const CONFIRM_MAX = 5;
export const CONFIRM_DEFAULT_ON = 1.5;

export function modeOf(v: SpeakModeView): SpeakModeId {
  return v.mode === 'auto' ? 'auto' : 'hold';
}

/** 把用户输入的秒数收进 [0.5, 5]（保留一位小数）；非数字回落默认开启值。 */
export function clampConfirm(n: number): number {
  if (!Number.isFinite(n)) return CONFIRM_DEFAULT_ON;
  return Math.round(Math.min(CONFIRM_MAX, Math.max(CONFIRM_MIN, n)) * 10) / 10;
}
