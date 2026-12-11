// 重跑入口的真实服务（#135）：全部经 `replay_*` 命令，不读产物文件、不扫描录音目录。
import {
  commands,
  type ReplayCurrentDto,
  type ReplayProbeDto,
  type ReplayRunDto,
  type ReplayStatusDto,
} from '$lib/bindings';
import type { IpcResult } from '$lib/ipc';

/** 进程内记住每次运行选过的模式（`replay_status` 不带 mode，界面又不能读 `.meta.json`）。
 *  键是 run id；应用退出后运行记录本就不在，这张表随之作废。 */
const runModes = new Map<string, ReplayModeId>();

export function rememberRunMode(runId: string, mode: ReplayModeId): void {
  runModes.set(runId, mode);
}

export function rememberedRunMode(runId: string): ReplayModeId | null {
  return runModes.get(runId) ?? null;
}

export function forgetRunMode(runId: string): void {
  runModes.delete(runId);
}

/** 界面能选的三种重跑方式（RUI-5：前两档一组，`translate_only` 单独一行）。 */
export type ReplayModeId = 'translate_only' | 'recognize_translate' | 'everything';

export interface ReplayApi {
  /** 入口三种字与「关闭后重开」都只看这一条。 */
  current(): Promise<IpcResult<ReplayCurrentDto>>;
  /** 系统文件框；取消返回 `null`。 */
  pickWav(): Promise<IpcResult<string | null>>;
  probe(path: string, mode: ReplayModeId, transcript: string | null): Promise<IpcResult<ReplayProbeDto>>;
  start(path: string, mode: ReplayModeId, transcript: string | null): Promise<IpcResult<ReplayRunDto>>;
  status(runId: string): Promise<IpcResult<ReplayStatusDto>>;
  cancel(runId: string): Promise<IpcResult<null>>;
  resume(runId: string): Promise<IpcResult<ReplayRunDto>>;
  abandon(runId: string): Promise<IpcResult<null>>;
  discard(runId: string): Promise<IpcResult<null>>;
}

export const realReplayApi: ReplayApi = {
  current: () => commands.replayCurrent(),
  pickWav: () => commands.replayPickWav(),
  probe: (path, mode, transcript) => commands.replayProbe(path, mode, transcript),
  start: (path, mode, transcript) => commands.replayStart(path, mode, transcript),
  status: (runId) => commands.replayStatus(runId),
  cancel: (runId) => commands.replayCancel(runId),
  resume: (runId) => commands.replayResume(runId),
  abandon: (runId) => commands.replayAbandon(runId),
  discard: (runId) => commands.replayDiscard(runId),
};
