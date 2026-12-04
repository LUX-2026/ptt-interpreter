// 票 16：热重建失败且旧腿续用时，前端从 `link_state` 派生「新配置没建成，仍用旧链路」。
import { describe, expect, it, vi } from 'vitest';
import type { LinkStateData } from '$lib/bindings';
import { LinkRebuildWatch, staleRebuildCode, staleRebuildText, type LinkStateApi } from './rebuild.svelte';

const state = (over: Partial<LinkStateData>): LinkStateData => ({
  direction: 'listen',
  scheme: 'cloud',
  provider: 'gemini',
  mode: 'translate',
  phase: 'live',
  error: null,
  ...over,
});

describe('staleRebuildCode', () => {
  it('旧腿 live + 错误码 → 显示原因', () => {
    expect(staleRebuildCode(state({ error: 'E_LINK_AUTH' }))).toBe('E_LINK_AUTH');
  });

  it('connecting / reconnecting 也算旧链路仍在服务', () => {
    expect(staleRebuildCode(state({ phase: 'connecting', error: 'E_LINK_OFFLINE' }))).toBe('E_LINK_OFFLINE');
    expect(staleRebuildCode(state({ phase: 'reconnecting', error: 'E_LINK_DROP' }))).toBe('E_LINK_DROP');
  });

  it('无错误 / 已恢复（error=null）→ 不显示', () => {
    expect(staleRebuildCode(state({ error: null }))).toBeNull();
    expect(staleRebuildCode(state({ error: undefined }))).toBeNull();
  });

  it('旧腿自己降级或停止 → 交给降级提示，不冒充“仍用旧链路”', () => {
    expect(staleRebuildCode(state({ phase: 'degraded', error: 'E_LINK_AUTH' }))).toBeNull();
    expect(staleRebuildCode(state({ phase: 'stopped', error: 'E_LINK_AUTH' }))).toBeNull();
    expect(staleRebuildCode(state({ phase: 'idle', error: 'E_LINK_AUTH' }))).toBeNull();
  });

  it('本地腿不显示', () => {
    expect(staleRebuildCode(state({ scheme: 'local', error: 'E_LINK_AUTH' }))).toBeNull();
  });
});

describe('staleRebuildText', () => {
  it('逐字前缀 + 白话原因，不含错误码', () => {
    const text = staleRebuildText('E_LINK_AUTH');
    expect(text).toContain('新配置没建成，仍用旧链路：');
    expect(text).toContain('云端同传登录失效或未配置');
    expect(text).not.toContain('E_LINK_');
  });

  it('未知代号用兜底白话', () => {
    expect(staleRebuildText('E_LINK_SOMETHING')).toContain('云端同传出了点问题');
  });
});

describe('LinkRebuildWatch', () => {
  function fakeApi() {
    let cb: ((d: LinkStateData, gen: number) => void) | null = null;
    let unsubscribed = 0;
    const api: LinkStateApi = {
      onLinkState: async (next) => {
        cb = next;
        return () => {
          unsubscribed += 1;
        };
      },
    };
    return {
      api,
      emit: (d: LinkStateData, gen = 0) => cb?.(d, gen),
      unsubscribed: () => unsubscribed,
    };
  }

  it('按方向记录失败码；恢复事件清空；dispose 取消订阅', async () => {
    const fake = fakeApi();
    const watch = new LinkRebuildWatch();
    await watch.attach(fake.api);
    fake.emit(state({ direction: 'listen', error: 'E_LINK_UNCONFIGURED' }));
    expect(watch.listen).toBe('E_LINK_UNCONFIGURED');
    expect(watch.speak).toBeNull();
    expect(watch.any).toEqual({ direction: 'listen', code: 'E_LINK_UNCONFIGURED' });

    fake.emit(state({ direction: 'speak', phase: 'reconnecting', error: 'E_LINK_OFFLINE' }));
    expect(watch.speak).toBe('E_LINK_OFFLINE');

    // 恢复成功：内核/装配层发同相位、error=None 的 link_state。
    fake.emit(state({ direction: 'listen', error: null }));
    expect(watch.listen).toBeNull();
    expect(watch.any?.direction).toBe('speak');

    watch.dispose();
    expect(fake.unsubscribed()).toBe(1);
  });

  it('旧腿降级时清空该方向的“仍用旧链路”，不残留', async () => {
    const fake = fakeApi();
    const watch = new LinkRebuildWatch();
    await watch.attach(fake.api);
    fake.emit(state({ error: 'E_LINK_DROP' }));
    expect(watch.listen).toBe('E_LINK_DROP');
    fake.emit(state({ phase: 'degraded', error: 'E_LINK_DROP' }));
    expect(watch.listen).toBeNull();
  });

  it('按快照 gen 丢弃旧代际事件：晚打开窗口不得被旧 link_state 覆盖', async () => {
    const fake = fakeApi();
    const watch = new LinkRebuildWatch();
    await watch.attach(fake.api, { baseGen: async () => ({ listen: 5, speak: 2 }) });

    // 旧代际（gen < 基线）先到：不得清掉 / 覆盖当前状态。
    fake.emit(state({ direction: 'listen', error: 'E_LINK_AUTH' }), 4);
    expect(watch.listen).toBeNull();
    fake.emit(state({ direction: 'speak', error: 'E_LINK_OFFLINE' }), 1);
    expect(watch.speak).toBeNull();

    // 基线及之后的事件照常生效。
    fake.emit(state({ direction: 'listen', error: 'E_LINK_DROP' }), 5);
    expect(watch.listen).toBe('E_LINK_DROP');
    fake.emit(state({ direction: 'speak', error: 'E_LINK_RATE' }), 2);
    expect(watch.speak).toBe('E_LINK_RATE');
  });

  it('快照基线返回前先缓冲：基线未到不按 0 放行旧事件', async () => {
    const fake = fakeApi();
    const watch = new LinkRebuildWatch();
    let seed!: (g: { listen: number; speak: number }) => void;
    const pending = watch.attach(fake.api, {
      baseGen: () =>
        new Promise((resolve) => {
          seed = resolve;
        }),
    });
    await vi.waitFor(() => expect(typeof seed).toBe('function'));

    fake.emit(state({ phase: 'live', error: 'E_LINK_AUTH' }), 1);
    fake.emit(state({ phase: 'reconnecting', error: 'E_LINK_DROP' }), 6);
    expect(watch.listen).toBeNull();

    seed({ listen: 5, speak: 0 });
    await pending;
    expect(watch.listen).toBe('E_LINK_DROP');
  });

  it('双方向同时失败：entries 两个方向都在，any 仍旁听优先', async () => {
    const fake = fakeApi();
    const watch = new LinkRebuildWatch();
    await watch.attach(fake.api);
    fake.emit(state({ direction: 'listen', error: 'E_LINK_AUTH' }));
    fake.emit(state({ direction: 'speak', phase: 'reconnecting', error: 'E_LINK_DROP' }));
    expect(watch.entries).toEqual([
      { direction: 'listen', code: 'E_LINK_AUTH' },
      { direction: 'speak', code: 'E_LINK_DROP' },
    ]);
    expect(watch.any).toEqual({ direction: 'listen', code: 'E_LINK_AUTH' });

    // 只有发言失败时也只列发言，不显示旁听。
    fake.emit(state({ direction: 'listen', error: null }));
    expect(watch.entries).toEqual([{ direction: 'speak', code: 'E_LINK_DROP' }]);
  });
});
