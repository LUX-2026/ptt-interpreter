/** 字幕浮层用到的 `subtitle.*` 配置（spec/config.schema.json 为真源；此处是前端读取+夹紧，缺省值与 schema 一致）。 */

export type SubtitleShow = 'both' | 'orig' | 'trans';
export type BgMode = 'dark_translucent' | 'solid' | 'none';
/** 字幕出字节奏（票 19）：`word` = 逐词流式草稿；`sentence` = 草稿不上屏，定稿整行出现。 */
export type DraftRhythm = 'word' | 'sentence';

export interface OverlayCfg {
  show: SubtitleShow;
  /** 对方（旁听）字幕出字节奏（`subtitle.rhythm.listen`，默认 word＝既有行为）。 */
  rhythmListen: DraftRhythm;
  /** 我方（发言）字幕出字节奏（`subtitle.rhythm.speak`，默认 word＝既有行为）。 */
  rhythmSpeak: DraftRhythm;
  /** 译文字号（px，`font_size`）。 */
  fontSize: number;
  /** 原文行字号（px，`font_size_raw`，10–40）；默认 13。 */
  fontSizeRaw: number;
  /** 形态 D 顶部字幕条的字号（px，`subtitle.bar.font`，01 §2.9）；默认 18。 */
  barFont: number;
  /** 同屏译文行数（`max_lines`）。 */
  maxLines: number;
  /** 每行约多少全角字（`max_cpl`）。 */
  maxCpl: number;
  /** 分页行数（`page_lines`）。 */
  pageLines: number;
  readCpsZh: number;
  readCpsEn: number;
  minHoldS: number;
  maxHoldS: number;
  fadeAfterS: number;
  clearAfterS: number;
  autoFade: boolean;
  reviewBuffer: number;
  reviewExitS: number;
  autoJumpS: number;
  lagHintS: number;
  showRawLines: number;
  opacity: number;
  blur: boolean;
  bgMode: BgMode;
  finalizeAnimMs: number;
  /** 说话人标记样式（`speaker_style`）：颜色 / 字母 / 两者。 */
  speakerStyle: 'color' | 'letter' | 'color+letter';
  /** 胶囊形态（`collapsed`，形态 B 小条）。 */
  collapsed: boolean;
}

/** 译文字号范围（px，与 spec/config.schema.json 的 `subtitle.font_size` 一致）。 */
export const FONT_SIZE_RANGE = [12, 48] as const;
/** 原文行字号范围（px，与 `subtitle.font_size_raw` 一致）。 */
export const FONT_SIZE_RAW_RANGE = [10, 40] as const;

export const DEFAULT_OVERLAY_CFG: OverlayCfg = {  show: 'both',
  rhythmListen: 'word',
  rhythmSpeak: 'word',
  fontSize: 20,
  fontSizeRaw: 13,
  barFont: 18,
  maxLines: 2,
  maxCpl: 26,
  pageLines: 2,
  readCpsZh: 9,
  readCpsEn: 17,
  minHoldS: 1.5,
  maxHoldS: 7,
  fadeAfterS: 8,
  clearAfterS: 20,
  autoFade: false,
  reviewBuffer: 50,
  reviewExitS: 10,
  autoJumpS: 15,
  lagHintS: 6,
  showRawLines: 1,
  opacity: 0.82,
  blur: true,
  bgMode: 'dark_translucent',
  finalizeAnimMs: 150,
  speakerStyle: 'color+letter',
  collapsed: false,
};

const num = (v: unknown, lo: number, hi: number, d: number, int = false): number => {
  if (typeof v !== 'number' || !Number.isFinite(v)) return d;
  const c = Math.min(hi, Math.max(lo, v));
  return int ? Math.round(c) : c;
};
const oneOf = <T extends string>(v: unknown, all: readonly T[], d: T): T =>
  typeof v === 'string' && (all as readonly string[]).includes(v) ? (v as T) : d;

/** 解析（可能不完整/越界的）`subtitle` 配置段：越界夹紧、类型不符取缺省；保证 lagHintS < autoJumpS。 */
export function parseOverlayCfg(raw: unknown): OverlayCfg {
  const o = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
  const d = DEFAULT_OVERLAY_CFG;
  const bar = (o.bar && typeof o.bar === 'object' ? o.bar : {}) as Record<string, unknown>;
  const rhythm = (o.rhythm && typeof o.rhythm === 'object' ? o.rhythm : {}) as Record<string, unknown>;
  const minHold = num(o.min_hold_s, 0.5, 5, d.minHoldS);
  const autoJump = num(o.auto_jump_s, 5, 120, d.autoJumpS, true);
  const lagHint = Math.min(num(o.lag_hint_s, 2, 30, d.lagHintS, true), Math.max(2, autoJump - 1));
  return {
    show: oneOf(o.show, ['both', 'orig', 'trans'], d.show),
    rhythmListen: oneOf(rhythm.listen, ['word', 'sentence'], d.rhythmListen),
    rhythmSpeak: oneOf(rhythm.speak, ['word', 'sentence'], d.rhythmSpeak),
    fontSize: num(o.font_size, FONT_SIZE_RANGE[0], FONT_SIZE_RANGE[1], d.fontSize, true),
    fontSizeRaw: num(o.font_size_raw, FONT_SIZE_RAW_RANGE[0], FONT_SIZE_RAW_RANGE[1], d.fontSizeRaw, true),
    barFont: num(bar.font, 12, 32, d.barFont, true),
    maxLines: num(o.max_lines, 2, 4, d.maxLines, true),
    maxCpl: num(o.max_cpl, 10, 60, d.maxCpl, true),
    pageLines: num(o.page_lines, 1, 4, d.pageLines, true),
    readCpsZh: num(o.read_cps_zh, 4, 20, d.readCpsZh, true),
    readCpsEn: num(o.read_cps_en, 8, 30, d.readCpsEn, true),
    minHoldS: minHold,
    maxHoldS: Math.max(minHold, num(o.max_hold_s, 2, 20, d.maxHoldS)),
    fadeAfterS: num(o.fade_after_s, 2, 60, d.fadeAfterS, true),
    clearAfterS: num(o.clear_after_s, 5, 120, d.clearAfterS, true),
    autoFade: typeof o.auto_fade === 'boolean' ? o.auto_fade : d.autoFade,
    reviewBuffer: num(o.review_buffer, 10, 500, d.reviewBuffer, true),
    reviewExitS: num(o.review_exit_s, 3, 60, d.reviewExitS, true),
    autoJumpS: autoJump,
    lagHintS: lagHint,
    showRawLines: num(o.show_raw_lines, 0, 2, d.showRawLines, true),
    opacity: num(o.opacity, 0.7, 1, d.opacity),
    blur: typeof o.blur === 'boolean' ? o.blur : d.blur,
    bgMode: oneOf(o.bg_mode, ['dark_translucent', 'solid', 'none'], d.bgMode),
    finalizeAnimMs: num(o.finalize_anim_ms, 0, 500, d.finalizeAnimMs, true),
    speakerStyle: oneOf(o.speaker_style, ['color', 'letter', 'color+letter'], d.speakerStyle),
    collapsed: typeof o.collapsed === 'boolean' ? o.collapsed : d.collapsed,
  };
}
