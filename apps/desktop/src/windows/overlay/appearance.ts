/** 字幕外观：透明度 / 背景模糊 / 描边，以及可读性（对比度）计算（T-0041，UI设计 §5/§12）。 */
import { HUD_BG_RGB } from '$lib/hud-bg';
import type { OverlayCfg } from './config';

type Rgb = readonly [number, number, number];

/** 字幕窗背景色（UI设计 §2）：与 styles/hud.css 的 --hud-bg 同源，不再各写一份。 */
export const BG_RGB: Rgb = HUD_BG_RGB;
export const TRANS_RGB: Rgb = [0xf2, 0xf7, 0xf6];
export const RAW_RGB: Rgb = [0xdc, 0xe2, 0xe0];
/** 旧句渐淡的透明度下限：取值保证原文在“最亮背景 + 默认不透明度”下仍 ≥4.5:1（见测试）。 */
export const OLD_ROW_ALPHA = 0.75;
/** 系统“增强对比度”时底色不透明度。 */
export const HIGH_CONTRAST_OPACITY = 0.95;
/**
 * 安全区底板的不透明度下限（N-255）：手柄条/提示栈的有效底 = max(用户透明度, 0.82)。
 * 0.82 是 HUD 令牌对比度全部达标的那一档；用户把底板调到 0.7 时，这两块区域额外叠一层
 * `(0.82 − p) / (1 − p)` 的深底，合成后仍是 0.82（0.7 时附加 0.4）。默认档附加 alpha 为 0，渲染不变。
 */
export const SAFE_OPACITY = 0.82;

const lin = (c: number): number => {
  const s = c / 255;
  return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
};
export const luminance = (c: Rgb): number => 0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2]);
export const contrastRatio = (a: Rgb, b: Rgb): number => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return (hi + 0.05) / (lo + 0.05);
};
const mix = (a: Rgb, b: Rgb, t: number): Rgb => [
  a[0] * t + b[0] * (1 - t),
  a[1] * t + b[1] * (1 - t),
  a[2] * t + b[2] * (1 - t),
];

/**
 * 最坏情形对比度：背景叠在纯白 / 纯黑画面上取较小者（blur 不改变平均亮度，按未模糊算）；
 * `fgAlpha` 为文字自身的透明度（旧句渐淡）。
 */
export function worstCaseContrast(fg: Rgb, bgOpacity: number, fgAlpha = 1): number {
  const WHITE: Rgb = [255, 255, 255];
  const BLACK: Rgb = [0, 0, 0];
  return Math.min(
    ...[WHITE, BLACK].map((scene) => {
      const bg = mix(BG_RGB, scene, bgOpacity);
      return contrastRatio(mix(fg, bg, fgAlpha), bg);
    }),
  );
}

/** 旧句渐淡的实际透明度：默认 OLD_ROW_ALPHA；底色不透明度偏低时抬高，保证原文最坏情形仍 ≥4.5:1。 */
export function oldRowAlpha(opacity: number): number {
  const o = Math.min(1, Math.max(0.7, Number.isFinite(opacity) ? opacity : 0.82));
  const ok = (a: number) => worstCaseContrast(RAW_RGB, o, a) >= 4.5;
  if (ok(OLD_ROW_ALPHA)) return OLD_ROW_ALPHA;
  let lo = OLD_ROW_ALPHA;
  let hi = 1;
  for (let i = 0; i < 20; i++) {
    const mid = (lo + hi) / 2;
    if (ok(mid)) hi = mid;
    else lo = mid;
  }
  return Math.ceil(hi * 100) / 100;
}

/**
 * 淡出时的底色不透明度（01 §2.5「淡出」，D16/D33）：`max(0.70, opacity − 0.15)`，**永不低于 70%**（已删除“淡到 50%”）；
 * `opacity` 已是 70% 时不淡。只作用于底板：文字、手柄条/状态区控件保持 100%。
 */
export const FADE_FLOOR = 0.7;
export const FADE_DELTA = 0.15;
export function fadedOpacity(opacity: number): number {
  const o = Math.min(1, Math.max(FADE_FLOOR, Number.isFinite(opacity) ? opacity : 0.82));
  return Math.max(FADE_FLOOR, Math.round((o - FADE_DELTA) * 100) / 100);
}

export interface AppearanceView {
  /** 实际底色不透明度。 */
  opacity: number;
  /** 面板 style（背景/模糊）。 */
  panelStyle: string;
  /** 文字描边/阴影 style（任何背景模式都带，透明背景时加强）。 */
  textStyle: string;
  /** 安全区附加底板的 style（只给手柄条/提示栈用；默认档为 0）。 */
  safeStyle: string;
}

/** 安全区附加 alpha：合成后有效底 = max(opacity, SAFE_OPACITY)；全不透明或无底板（用户明确选择）时为 0。 */
export function safeAreaAlpha(opacity: number, none = false): number {
  if (none || !(opacity < SAFE_OPACITY)) return 0;
  return Math.round(((SAFE_OPACITY - opacity) / (1 - opacity)) * 1000) / 1000;
}

/**
 * 由配置得出实际外观：不透明度夹到 [0.7,1]；系统“增强对比度”升到 0.95；系统“降低透明度”（B342）底板改全不透明且不做背景模糊
 * （最坏情形对比度因此 ≥ 全不透明时的值，见测试）；背景模式 none 是用户明确选的“无底板”，仍保持透明并加强描边。
 */
export function appearance(
  cfg: Pick<OverlayCfg, 'opacity' | 'blur' | 'bgMode'>,
  prefersMoreContrast = false,
  prefersReducedTransparency = false,
  faded = false,
): AppearanceView {
  let opacity = Math.min(1, Math.max(0.7, Number.isFinite(cfg.opacity) ? cfg.opacity : 0.82));
  if (prefersMoreContrast) opacity = Math.max(opacity, HIGH_CONTRAST_OPACITY);
  if (cfg.bgMode === 'solid' || prefersReducedTransparency) opacity = 1;
  // 淡出只动底板，且不与“增强对比度（≥0.95）”“全不透明底板”冲突
  else if (faded && !prefersMoreContrast) opacity = fadedOpacity(opacity);
  const none = cfg.bgMode === 'none';
  const [r, g, b] = BG_RGB;
  const bg = none ? 'transparent' : `rgba(${r},${g},${b},${opacity})`;
  const blur = cfg.blur && !none && opacity < 1 ? 'backdrop-filter: blur(12px); -webkit-backdrop-filter: blur(12px);' : '';
  const stroke = none
    ? '-webkit-text-stroke: 0.6px var(--hud-text-stroke); paint-order: stroke fill; text-shadow: var(--hud-text-shadow-strong);'
    : 'text-shadow: var(--hud-text-shadow-soft);';
  return {
    opacity: none ? 0 : opacity,
    panelStyle: `background: ${bg}; ${blur}`.trim(),
    textStyle: stroke,
    safeStyle: `--hud-safe-a: ${safeAreaAlpha(opacity, none)};`,
  };
}
