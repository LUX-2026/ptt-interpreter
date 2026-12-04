// 权限步骤“一次一项”的纯逻辑（S4）：哪一项是当前项、每行处于什么态、按钮是“去授权”还是“打开系统设置”。
import type { PermEntry, PermKind, PermState } from './types';

export type PermRowState =
  /** 已授权（或本机不需要）。 */
  | 'granted'
  /** 当前项，还没问过用户：按钮 = 去授权（触发系统弹窗）。 */
  | 'authorize'
  /** 当前项，已经问过一次/系统已拒绝：按钮 = 打开系统设置。 */
  | 'open_settings'
  /** 排队中：等前面的项办完，不显示按钮。 */
  | 'queued';

const isDone = (s: PermState) => s === 'granted' || s === 'not_applicable';

/** 当前要办的项：必需项里第一个还没授权的；全部办完为 null。 */
export function currentPerm(required: readonly PermKind[], perms: readonly PermEntry[]): PermKind | null {
  for (const k of required) {
    const st = perms.find((p) => p.kind === k)?.state ?? 'not_determined';
    if (!isDone(st)) return k;
  }
  return null;
}

export function permRowState(k: PermKind, current: PermKind | null, st: PermState, asked: readonly PermKind[]): PermRowState {
  if (isDone(st)) return 'granted';
  if (k !== current) return 'queued';
  return st === 'denied' || st === 'needs_system_settings' || asked.includes(k) ? 'open_settings' : 'authorize';
}

/** “系统设置里已打开，这里仍显示没授权”（N-804）：用户去过系统设置、回到本窗口复查后该项仍未就绪 → 提示“移除再重新添加同传箱”。
 *  系统声音权限常因应用重签名/更新使旧授权失效（开关亮着但不生效），移除再添加才会重新生效。 */
export function needsReauthHint(st: PermState, asked: boolean, rechecked: boolean): boolean {
  return asked && rechecked && !isDone(st);
}
