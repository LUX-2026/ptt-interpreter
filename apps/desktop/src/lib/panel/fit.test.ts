// item 194：面板窗口高度必须按内容量，不能按 `<main>` 自己的盒子（它被 `100vh` 夹在当前窗口高度上）。
// 这里锁住两件事：占位阶段不上报；就绪后上报「固定区 + 滚动区内容」，与窗口当前高度无关。
import { describe, expect, it } from 'vitest';
import { fitPanelHeight, measurePanelFit } from './fit';

describe('fitPanelHeight（窗口高度取内容口径）', () => {
  it('占位阶段（未就绪）不上报，保留建窗高度', () => {
    expect(fitPanelHeight(false, { pinHeight: 296, scrollContentHeight: 404 })).toBeNull();
  });

  it('两块还没挂上时不上报，避免量到 0 把窗口压没', () => {
    expect(fitPanelHeight(true, null)).toBeNull();
    expect(fitPanelHeight(true, { pinHeight: 0, scrollContentHeight: 0 })).toBeNull();
  });

  it('就绪后 = 固定区 + 滚动区内容高度（原样浮点，取整留给 clampPanelHeight）', () => {
    expect(fitPanelHeight(true, { pinHeight: 296, scrollContentHeight: 404.6 })).toBeCloseTo(700.6);
    expect(fitPanelHeight(true, { pinHeight: 296, scrollContentHeight: 404 })).toBe(700);
  });

  it('内容长于当前窗口时照样上报内容高度（不受 100vh 夹住的那次测量影响）', () => {
    // 占位高度 193、真实内容 700：按 `<main>` 的盒子量只会永远得到 193。
    expect(fitPanelHeight(true, { pinHeight: 296, scrollContentHeight: 404 })).not.toBe(193);
  });
});

describe('measurePanelFit（从 DOM 量的两个数）', () => {
  function fakeRoot(pinHeight: number | null): HTMLElement {
    const root = document.createElement('main');
    if (pinHeight !== null) {
      const pin = document.createElement('div');
      pin.dataset.testid = 'panel-fixed-top';
      pin.getBoundingClientRect = () =>
        ({ height: pinHeight, width: 320, top: 0, left: 0, right: 320, bottom: pinHeight, x: 0, y: 0 }) as DOMRect;
      root.append(pin);
    }
    return root;
  }

  function fakeScroller(contentHeight: number): HTMLElement {
    const el = document.createElement('div');
    Object.defineProperty(el, 'scrollHeight', { value: contentHeight, configurable: true });
    return el;
  }

  it('量固定区矩形高度与滚动区 scrollHeight', () => {
    expect(measurePanelFit(fakeRoot(296), fakeScroller(404))).toEqual({
      pinHeight: 296,
      scrollContentHeight: 404,
    });
  });

  it('缺固定区或缺滚动区时返回 null（占位阶段 / 测试壳）', () => {
    expect(measurePanelFit(fakeRoot(null), fakeScroller(404))).toBeNull();
    expect(measurePanelFit(fakeRoot(296), null)).toBeNull();
    expect(measurePanelFit(null, fakeScroller(404))).toBeNull();
  });
});
