// 后端 tray 事实的单一读取层（票 02「前端显示真值表」）。
//
// 起因：同一个事实在前端被抄成多份合并公式，后加功能时必漏一处——
// `home.svelte.ts` / `pill/signals.ts` 各写一遍 `stopped ∪ output_locked`、`muted ?? speak.muted`，
// 而 `quick/outputPause.ts` 只读 `speak.muted`、`windows/overlay/OverlayWindow.svelte` 又写一遍并集。
//
// 后端 `quick_run.rs` 里两对字段同源镜像（`output_locked = stopped = inputs.emergency_stop`、
// `muted = speak.muted = inputs.speak_muted`）；前端保留「并集读取」只为兼容旧快照 / 测试夹具，
// 但这个 permissive 公式**只允许存在这一份**。各窗口、组件一律调用这里，不得再写第二遍。
//
// 纯函数、无副作用、不判断平台。

/** 只取本模块需要的两个字段，避免把整个 `TrayState` 类型拖进来造成层次耦合。 */
export interface OutputLockFacts {
  readonly output_locked?: boolean;
  readonly stopped?: boolean;
}

export interface MuteFacts {
  readonly muted?: boolean;
  readonly speak?: { readonly muted?: boolean } | null;
}

/**
 * 一键全停（输出锁定）事实：`output_locked`（始终序列化）与 `stopped`（旧快照可能缺省）任一说停即停。
 * 后端两者恒等；并集只为旧快照兜底，不改变任何新快照的结论。
 */
export function outputStopped(tray: OutputLockFacts | null | undefined): boolean {
  return tray?.output_locked === true || tray?.stopped === true;
}

/**
 * 「静音我的发言」事实：顶层 `muted` 与 `speak.muted` 任一为真即静音。
 * 旧实现用 `??`（顶层优先）导致三处显示口径不一致；后端两字段同源，并集才是一致读法。
 */
export function speakMuted(tray: MuteFacts | null | undefined): boolean {
  return tray?.muted === true || tray?.speak?.muted === true;
}
