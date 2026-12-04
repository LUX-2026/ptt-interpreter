import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { StateEvent } from '$lib/bindings';
import { chains, type StateApi } from './chains.svelte';

function ev(seq: number, chain: 'listen' | 'speak', state: StateEvent['data']['state'], gen = 0): StateEvent {
  return { seq, chain, gen, ts: 0, type: 'state', data: { chain, state } } as StateEvent;
}

function api(seq = 5, version = 1) {
  let cb: (e: StateEvent) => void = () => {};
  const a: StateApi = {
    getSnapshot: async () => ({
      status: 'ok',
      data: { api_version: version, state: { listen: 'recognizing', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq, session_id: null, tier: null },
    }),
    onState: async (f) => {
      cb = f;
      return () => {};
    },
  };
  return { a, emit: (e: StateEvent) => cb(e) };
}

beforeEach(() => chains.reset());

describe('chains store', () => {
  it('读取快照', async () => {
    await chains.init(api().a);
    expect(chains.ready).toBe(true);
    expect(chains.listen).toBe('recognizing');
  });

  it('seq 去重：旧事件丢弃，新事件应用', async () => {
    const { a, emit } = api(5);
    await chains.init(a);
    emit(ev(5, 'listen', 'idle'));
    expect(chains.listen).toBe('recognizing');
    emit(ev(6, 'listen', 'idle'));
    expect(chains.listen).toBe('idle');
  });

  it('过期 gen 丢弃', async () => {
    const { a, emit } = api(0);
    await chains.init(a);
    emit(ev(1, 'speak', 'capturing', 2));
    emit(ev(2, 'speak', 'idle', 1));
    expect(chains.speak).toBe('capturing');
  });

  it('用快照里的 gen 初始化代际基线：晚打开的窗口丢弃更旧 gen 的事件', async () => {
    let cb: (e: StateEvent) => void = () => {};
    await chains.init({
      onState: async (f) => {
        cb = f;
        return () => {};
      },
      getSnapshot: async () => ({
        status: 'ok',
        data: { api_version: 1, state: { listen: 'capturing', speak: 'idle' }, gen: { listen: 4, speak: 2 }, seq: 10, session_id: 1, tier: null },
      }),
    });
    cb(ev(11, 'listen', 'idle', 3)); // 旧会话的迟到事件（gen 3 < 4）
    expect(chains.listen).toBe('capturing');
    cb(ev(12, 'listen', 'idle', 4));
    expect(chains.listen).toBe('idle');
  });

  it('api_version 不符标记 versionMismatch', async () => {
    await chains.init(api(0, 2).a);
    expect(chains.versionMismatch).toBe(true);
    expect(chains.ready).toBe(false);
  });

  it('快照前到达的事件被缓冲并回放', async () => {
    let cb: (e: StateEvent) => void = () => {};
    await chains.init({
      onState: async (f) => {
        cb = f;
        return () => {};
      },
      getSnapshot: async () => {
        cb(ev(3, 'speak', 'capturing'));
        cb(ev(1, 'speak', 'idle'));
        return { status: 'ok', data: { api_version: 1, state: { listen: 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 2, session_id: null, tier: null } };
      },
    });
    expect(chains.speak).toBe('capturing');
  });

  it('快照失败记录错误', async () => {
    await chains.init({
      onState: async () => () => {},
      getSnapshot: async () => ({ status: 'error', error: { code: 'E_INTERNAL', user_message: '坏了', buttons: [], retryable: false, detail: null } }),
    });
    expect(chains.error).toBe('坏了');
  });

  it('未知 phase 保留旧值并告警', async () => {
    const { a, emit } = api(0);
    await chains.init(a);
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    emit(ev(1, 'listen', 'bogus' as never));
    expect(chains.listen).toBe('recognizing');
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });

  it('并发 init：过期的订阅立即 unlisten，只有最新生效', async () => {
    const unlistens: number[] = [];
    const n = 1;
    let release: () => void = () => {};
    const gate = new Promise<void>((r) => (release = r));
    const mk = (id: number, slow: boolean): StateApi => ({
      onState: async () => {
        if (slow) await gate;
        return () => unlistens.push(id);
      },
      getSnapshot: async () => ({
        status: 'ok',
        data: { api_version: 1, state: { listen: id === 1 ? 'translating' : 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 0, session_id: null, tier: 'B' },
      }),
    });
    const p1 = chains.init(mk(1, true));
    const p2 = chains.init(mk(2, false));
    await p2;
    release();
    await p1;
    expect(unlistens).toContain(1);
    expect(unlistens).not.toContain(2);
    expect(chains.listen).toBe('idle');
    expect(chains.tier).toBe('B');
    expect(n).toBe(1);
  });
});
