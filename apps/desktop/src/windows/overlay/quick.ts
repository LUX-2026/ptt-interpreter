// 字幕窗的“快捷操作”装配：控制器（动作+反馈+状态）与持久化设置。生产入口 main.ts 注入；测试注入替身。
import { listen } from '@tauri-apps/api/event';
import { events, type LinkRecoveredData, type LinkStateData, type OverlayModeChangedData, type RecordChangedData } from '$lib/bindings';
import { t } from '$lib/i18n';
import { RESET_POS_EVENT } from '$lib/window/overlayReset';
import { SPEAK_OFF_REOPEN_EVENT } from '$lib/window/speakOffReopen';
import { MINUTES_SEEN_EVENT } from '$lib/window/minutesSeen';
import { tauriQuickApi, tauriQuickEvents, type QuickApi, type QuickEvents } from '$lib/quick/api';
import { QuickController } from '$lib/quick/controller.svelte';
import { PillLive, tauriPillApi, type PillApi } from '$lib/pill/live.svelte';
import { OverlaySettings } from './settings.svelte';
import { OverlaySpeak } from './speak.svelte';
import { OverlayRowOps, tauriRowOpsApi, type RowOpsApi } from './rowOps';

/** 后端 → 字幕窗的事件：`overlay_focus_handle`/`overlay_relocated` 是 raw（未进 bindings.ts，直接 `listen`）；`overlay_mode_changed` 走 bindings（specta）。 */
export interface OverlayEvents {
  /** `overlay_focus_handle`（⌃⌥F / `cmd.overlay.focus`）：取键并把焦点放到手柄条（01 §2.8-4）。 */
  focusHandle(cb: () => void): Promise<() => void>;
  /** `overlay_relocated`（G15）：记忆的显示器不在，字幕窗已回落主屏 → toast“字幕窗已移到主屏”（不改 `subtitle.pos`）。 */
  relocated(cb: () => void): Promise<() => void>;
  /** `overlay_mode_changed`（G14）：运行期降级/恢复（①悬浮窗 ②顶部条；③④归 9a/7），**不写 `subtitle.mode`**。 */
  modeChanged(cb: (p: OverlayModeChangedData) => void): Promise<() => void>;
  /** `record_changed`（G07）：记录开关变化（开时带 `record_id`，N-285 用它把本次运行的内存名回填进当前会话）。 */
  recordChanged(cb: (p: RecordChangedData) => void): Promise<() => void>;
  /** `ui_overlay_reset_pos`（前端窗口间事件，首页 [重置字幕位置] 发出，P1/N-282 首页侧）：字幕窗自己把位置放回默认。 */
  resetPosition?(cb: () => void): Promise<() => void>;
  /** `ui_minutes_seen`（主窗口正在看 历史→纪要）：纪要徽章清零（N-770）。 */
  minutesSeen?(cb: () => void): Promise<() => void>;
  /** `overlay_auto_caption_hint`（WB-12）：首次因系统声音自动出窗，就地提示一次。 */
  autoCaptionHint?(cb: () => void): Promise<() => void>;
  /** `ui_speak_off_reopen`（票 11）：关闭态「保持关闭」后 toast 的 [重新选择]，重新打开三选一面板。 */
  speakOffReopen?(cb: () => void): Promise<() => void>;
  /** `overlay_minutes_mode`：总结开关切换（后端裁决窗口显隐；2026-11-25 起内容改为总结带，不再整窗替换）。 */
  minutesMode?(cb: (on: boolean) => void): Promise<() => void>;
  /** `link_state`（ADR-0020 票 05）：方案级链路状态，字幕窗顶栏标识取运行中的真实方案。 */
  linkState?(cb: (p: LinkStateData) => void): Promise<() => void>;
  /** `link_recovered`（fix-04）：云端腿断线后自动重建成功 → 一行「已重启，本场继续」轻提示。 */
  linkRecovered?(cb: (p: LinkRecoveredData) => void): Promise<() => void>;
}

// 事件名放常量：这两个事件由 Rust 侧 raw emit（overlay_events.rs），未进 bindings.ts；字面量 listen 会被契约漂移检查当成“前端监听了后端不存在的事件”（F-08，同 lib/window/hud.ts 的做法）。
const FOCUS_HANDLE_EVENT = 'overlay_focus_handle';
const RELOCATED_EVENT = 'overlay_relocated';
const AUTO_CAPTION_HINT_EVENT = 'overlay_auto_caption_hint';

