import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeHudDriver, cancelIdleRelease, keyHeld, releaseKey, requestKey, scheduleIdleRelease, setHudDriver, wantsKey, type WantsKeyParams } from './hud';

let fake: FakeHudDriver;
let restore: () => void;
beforeEach(() => {
  fake = new FakeHudDriver();
  restore = setHudDriver(fake);
  vi.useFakeTimers();
});
afterEach(() => {
  cancelIdleRelease('w');
  vi.useRealTimers();
  restore();
  document.body.innerHTML = '';
});

function mount(params: WantsKeyParams = { label: 'w' }) {
  const ta = document.createElement('textarea');
  document.body.append(ta);
  const act = wantsKey(ta, params);
  return { ta, act };
}
const flush = () => vi.advanceTimersByTimeAsync(0);

describe('requestKey / releaseKey', () => {
  it('重复请求幂等：并发只调一次，已持有不再调', async () => {
    await Promise.all([requestKey('w'), requestKey('w')]);
    await requestKey('w');
    expect(fake.count('requestKey')).toBe(1);
    expect(keyHeld('w')).toBe(true);
  });
  it('未持有时归还不调后端；持有后归还一次', async () => {
    await releaseKey('w');
    expect(fake.count('releaseKey')).toBe(0);
    await requestKey('w');
    await releaseKey('w');
    await releaseKey('w');
    expect(fake.count('releaseKey')).toBe(1);
    expect(keyHeld('w')).toBe(false);
  });
  it('后端事件同步状态（用户点了别处导致失去 key）', async () => {
    await requestKey('w');
    fake.emit({ label: 'w', key: false });
    expect(keyHeld('w')).toBe(false);
    await requestKey('w');
    expect(fake.count('requestKey')).toBe(2);
  });
  it('空闲定时归还；再次取键取消定时', async () => {
    await requestKey('w');
    scheduleIdleRelease('w', 8000);
    await vi.advanceTimersByTimeAsync(7999);
    expect(fake.count('releaseKey')).toBe(0);
    await requestKey('w'); // 取消
    await vi.advanceTimersByTimeAsync(2000);
    expect(fake.count('releaseKey')).toBe(0);
    scheduleIdleRelease('w', 8000);
    await vi.advanceTimersByTimeAsync(8000);
    expect(fake.count('releaseKey')).toBe(1);
  });
  it('后端抛错也折成 key:false 而不是向外抛', async () => {
    fake.keyResult = () => {
      throw new Error('boom');
    };
    const r = await requestKey('w');
    expect(r.key).toBe(false);
    expect(r.reason).toBe('boom');
  });
});

describe('use:wantsKey', () => {
  it('加 data-wants-key；pointerdown（捕获）触发申请，失败走 onFail 且不抛', async () => {
    const onFail = vi.fn();
    fake.keyResult = { key: false, reason: 'timeout' };
    const { ta } = mount({ label: 'w', onFail });
    expect(ta.hasAttribute('data-wants-key')).toBe(true);
    ta.dispatchEvent(new Event('pointerdown', { bubbles: true }));
    await flush();
    expect(fake.calls).toEqual([{ op: 'requestKey', arg: 'w' }]);
    expect(onFail).toHaveBeenCalledWith('timeout');
  });
  it('Esc 归还；输入法组合中的 Esc 不归还', async () => {
    const { ta } = mount();
    ta.dispatchEvent(new Event('pointerdown'));
    await flush();
    ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', isComposing: true }));
    await flush();
    expect(fake.count('releaseKey')).toBe(0);
    ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    await flush();
    expect(fake.count('releaseKey')).toBe(1);
  });
  it('失焦超过 400ms 归还；期间重新聚焦则保持', async () => {
    const { ta } = mount();
    ta.dispatchEvent(new Event('pointerdown'));
    await flush();
    ta.dispatchEvent(new FocusEvent('focusout'));
    await vi.advanceTimersByTimeAsync(300);
    ta.dispatchEvent(new FocusEvent('focusin'));
    await vi.advanceTimersByTimeAsync(500);
    expect(fake.count('releaseKey')).toBe(0);
    ta.dispatchEvent(new FocusEvent('focusout'));
    await vi.advanceTimersByTimeAsync(400);
    expect(fake.count('releaseKey')).toBe(1);
  });
  it('disabled 时不申请；destroy 摘除属性', async () => {
    const { ta, act } = mount({ label: 'w', disabled: true });
    ta.dispatchEvent(new Event('pointerdown'));
    await flush();
    expect(fake.count('requestKey')).toBe(0);
    act.destroy();
    expect(ta.hasAttribute('data-wants-key')).toBe(false);
  });
});

describe('热区手柄条通道（G48/G51）', () => {
  it('FakeHudDriver：emitReveal 通知订阅者，取消订阅后不再通知；setHandleState 按序记录', async () => {
    const got: boolean[] = [];
    const off = await fake.onHandleReveal((on) => got.push(on));
    fake.emitReveal(true);
    fake.emitReveal(false);
    off();
    fake.emitReveal(true);
    expect(got).toEqual([true, false]);
    await fake.setHandleState(true);
    await fake.setHandleState(false);
    expect(fake.handleStates).toEqual([true, false]);
  });
});
