// 字幕窗的常用语重播入口：重播上一句译音经 `replay_last`（与全局热键 ⌃⌥Z 同一条命令）。
import type { QuickApi } from '$lib/quick/api';

export type OverlaySpeakApi = Pick<QuickApi, 'replayLast'>;

export class OverlaySpeak {
  constructor(private api: OverlaySpeakApi) {}

  /** [重播 ⌃⌥Z]：再送出上一句译音。 */
  replayLast(): Promise<void> {
    return this.api.replayLast();
  }
}
