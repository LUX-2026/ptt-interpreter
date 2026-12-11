// `ui_speak_off_reopen`：关闭态「保持关闭」后按发言键时，toast 的 [重新选择] 按钮发出（窗口间事件，前端自发、无载荷）。
// 字幕窗收到后重新打开一次性三选一面板；不经后端（`speak.mode` 仍是 off，用户选择走既有 `speak_off_choice`）。
import { emit } from '@tauri-apps/api/event';

export const SPEAK_OFF_REOPEN_EVENT = 'ui_speak_off_reopen';

/** 通知字幕窗重新打开三选一面板；通道不可用时静默（toast 只是提示，不影响主流程）。 */
export async function announceSpeakOffReopen(): Promise<void> {
  try {
    await emit(SPEAK_OFF_REOPEN_EVENT);
  } catch {
    /* 无事件通道：忽略 */
  }
}
