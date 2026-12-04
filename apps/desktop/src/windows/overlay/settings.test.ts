import { describe, expect, it, vi } from 'vitest';
import { FONT_MAX, FONT_MIN, FONT_STEP, OverlaySettings, stepFont } from './settings.svelte';

const api = (cfg: Record<string, unknown> | null, over: Partial<{ setConfig: (p: Record<string, unknown>) => Promise<Record<string, unknown> | null> }> = {}) => ({
  getConfig: vi.fn(async () => cfg),
  setConfig: vi.fn(async (p: Record<string, unknown>) => ({ ...(cfg ?? {}), subtitle: { ...((cfg?.subtitle as object) ?? {}), ...(p.subtitle as object) } })),
  ...over,
});

describe('字号步进（步长 2，范围 14–36）', () => {
  it('步进与夹紧', () => {
    expect(FONT_STEP).toBe(2);
    expect(stepFont(20, 1)).toBe(22);
    expect(stepFont(20, -1)).toBe(18);
    expect(stepFont(FONT_MAX, 1)).toBe(FONT_MAX);
    expect(stepFont(FONT_MIN, -1)).toBe(FONT_MIN);
    expect(stepFont(13, 1)).toBe(15);
    // schema 允许 12–48：越界值朝外按不动，不会“按减号反而变大”
    expect(stepFont(12, -1)).toBe(12);
    expect(stepFont(48, 1)).toBe(48);
  });
});

describe('OverlaySettings：读写 subtitle.*', () => {
  it('load 读取 subtitle 段并解析（含 font_size、show）', async () => {
    const s = new OverlaySettings(api({ subtitle: { show: 'trans', font_size: 26 } }));
    await s.load();
    expect(s.cfg.show).toBe('trans');
    expect(s.cfg.fontSize).toBe(26);
  });

  it('读不到配置时用缺省，不报错', async () => {
    const s = new OverlaySettings(api(null));
    await s.load();
    expect(s.cfg.show).toBe('both');
    expect(s.cfg.fontSize).toBe(20);
  });

  it('setShow 写 subtitle.show（持久化），先乐观更新', async () => {
    const a = api({ subtitle: { show: 'both' } });
    const s = new OverlaySettings(a);
    await s.load();
    const p = s.setShow('orig');
    expect(s.cfg.show).toBe('orig');
    await p;
    expect(a.setConfig).toHaveBeenCalledWith({ subtitle: { show: 'orig' } });
  });

  it('stepFont 写 subtitle.font_size；到边界不再写', async () => {
    const a = api({ subtitle: { font_size: 20 } });
    const s = new OverlaySettings(a);
    await s.load();
    await s.stepFont(1);
    expect(a.setConfig).toHaveBeenLastCalledWith({ subtitle: { font_size: 22 } });
    expect(s.cfg.fontSize).toBe(22);
    const b = api({ subtitle: { font_size: FONT_MAX } });
    const s2 = new OverlaySettings(b);
    await s2.load();
    await s2.stepFont(1);
    expect(b.setConfig).not.toHaveBeenCalled();
  });

  it('写入失败：回滚到旧值并报告错误（调用方显示一行白话）', async () => {
    const onError = vi.fn();
    const a = api({ subtitle: { show: 'both' } }, { setConfig: vi.fn(async () => Promise.reject(new Error('x'))) });
    const s = new OverlaySettings(a, onError);
    await s.load();
    await s.setShow('trans');
    expect(s.cfg.show).toBe('both');
    expect(onError).toHaveBeenCalledOnce();
  });

  it('连点字号：写入串行化（后一次等前一次落盘后再发），失败后以重新读取到的真实配置为准', async () => {
    const order: string[] = [];
    let n = 0;
    const server = { subtitle: { show: 'both', font_size: 20 } };
    const a = {
      getConfig: vi.fn(async () => {
        order.push('get');
        return server;
      }),
      setConfig: vi.fn(async (p: Record<string, unknown>) => {
        const i = ++n;
        order.push(`set${i}:start`);
        await new Promise((r) => setTimeout(r, 5));
        order.push(`set${i}:end`);
        if (i === 1) throw new Error('disk full');
        server.subtitle = { ...server.subtitle, ...(p.subtitle as object) } as typeof server.subtitle;
        return server;
      }),
    };
    const onError = vi.fn();
    const s = new OverlaySettings(a, onError);
    await s.load();
    order.length = 0;
    const p1 = s.stepFont(1); // 第 1 次失败
    const p2 = s.stepFont(1);
    await Promise.all([p1, p2]);
    // 串行：set1 结束后才开始 set2
    expect(order.indexOf('set1:end')).toBeLessThan(order.indexOf('set2:start'));
    expect(onError).toHaveBeenCalledOnce();
    // 失败后 load() 刷新；最终字号 = 盘上的真实值（第 2 次写成功）
    expect(s.cfg.fontSize).toBe(server.subtitle.font_size);
    expect(order).toContain('get');
  });
});
