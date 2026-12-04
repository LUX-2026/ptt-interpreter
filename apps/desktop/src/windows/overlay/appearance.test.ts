import { describe, expect, it } from 'vitest';
import {
  HIGH_CONTRAST_OPACITY,
  OLD_ROW_ALPHA,
  RAW_RGB,
  SAFE_OPACITY,
  TRANS_RGB,
  appearance,
  contrastRatio,
  fadedOpacity,
  oldRowAlpha,
  safeAreaAlpha,
  worstCaseContrast,
} from './appearance';
import { DEFAULT_OVERLAY_CFG, parseOverlayCfg } from './config';

describe('overlay 对比度（最坏情形：字幕叠在纯白画面上）', () => {
  it('WCAG 公式自检：黑白 21:1', () => {
    expect(contrastRatio([0, 0, 0], [255, 255, 255])).toBeCloseTo(21, 1);
  });
  it('默认不透明度 0.82：译文与原文均 ≥7:1', () => {
    expect(worstCaseContrast(TRANS_RGB, 0.82)).toBeGreaterThanOrEqual(7);
    expect(worstCaseContrast(RAW_RGB, 0.82)).toBeGreaterThanOrEqual(7);
  });
  it('下限 0.7：原文与译文 ≥4.5:1', () => {
    expect(worstCaseContrast(RAW_RGB, 0.7)).toBeGreaterThanOrEqual(4.5);
    expect(worstCaseContrast(TRANS_RGB, 0.7)).toBeGreaterThanOrEqual(4.5);
  });
  it('0.7–1.0 全区间原文 ≥4.5:1，且不透明度越高对比度越高', () => {
    let prev = 0;
    for (let o = 0.7; o <= 1.0001; o += 0.05) {
      const c = worstCaseContrast(RAW_RGB, o);
      expect(c).toBeGreaterThanOrEqual(4.5);
      expect(c).toBeGreaterThanOrEqual(prev - 1e-9);
      prev = c;
    }
  });
  it('旧句渐淡：旧版 55% 达不到 4.5:1（这就是要改的原因），现行下限满足', () => {
    expect(worstCaseContrast(RAW_RGB, 0.82, 0.55)).toBeLessThan(4.5);
    expect(worstCaseContrast(RAW_RGB, 0.82, OLD_ROW_ALPHA)).toBeGreaterThanOrEqual(4.5);
  });
  it('旧句渐淡的实际透明度随底色不透明度调整：全区间原文仍 ≥4.5:1', () => {
    expect(oldRowAlpha(0.82)).toBe(OLD_ROW_ALPHA);
    expect(oldRowAlpha(0.7)).toBeGreaterThan(OLD_ROW_ALPHA); // 0.7 时 0.75 不够，需抬高
    for (let o = 0.7; o <= 1.0001; o += 0.02) {
      const a = oldRowAlpha(o);
      expect(a).toBeLessThanOrEqual(1);
      expect(worstCaseContrast(RAW_RGB, Math.min(1, o), a)).toBeGreaterThanOrEqual(4.5);
    }
    expect(oldRowAlpha(Number.NaN)).toBe(OLD_ROW_ALPHA);
  });
});

describe('overlay 外观：透明度 / blur / 描边', () => {
  it('默认 0.82 + blur + 阴影描边', () => {
    const a = appearance(DEFAULT_OVERLAY_CFG);
    expect(a.opacity).toBe(0.82);
    expect(a.panelStyle).toContain('rgba(12,18,20,0.82)');
    expect(a.panelStyle).toContain('backdrop-filter: blur');
    expect(a.textStyle).toContain('text-shadow');
  });
  it('不透明度越界被夹紧到 [0.7, 1]', () => {
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, opacity: 0.1 }).opacity).toBe(0.7);
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, opacity: 5 }).opacity).toBe(1);
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, opacity: Number.NaN }).opacity).toBe(0.82);
  });
  it('系统“增强对比度”升到 0.95，不会降低已更高的设置', () => {
    expect(appearance(DEFAULT_OVERLAY_CFG, true).opacity).toBe(HIGH_CONTRAST_OPACITY);
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, opacity: 1 }, true).opacity).toBe(1);
  });
  it('blur 关闭或全不透明时不加模糊', () => {
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, blur: false }).panelStyle).not.toContain('backdrop-filter');
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, bgMode: 'solid' }).panelStyle).not.toContain('backdrop-filter');
  });
  it('无背景模式：底色透明，改用更强的描边保证可读', () => {
    const a = appearance({ ...DEFAULT_OVERLAY_CFG, bgMode: 'none' });
    expect(a.panelStyle).toContain('transparent');
    expect(a.textStyle).toContain('-webkit-text-stroke');
  });
});

