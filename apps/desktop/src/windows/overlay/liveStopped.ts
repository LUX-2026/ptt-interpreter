// 一直说停止原因（2026-12-03 票 06）：`speak_mic_state` 的降级/失败/半句丢弃事实必须在字幕窗
// 固定区如实可见，并给「重新开一直说」的恢复入口。用户原话：停止时「什么都没有了」。
import { events } from '$lib/bindings';

/** 会显示固定区事实的三种停止原因（`live` 及 vmic 引导不在这里）。 */
export type LiveStoppedKind = 'fallback' | 'failed' | 'half_discarded';

/**
 * 事件 → 当前应显示的停止原因：`live`（真正在录）清空；三种事实各自覆盖；其它状态（如 vmic_setup）
 * 不改动。恢复后由 `live` 清掉。
 */
export function liveStoppedStep(
  current: LiveStoppedKind | null,
  state: string,
): LiveStoppedKind | null {
  if (state === 'live') return null;
  if (state === 'fallback' || state === 'failed' || state === 'half_discarded') return state;
  return current;
}

/** 事件来源（生产用 bindings 的 `speak_mic_state`，测试注入假实现）。 */
export interface LiveStoppedFeed {
  listen(cb: (state: string) => void): Promise<() => void>;
}

/** 生产：`speak_mic_state{state}`（chain="speak"，后端唯一事实源）。 */
export const tauriLiveStoppedFeed: LiveStoppedFeed = {
  listen: (cb) =>
    events.speakMicState.listen(({ payload }) => {
      cb(payload.data.state);
    }),
};
