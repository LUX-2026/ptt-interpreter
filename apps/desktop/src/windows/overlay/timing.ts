/** 最短停留（T-0041，功能设计 §18）：max(min_hold, 阅读量 ÷ 阅读速度)，封顶 max_hold；字幕落后时压缩到一半。 */
import type { OverlayCfg } from './config';
import { graphemes } from './subtitle';

const CJK = /[぀-ヿ㐀-䶿一-鿿豈-﫿가-힯]/u;

/** 阅读量（秒）：CJK 字 ÷ read_cps_zh + 其余非空白字符 ÷ read_cps_en（按字符计，对齐 Netflix 17 字符/秒）。 */
export function readSeconds(text: string, cpsZh: number, cpsEn: number): number {
  let zh = 0;
  let other = 0;
  for (const g of graphemes(text)) {
    if (/\s/u.test(g)) continue;
    if (CJK.test(g)) zh += 1;
    else other += 1;
  }
  return zh / Math.max(1, cpsZh) + other / Math.max(1, cpsEn);
}

export type HoldCfg = Pick<OverlayCfg, 'readCpsZh' | 'readCpsEn' | 'minHoldS' | 'maxHoldS'>;

/** 一段文本的最短停留（毫秒）。`lagging` 为真时压缩到一半。 */
export function holdMs(text: string, cfg: HoldCfg, lagging = false): number {
  const secs = Math.min(
    cfg.maxHoldS,
    Math.max(cfg.minHoldS, readSeconds(text, cfg.readCpsZh, cfg.readCpsEn)),
  );
  return Math.round(secs * 1000 * (lagging ? 0.5 : 1));
}
