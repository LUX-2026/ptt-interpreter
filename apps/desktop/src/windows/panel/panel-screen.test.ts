// #184 快捷面板跨屏尺寸：可用高必须按「正在显示的那块屏」每次重算（PWC-1 / PWC-2），
// 拿不到显示器信息时回落 screen.availHeight，且不把窗口压没（PWC-5）。
import { describe, expect, it, vi } from 'vitest';

const { screens } = vi.hoisted(() => ({
  screens: { current: null as MonitorLike | null, primary: null as MonitorLike | null },
}));

interface MonitorLike {
  scaleFactor: number;
  workArea: { size: { toLogical(scale: number): { width: number; height: number } } };
}

vi.mock('@tauri-apps/api/window', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@tauri-apps/api/window')>();
  return {
    ...actual,
    currentMonitor: async () => screens.current,
    primaryMonitor: async () => screens.primary,
    getCurrentWindow: () => ({ setSize: vi.fn() }),
  };
});

import { clampPanelHeight } from '$lib/panel/panel-model';
import { resolvePanelHeight } from './host';

/** 一块可用高为 height 的屏（逻辑点）；Tauri 的 toLogical 已把物理像素折成这块屏的逻辑像素。 */
function screenOf(height: number, scaleFactor = 1): MonitorLike {
  return {
    scaleFactor,
    workArea: {
      size: {
        toLogical: () => ({ width: 0, height }),
      },
    },
  };
}

describe('面板可用高按当前屏重算（#184）', () => {
  it('换屏后再 show：可用高从 A 重算成 B，clamp 用 B（PWC-1 / PWC-2）', async () => {
    screens.current = screenOf(900);
    screens.primary = screenOf(900);
    const onA = await resolvePanelHeight(2000, 0);
    expect(onA.available).toBe(900);
    expect(onA.height).toBe(clampPanelHeight(2000, 900)); // 630 = 900 × 70%

    // 用户在另一块屏上点菜单栏图标：再次 show 时必须读新屏（可用高 1200）。
    screens.current = screenOf(1200);
    const onB = await resolvePanelHeight(2000, onA.available);
    expect(onB.available).toBe(1200);
    expect(onB.height).toBe(clampPanelHeight(2000, 1200)); // 840 = 1200 × 70%
    expect(onB.height).not.toBe(onA.height);
  });

  it('不同缩放比的两块屏来回切，逻辑高度都按各自屏算（PWC-2）', async () => {
    screens.current = screenOf(900, 2);
    const first = await resolvePanelHeight(5000, 0);
    expect(first.available).toBe(900);

    screens.current = screenOf(1200, 1);
    const second = await resolvePanelHeight(5000, first.available);
    expect(second.available).toBe(1200);

    screens.current = screenOf(900, 2);
    const third = await resolvePanelHeight(5000, second.available);
    expect(third.available).toBe(900);
    expect(third.height).toBe(clampPanelHeight(5000, 900));
  });

  it('取不到显示器信息时回落 screen.availHeight，不出错、不空窗（PWC-5）', async () => {
    screens.current = null;
    const original = Object.getOwnPropertyDescriptor(window.screen, 'availHeight');
    Object.defineProperty(window.screen, 'availHeight', { value: 923, configurable: true });
    try {
      const r = await resolvePanelHeight(2000, 0);
      expect(r.available).toBe(923);
      expect(r.height).toBe(clampPanelHeight(2000, 923));
      expect(r.height).toBeGreaterThan(0);
    } finally {
      if (original) Object.defineProperty(window.screen, 'availHeight', original);
    }
  });

  it('读屏抛错 / 返回 0 时保留上一次有效可用高，高度仍随内容不压没（PWC-5）', async () => {
    const throwing = await resolvePanelHeight(500, 923, async () => {
      throw new Error('monitor api unavailable');
    });
    expect(throwing.available).toBe(923);
    expect(throwing.height).toBe(500);

    const zero = await resolvePanelHeight(500, 923, async () => 0);
    expect(zero.available).toBe(923);
    expect(zero.height).toBe(500);

    // 一次都没读到过屏（previous = 0）：退化为随内容，不把面板压成 0。
    const unknown = await resolvePanelHeight(500, 0, async () => 0);
    expect(unknown.available).toBe(0);
    expect(unknown.height).toBe(500);
  });
});
