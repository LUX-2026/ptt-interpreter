// 虚拟麦界面的共用映射（工单 21）：所有页面只消费后端 `virtual_mic_status` 的四态快照，
// 不各自判断“装没装”。文案键统一带设备名变量，不写死 BlackHole。
import type { MessageKey } from '$lib/i18n';

export type VmicState = 'ready' | 'not_installed' | 'driver_on_disk_not_visible' | 'read_failed';

export interface VmicDevice {
  id: string;
  uid: string;
  name: string;
  transport: string;
  known_virtual: boolean;
}

export interface VmicRestart {
  kind: 'app' | 'audio_service' | 'computer' | string;
  command: string | null;
  app_can_execute: boolean;
}

/** 与后端 `VirtualMicStatusDto` 同形；字段为 snake_case（bindings 同一套）。 */
export interface VmicStatus {
  state: VmicState | string;
  display_name: string;
  device_id: string | null;
  device_name: string | null;
  target_uid: string;
  target_name: string;
  acknowledged: boolean;
  confirmation_pending: boolean;
  selected_target_missing: boolean;
  read_only: boolean;
  devices: VmicDevice[];
  suggestions: VmicDevice[];
  steps: string[];
  needs_admin: boolean;
  official_url: string | null;
  restarts: VmicRestart[];
}

export type VmicTone = 'ok' | 'warn' | 'bad' | 'unknown';

/** 四态 → 色调（界面只做呈现，不做第二套判断）。 */
export function stateTone(state: string | undefined): VmicTone {
  switch (state) {
    case 'ready':
      return 'ok';
    case 'not_installed':
    case 'driver_on_disk_not_visible':
      return 'warn';
    case 'read_failed':
      return 'unknown';
    default:
      return 'bad';
  }
}

export function stateTitleKey(state: string | undefined): MessageKey {
  switch (state) {
    case 'ready':
      return 'vmic.state.ready';
    case 'driver_on_disk_not_visible':
      return 'vmic.state.driver_on_disk_not_visible';
    case 'read_failed':
      return 'vmic.state.read_failed';
    case 'not_installed':
    default:
      return 'vmic.state.not_installed';
  }
}

export function stateDetailKey(state: string | undefined): MessageKey | null {
  switch (state) {
    case 'ready':
      return 'vmic.state.ready_how';
    case 'not_installed':
      return 'vmic.state.not_installed_why';
    case 'driver_on_disk_not_visible':
      return 'vmic.state.driver_hint';
    case 'read_failed':
      return 'vmic.state.read_failed_hint';
    default:
      return null;
  }
}

/** 是否需要安装引导（驱动在盘但没加载 → 也走安装/重启引导）。 */
export function needsInstall(state: string | undefined): boolean {
  return state === 'not_installed' || state === 'driver_on_disk_not_visible';
}

/** 当前目标在设备清单里的那一项（用于高亮同一行）。 */
export function selectedDevice(status: VmicStatus): VmicDevice | null {
  const devices = status.devices ?? [];
  const byUid = status.target_uid
    ? devices.find((d) => d.uid === status.target_uid)
    : undefined;
  if (byUid) return byUid;
  const name = status.target_name || status.display_name;
  return devices.find((d) => d.name.toLowerCase() === name.toLowerCase()) ?? null;
}

/** 设备选择器的 value：uid 优先，名称兜底（与后端解析顺序一致）。 */
export function deviceValue(d: VmicDevice): string {
  return d.uid || d.name;
}

/** 设备选项文字：已知虚拟麦标「虚拟」；物理输出只给名字，选中时由界面拦截。 */
export function deviceLabel(d: VmicDevice, virtualLabel: string): string {
  return d.known_virtual ? `${d.name} · ${virtualLabel}` : d.name;
}

/** 选择结果：物理输出需要就地解释「译文会外放」，不能写配置。 */
export type PickVerdict = { kind: 'accepted'; device: VmicDevice } | { kind: 'physical'; device: VmicDevice };

export function pickVerdict(status: VmicStatus, value: string): PickVerdict | null {
  const d = (status.devices ?? []).find((x) => deviceValue(x) === value);
  if (!d) return null;
  return d.known_virtual ? { kind: 'accepted', device: d } : { kind: 'physical', device: d };
}

/** 配置指向物理输出（后端仍返回 ready 之外的提醒场景）时也要提醒外放。 */
export function targetIsPhysical(status: VmicStatus): boolean {
  const d = selectedDevice(status);
  return d !== null && !d.known_virtual;
}

/** 一次性确认卡：只在设备可用且未确认时出现；确认过永不重复。 */
export function showConfirmCard(status: VmicStatus | null | undefined): status is VmicStatus {
  return !!status && status.confirmation_pending === true;
}

/** 三种重启按 kind 取（不互相替代）。 */
export function restartOf(status: VmicStatus, kind: VmicRestart['kind']): VmicRestart | null {
  return (status.restarts ?? []).find((r) => r.kind === kind) ?? null;
}

/** 深链 focus 是否指向本块的设备选择行。 */
export function isFocused(focus: string | null | undefined, status: VmicStatus | null): boolean {
  if (!focus || !status) return false;
  const f = focus.trim().toLowerCase();
  return f === 'vmic' || f === 'mic' || f === 'virtual_mic' || f === status.target_uid.toLowerCase();
}
