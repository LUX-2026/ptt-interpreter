// 字幕窗「及时总结」模式的数据口（票 58）：只接现有 `minutes_*` 命令，不改纪要生成算法。
// 与完整纪要页（lib/minutes-panel/services.ts）共用快照映射与来源句映射，避免两套判断。
import { commands } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import { toSnapshot, type MinutesSnapshot } from '$lib/minutes-panel/services';
import { toLines } from '$lib/settings/history/services';
import type { SourceLine } from '$lib/minutes-panel/types';

export interface OverlayMinutesSnapshot extends MinutesSnapshot {
  /** 这一场会话 id（缺省取正在开的会议，否则最近一场）。 */
  sessionId: number;
}

export interface OverlayMinutesApi {
  get(): Promise<OverlayMinutesSnapshot>;
  sourceLines(sessionId: number): Promise<SourceLine[]>;
  refresh(): Promise<boolean>;
  edit(id: number, text: string): Promise<void>;
  pin(id: number, pinned: boolean): Promise<void>;
  remove(id: number): Promise<void>;
}

export const realOverlayMinutes: OverlayMinutesApi = {
  get: async () => {
    const dto = unwrap(await commands.minutesGet(null));
    return { ...toSnapshot(dto), sessionId: dto.session_id };
  },
  sourceLines: async (sessionId) =>
    toLines(unwrap(await commands.getSession(sessionId))).map((l) => ({
      id: l.id,
      speaker: l.speaker,
      raw: l.raw,
      translated: l.translated,
      ts: l.ts,
    })),
  refresh: async () => unwrap(await commands.minutesRefresh()),
  edit: async (id, text) => {
    unwrap(await commands.minutesItemEdit(id, text));
  },
  pin: async (id, pinned) => {
    unwrap(await commands.minutesItemPin(id, pinned));
  },
  remove: async (id) => {
    unwrap(await commands.minutesItemDelete(id));
  },
};
