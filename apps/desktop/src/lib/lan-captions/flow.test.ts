// 票 09：同网络看字幕的唯一状态类（主窗口与快捷面板共用）——初值、事件跟随、开关、重试、复制。
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { LanCaptionsStateData } from '$lib/bindings';
import { LanCaptionsFlow, lanReasonKey, type LanCaptionsApi } from './flow.svelte';

const OFF: LanCaptionsStateData = { state: 'off', address: null, error: null };
const ON: LanCaptionsStateData = {
  state: 'on',
  address: 'http://192.168.1.23:8765/?t=abc',
  error: null,
};
const FAILED: LanCaptionsStateData = {
  state: 'failed',
  address: null,
  error: { code: 'E_LAN_CAPTIONS_FAIL', reason: 'port_in_use' },
};

function fakeApi(over: Partial<LanCaptionsApi> = {}) {
  let push: ((s: LanCaptionsStateData) => void) | undefined;
  const api: LanCaptionsApi = {
    status: vi.fn(async () => OFF),
    set: vi.fn(async (enabled: boolean) => (enabled ? ON : OFF)),
    subscribe: vi.fn(async (cb: (s: LanCaptionsStateData) => void) => {
      push = cb;
      return () => {
        push = undefined;
      };
    }),
    copy: vi.fn(async () => {}),
    ...over,
  };
  return { api, emit: (s: LanCaptionsStateData) => push?.(s) };
}

afterEach(() => {
  vi.useRealTimers();
});

describe('LanCaptionsFlow', () => {
  it('原因码映射到固定文案键；未知码按「其它」', () => {
    expect(lanReasonKey('port_in_use')).toBe('lan.reason.port_in_use');
    expect(lanReasonKey('no_lan_address')).toBe('lan.reason.no_lan_address');
    expect(lanReasonKey('bind_denied')).toBe('lan.reason.bind_denied');
    expect(lanReasonKey('bind_failed')).toBe('lan.reason.bind_failed');
    expect(lanReasonKey('token_failed')).toBe('lan.reason.token_failed');
    expect(lanReasonKey('something_new')).toBe('lan.reason.other');
    expect(lanReasonKey(null)).toBe('lan.reason.other');
  });

  it('init：取后端初值，并跟随状态事件（开启/失败/关闭）', async () => {
    const { api, emit } = fakeApi({ status: vi.fn(async () => ON) });
    const flow = new LanCaptionsFlow(api);
    expect(flow.state).toBe('off');
    await flow.init();
    expect(flow.on).toBe(true);
    expect(flow.address).toBe(ON.address);

    emit(FAILED);
    expect(flow.failed).toBe(true);
    expect(flow.reason).toBe('port_in_use');
    expect(flow.address).toBeNull();

    emit(OFF);
    expect(flow.state).toBe('off');
    expect(flow.on).toBe(false);

    flow.dispose();
    emit(ON);
    expect(flow.state).toBe('off');
  });

  it('取初值失败保持 off，不误报已开启', async () => {
    const { api } = fakeApi({ status: vi.fn(async () => Promise.reject(new Error('no invoke'))) });
    const flow = new LanCaptionsFlow(api);
    await flow.init();
    expect(flow.state).toBe('off');
    flow.dispose();
  });

  it('开关：off → 打开；on → 关闭；failed → 重试（同一开关，不新增第二套）', async () => {
    const { api } = fakeApi({ status: vi.fn(async () => FAILED) });
    const flow = new LanCaptionsFlow(api);
    await flow.init();
    expect(flow.failed).toBe(true);

    await flow.toggle();
    expect(api.set).toHaveBeenLastCalledWith(true);
    expect(flow.on).toBe(true);

    await flow.toggle();
    expect(api.set).toHaveBeenLastCalledWith(false);
    expect(flow.state).toBe('off');

    await flow.setEnabled(true);
    expect(api.set).toHaveBeenLastCalledWith(true);
    flow.dispose();
  });

  it('写入期间 busy，重复点击不再发命令', async () => {
    let release: (() => void) | undefined;
    const pending = new Promise<void>((r) => {
      release = r;
    });
    const { api } = fakeApi({
      set: vi.fn(async (enabled: boolean) => {
        await pending;
        return enabled ? ON : OFF;
      }),
    });
    const flow = new LanCaptionsFlow(api);
    const first = flow.setEnabled(true);
    expect(flow.busy).toBe(true);
    await flow.setEnabled(true);
    expect(api.set).toHaveBeenCalledTimes(1);
    release?.();
    await first;
    expect(flow.busy).toBe(false);
    expect(flow.on).toBe(true);
    flow.dispose();
  });

  it('复制成功短暂显示已复制，失败显示手动复制；2 秒后回到常态', async () => {
    vi.useFakeTimers();
    const { api } = fakeApi({ status: vi.fn(async () => ON) });
    const flow = new LanCaptionsFlow(api);
    await flow.init();

    await flow.copy();
    expect(api.copy).toHaveBeenCalledWith(ON.address);
    expect(flow.copied).toBe('ok');
    vi.advanceTimersByTime(2000);
    expect(flow.copied).toBe('idle');

    const failing = fakeApi({
      status: vi.fn(async () => ON),
      copy: vi.fn(async () => Promise.reject(new Error('denied'))),
    });
    const f2 = new LanCaptionsFlow(failing.api);
    await f2.init();
    await f2.copy();
    expect(f2.copied).toBe('fail');
    f2.dispose();
    flow.dispose();
  });

  it('没有地址时不复制', async () => {
    const { api } = fakeApi();
    const flow = new LanCaptionsFlow(api);
    await flow.init();
    await flow.copy();
    expect(api.copy).not.toHaveBeenCalled();
    flow.dispose();
  });
});
