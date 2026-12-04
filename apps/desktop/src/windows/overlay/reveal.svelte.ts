// 锁定态顶边热区的“临时手柄条”状态机（01 §2.8-2，G48/G51）。
// 后端（Rust）因锁定态 WebView 收不到 pointer，由它判定指针进出顶边 6px 热区（停留 ≥200ms）并发 `overlay_handle_reveal{on}`；
// 前端只管：收到 on:true → 显示手柄条（100ms 淡入；减少动态效果=立即）→ 量到矩形并上报后向后端确认一次 `setHandleState(true)`；
// 指针离开手柄条矩形并持续 ≥600ms → 淡出（同样 100ms）→ 淡出完成后恰一次 `setHandleState(false)`，后端据此回“锁定未解锁”穿透态。
// 弹层（胶囊/Aa）打开时视为“指针仍在里面”（弹层是 portal，指针移进去会触发手柄条 pointerleave）。
// 后端 on:false（它自己判离开/兜底回锁）直接收起，不回发（01 §2.8-2：前端发起的变化才回报）。
import type { HudDriver } from '$lib/window/hud';

/** 指针离开手柄条矩形后多久开始收起。 */
export const REVEAL_LEAVE_MS = 600;
/** 淡入/淡出时长。 */
export const REVEAL_FADE_MS = 100;

export class HandleReveal {
  /** 手柄条是否在界面上（淡出完成前一直为 true）。 */
  shown = $state(false);
  /** 正在淡出（样式层据此降透明度）。 */
  fading = $state(false);

  private inside = false;
  private pinned = false;
  private leaveTimer: ReturnType<typeof setTimeout> | null = null;
  private fadeTimer: ReturnType<typeof setTimeout> | null = null;
  /** 已向后端确认 true、尚未确认 false。 */
  private confirmed = false;
  private gen = 0;

  constructor(
    private driver: () => HudDriver,
    /** 手柄条上了界面、矩形已量到并上报之后 resolve（OverlayWindow 注入：tick + 交互区 flush）。 */
    private afterShown: () => Promise<void>,
    private reduceMotion: () => boolean = () => false,
  ) {}

  private fadeMs(): number {
    return this.reduceMotion() ? 0 : REVEAL_FADE_MS;
  }

  private clearTimers() {
    if (this.leaveTimer) clearTimeout(this.leaveTimer);
    if (this.fadeTimer) clearTimeout(this.fadeTimer);
    this.leaveTimer = null;
    this.fadeTimer = null;
  }

  /** 后端 `overlay_handle_reveal{on}`。 */
  onReveal(on: boolean): void {
    if (on) void this.show();
    else this.collapse(false);
  }

  private async show(): Promise<void> {
    this.clearTimers();
    this.fading = false;
    if (this.shown && this.confirmed) return;
    const g = ++this.gen;
    this.shown = true;
    try {
      await this.afterShown();
    } catch {
      /* 上报失败不阻止确认 */
    }
    if (g !== this.gen || !this.shown || this.confirmed) return; // 期间又被收起/重复 reveal
    this.confirmed = true;
    await this.driver().setHandleState(true);
  }

  pointerEnter(): void {
    this.inside = true;
    this.cancelLeave();
  }
  pointerLeave(): void {
    this.inside = false;
    this.armLeave();
  }
  /** 弹层开/关：打开期间不收起；关闭后若指针不在手柄条上则开始计时。 */
  setPinned(p: boolean): void {
    this.pinned = p;
    if (p) this.cancelLeave();
    else if (!this.inside) this.armLeave();
  }

  private cancelLeave() {
    if (this.leaveTimer) clearTimeout(this.leaveTimer);
    this.leaveTimer = null;
    if (this.fading) {
      // 淡出途中指针回来了：取消收起
      if (this.fadeTimer) clearTimeout(this.fadeTimer);
      this.fadeTimer = null;
      this.fading = false;
    }
  }

  private armLeave() {
    if (!this.shown || this.pinned || this.leaveTimer) return;
    this.leaveTimer = setTimeout(() => {
      this.leaveTimer = null;
      this.startFade();
    }, REVEAL_LEAVE_MS);
  }

  private startFade() {
    if (!this.shown) return;
    this.fading = true;
    const ms = this.fadeMs();
    if (ms === 0) {
      this.collapse(true);
      return;
    }
    this.fadeTimer = setTimeout(() => {
      this.fadeTimer = null;
      this.collapse(true);
    }, ms);
  }

  /** 收起手柄条。`report`=前端发起（淡出完成）→ 回报后端；后端发起（on:false）不回发。 */
  private collapse(report: boolean) {
    this.clearTimers();
    this.gen++;
    this.shown = false;
    this.fading = false;
    this.confirmed = false;
    this.inside = false;
    if (report) void this.driver().setHandleState(false);
  }

  /** 解锁/切档等：直接复位，不回报（非锁定档位后端忽略）。 */
  reset(): void {
    this.collapse(false);
    this.pinned = false;
  }

  dispose(): void {
    this.clearTimers();
    this.gen++;
  }
}
