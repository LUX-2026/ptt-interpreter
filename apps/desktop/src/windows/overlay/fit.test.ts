// 字幕窗临时撑高（UI设计 §22.5）：纯规划函数 + 带假窗口驱动的 OverlayFit 行为。
import { describe, expect, it } from 'vitest';
import { OverlayFit, OverlayFrame, planDefaultPosition, planDefaultSize, planGrow, planTopBar, type Frame, type WindowDriver } from './fit';

const screen: Frame = { x: 0, y: 0, w: 1440, h: 900 };

describe('planGrow', () => {
  it('下方放得下：向下长，位置（x,y）不动', () => {
    expect(planGrow({ x: 100, y: 100, w: 720, h: 240 }, 400, screen)).toEqual({ x: 100, y: 100, w: 720, h: 400 });
  });
  it('贴屏幕底部：固定底边向上长', () => {
    const r = planGrow({ x: 100, y: 640, w: 720, h: 240 }, 400, screen);
    expect(r).toEqual({ x: 100, y: 480, w: 720, h: 400 });
    expect((r?.y ?? 0) + (r?.h ?? 0)).toBe(880);
  });
  it('已经够高（含用户自己拉高）：不动', () => {
    expect(planGrow({ x: 0, y: 0, w: 720, h: 500 }, 400, screen)).toBeNull();
  });
  it('不超过显示器高度', () => {
    const r = planGrow({ x: 0, y: 0, w: 720, h: 240 }, 5000, screen);
    expect(r?.h).toBeLessThanOrEqual(screen.h);
  });
});

function fake(start: Frame) {
  let cur = { ...start };
  const sets: Frame[] = [];
  const driver: WindowDriver = {
    frame: async () => ({ ...cur }),
    screen: async () => screen,
    set: async (f) => {
      cur = { ...f };
      sets.push({ ...f });
    },
  };
  return { driver, sets, get cur() { return cur; }, user: (f: Frame) => (cur = { ...f }) };
}

describe('OverlayFit', () => {
  it('撑高后释放：恢复原高度与位置', async () => {
    const w = fake({ x: 100, y: 640, w: 720, h: 240 });
    const fit = new OverlayFit(w.driver);
    await fit.request(400);
    expect(w.cur).toEqual({ x: 100, y: 480, w: 720, h: 400 });
    await fit.release();
    expect(w.cur).toEqual({ x: 100, y: 640, w: 720, h: 240 });
  });

  it('再次请求更高不叠加误差：始终以最初的窗口为基准', async () => {
    const w = fake({ x: 0, y: 100, w: 720, h: 240 });
    const fit = new OverlayFit(w.driver);
    await fit.request(300);
    await fit.request(380);
    expect(w.cur.h).toBe(380);
    await fit.request(200); // 需求回落到原高度以内 = 释放
    expect(w.cur).toEqual({ x: 0, y: 100, w: 720, h: 240 });
  });

  it('撑高期间用户改了窗口：不恢复、不强行改回', async () => {
    const w = fake({ x: 0, y: 100, w: 720, h: 240 });
    const fit = new OverlayFit(w.driver);
    await fit.request(400);
    w.user({ x: 50, y: 120, w: 900, h: 420 });
    await fit.release();
    expect(w.cur).toEqual({ x: 50, y: 120, w: 900, h: 420 });
    // 之后的新请求以用户的新窗口为基准
    await fit.request(300);
    expect(w.cur).toEqual({ x: 50, y: 120, w: 900, h: 420 });
  });

  it('系统把窗口取整/夹紧后：grown 用撑完重读的实际窗口，释放时不会被误判成“用户动过”', async () => {
    let cur: Frame = { x: 0, y: 100, w: 720, h: 240 };
    const driver: WindowDriver = {
      frame: async () => ({ ...cur }),
      screen: async () => screen,
      // 系统把高度多取整了 3 像素（超过容差）
      set: async (f) => {
        cur = f.h > 240 ? { ...f, h: f.h + 3 } : { ...f };
      },
    };
    const fit = new OverlayFit(driver);
    await fit.request(400);
    expect(cur.h).toBe(403);
    await fit.release();
    expect(cur).toEqual({ x: 0, y: 100, w: 720, h: 240 });
  });

  it('撑高到一半失败（改了大小没改位置）：先尽力恢复到原窗口再忘掉，不留下半截状态', async () => {
    let cur: Frame = { x: 100, y: 640, w: 720, h: 240 };
    let n = 0;
    const driver: WindowDriver = {
      frame: async () => ({ ...cur }),
      screen: async () => screen,
      set: async (f) => {
        n += 1;
        if (n === 1) {
          cur = { ...cur, w: f.w, h: f.h }; // 只有大小生效
          throw new Error('setPosition failed');
        }
        cur = { ...f };
      },
    };
    const fit = new OverlayFit(driver);
    await expect(fit.request(400)).resolves.toBeUndefined();
    expect(cur).toEqual({ x: 100, y: 640, w: 720, h: 240 });
    await fit.release(); // 已忘掉：不再动窗口
    expect(n).toBe(2);
  });

  it('没撑过就释放：什么也不做', async () => {
    const w = fake({ x: 0, y: 0, w: 720, h: 240 });
    await new OverlayFit(w.driver).release();
    expect(w.sets).toHaveLength(0);
  });

  it('驱动出错不抛：窗口 API 不可用时静默（字幕窗照常可用）', async () => {
    const fit = new OverlayFit({
      frame: async () => {
        throw new Error('no window');
      },
      screen: async () => screen,
      set: async () => {},
    });
    await expect(fit.request(400)).resolves.toBeUndefined();
    await expect(fit.release()).resolves.toBeUndefined();
  });
});

