// 一行非模态反馈（“toast”）：后端所有动作的结果都经它显示——quick_run 结果、`quick://toast` 事件、`scene_changed` 回执。
// 规则（UI v2：00/D17、01 §2.6；常量表见 08 §4 V2-1B「Toast 常量表」）：同一时刻只一行；至多 2 个按钮（[撤销]、[去看看]）；
// 成功/普通 4 秒、警告 8 秒、带动作（按钮）至少 8 秒、带撤销按回执到期（≤10 秒）、错误（tone='error'）常驻到处理（可 ✕）；
// 同一 op_id 只显示一次（同一动作可能同时经结果与事件到达）。文案取后端白话，不含识别/译文文本。
import { t } from '$lib/i18n';
import { IpcError } from '$lib/ipc';
import { restartRequired } from '$lib/settings/lock';
import { firstSkipExit } from './skipped';
import type { QuickReceipt, QuickResult, QuickToast, QuickUndoResult } from './types';

export interface ToastAction {
  label: string;
  run: () => void | Promise<void>;
}

export interface ToastItem {
  id: number;
  text: string;
  tone: 'info' | 'warn' | 'error';
  actions: ToastAction[];
  /** 显示时长；0 = 常驻（错误），由用户 ✕ 或下一条反馈替换。 */
  ttlMs: number;
}

export interface ToastDeps {
  /** 调 quick_undo；失败抛出（IpcError）。 */
  undo(opId: number): Promise<QuickUndoResult | null>;
  /** 打开主窗口某落点。 */
  open(route: string): void | Promise<void>;
  /** 解除发言静音（`speak_mute{muted:false}`）；失败抛出。 */
  unmute(): Promise<void>;
  /** 关闭态「保持关闭」后的 [重新选择]：让字幕窗重新打开三选一面板（窗口间事件）。 */
  speakOffReopen(): void;
  /** 会话进行中（`tray_state.meeting_active`，与设置页会话锁同一判据）：撤销的是 `perf.*` 重开键时补「重开应用后生效」（票 10 起只有 `perf.*` 仍需重开；`link.*` 热切，会话中切换在下一句生效）。 */
  sessionRunning?: () => boolean;
}

/** 成功/普通反馈。 */
export const TOAST_MS = 4000;
/** 警告。 */
export const TOAST_WARN_MS = 8000;
/** 带动作（按钮）的反馈下限。 */
export const TOAST_ACTION_MS = 8000;
/** 带撤销：按回执到期，但最长不超过它。 */
export const TOAST_UNDO_MAX_MS = 10000;
/** 错误：常驻到处理。 */
export const TOAST_PERSIST = 0;
export const FADE_MS = 250;
const SEEN_LIMIT = 16;

export class ToastStore {
  current = $state<ToastItem | null>(null);
  /** 即将消失（最后 FADE_MS 内）：样式层据此淡出。 */
  fading = $state(false);
  private nextId = 1;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private fadeTimer: ReturnType<typeof setTimeout> | null = null;
  private seen: number[] = [];

  constructor(private deps: ToastDeps) {}

  push(
    text: string,
    opts: {
      tone?: 'info' | 'warn' | 'error';
      undo?: QuickReceipt | null;
      open?: string | null;
      extra?: ToastAction[];
      /** 显式时长（如说话人回填的 [撤销] 固定 10 秒，错误仍常驻）；缺省按上面的规则。 */
      ttlMs?: number;
    } = {},
  ): ToastItem {
    const tone = opts.tone ?? 'info';
    const actions: ToastAction[] = [];
    let ttlMs = tone === 'error' ? TOAST_PERSIST : tone === 'warn' ? TOAST_WARN_MS : TOAST_MS;
    if (opts.undo) {
      const receipt = opts.undo;
      this.remember(receipt.op_id);
      if (tone !== 'error') ttlMs = Math.min(TOAST_UNDO_MAX_MS, receipt.expires_ms > 0 ? receipt.expires_ms : TOAST_UNDO_MAX_MS);
      actions.push({ label: t('quick.toast.undo_btn'), run: () => this.undo(receipt.op_id) });
    }
    if (opts.open) {
      const route = opts.open;
      actions.push({ label: t('quick.toast.open_btn'), run: () => this.deps.open(route) });
      if (tone !== 'error') ttlMs = Math.max(ttlMs, TOAST_ACTION_MS);
    }
    // 调用方自带的按钮（如“另存为”的撤销 = 删掉刚存的场景）；整体仍至多 2 个
    if (opts.extra) {
      actions.push(...opts.extra);
      if (tone !== 'error') ttlMs = Math.max(ttlMs, TOAST_ACTION_MS);
    }
    if (opts.ttlMs !== undefined && tone !== 'error') ttlMs = opts.ttlMs;
    const item: ToastItem = { id: this.nextId++, text, tone, actions: actions.slice(0, 2), ttlMs };
    this.show(item);
    return item;
  }

