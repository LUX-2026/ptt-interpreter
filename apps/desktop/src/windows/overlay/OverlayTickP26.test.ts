// P2-26：字幕窗 250ms tick 按需重建——渲染快照没变就不 bump，跨时间边界/队列推进仍照常刷。
// 用 `store.view` 的对象引用作结构断言：bump 会让 derived 重算并产生新对象，跳过则复用缓存。
import { describe, expect, it } from 'vitest';
import { OverlayStore } from './store.svelte';
import { DEFAULT_OVERLAY_CFG } from './config';
import type { FinalEvent } from './model';

const now = { t: 0 };
const mk = (autoFade = false) =>
  new OverlayStore({ clock: () => now.t, cfg: { ...DEFAULT_OVERLAY_CFG, autoFade } });
const fin = (id: string, translated: string): FinalEvent => ({
  id,
  chain: 'listen',
  speaker: 'spk0',
  raw: 'hello',
  translated,
});

describe('P2-26 字幕窗 tick 按需重建', () => {
  it('无可见变化：连续 250ms tick 不重建（view 引用不变）', () => {
    now.t = 10_000;
    const s = mk();
    s.final(fin('u1', '你好'));
    s.tick(); // 上屏
    now.t += 500;
    s.tick(); // fresh（400ms）到期，这一次应重建
    const settled = s.view;
    expect(settled.rows[0]?.fresh).toBe(false);
    for (let i = 0; i < 8; i++) {
      now.t += 250;
      s.tick();
      expect(s.view, `第 ${i + 1} 次无变化 tick 不应重建`).toBe(settled);
    }
  });

  it('时间边界跨过仍重建：fresh 到期、空闲淡出都照常刷新', () => {
    now.t = 20_000;
    const s = mk(true);
    s.final(fin('u2', '你好'));
    s.tick();
    const freshView = s.view;
    expect(freshView.rows[0]?.fresh).toBe(true);
    now.t += 500;
    s.tick();
    expect(s.view, 'fresh 到期必须重建').not.toBe(freshView);
    expect(s.view.rows[0]?.fresh).toBe(false);

    // fade_after_s = 8s（auto_fade=true）：跨过边界必须重建并反映新的空闲态。
    const stable = s.view;
    expect(stable.idle).toBe('live');
    now.t += 8_000;
    s.tick();
    expect(s.view, '空闲淡出边界必须重建').not.toBe(stable);
    expect(s.view.idle).toBe('faded');
  });

  it('模型推进出可见结果（新句上屏）仍重建', () => {
    now.t = 30_000;
    const s = mk();
    s.final(fin('a', '第一句'));
    s.tick();
    now.t += 500;
    s.tick();
    const one = s.view;
    expect(one.rows.map((r) => r.id)).toEqual(['a']);
    s.final(fin('b', '第二句'));
    s.tick(); // settle 把排队句放上屏
    expect(s.view).not.toBe(one);
    expect(s.view.rows.map((r) => r.id)).toEqual(['a', 'b']);
  });
});