describe('planDefaultSize / planDefaultPosition / planTopBar（V2-2b）', () => {
  it('重置大小：720×240，位置不动；超出可用区时往回夹', () => {
    expect(planDefaultSize({ x: 100, y: 100, w: 900, h: 600 }, screen)).toEqual({ x: 100, y: 100, w: 720, h: 240 });
    expect(planDefaultSize({ x: 1300, y: 800, w: 900, h: 600 }, screen)).toEqual({ x: 720, y: 660, w: 720, h: 240 });
  });
  it('重置大小：小屏不超过 90%', () => {
    const r = planDefaultSize({ x: 0, y: 0, w: 500, h: 300 }, { x: 0, y: 0, w: 600, h: 400 });
    expect(r.w).toBe(540);
  });
  it('回到默认位置：主屏底部居中、距底 80，大小不动', () => {
    expect(planDefaultPosition({ x: 5, y: 5, w: 720, h: 240 }, screen)).toEqual({ x: 360, y: 580, w: 720, h: 240 });
  });
  it('顶部条：宽 = min(屏宽−32, 1200) 居中，高 44，贴可用区顶边', () => {
    expect(planTopBar(screen)).toEqual({ x: 120, y: 0, w: 1200, h: 44 });
    expect(planTopBar({ x: 0, y: 25, w: 1000, h: 700 })).toEqual({ x: 16, y: 25, w: 968, h: 44 });
  });
});

describe('OverlayFrame', () => {
  it('topBar(true) 存下原窗口并换成顶部条；topBar(false) 还原；重复调用幂等；全程不写配置', async () => {
    const t = fake({ x: 100, y: 500, w: 720, h: 240 });
    const fr = new OverlayFrame(t.driver);
    await fr.topBar(true);
    await fr.topBar(true);
    expect(t.sets).toEqual([{ x: 120, y: 0, w: 1200, h: 44 }]);
    await fr.topBar(false);
    await fr.topBar(false);
    expect(t.sets).toHaveLength(2);
    expect(t.cur).toEqual({ x: 100, y: 500, w: 720, h: 240 });
  });
  it('resetSize / resetPosition 用主屏（有 primary 时）；驱动出错静默', async () => {
    const t = fake({ x: 0, y: 0, w: 900, h: 600 });
    const primary = { x: 0, y: 0, w: 1000, h: 800 };
    const fr = new OverlayFrame({ ...t.driver, primary: async () => primary });
    await fr.resetSize();
    expect(t.cur).toEqual({ x: 0, y: 0, w: 720, h: 240 });
    await fr.resetPosition();
    expect(t.cur).toEqual({ x: 140, y: 480, w: 720, h: 240 });
    const bad = new OverlayFrame({ ...t.driver, set: async () => { throw new Error('x'); } });
    await expect(bad.resetSize()).resolves.toBeUndefined();
  });
});