export const tauriOverlayEvents: OverlayEvents = {
  focusHandle: (cb) => listen(FOCUS_HANDLE_EVENT, () => cb()),
  relocated: (cb) => listen(RELOCATED_EVENT, () => cb()),
  modeChanged: (cb) => events.overlayModeChanged.listen((e) => cb(e.payload.data)),
  recordChanged: (cb) => events.recordChanged.listen((e) => cb(e.payload.data)),
  resetPosition: (cb) => listen(RESET_POS_EVENT, () => cb()),
  minutesSeen: (cb) => listen(MINUTES_SEEN_EVENT, () => cb()),
  autoCaptionHint: (cb) => listen(AUTO_CAPTION_HINT_EVENT, () => cb()),
  speakOffReopen: (cb) => listen(SPEAK_OFF_REOPEN_EVENT, () => cb()),
  minutesMode: (cb) => events.overlayMinutesMode.listen((e) => cb(e.payload.data.on)),
  linkState: (cb) => events.linkState.listen((e) => cb(e.payload.data)),
  linkRecovered: (cb) => events.linkRecovered.listen((e) => cb(e.payload.data)),
};

export interface OverlayQuick {
  controller: QuickController;
  settings: OverlaySettings;
  /** 常用语。 */
  speak: OverlaySpeak;
  /** 状态胶囊 + 记录中（真实信号，07 §A0）。 */
  pill: PillLive;
  /** 字幕行动作：[加入热词]、[重新识别]、点标签改名/合并/更正（V2-3）。 */
  rowOps: OverlayRowOps;
  /** `overlay_focus_handle`；订阅失败是空操作。返回取消函数。 */
  watchOverlayEvents(h: {
    onFocusHandle: () => void;
    onRelocated?: () => void;
    onModeChanged?: (p: OverlayModeChangedData) => void;
    onRecordChanged?: (p: RecordChangedData) => void;
    onResetPosition?: () => void;
    onMinutesSeen?: () => void;
    onAutoCaptionHint?: () => void;
    onSpeakOffReopen?: () => void;
    onMinutesMode?: (on: boolean) => void;
    onLinkState?: (p: LinkStateData) => void;
    onLinkRecovered?: (p: LinkRecoveredData) => void;
  }): Promise<() => void>;
  /** 订阅 `config://changed`：设置页改了配置后即时重读（N-044）；返回取消订阅函数。订阅失败/无事件通道时是空操作。 */
  watchConfig(): Promise<() => void>;
}

export function createOverlayQuick(
  api: QuickApi = tauriQuickApi,
  events: QuickEvents = tauriQuickEvents,
  overlayEvents: OverlayEvents = tauriOverlayEvents,
  pillApi: PillApi = tauriPillApi,
  rowApi: RowOpsApi = tauriRowOpsApi,
): OverlayQuick {
  const controller = new QuickController(api, events);
  const settings = new OverlaySettings(api, () => controller.toasts.push(t('quick.toast.generic_fail'), { tone: 'warn' }));
  return {
    controller,
    settings,
    speak: new OverlaySpeak(api),
    pill: new PillLive(pillApi),
    rowOps: new OverlayRowOps(rowApi),
    watchOverlayEvents: async (h) => {
      const offs: Array<() => void> = [];
      const subs: Array<() => Promise<() => void>> = [
        () => overlayEvents.focusHandle(h.onFocusHandle),
      ];
      const { onRelocated, onModeChanged, onRecordChanged, onResetPosition, onMinutesSeen, onAutoCaptionHint, onMinutesMode, onSpeakOffReopen, onLinkState, onLinkRecovered } = h;
      const ls = overlayEvents.linkState?.bind(overlayEvents);
      if (onLinkState && ls) subs.push(() => ls(onLinkState));
      const lr = overlayEvents.linkRecovered?.bind(overlayEvents);
      if (onLinkRecovered && lr) subs.push(() => lr(onLinkRecovered));
      const mm = overlayEvents.minutesMode?.bind(overlayEvents);
      if (onSpeakOffReopen && overlayEvents.speakOffReopen) {
        subs.push(() => overlayEvents.speakOffReopen!(onSpeakOffReopen));
      }
      if (onMinutesMode && mm) subs.push(() => mm(onMinutesMode));
      const seen = overlayEvents.minutesSeen?.bind(overlayEvents);
      if (onMinutesSeen && seen) subs.push(() => seen(onMinutesSeen));
      const hint = overlayEvents.autoCaptionHint?.bind(overlayEvents);
      if (onAutoCaptionHint && hint) subs.push(() => hint(onAutoCaptionHint));
      const reset = overlayEvents.resetPosition?.bind(overlayEvents);
      if (onResetPosition && reset) subs.push(() => reset(onResetPosition));
      if (onRelocated) subs.push(() => overlayEvents.relocated(onRelocated));
      if (onModeChanged) subs.push(() => overlayEvents.modeChanged(onModeChanged));
      if (onRecordChanged) subs.push(() => overlayEvents.recordChanged(onRecordChanged));
      for (const sub of subs) {
        try {
          offs.push(await sub());
        } catch {
          /* 事件通道不可用：⌃⌥F/降级/回落提示的前端联动失效，按钮与菜单仍可用 */
        }
      }
      return () => offs.forEach((u) => u());
    },
    watchConfig: async () => {
      try {
        return (await events.configChanged?.(() => void settings.load())) ?? (() => {});
      } catch {
        return () => {};
      }
    },
  };
}
