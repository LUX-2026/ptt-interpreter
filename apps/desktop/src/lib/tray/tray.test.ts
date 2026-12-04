import { afterEach, describe, expect, it } from 'vitest';
import { TRAY_FIND_WINDOW_HINT, TRAY_LEGEND } from './legend';
import { cleanup } from '@testing-library/svelte';
import { t } from '../i18n';
import zh from '../i18n/zh-CN.json';

afterEach(cleanup);

describe('tray legend', () => {
  it('形状互不相同（色盲可区分）', () => {
    const glyphs = TRAY_LEGEND.map((i) => i.glyph);
    expect(new Set(glyphs).size).toBe(glyphs.length);
  });

  it('文字互不相同且都已进 zh-CN', () => {
    const labels = TRAY_LEGEND.map((i) => t(i.labelKey));
    expect(new Set(labels).size).toBe(labels.length);
    for (const l of labels) {
      expect(l.length).toBeGreaterThan(0);
      expect(l.startsWith('tray.')).toBe(false);
    }
  });

  it('id 唯一，且键名与 id 一致', () => {
    const ids = TRAY_LEGEND.map((i) => i.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const i of TRAY_LEGEND) expect(i.labelKey).toBe(`tray.status.${i.id}`);
  });

  it('优先级顺序：运行关闭最高（票 10）、空闲最低', () => {
    expect(TRAY_LEGEND[0]?.id).toBe('run_off');
    expect(TRAY_LEGEND[1]?.id).toBe('error');
    expect(TRAY_LEGEND[TRAY_LEGEND.length - 1]?.id).toBe('idle');
  });

  it('听=青绿、说=琥珀，色调与链路一致', () => {
    const tone = (id: string) => TRAY_LEGEND.find((i) => i.id === id)?.tone;
    expect(tone('listening')).toBe('listen');
    expect(tone('recording')).toBe('speak');
    expect(tone('on_air')).toBe('speak');
    expect(tone('degraded')).toBe('warn');
    expect(tone('error')).toBe('bad');
  });

  it('找不到窗口时提示用户点菜单栏图标', () => {
    expect(t(TRAY_FIND_WINDOW_HINT)).toContain('打开主窗口');
  });
});

describe('托盘与状态胶囊双键漂移（P3-v1-09-4）', () => {
  // 托盘文案由 Rust 读 tray.status.*，界面里的状态胶囊读 status.*：同义的几条必须同字，否则菜单栏和字幕窗说法会不一致
  it('tray.status.* 与同义的 status.* 逐字一致', () => {
    const z = zh as Record<string, string>;
    const pairs: [string, string][] = [
      ['tray.status.idle', 'status.idle'],
      ['tray.status.listening', 'status.listening'],
      ['tray.status.recording', 'status.recording'],
      ['tray.status.await_confirm', 'status.await_confirm'],
      ['tray.status.on_air', 'status.speaking'],
    ];
    for (const [a, b] of pairs) expect(z[a], `${a} 应与 ${b} 同字`).toBe(z[b]);
  });
});
