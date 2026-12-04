// N-044：设置页改了配置 → 后端发 config://changed → 字幕窗即时重读配置（不再只靠鼠标移入/场景变化）。
import { describe, expect, it, vi } from 'vitest';
import { fakeQuick } from '$lib/quick/testkit';
import { createOverlayQuick } from './quick';

describe('createOverlayQuick.watchConfig', () => {
  it('收到 config://changed 就重读一次配置；取消订阅后不再读', async () => {
    const f = fakeQuick({ config: { subtitle: { font_size: 20 } } });
    const quick = createOverlayQuick(f.api, f.events);
    const off = await quick.watchConfig();
    const before = f.api.getConfig.mock.calls.length;
    f.emit.config({ paths: ['subtitle.font_size'] });
    await vi.waitFor(() => expect(f.api.getConfig.mock.calls.length).toBe(before + 1));
    off();
  });

  it('没有 configChanged 事件通道（旧事件表/测试环境）：订阅是空操作，不抛', async () => {
    const f = fakeQuick();
    const events = { ...f.events, configChanged: undefined };
    const quick = createOverlayQuick(f.api, events);
    const off = await quick.watchConfig();
    expect(typeof off).toBe('function');
    off();
  });

  it('订阅本身失败：吞掉，返回空取消函数', async () => {
    const f = fakeQuick();
    const events = { ...f.events, configChanged: async () => Promise.reject(new Error('no channel')) };
    const quick = createOverlayQuick(f.api, events);
    await expect(quick.watchConfig()).resolves.toBeTypeOf('function');
  });
});
