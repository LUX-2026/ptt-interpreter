// 票 10：HUD 背景只有一份视觉真源——hud.css 的 --hud-bg；TS 侧唯一常量由本测试读磁盘守护，防两处漂移。
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { HUD_BG_RGB } from './hud-bg';

const css = readFileSync(resolve(process.cwd(), 'src/styles/hud.css'), 'utf8');
const m = /--hud-bg:\s*rgba\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*([\d.]+)\s*\)/.exec(css);

describe('HUD 背景单一真源', () => {
  it('HUD_BG_RGB 与 hud.css --hud-bg 的 RGB 完全一致', () => {
    expect(m).not.toBeNull();
    expect(HUD_BG_RGB).toEqual([Number(m![1]), Number(m![2]), Number(m![3])]);
  });

  it('取 v3 canvas #0C1214（12,18,20），不是旧的 12,17,18', () => {
    expect(HUD_BG_RGB).toEqual([12, 18, 20]);
    expect(css).not.toContain('rgba(12, 17, 18');
  });
});
