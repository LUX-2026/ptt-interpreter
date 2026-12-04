// 快捷操作控制器：字幕浮层与主窗口共用的“动作入口 + 反馈 + 状态”。
// 动作统一经 quick_run（与原生菜单/热键同一执行器，行为、撤销、最近使用一致）；结果与事件都变成一行反馈；
// 失败一定给出路（[去看看]），不死胡同。
import { t } from '$lib/i18n';
import { IpcError } from '$lib/ipc';
import { announceSpeakOffReopen } from '$lib/window/speakOffReopen';
import { tauriQuickApi, tauriQuickEvents, type PermKindArg, type QuickApi, type QuickEvents } from './api';
import type { HealthAction } from './health';
import { QuickStateStore } from './state.svelte';
import { subscribeAll } from './subscribe';
import { ToastStore } from './toast.svelte';
import type { QuickResult } from './types';

export interface ControllerOptions {
  /** 去主窗口某落点。字幕窗默认“打开主窗口 + 发 quick://open”；主窗口传入本地导航。 */
  navigate?: (route: string) => void | Promise<void>;
  /** 是否显示“别处发起”的反馈（`quick://toast`、`scene_changed` 回执）。主窗口在字幕窗可见时返回 false，避免两处重复。 */
  showEventToasts?: () => boolean;
}

/** 主窗口的控制器选项：本地导航；字幕窗可见时不重复显示“别处发起”的反馈（由字幕窗显示）。 */
export function mainWindowOptions(navigate: (route: string) => void, self: () => QuickController | undefined): ControllerOptions {
  return { navigate, showEventToasts: () => self()?.state.tray?.toggles.overlay_visible !== true };
}

export class QuickController {
  readonly toasts: ToastStore;
  readonly state = new QuickStateStore();
  private navigateFn: (route: string) => void | Promise<void>;
  private showEvents: () => boolean;

  constructor(
    readonly api: QuickApi = tauriQuickApi,
    private events: QuickEvents = tauriQuickEvents,
    opts: ControllerOptions = {},
  ) {
    this.navigateFn = opts.navigate ?? ((route) => this.api.openMain(route));
    this.showEvents = opts.showEventToasts ?? (() => true);
    this.toasts = new ToastStore({
      undo: async (opId) => {
        const r = await this.api.quickUndo(opId);
        return r;
      },
      open: (route) => this.navigate(route),
      unmute: () => this.api.speakMute(false),
      speakOffReopen: () => void announceSpeakOffReopen(),
      sessionRunning: () => this.state.tray?.meeting_active === true,
    });
  }

  async navigate(route: string): Promise<void> {
    try {
      await this.navigateFn(route);
    } catch (e) {
      this.toasts.push(this.errorText(e), { tone: 'warn' });
    }
  }

  /** 执行一个 quick_run 动作并给出反馈；返回结果（便于调用方做后续刷新）。 */
  async run(id: string, arg?: unknown): Promise<QuickResult | null> {
    try {
      const res = await this.api.quickRun(id, arg);
      if (!res) {
        this.toasts.push(t('quick.toast.generic_fail'), { tone: 'warn' });
        return null;
      }
      this.toasts.fromResult(res);
      if (res.ok && res.open) void this.navigate(res.open.route);
      return res;
    } catch (e) {
      this.toasts.push(this.errorText(e), { tone: 'warn' });
      return null;
    }
  }

  /** 订阅 `quick://open`（主窗口用）：载荷是路由字符串，解析交给调用方。 */
  async onOpen(cb: (payload: unknown) => void): Promise<() => void> {
    const off = await this.events.open(cb);
    // 先订阅再取：主窗口刚创建时错过的落点（后端存为待取）在这里补一次，之后靠事件。
    try {
      const pending = await this.api.openPending();
      if (pending) cb(pending);
    } catch {
      // 取不到不影响已订阅的事件
    }
    return off;
  }

  async openWizard(): Promise<void> {
    try {
      await this.api.openWizard();
    } catch (e) {
      this.toasts.push(this.errorText(e), { tone: 'warn' });
    }
  }

  /** 直达系统设置的权限页（B410/B415）；失败给一行白话，不抛。 */
  async openPermSettings(kind: PermKindArg): Promise<void> {
    try {
      await this.api.openPermSettings(kind);
    } catch (e) {
      this.toasts.push(this.errorText(e), { tone: 'warn' });
    }
  }

  /** 听不到声音提示上的按钮。 */
  async healthAction(a: HealthAction): Promise<void> {
    if (a.type === 'run') {
      await this.run(a.id);
      // 重新检测后顺带复查系统声音权限：刚在系统设置里授了权，提示立刻从“没授权”变“已授权”
      if (a.id === 'cmd.listen.recheck') await this.state.refreshSysPerm();
    }
    else if (a.type === 'open') await this.navigate(a.route);
    else if (a.type === 'wizard') await this.openWizard();
    else if (a.type === 'perm') await this.openPermSettings(a.kind);
    else this.state.dismissNotice();
  }

  /** 订阅全部事件；返回取消订阅函数。 */
  async attach(): Promise<() => void> {
    try {
      const off = await subscribeAll([
        () =>
          this.events.toast((tt) => {
            if (this.showEvents()) this.toasts.fromQuickToast(tt);
          }),
        () => this.state.attach(this.api, this.events),
        () =>
          this.events.sceneChanged((d) => {
            if (d.receipt && this.showEvents()) this.toasts.fromReceipt(d.receipt);
          }),
      ]);
      return () => {
        off();
        this.toasts.dismiss();
      };
    } catch {
      // 订阅失败（事件通道不可用）：已订阅的已回收；界面按“状态未知”工作，动作仍可用，不抛未处理异常
      return () => {};
    }
  }

  private errorText(e: unknown): string {
    return e instanceof IpcError && e.dto.user_message ? e.dto.user_message : t('quick.toast.generic_fail');
  }
}
