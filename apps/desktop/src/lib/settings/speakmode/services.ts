// 发言工作模式的真实 IPC：取当前值、订阅 `speak_mode_state`、切换模式（`speak_mode_set`，会话中即时生效）、
// 读写 B 的确认窗口秒数（`speak.auto_confirm_s`，经通用 set_config）。
import { commands, events } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import type { SpeakModeView } from './logic';

export interface SpeakModeServices {
  state(): Promise<SpeakModeView>;
  onState(cb: (v: SpeakModeView) => void): Promise<() => void>;
  /** 三态：off | hold | auto（后端 speak_mode_set 接受这三值）。 */
  setMode(m: string): Promise<SpeakModeView>;
  setConfirmSecs(s: number): Promise<void>;
  /** 当前直通配置（模式 A 下提示用）。 */
  passthroughOff(): Promise<boolean>;
}

export const realSpeakModeServices: SpeakModeServices = {
  state: async () => unwrap(await commands.speakModeGet()),
  onState: (cb) => events.speakModeState.listen((e) => cb(e.payload.data)),
  setMode: async (m) => unwrap(await commands.speakModeSet(m)),
  setConfirmSecs: async (s) => {
    unwrap(await commands.setConfig({ speak: { auto_confirm_s: s } }));
  },
  passthroughOff: async () => {
    const cfg = unwrap(await commands.getConfig()) as { speak?: { passthrough?: unknown } } | null;
    return cfg?.speak?.passthrough === 'off';
  },
};
