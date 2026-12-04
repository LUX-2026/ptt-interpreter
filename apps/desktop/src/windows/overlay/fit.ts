// 字幕窗临时撑高（UI设计 §22.5）：场景菜单、健康提示等需要的高度超过窗口时，窗口临时长高，消失后恢复。
// 纯规划（planGrow）+ 带窗口驱动的状态机（OverlayFit）；驱动出错一律静默，窗口 API 不可用时字幕窗照常工作。
import { currentMonitor, getCurrentWindow, LogicalPosition, LogicalSize, primaryMonitor } from '@tauri-apps/api/window';
import {
  OVERLAY_BAR_H,
  OVERLAY_BAR_MAX_W,
  OVERLAY_BAR_SIDE,
  OVERLAY_DEFAULT,
} from '$lib/layout';

/** 逻辑像素矩形。 */
export interface Frame {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** 窗口的读写口，测试注入替身。 */
export interface WindowDriver {
  frame(): Promise<Frame>;
  /** 当前窗口所在显示器（逻辑像素）。 */
  screen(): Promise<Frame>;
  /** 主屏可用区（逻辑像素）；没有则回退 `screen()`。“回到默认位置”用。 */
  primary?(): Promise<Frame>;
  set(f: Frame): Promise<void>;
}

/** 与显示器上下边缘保留的空隙。 */
const EDGE = 8;
/** 判断“用户动过窗口”的容差（像素）。 */
const TOL = 2;

const same = (a: Frame, b: Frame) =>
  Math.abs(a.x - b.x) <= TOL && Math.abs(a.y - b.y) <= TOL && Math.abs(a.w - b.w) <= TOL && Math.abs(a.h - b.h) <= TOL;

/** 需要 `wantH` 高时窗口该变成什么样；已经够高返回 null。下方放得下就向下长，否则固定底边向上长。 */
export function planGrow(cur: Frame, wantH: number, screen: Frame): Frame | null {
  const h = Math.min(Math.ceil(wantH), screen.h - 2 * EDGE);
  if (!(h > cur.h + TOL)) return null;
  const bottomLimit = screen.y + screen.h - EDGE;
  if (cur.y + h <= bottomLimit) return { ...cur, h };
  const y = Math.max(screen.y + EDGE, cur.y + cur.h - h);
  return { ...cur, y, h };
}

export class OverlayFit {
  /** 撑高之前的窗口；null = 没撑过。 */
  private base: Frame | null = null;
  /** 我们撑出来的窗口；之后若与实际不同 = 用户动过。 */
  private grown: Frame | null = null;
  private queue: Promise<void> = Promise.resolve();

  constructor(private driver: WindowDriver) {}

  /** 内容需要 `wantH` 高：不够就撑高，够了（含回落到原高度以内）就恢复。 */
  request(wantH: number): Promise<void> {
    return this.enqueue(async () => {
      const cur = await this.driver.frame();
      if (this.grown && !same(cur, this.grown)) this.forget(); // 用户动过窗口：以他的窗口为新基准
      const base = this.base ?? cur;
      const plan = planGrow(base, wantH, await this.driver.screen());
      if (!plan) {
        await this.restore(cur);
        return;
      }
      this.base = base;
      if (this.grown && same(this.grown, plan)) return;
      try {
        await this.driver.set(plan);
      } catch {
        // 大小改了、位置没改之类的半截失败：先尽力回到原窗口，再忘掉，不留下半截状态
        await this.driver.set(base).catch(() => {});
        this.forget();
        return;
      }
      // 以撑完后重读的实际窗口为准：系统可能取整/夹紧，用计划值会把它误判成“用户动过”
      this.grown = await this.driver.frame();
    });
  }

  /** 内容不再需要多出来的高度：恢复原高度与位置（用户动过则不恢复）。 */
  release(): Promise<void> {
    return this.enqueue(async () => {
      if (!this.base || !this.grown) return;
      await this.restore(await this.driver.frame());
    });
  }

  private async restore(cur: Frame): Promise<void> {
    const { base, grown } = this;
    this.forget();
    if (base && grown && same(cur, grown)) await this.driver.set(base);
  }

  private forget() {
    this.base = null;
    this.grown = null;
  }

