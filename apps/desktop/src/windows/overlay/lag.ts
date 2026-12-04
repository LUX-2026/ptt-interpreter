/** 字幕滞后判定（T-0041；需求对焦 Q65：落后不提示，只保留 auto_jump_s 自动跳）。 */
/** 与 `ptt_core::backlog::BacklogLevel` 一一对应（事件里是 "L0".."L5"）。 */
export type BacklogLevelName = 'L0' | 'L1' | 'L2' | 'L3' | 'L4' | 'L5';

const LEVELS: readonly BacklogLevelName[] = ['L0', 'L1', 'L2', 'L3', 'L4', 'L5'];
export const parseBacklogLevel = (v: unknown): BacklogLevelName =>
  LEVELS.includes(v as BacklogLevelName) ? (v as BacklogLevelName) : 'L0';

export interface LagInput {
  /** 本地算出的字幕滞后（秒）：现在 − 最老一条待上屏句的说完时间。 */
  localLagS: number;
  /** 后端 `backlog_level` 事件带来的滞后（秒），无则 0。 */
  backlogLagS?: number;
  level?: BacklogLevelName;
}

export interface LagHint {
  /** 滞后已超 auto_jump_s，应自动跳到最新。 */
  autoJump: boolean;
}

/** 滞后 > autoJumpS 自动跳。取本地与后端滞后的较大者；不产生任何落后提示（Q65）。 */
export function lagHint(inp: LagInput, autoJumpS: number): LagHint {
  const raw = Math.max(inp.localLagS, inp.backlogLagS ?? 0);
  const lag = Number.isFinite(raw) ? Math.max(0, raw) : 0;
  return { autoJump: lag > autoJumpS };
}
