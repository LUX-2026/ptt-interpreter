// 票 08：快捷面板宿主空壳。只验入口存在、宽 320 与三条收起出口；8 段内容归票 47。
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { layoutOf } from '$lib/layout';
import {
  PANEL_WIDTH,
  availableHeightOverride,
  closesOnOutsidePointer,
  iconToggleAction,
  isPanelCloseKey,
  screenAvailableHeight,
} from './host';

const ROOT = process.cwd();

describe('快捷面板宿主', () => {
  it('vite 窗口清单包含 panel，且入口文件存在', () => {
    const vite = readFileSync(join(ROOT, 'vite.config.ts'), 'utf8');
    expect(vite).toMatch(/const windows = \[[^\]]*'panel'[^\]]*\]/);
    expect(existsSync(join(ROOT, 'src/windows/panel/index.html'))).toBe(true);
  });

  it('宽度固定 320（取自尺寸真源）', () => {
    expect(PANEL_WIDTH).toBe(320);
    expect(layoutOf('panel').size.w).toBe(320);
  });

  it('出口 1：Esc 收起', () => {
    expect(isPanelCloseKey('Escape')).toBe(true);
    expect(isPanelCloseKey('Enter')).toBe(false);
  });

  it('出口 1：点面板外收起，点面板内不收起', () => {
    expect(closesOnOutsidePointer(false)).toBe(true);
    expect(closesOnOutsidePointer(true)).toBe(false);
  });

  it('出口 2：再点菜单栏图标收起/打开', () => {
    expect(iconToggleAction(true)).toBe('close');
    expect(iconToggleAction(false)).toBe('open');
  });

  it('演示用可用高度覆盖 ?avail= 只在 dev 生效', () => {
    expect(availableHeightOverride('?avail=800', true)).toBe(800);
    expect(availableHeightOverride('?mock=1&avail=1200', true)).toBe(1200);
    expect(availableHeightOverride('?avail=abc', true)).toBeNull();
    expect(availableHeightOverride('?avail=0', true)).toBeNull();
    expect(availableHeightOverride('', true)).toBeNull();
    expect(availableHeightOverride('?avail=800', false)).toBeNull();
  });

  it('拿不到 Tauri monitor（演示 / 测试）时退回 screen.availHeight', async () => {
    const original = Object.getOwnPropertyDescriptor(window.screen, 'availHeight');
    Object.defineProperty(window.screen, 'availHeight', { value: 923, configurable: true });
    try {
      await expect(screenAvailableHeight()).resolves.toBe(923);
    } finally {
      if (original) Object.defineProperty(window.screen, 'availHeight', original);
    }
  });
});
