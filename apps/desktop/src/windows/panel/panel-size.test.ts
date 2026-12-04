// 快捷面板窗口尺寸（修复「内容滚不到底 / 出口被切在窗口外」）：
// ① 按内容 setSize 必须真被调用（capability 授予 core:window:allow-set-size 才不被拒）；
// ② 被拒 / 失败时不再静默吞掉，改为 console.warn（不抛给用户）；
// ③ panel-fit capability 真的给 panel 窗口授了 allow-set-size。
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';

const { setSize } = vi.hoisted(() => ({ setSize: vi.fn() }));

vi.mock('@tauri-apps/api/window', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@tauri-apps/api/window')>();
  return {
    ...actual,
    getCurrentWindow: () =>
      ({ setSize }) as unknown as ReturnType<typeof actual.getCurrentWindow>,
  };
});

import { PANEL_WIDTH, applyPanelWindowSize } from './host';

describe('applyPanelWindowSize（快捷面板按内容调窗口高度）', () => {
  afterEach(() => {
    setSize.mockReset();
    vi.restoreAllMocks();
  });

  it('宽度固定 PANEL_WIDTH，高度写入传入值', async () => {
    setSize.mockResolvedValue(undefined);
    await applyPanelWindowSize(537);
    expect(setSize).toHaveBeenCalledTimes(1);
    const size = setSize.mock.calls[0]?.[0] as { width: number; height: number };
    expect(size.width).toBe(PANEL_WIDTH);
    expect(size.height).toBe(537);
  });

  it('setSize 被拒时不向用户抛，改为 console.warn 记录（不再静默吞掉）', async () => {
    const denied = new Error('window.setSize not allowed by capabilities');
    setSize.mockRejectedValue(denied);
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    await expect(applyPanelWindowSize(400)).resolves.toBeUndefined();
    expect(warn).toHaveBeenCalledTimes(1);
    // 错误信息要带进警告，便于定位（不是空 warn）。
    expect(warn.mock.calls[0]).toContain(denied);
  });
});

describe('panel 窗口 capability', () => {
  it('panel-fit 给 panel 窗口授予 core:window:allow-set-size（否则 setSize 被拒）', () => {
    const raw = readFileSync(join(process.cwd(), 'src-tauri/capabilities/panel-fit.json'), 'utf8');
    const cap = JSON.parse(raw) as { windows: string[]; permissions: string[] };
    expect(cap.windows).toContain('panel');
    expect(cap.permissions).toContain('core:window:allow-set-size');
  });
});
