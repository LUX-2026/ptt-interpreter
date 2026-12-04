// 形态 A ↔ B（展开 ↔ 收成小条）的窗口尺寸：小条固定 360×36（01 §2.4 缩放/胶囊），展开时还原收起前的尺寸。
// 只管窗口大小，不写 `subtitle.size`（“仅用户缩放才更新”，由后端维护）；驱动出错一律静默，字幕窗照常工作。
// 与 `OverlayFit`（临时撑高）互斥：小条形态下 OverlayWindow 不再请求撑高。
import type { Frame, WindowDriver } from './fit';

export const COLLAPSED_W = 360;
export const COLLAPSED_H = 36;

export class OverlayCollapse {
  private saved: Frame | null = null;
  private queue: Promise<void> = Promise.resolve();

  constructor(private driver: WindowDriver) {}

  /** 把窗口调到目标形态；幂等（已是目标形态不动）。 */
  apply(collapsed: boolean): Promise<void> {
    this.queue = this.queue.then(() => this.run(collapsed)).catch(() => {});
    return this.queue;
  }

  private async run(collapsed: boolean): Promise<void> {
    const cur = await this.driver.frame();
    if (collapsed) {
      if (this.saved) return;
      this.saved = cur;
      await this.driver.set({ x: cur.x, y: cur.y, w: COLLAPSED_W, h: COLLAPSED_H });
      return;
    }
    if (!this.saved) return;
    const prev = this.saved;
    this.saved = null;
    // 位置取当前（用户可能拖过小条），尺寸还原
    await this.driver.set({ x: cur.x, y: cur.y, w: prev.w, h: prev.h });
  }
}
