// createPillStore：fake clock 钉死去抖/超时（07 §A0）。derivePill 的行表由 pill.test.ts 用夹具表驱动。
import { describe, expect, it } from 'vitest';
import { createPillStore, ANNOUNCE_GAP_MS, RED_ENTER_MS, WAKE_MS, type PillClock } from './store';

class FakeClock implements PillClock {
  t = 0;
  private seq = 1;
  private timers = new Map<number, { at: number; fn: () => void }>();
  now() {
    return this.t;
  }
  setTimeout(fn: () => void, ms: number) {
    const id = this.seq++;
    this.timers.set(id, { at: this.t + ms, fn });
    return id;
  }
  clearTimeout(h: unknown) {
    this.timers.delete(h as number);
  }
  advance(ms: number) {
    const end = this.t + ms;
    for (;;) {
      const next = [...this.timers.entries()].filter(([, v]) => v.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
      if (!next) break;
      this.t = next[1].at;
      this.timers.delete(next[0]);
      next[1].fn();
    }
    this.t = end;
  }
  get pending() {
    return this.timers.size;
  }
}

const OK = { micReady: true, micPerm: 'granted', driver: 'ok', llm: 'ok', passthrough: 'on' } as const;

function setup(initial = OK as Record<string, unknown>) {
  const clock = new FakeClock();
  const store = createPillStore({ clock, initial: initial as never });
  return { clock, store };
}

describe('红行去抖：进入 ≥1 秒才显示，离开即时', () => {
  it('进入红行：1 秒内不显示，满 1 秒显示', () => {
    const { clock, store } = setup();
    expect(store.state.k).toBe('standby');
    store.set({ micReady: false });
    clock.advance(RED_ENTER_MS - 1);
    expect(store.state.k).toBe('standby');
    clock.advance(1);
    expect(store.state.k).toBe('no_input');
  });

  it('红行不足 1 秒就恢复：全程不闪红，也不留定时器', () => {
    const { clock, store } = setup();
    store.set({ micReady: false });
    clock.advance(400);
    store.set({ micReady: true });
    clock.advance(5000);
    expect(store.state.k).toBe('standby');
    expect(clock.pending).toBe(0);
  });

  it('离开红行即时；红行之间互换即时', () => {
    const { clock, store } = setup();
    store.set({ micReady: false });
    clock.advance(RED_ENTER_MS);
    expect(store.state.k).toBe('no_input');
    store.set({ driver: 'missing', micReady: true });
    expect(store.state).toMatchObject({ k: 'cannot_send', sub: 'no_driver' });
    store.set({ driver: 'ok' });
    expect(store.state.k).toBe('standby');
  });

  it('等待红行期间，非红的变化照常即时显示（如静音、全停）', () => {
    const { clock, store } = setup();
    store.set({ micReady: false });
    clock.advance(300);
    store.set({ stopped: true });
    expect(store.state.k).toBe('stopped');
    clock.advance(2000);
    expect(store.state.k).toBe('stopped');
  });
});

describe('初始化约定：首次 set 前输出保守态', () => {
  it('不传 initial：先是待命，不闪红；首批输入是红行也要持续 1 秒才显示', () => {
    const clock = new FakeClock();
    const store = createPillStore({ clock });
    expect(store.state.k).toBe('standby');
    store.set({ micReady: false });
    clock.advance(RED_ENTER_MS - 1);
    expect(store.state.k).toBe('standby');
    clock.advance(1);
    expect(store.state.k).toBe('no_input');
  });

  it('不传 initial：首批输入非红行即时显示', () => {
    const store = createPillStore({ clock: new FakeClock() });
    store.set({ micReady: true, micPerm: 'granted', passthrough: 'on', voicedRecent: true });
    expect(store.state.k).toBe('orig');
  });
});

describe('wake 10 秒回落', () => {
  it('wake() 后显示“正在恢复”，满 10 秒自动回落；clearWake 提前结束', () => {
    const { clock, store } = setup();
    store.wake();
    expect(store.state).toMatchObject({ k: 'wait', sub: 'wake' });
    clock.advance(WAKE_MS - 1);
    expect(store.state.k).toBe('wait');
    clock.advance(1);
    expect(store.state.k).toBe('standby');

    store.wake();
    clock.advance(3000);
    store.clearWake();
    expect(store.state.k).toBe('standby');
    expect(clock.pending).toBe(0);
  });

  it('重复 wake 重新计 10 秒', () => {
    const { clock, store } = setup();
    store.wake();
    clock.advance(6000);
    store.wake();
    clock.advance(6000);
    expect(store.state.k).toBe('wait');
    clock.advance(4000);
    expect(store.state.k).toBe('standby');
  });
});

describe('不闩锁 voicedRecent', () => {
  it('后端一给 false 立刻回待命，store 不再自行保持“正送出”', () => {
    const { clock, store } = setup();
    store.set({ voicedRecent: true });
    expect(store.state.k).toBe('orig');
    clock.advance(500);
    store.set({ voicedRecent: false });
    expect(store.state.k).toBe('standby');
  });
});

describe('aria-live 节流 ≥1.5 秒', () => {
  it('首次变更即时播报；1.5 秒内的连续变更只播最后一条', () => {
    const { clock, store } = setup();
    clock.advance(2000);
    store.set({ voicedRecent: true });
    expect(store.announce).toBe(store.state.text); // orig
    const first = store.announce;
    store.set({ muted: true });
    store.set({ muted: false, voicedRecent: false });
    expect(store.announce).toBe(first);
    clock.advance(ANNOUNCE_GAP_MS);
    expect(store.announce).toBe(store.state.text);
    expect(store.state.k).toBe('standby');
  });
});

describe('subscribe / dispose', () => {
  it('订阅立即收到当前状态并随后续变化通知；dispose 清定时器', () => {
    const { clock, store } = setup();
    const seen: string[] = [];
    const off = store.subscribe((s) => seen.push(s.k));
    store.set({ voicedRecent: true });
    off();
    store.set({ voicedRecent: false });
    expect(seen).toEqual(['standby', 'orig']);
    store.set({ micReady: false });
    store.dispose();
    expect(clock.pending).toBe(0);
  });
});
