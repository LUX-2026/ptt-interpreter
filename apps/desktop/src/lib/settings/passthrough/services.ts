// 原声直通的真实 IPC：取当前状态、订阅变化、读写 `speak.passthrough`（经通用 set_config，无专用写命令）。
import { commands, events } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import { modeOf, type PassMode, type PassView, type RouteItem } from './logic';

export interface PassthroughServices {
  state(): Promise<PassView>;
  /** 订阅 `passthrough_state`；返回取消订阅函数。 */
  onState(cb: (v: PassView) => void): Promise<() => void>;
  mode(): Promise<PassMode>;
  setMode(m: PassMode): Promise<void>;
  /** 虚拟麦通路：复用会前自检（preflight_run）的设备条目；缺省 = 不显示通路行。 */
  route?(): Promise<RouteItem[]>;
}

export const realPassthroughServices: PassthroughServices = {
  state: async () => unwrap(await commands.passthroughStateGet()),
  onState: (cb) => events.passthroughState.listen((e) => cb(e.payload.data)),
  mode: async () => modeOf(unwrap(await commands.getConfig())),
  setMode: async (m) => {
    unwrap(await commands.setConfig({ speak: { passthrough: m } }));
  },
  route: async () => unwrap(await commands.preflightRun()).items,
};
