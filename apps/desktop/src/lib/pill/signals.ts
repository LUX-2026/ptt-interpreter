// 字幕窗状态胶囊的输入装配（07 §A0「PillInputs」各字段的信号源）：纯函数，把后端事件/快照映射成 `PillPatch`，不带时钟、不读 store。
// 去抖（红行 ≥1 秒）、waking 10 秒、aria 节流都在 `lib/pill/store.ts`；这里只回答“哪个信号改哪个输入”。
// 缺信号一律不写（保持上一次值；首次缺省取 `derivePill` 的最保守行），绝不猜成“正送出”。
import type {
  AudioLevelsData,
  LlmStatusData,
  MicReadyData,
  MicVoicedData,
  MuteStateData,
  PassthroughStateData,
  PermChangedData,
  TrayState,
} from '$lib/bindings';
import type { PillPatch } from '$lib/pill/store';
import { outputStopped, speakMuted } from '$lib/stores/tray-facts';

const asMode = (m: string | null | undefined): 'off' | 'hold' | 'auto' => (m === 'off' || m === 'auto' ? m : 'hold');

/** `tray_state` 快照 → 输入。`pill`（PillInputsDto）有值的字段先垫底，再由 TrayState 的顶层字段覆盖（stopped=output_lock ∪ TrayState.stopped）。 */
export function trayPatch(tray: TrayState | null | undefined): PillPatch {
  if (!tray) return {};
  const patch: PillPatch = {};
  for (const [k, v] of Object.entries(tray.pill ?? {})) {
    if (v !== undefined && k !== 'waking') (patch as Record<string, unknown>)[k] = v;
  }
  // 与首页 / 字幕窗 / 输出暂停提示共用同一份事实读取（`lib/stores/tray-facts.ts`，票 02）。
  patch.stopped = outputStopped(tray);
  patch.muted = speakMuted(tray);
  // 旧快照没有 speak_mode：旧版本没有 off，按 hold；缺省不写（沿用 derivePill 的保守 off）
  if (tray.speak_mode !== undefined) patch.speakMode = asMode(tray.speak_mode);
  // 注意 `tray.undo` 是“场景切换等动作的撤销回执”，不是发言撤回窗口；发言撤回只认 undo_open（和 OverlayWindow 推进来的 undo_window）
  if (tray.undo_open != null) patch.undoOpen = tray.undo_open;
  if (tray.prepare_progress !== undefined) patch.preparing = tray.prepare_progress ?? null;
  return patch;
}

export const levelsPatch = (d: AudioLevelsData): PillPatch => ({ voicedRecent: d.voiced_recent === true });
export const voicedPatch = (d: MicVoicedData): PillPatch => ({ voicedRecent: d.voiced === true });
export const mutePatch = (d: MuteStateData): PillPatch => ({ muted: d.on === true });
export const micReadyPatch = (d: MicReadyData): PillPatch => ({ micReady: d.ready === true });
export const permPatch = (d: PermChangedData): PillPatch | null =>
  d.kind === 'microphone' ? { micPerm: d.state === 'granted' || d.state === 'denied' ? d.state : 'unknown' } : null;
export const llmPatch = (d: LlmStatusData): PillPatch | null => {
  // 只有“翻译任务”的状态影响胶囊；degraded/switched 仍能送出，不算 down
  if (d.task !== 'translate') return null;
  return { llm: d.state === 'down' ? 'down' : 'ok' };
};
/** `passthrough_state`：state∈{passing,translating}→on；reason=no_vmic→驱动缺失；reason=muted/panic 交给 mute_state/output_lock，不在此重复判定。 */
export function passthroughPatch(d: PassthroughStateData): PillPatch {
  const on = d.state === 'passing' || d.state === 'translating';
  const patch: PillPatch = { passthrough: on ? 'on' : 'off' };
  if (d.reason === 'no_vmic') patch.driver = 'missing';
  else if (on) patch.driver = 'ok';
  return patch;
}