  private enqueue(job: () => Promise<void>): Promise<void> {
    const run = this.queue.then(job, job).catch(() => {
      this.forget();
    });
    this.queue = run;
    return run;
  }
}

// ---- 形态 D（顶部字幕条）与“回到默认位置/重置大小”（01 §2.1、§2.6；V2-2b）----
// 尺寸来自前端单一真源 `$lib/layout`（票 03），不再在本文件写窗口级字面量。
/** 默认尺寸（01 §2.1，真源 `$lib/layout`）与默认位置距屏底。 */
export const DEFAULT_W = OVERLAY_DEFAULT.w;
export const DEFAULT_H = OVERLAY_DEFAULT.h;
export const DEFAULT_BOTTOM = 80;
/** 形态 D：高 44，宽 = min(屏可用宽 − 32, 1200)，居中贴屏幕可用区顶边。 */
export const BAR_H = OVERLAY_BAR_H;
export const BAR_MAX_W = OVERLAY_BAR_MAX_W;
export const BAR_SIDE = OVERLAY_BAR_SIDE;

/** 重置大小：恢复 720×240（不超过屏 90%），**不动位置**（只在会超出可用区时往回夹）。 */
export function planDefaultSize(cur: Frame, screen: Frame): Frame {
  const w = Math.min(DEFAULT_W, Math.floor(screen.w * 0.9));
  const h = Math.min(DEFAULT_H, Math.floor(screen.h * 0.9));
  const x = Math.max(screen.x, Math.min(cur.x, screen.x + screen.w - w));
  const y = Math.max(screen.y, Math.min(cur.y, screen.y + screen.h - h));
  return { x, y, w, h };
}

/** 回到默认位置：主屏底部居中、距底 80，**不动大小**。 */
export function planDefaultPosition(cur: Frame, screen: Frame): Frame {
  const x = Math.round(screen.x + (screen.w - cur.w) / 2);
  const y = Math.max(screen.y, Math.round(screen.y + screen.h - DEFAULT_BOTTOM - cur.h));
  return { x, y, w: cur.w, h: cur.h };
}

/** 形态 D 的窗口：顶边居中。 */
export function planTopBar(screen: Frame): Frame {
  const w = Math.max(1, Math.min(screen.w - 2 * BAR_SIDE, BAR_MAX_W));
  return { x: Math.round(screen.x + (screen.w - w) / 2), y: screen.y, w, h: BAR_H };
}

/**
 * 窗口形态的“动作”集合：重置大小/回到默认位置（Aa 弹层）与形态 D 的进出（`overlay_mode_changed` 降级）。
 * 只改窗口，不写任何配置（`subtitle.pos/size/mode` 由后端/设置页维护，D48 降级是运行期的）；驱动出错一律静默。
 */
export class OverlayFrame {
  /** 进入形态 D 之前的窗口；null = 不在形态 D。 */
  private saved: Frame | null = null;
  private queue: Promise<void> = Promise.resolve();

  constructor(private driver: WindowDriver) {}

  resetSize(): Promise<void> {
    return this.enqueue(async () => {
      await this.driver.set(planDefaultSize(await this.driver.frame(), await this.driver.screen()));
    });
  }

  resetPosition(): Promise<void> {
    return this.enqueue(async () => {
      const screen = await (this.driver.primary ? this.driver.primary() : this.driver.screen());
      await this.driver.set(planDefaultPosition(await this.driver.frame(), screen));
    });
  }

  /** 进/出形态 D；幂等（已在目标形态不动）。出时还原进入前的窗口。 */
  topBar(on: boolean): Promise<void> {
    return this.enqueue(async () => {
      if (on) {
        if (this.saved) return;
        this.saved = await this.driver.frame();
        await this.driver.set(planTopBar(await this.driver.screen()));
        return;
      }
      const prev = this.saved;
      if (!prev) return;
      this.saved = null;
      await this.driver.set(prev);
    });
  }

  private enqueue(job: () => Promise<void>): Promise<void> {
    const run = this.queue.then(job, job).catch(() => {});
    this.queue = run;
    return run;
  }
}

/** 生产驱动：Tauri 窗口 API（物理像素 ↔ 逻辑像素按缩放因子换算）。 */
export function tauriWindowDriver(): WindowDriver {
  // 懒取窗口句柄：非 Tauri 环境（浏览器预览/测试）下挂载时不抛错，真正调用时才失败并被 OverlayFit 吞掉
  const win = {
    outerPosition: () => getCurrentWindow().outerPosition(),
    innerSize: () => getCurrentWindow().innerSize(),
    scaleFactor: () => getCurrentWindow().scaleFactor(),
    setSize: (s: LogicalSize) => getCurrentWindow().setSize(s),
    setPosition: (p: LogicalPosition) => getCurrentWindow().setPosition(p),
  };
  return {
    frame: async () => {
      const [pos, size, k] = await Promise.all([win.outerPosition(), win.innerSize(), win.scaleFactor()]);
      return { x: pos.x / k, y: pos.y / k, w: size.width / k, h: size.height / k };
    },
    screen: async () => {
      const m = await currentMonitor();
      if (!m) throw new Error('no monitor');
      const k = m.scaleFactor;
      // workArea 排除菜单栏/Dock；旧版本没有时退回整屏
      const a = m.workArea ?? { position: m.position, size: m.size };
      return { x: a.position.x / k, y: a.position.y / k, w: a.size.width / k, h: a.size.height / k };
    },
    primary: async () => {
      const m = (await primaryMonitor()) ?? (await currentMonitor());
      if (!m) throw new Error('no monitor');
      const k = m.scaleFactor;
      const a = m.workArea ?? { position: m.position, size: m.size };
      return { x: a.position.x / k, y: a.position.y / k, w: a.size.width / k, h: a.size.height / k };
    },
    set: async (f) => {
      await win.setSize(new LogicalSize(f.w, f.h));
      await win.setPosition(new LogicalPosition(f.x, f.y));
    },
  };
}
