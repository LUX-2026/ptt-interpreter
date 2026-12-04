// “输出暂停”提示的纯逻辑（N-140，用户 2026-11-02 裁定）：
// 一键全停（⌃⌥X/全停按钮）= 译音与原声一起停（`tray_state.output_locked`），手动恢复前一直保持；
// 与“静音我的发言”（`tray_state.speak.muted`：只停发言、不锁输出）是两件事，文案必须区分，全停优先显示。
import type { MessageKey } from '$lib/i18n';
import { outputStopped, speakMuted } from '$lib/stores/tray-facts';
import type { TrayState } from './types';

export type OutputPauseKind = 'panic' | 'muted';

export interface OutputPauseView {
  kind: OutputPauseKind;
  textKey: MessageKey;
  actionLabelKey: MessageKey;
  /** `quick_run` 的命令 id。 */
  actionId: 'cmd.output.unlock' | 'cmd.speak.mute_toggle';
  /** 全停时再按的热键显示串（⌃⌥ 记法）；没有则 null。 */
  hotkey: string | null;
}

/** 全停优先于静音；静音只在会议进行中才有意义，全停不依赖 `meeting_active`（票 11）。 */
export function outputPauseView(tray: TrayState | null | undefined): OutputPauseView | null {
  if (!tray) return null;
  // 全停 / 静音事实统一从 `lib/stores/tray-facts.ts` 读（票 02：此前这里只读 speak.muted，与首页口径不一致）。
  // 全停是随时可用的止血事实：结束记录后 `meeting_active` 会落回 false，提示与恢复入口仍必须常显。
  if (outputStopped(tray)) {
    const k = tray.hotkeys?.panic;
    return {
      kind: 'panic',
      textKey: 'overlay.output_paused.text',
      actionLabelKey: 'common.resume',
      actionId: 'cmd.output.unlock',
      hotkey: k ? k : null,
    };
  }
  if (!tray.meeting_active) return null;
  if (speakMuted(tray)) {
    return {
      kind: 'muted',
      textKey: 'overlay.muted.text',
      actionLabelKey: 'overlay.muted.unmute',
      actionId: 'cmd.speak.mute_toggle',
      hotkey: null,
    };
  }
  return null;
}
