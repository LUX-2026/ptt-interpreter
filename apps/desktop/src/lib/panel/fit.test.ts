// item 194：面板窗口高度必须按内容量，不能按 `<main>` 自己的盒子（它被 `100vh` 夹在当前窗口高度上）。
// 这里锁住三件事：占位阶段不上报；就绪后上报「固定区上 + 滚动区内容 + 固定区下」；底部固定区不能漏。
import { describe, expect, it } from 'vitest';
import { fitPanelHeight, frameHeightOf, measurePanelFit } from './fit';

describe('fitPanelHeight（窗口高度取内容口径）', () => {
  it('占位阶段（未就绪）不上报，保留建窗高度', () => {
    expect(
      fitPanelHeight(false, { pinTopHeight: 296, scrollContentHeight: 404, pinBottomHeight: 130 }),
    ).toBeNull();
  });

  it('三块还没挂上时不上报，避免量到 0 把窗口压没', () => {
    expect(fitPanelHeight(true, null)).toBeNull();
    expect(
      fitPanelHeight(true, { pinTopHeight: 0, scrollContentHeight: 0, pinBottomHeight: 0 }),
    ).toBeNull();
  });

  it('就绪后 = 固定区上 + 滚动区内容 + 固定区下（原样浮点，取整留给 clampPanelHeight）', () => {
    expect(
      fitPanelHeight(true, { pinTopHeight: 296, scrollContentHeight: 404.6, pinBottomHeight: 130 }),
    ).toBeCloseTo(830.6);
    expect(
      fitPanelHeight(true, { pinTopHeight: 296, scrollContentHeight: 404, pinBottomHeight: 130 }),
    ).toBe(830);
  });

  it('底部固定区必须计入：漏掉它窗口就比内容矮一个出口组', () => {
    const withBottom = fitPanelHeight(true, {
      pinTopHeight: 296,
      scrollContentHeight: 404,
      pinBottomHeight: 130,
    });
    const withoutBottom = fitPanelHeight(true, {
      pinTopHeight: 296,
      scrollContentHeight: 404,
      pinBottomHeight: 0,
    });
    expect(withBottom! - withoutBottom!).toBe(130);
  });

  it('内容长于当前窗口时照样上报内容高度（不受 100vh 夹住的那次测量影响）', () => {
    // 占位高度 193、真实内容 700：按 `<main>` 的盒子量只会永远得到 193。
    expect(
      fitPanelHeight(true, { pinTopHeight: 296, scrollContentHeight: 404, pinBottomHeight: 0 }),
    ).not.toBe(193);
  });
});

describe('measurePanelFit（从 DOM 量的三个数）', () => {
  function fakeBlock(height: number | null): HTMLElement | null {
    if (height === null) return null;
    const el = document.createElement('div');
    el.getBoundingClientRect = () =>
      ({ height, width: 360, top: 0, left: 0, right: 360, bottom: height, x: 0, y: 0 }) as DOMRect;
    return el;
  }

  function fakeScroller(contentHeight: number): HTMLElement {
    const el = document.createElement('div');
    Object.defineProperty(el, 'scrollHeight', { value: contentHeight, configurable: true });
    return el;
  }

  it('量两块固定区高度与滚动区 scrollHeight', () => {
    expect(measurePanelFit(fakeBlock(100), fakeScroller(404), fakeBlock(93))).toEqual({
      pinTopHeight: 100,
      scrollContentHeight: 404,
      pinBottomHeight: 93,
    });
  });

  it('缺任何一块时返回 null（占位阶段 / 测试壳）', () => {
    expect(measurePanelFit(null, fakeScroller(404), fakeBlock(93))).toBeNull();
    expect(measurePanelFit(fakeBlock(100), null, fakeBlock(93))).toBeNull();
    expect(measurePanelFit(fakeBlock(100), fakeScroller(404), null)).toBeNull();
  });
});

describe('frameHeightOf（`.panel` 自己的竖向内边距 + 边框也要装进窗口）', () => {
  it('读出上下内边距与上下边框之和（本面板 10+10 内边距 + 1+1 边框）', () => {
    const el = document.createElement('div');
    el.style.paddingTop = '10px';
    el.style.paddingBottom = '10px';
    el.style.borderTopWidth = '1px';
    el.style.borderBottomWidth = '1px';
    el.style.borderStyle = 'solid';
    document.body.appendChild(el);
    expect(frameHeightOf(el)).toBe(22);
    el.remove();
  });

  it('没有根元素时按 0 计，不因此阻止上报', () => {
    expect(frameHeightOf(null)).toBe(0);
  });
});
