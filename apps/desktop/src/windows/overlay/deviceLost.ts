// 设备丢失提示的纯逻辑与真实事件接线（字幕窗 §4 `device-lost`、§6 `device-lost`、§12）。
// `device_changed` 的唯一前端消费者：只判断「正在用的默认输入设备是否消失」，不拆设备名、不读文本。
// 会中拔麦必须就地可见；应用内可见时 `notify_user` 不再发系统通知（策略在 Rust，不在这里改）。
import type { DeviceChangedData } from '$lib/bindings';
import { commands, events } from '$lib/bindings';

export interface DeviceLostTracker {
  /** 上一次看到的系统默认输入设备 id；`undefined` = 还没收到过事件。 */
  lastDefaultIn: string | null | undefined;
  /** 固定区上方的「麦克风断了」提示是否可见。 */
  visible: boolean;
}

export const initialDeviceLost: DeviceLostTracker = {
  lastDefaultIn: undefined,
  visible: false,
};

/**
 * 收到一条 `device_changed` 后的新状态（纯函数）。
 *
 * - 首次事件只记基线、不提示：启动时本来就没有默认输入不算「中途被拔」。
 * - 上一次的默认输入被移除，或默认输入从有变无 → 提示（含系统自动切到别的输入，LD-3 不静默）。
 * - 之后的任意事件只要默认输入可用 → 提示消失（插回 / 改选设备即恢复）。
 */
export function deviceLostStep(prev: DeviceLostTracker, d: DeviceChangedData): DeviceLostTracker {
  const next = d.default_in;
  const known = prev.lastDefaultIn !== undefined;
  const wasPresent = prev.lastDefaultIn !== null && prev.lastDefaultIn !== undefined;
  const inUseRemoved =
    known && wasPresent && (next === null || d.removed.includes(prev.lastDefaultIn as string));
  if (inUseRemoved) return { lastDefaultIn: next, visible: true };
  if (known && next !== null && prev.visible) return { lastDefaultIn: next, visible: false };
  return { lastDefaultIn: next, visible: prev.visible };
}

/** 真实事件源（测试注入替身）。 */
export interface DeviceChangedFeed {
  listen(cb: (d: DeviceChangedData) => void): Promise<() => void>;
}

export const tauriDeviceChangedFeed: DeviceChangedFeed = {
  listen: (cb) => events.deviceChanged.listen((e) => cb(e.payload.data)),
};

/** 「去设置」：打开系统「声音 → 输入」面板（丢的是麦克风，修的地方在输入页）。 */
export function openSystemSoundSettings(): void {
  void commands.permsOpenSettings('sound_input').catch(() => {});
}
