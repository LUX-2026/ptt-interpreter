// 顶边热区手柄条状态机（01 §2.8-2）：假时钟 + FakeHudDriver；reduced-motion 无淡入淡出。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeHudDriver } from '$lib/window/hud';
import { HandleReveal, REVEAL_FADE_MS, REVEAL_LEAVE_MS } from './reveal.svelte';

let d: FakeHudDriver;
beforeEach(() => {
  vi.useFakeTimers();
  d = new FakeHudDriver();
});
afterEach(() => vi.useRealTimers());

const mk = (reduce = false) =>
  new HandleReveal(
    () => d,
    async () => {},
    () => reduce,
  );

describe('HandleReveal', () => {
  it('reveal(true) 显示并确认一次；重复 reveal 不重复确认', async () => {
    const r = mk();
    r.onReveal(true);
    await vi.advanceTimersByTimeAsync(0);
    r.onReveal(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(r.shown).toBe(true);
    expect(d.handleStates).toEqual([true]);
  });

  it('离开 600ms + 淡出 100ms 后恰一次 false', async () => {
    const r = mk();
    r.onReveal(true);
    await vi.advanceTimersByTimeAsync(0);
    r.pointerEnter();
    r.pointerLeave();
    await vi.advanceTimersByTimeAsync(REVEAL_LEAVE_MS - 1);
    expect(r.fading).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    expect(r.fading).toBe(true);
    expect(d.handleStates).toEqual([true]);
    await vi.advanceTimersByTimeAsync(REVEAL_FADE_MS);
    expect(r.shown).toBe(false);
    expect(d.handleStates).toEqual([true, false]);
  });

  it('reduced-motion：到时立即收起（无淡出等待）', async () => {
    const r = mk(true);
    r.onReveal(true);
    await vi.advanceTimersByTimeAsync(0);
    r.pointerLeave();
    await vi.advanceTimersByTimeAsync(REVEAL_LEAVE_MS);
    expect(r.shown).toBe(false);
    expect(d.handleStates).toEqual([true, false]);
  });

  it('淡出途中指针回来：取消收起', async () => {
    const r = mk();
    r.onReveal(true);
    await vi.advanceTimersByTimeAsync(0);
    r.pointerLeave();
    await vi.advanceTimersByTimeAsync(REVEAL_LEAVE_MS + 10);
    r.pointerEnter();
    await vi.advanceTimersByTimeAsync(1000);
    expect(r.shown).toBe(true);
    expect(r.fading).toBe(false);
    expect(d.handleStates).toEqual([true]);
  });

  it('reset（解锁）不回报', async () => {
    const r = mk();
    r.onReveal(true);
    await vi.advanceTimersByTimeAsync(0);
    r.reset();
    expect(r.shown).toBe(false);
    expect(d.handleStates).toEqual([true]);
  });
});