  /** `quick://toast` 的载荷。 */
  fromQuickToast(tt: QuickToast): ToastItem | null {
    if (tt.undo && this.isSeen(tt.undo.op_id)) return null;
    const extra: ToastAction[] = [];
    if (tt.action === 'speak_unmute') {
      extra.push({ label: t('quick.toast.unmute_btn'), run: () => this.unmute() });
    } else if (tt.action === 'speak_off_reopen') {
      // 先收起这条 toast 再重开三选一面板：面板出现时屏幕上只有面板（同类交互唯一组件）。
      extra.push({ label: t('quick.toast.reselect_btn'), run: () => this.reopenSpeakOff() });
    }
    // 空数组也会被 push 当成“有额外按钮”而拉长到 10 秒，所以没有额外按钮时不传。
    return this.push(tt.text, { undo: tt.undo ?? null, extra: extra.length > 0 ? extra : undefined });
  }

  /** `scene_changed.receipt`：刚刚已切到…[撤销]。 */
  fromReceipt(r: QuickReceipt): ToastItem | null {
    if (this.isSeen(r.op_id)) return null;
    return this.push(r.label, { undo: r });
  }

  /** `quick_run` 的返回：失败一定有一行说明（后端文案优先），有出路时给 [去看看]。 */
  fromResult(res: QuickResult): ToastItem | null {
    const text = res.toast?.text ?? (res.ok ? '' : t('quick.toast.generic_fail'));
    if (!text) return null;
    if (res.toast?.undo && this.isSeen(res.toast.undo.op_id)) return null;
    // B416：套场景有被跳过的键时，给一个出路按钮（[撤销] + [去 AI 服务] 等，至多 2 个）。
    const exit = firstSkipExit(res.skipped);
    const extra: ToastAction[] = exit
      ? [{ label: t(exit.labelKey), run: () => this.deps.open(exit.route) }]
      : [];
    return this.push(text, {
      tone: res.ok ? 'info' : 'error',
      undo: res.toast?.undo ?? null,
      open: !res.ok && res.open ? res.open.route : null,
      extra: extra.length > 0 ? extra : undefined,
    });
  }

  dismiss(): void {
    this.clear();
    this.current = null;
  }

  /** [重新选择]：先收起本条（同步），再让字幕窗重开三选一面板；顺序不能反。 */
  private reopenSpeakOff(): void {
    this.dismiss();
    this.deps.speakOffReopen();
  }

  private async unmute(): Promise<void> {
    try {
      await this.deps.unmute();
      this.push(t('quick.toast.speak_unmuted'));
    } catch {
      this.push(t('quick.toast.generic_fail'), { tone: 'error' });
    }
  }

  private async undo(opId: number): Promise<void> {
    try {
      const r = await this.deps.undo(opId);
      if (r && r.ok === false) this.push(t('quick.toast.generic_fail'), { tone: 'error' });
      else {
        let text = r && r.conflicts.length > 0 ? t('quick.toast.undone_conflicts') : t('quick.toast.undone');
        // 票 06：撤销恢复的是方案类键（`link.*`）且会话进行中——与套用口径一致，写明要重开应用。
        if (r && this.deps.sessionRunning?.() === true && r.restored.some((k) => restartRequired(k))) {
          text = `${text}；${t('quick.toast.restart_note')}`;
        }
        this.push(text);
      }
    } catch (e) {
      const expired = e instanceof IpcError && e.dto.detail === 'undo_expired';
      this.push(expired ? t('quick.toast.undo_expired') : t('quick.toast.generic_fail'), { tone: 'error' });
    }
  }

  private show(item: ToastItem): void {
    this.clear();
    this.current = item;
    this.fading = false;
    if (item.ttlMs <= 0) return; // 常驻
    // 到期前 FADE_MS 先淡出（只改不透明度，无位移；减少动态效果时样式层关掉过渡）
    this.fadeTimer = setTimeout(() => {
      if (this.current?.id === item.id) this.fading = true;
      this.fadeTimer = null;
    }, Math.max(0, item.ttlMs - FADE_MS));
    this.timer = setTimeout(() => {
      if (this.current?.id === item.id) this.current = null;
      this.fading = false;
      this.timer = null;
    }, item.ttlMs);
  }

  private clear(): void {
    if (this.timer) clearTimeout(this.timer);
    if (this.fadeTimer) clearTimeout(this.fadeTimer);
    this.timer = null;
    this.fadeTimer = null;
    this.fading = false;
  }

  private isSeen(opId: number): boolean {
    return this.seen.includes(opId);
  }
  private remember(opId: number): void {
    this.seen.push(opId);
    if (this.seen.length > SEEN_LIMIT) this.seen.shift();
  }
}