describe('overlay 配置解析与夹紧', () => {
  it('空/非法输入回落 schema 缺省值', () => {
    expect(parseOverlayCfg(null)).toEqual(DEFAULT_OVERLAY_CFG);
    expect(parseOverlayCfg({ max_cpl: 'x', opacity: 'a' })).toEqual(DEFAULT_OVERLAY_CFG);
  });
  it('越界夹紧；lag_hint_s 必须小于 auto_jump_s', () => {
    const c = parseOverlayCfg({ max_lines: 9, max_cpl: 1, opacity: 0.2, auto_jump_s: 5, lag_hint_s: 30 });
    expect(c.maxLines).toBe(4);
    expect(c.maxCpl).toBe(10);
    expect(c.opacity).toBe(0.7);
    expect(c.lagHintS).toBeLessThan(c.autoJumpS);
  });
  it('点击穿透已移除：旧键不再解析进配置', () => {
    expect('clickThrough' in parseOverlayCfg({ click_through: 'full' })).toBe(false);
    expect(parseOverlayCfg({ show: 'trans', bg_mode: 'none', blur: false }).show).toBe('trans');
  });
  it('顶部条字号（subtitle.bar.font，N-275）：取 bar.font，越界夹到 12–32，缺省 18', () => {
    expect(parseOverlayCfg({ bar: { font: 24 } }).barFont).toBe(24);
    expect(parseOverlayCfg({ bar: { font: 99 } }).barFont).toBe(32);
    expect(parseOverlayCfg({ bar: { font: 1 } }).barFont).toBe(12);
    expect(parseOverlayCfg({ bar: { font: 'x' } }).barFont).toBe(18);
    expect(parseOverlayCfg({}).barFont).toBe(18);
  });
  it('原文字号（subtitle.font_size_raw，2026-11-25）：10–40，缺省 13，与译文 font_size 各自独立', () => {
    expect(parseOverlayCfg({ font_size_raw: 17 }).fontSizeRaw).toBe(17);
    expect(parseOverlayCfg({ font_size_raw: 99 }).fontSizeRaw).toBe(40);
    expect(parseOverlayCfg({ font_size_raw: 1 }).fontSizeRaw).toBe(10);
    expect(parseOverlayCfg({ font_size_raw: 'x' }).fontSizeRaw).toBe(13);
    expect(parseOverlayCfg({}).fontSizeRaw).toBe(13);
    const c = parseOverlayCfg({ font_size: 26, font_size_raw: 15 });
    expect(c.fontSize).toBe(26);
    expect(c.fontSizeRaw).toBe(15);
  });
});

describe('安全区底板（N-255）：手柄条/提示栈的有效底 = max(用户透明度, 0.82)', () => {
  it('safeAreaAlpha：0.7→0.4；0.82 及以上→0；默认档渲染不变', () => {
    expect(SAFE_OPACITY).toBe(0.82);
    expect(safeAreaAlpha(0.7)).toBe(0.4);
    expect(safeAreaAlpha(0.82)).toBe(0);
    expect(safeAreaAlpha(0.9)).toBe(0);
    expect(safeAreaAlpha(1)).toBe(0);
    expect(safeAreaAlpha(0.7, true)).toBe(0); // 无底板模式是用户明确选择，不额外加底
  });
  it('合成后有效不透明度恰好回到 0.82（1−(1−p)(1−a)）', () => {
    for (const p of [0.7, 0.72, 0.75, 0.78, 0.8]) {
      const a = safeAreaAlpha(p);
      expect(1 - (1 - p) * (1 - a)).toBeCloseTo(SAFE_OPACITY, 3);
    }
  });
  it('appearance 输出 --hud-safe-a：默认 0.82 为 0，下限 0.7 为 0.4，透明底板为 0', () => {
    expect(appearance(DEFAULT_OVERLAY_CFG).safeStyle).toContain('--hud-safe-a: 0;');
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, opacity: 0.7 }).safeStyle).toContain('--hud-safe-a: 0.4;');
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, bgMode: 'none' }).safeStyle).toContain('--hud-safe-a: 0;');
  });
});

describe('淡出（D16/D33）：faded = max(0.70, opacity − 0.15)，永不低于 70%，只淡底板', () => {
  it('fadedOpacity：默认 0.85→0.70；1→0.85；0.70→不淡；任意输入都 ≥0.70', () => {
    expect(fadedOpacity(0.85)).toBe(0.7);
    expect(fadedOpacity(1)).toBe(0.85);
    expect(fadedOpacity(0.7)).toBe(0.7);
    for (const o of [0, 0.1, 0.5, 0.7, 0.82, 0.9, 1, 5, Number.NaN]) expect(fadedOpacity(o)).toBeGreaterThanOrEqual(0.7);
  });
  it('appearance(faded)：底板不透明度按上式降，且全区间淡出后原文对比度仍 ≥4.5:1', () => {
    for (let o = 0.7; o <= 1.0001; o += 0.05) {
      const a = appearance({ ...DEFAULT_OVERLAY_CFG, opacity: o }, false, false, true);
      expect(a.opacity).toBeGreaterThanOrEqual(0.7);
      expect(a.opacity).toBe(fadedOpacity(o));
      expect(worstCaseContrast(RAW_RGB, a.opacity)).toBeGreaterThanOrEqual(4.5);
    }
  });
  it('增强对比度（≥0.95）与“降低透明度/实心底板”下不淡', () => {
    expect(appearance(DEFAULT_OVERLAY_CFG, true, false, true).opacity).toBe(HIGH_CONTRAST_OPACITY);
    expect(appearance(DEFAULT_OVERLAY_CFG, false, true, true).opacity).toBe(1);
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, bgMode: 'solid' }, false, false, true).opacity).toBe(1);
  });
});
