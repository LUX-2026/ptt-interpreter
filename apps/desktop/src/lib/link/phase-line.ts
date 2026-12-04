// 链路阶段只读事实（票 76）：连接中 / 重连中第 n 次 / 等待麦克风。
// 只在过渡态持续 ≥5 秒后出现；恢复即消失；单行、无百分比、不显示错误码。
import { t, tf } from '$lib/i18n';

/** 阈值是契约的一部分（字幕窗 §2.0 / 快捷面板 §4.1）；变异实验 0 必须让用例变红。 */
export const PHASE_LINE_DELAY_MS = 5000;

export type PhaseLike = 'idle' | 'connecting' | 'live' | 'reconnecting' | 'degraded' | 'stopped';

export interface PhaseFacts {
  listen: PhaseLike;
  speak: PhaseLike;
  /** 当前这一轮断线内第几次重连（进入 `reconnecting` 即 +1；恢复清零）。 */
  listenReconnects: number;
  speakReconnects: number;
  micReady: boolean;
}

/** 纯派生：同一组事实必须得到逐字同一句；返回 null = 不显示。 */
export function phaseLineOf(f: PhaseFacts): string | null {
  const speakStarted = f.speak !== 'idle' && f.speak !== 'stopped';
  if (!f.micReady && speakStarted) return t('overlay.phase.waiting_mic');
  if (f.listen === 'reconnecting' || f.speak === 'reconnecting') {
    const n = Math.max(
      f.listen === 'reconnecting' ? f.listenReconnects : 0,
      f.speak === 'reconnecting' ? f.speakReconnects : 0,
    );
    return tf('overlay.phase.reconnecting', { n: String(Math.max(1, n)) });
  }
  if (f.listen === 'connecting' || f.speak === 'connecting') return t('overlay.phase.connecting');
  return null;
}

/**
 * 重连计数：每次从非 reconnecting 进入 reconnecting 记一轮；回到 live / idle / stopped 清零。
 * 不把 `connecting` 的每次重试都算成「第 n 次」。纯函数，便于单测与变异。
 */
export function nextReconnectCount(prev: string | undefined, phase: string, count: number): number {
  if (phase === 'reconnecting') return prev === 'reconnecting' ? count : count + 1;
  if (phase === 'live' || phase === 'idle' || phase === 'stopped') return 0;
  return count;
}
