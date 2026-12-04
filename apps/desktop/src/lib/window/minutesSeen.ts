// `ui_minutes_seen`：主窗口正在看“历史 → 纪要”页时发出（窗口间事件，前端自发、无载荷）。
// 字幕窗据此把纪要徽章的“已看过”基线推到当前条数，徽章角标清零（N-770：不只点徽章才清）。
import { emit } from '@tauri-apps/api/event';

export const MINUTES_SEEN_EVENT = 'ui_minutes_seen';

/** 通知字幕窗“纪要已被看过”；通道不可用时静默（徽章只是提示，不影响功能）。 */
export async function announceMinutesSeen(): Promise<void> {
  try {
    await emit(MINUTES_SEEN_EVENT);
  } catch {
    /* 无事件通道：忽略 */
  }
}
