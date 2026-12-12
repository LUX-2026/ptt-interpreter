// 截图与几何断言共用：把场景的 mock 状态真正展开并滚到可见处，再开始截图或判定。
import { expect, type Page } from '@playwright/test';
import type { Shot } from './shots-data';

export async function revealShot(page: Page, shot: Shot): Promise<void> {
  // 场景若靠 mock 点界面展开（如首页声音两槽），先确认展开结果真实可见，避免拍到折叠态。
  if (shot.check) await expect(page.locator(shot.check).first()).toBeVisible();
  if (shot.scroll) {
    // 首页声音槽在折叠区里，展开后由 main-content 滚动承载；把目标居中到最近的可滚动祖先。
    await page.evaluate((sel) => {
      const el = document.querySelector(sel) as HTMLElement | null;
      if (!el) return;
      let n: HTMLElement | null = el.parentElement;
      while (n) {
        const cs = getComputedStyle(n);
        if (
          (cs.overflowY === 'auto' || cs.overflowY === 'scroll') &&
          n.scrollHeight > n.clientHeight
        ) {
          const r = el.getBoundingClientRect();
          const nr = n.getBoundingClientRect();
          n.scrollTop += r.top - nr.top - nr.height / 2;
          return;
        }
        n = n.parentElement;
      }
      el.scrollIntoView({ block: 'center' });
    }, shot.scroll);
    await page.waitForTimeout(300);
  }
}
