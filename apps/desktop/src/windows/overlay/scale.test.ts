import { describe, expect, it } from 'vitest';
import { cplForWidth, fontForWidth, MAX_BAND_H, measuredWidth, subtitleBandHeight } from './scale';

describe('票 07 字号随窗宽等比（Cicada 口径）', () => {
  it('默认宽下 = 设置字号', () => {
    expect(fontForWidth(20, 720, 720, 12, 48)).toBe(20);
  });

  it('拖宽按比例放大、拖窄按比例缩小，取整', () => {
    expect(fontForWidth(20, 1440, 720, 12, 48)).toBe(40);
    expect(fontForWidth(20, 360, 720, 12, 48)).toBe(12);
  });

  it('夹在字段合法范围内（译文 12–48 / 原文 10–40）', () => {
    expect(fontForWidth(20, 7200, 720, 12, 48)).toBe(48);
    expect(fontForWidth(20, 72, 720, 12, 48)).toBe(12);
    expect(fontForWidth(13, 7200, 720, 10, 40)).toBe(40);
    expect(fontForWidth(13, 72, 720, 10, 40)).toBe(10);
  });

  it('未测量宽度（0）或参考宽非法时原样返回设置值', () => {
    expect(fontForWidth(20, 0, 720, 12, 48)).toBe(20);
    expect(fontForWidth(20, 720, 0, 12, 48)).toBe(20);
  });
});

describe('票 07 每行字数随窗宽（验收 P1-4：行数按宽度算）', () => {
  it('默认宽下 = 设置值；未测量宽度原样返回', () => {
    expect(cplForWidth(26, 720, 720, 20, 20)).toBe(26);
    expect(cplForWidth(26, 0, 720, 20, 20)).toBe(26);
    expect(cplForWidth(26, 720, 0, 20, 20)).toBe(26);
  });

  it('字号还在等比区间内时每行字数基本不变', () => {
    const font = fontForWidth(20, 1440, 720, 12, 48); // 40
    expect(font).toBe(40);
    expect(cplForWidth(26, 1440, 720, font, 20)).toBeLessThanOrEqual(28);
    expect(cplForWidth(26, 1440, 720, font, 20)).toBeGreaterThanOrEqual(25);
  });

  it('字号撞到上下限后宽度继续变化 → 字数随之增减并夹在 10–60', () => {
    expect(cplForWidth(26, 7200, 720, 48, 20)).toBe(60);
    expect(cplForWidth(26, 360, 720, 12, 20)).toBeLessThan(26);
    expect(cplForWidth(26, 72, 720, 12, 20)).toBe(10);
  });
});

describe('票 07 窗口宽口径（验收 P2-2：border-box 逻辑宽）', () => {
  it('有 borderBoxSize 时直接用，contentRect 的 padding 缺口不再丢 32', () => {
    expect(measuredWidth({ borderBoxSize: { inlineSize: 720 } })).toBe(720);
    expect(measuredWidth({ borderBoxSize: [{ inlineSize: 720 }] })).toBe(720);
    expect(measuredWidth({ contentRect: { width: 688 } })).toBe(720);
    expect(measuredWidth({ contentRect: { width: 20 } })).toBe(52);
    expect(measuredWidth(undefined)).toBe(0);
    expect(measuredWidth({ contentRect: { width: 0 } })).toBe(0);
  });
});

describe('票 07 字幕带高度自适应（验收 P1-4：高度随内容）', () => {
  const m = (o: Partial<Parameters<typeof subtitleBandHeight>[1]> = {}) => ({
    fontSize: 20,
    fontSizeRaw: 13,
    showRaw: true,
    showTrans: true,
    ...o,
  });
  const row = (slotLines: number, rawText = 'a') => ({ slotLines, rawText });

  it('空态也至少留两行译文的高度（窗口不塌）', () => {
    const empty = subtitleBandHeight([], m());
    expect(empty).toBe(90); // 20*1.4*2 + 32 + 2
    expect(subtitleBandHeight([], m({ fontSize: 48 }))).toBeGreaterThan(empty);
  });

  it('行数/字号增加 → 高度增加（48px 宽窗不裁切）', () => {
    const one = subtitleBandHeight([row(1)], m());
    const two = subtitleBandHeight([row(2)], m());
    expect(two).toBeGreaterThan(one);
    const big = subtitleBandHeight([row(2)], m({ fontSize: 48, fontSizeRaw: 40 }));
    expect(big).toBeGreaterThan(two);
  });

  it('原文/译文开关与上限：关掉的部分不计高，异常多行封顶', () => {
    const full = subtitleBandHeight([row(2, 'a\nb')], m());
    expect(subtitleBandHeight([row(2, 'a\nb')], m({ showRaw: false }))).toBeLessThan(full);
    expect(subtitleBandHeight([row(2, 'a\nb')], m({ showTrans: false }))).toBeLessThan(full);
    const many = Array.from({ length: 100 }, () => row(2, 'a\nb'));
    expect(subtitleBandHeight(many, m())).toBe(MAX_BAND_H);
  });
});
