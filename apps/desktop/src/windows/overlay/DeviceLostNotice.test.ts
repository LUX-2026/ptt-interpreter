// 真实装配链：bindings 的 `device_changed` 事件 → 组件状态 → 字幕窗文案/出口。
// 用真实的 `tauriDeviceChangedFeed`（经 `$lib/bindings`）与真实组件；只把 Tauri 底层的 listen/invoke 换成可触发的替身。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { DeviceChangedData } from '$lib/bindings';

const h = vi.hoisted(() => {
  type Cb = (e: unknown) => void;
  const listeners = new Map<string, Set<Cb>>();
  const invoke = vi.fn(async () => null);
  return { listeners, invoke };
});

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, cb: (e: unknown) => void) => {
    let set = h.listeners.get(name);
    if (!set) {
      set = new Set();
      h.listeners.set(name, set);
    }
    set.add(cb);
    return () => set?.delete(cb);
  }),
  emit: vi.fn(),
  once: vi.fn(),
  emitTo: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: h.invoke }));

import DeviceLostNotice from './DeviceLostNotice.svelte';

const data = (over: Partial<DeviceChangedData> = {}): DeviceChangedData => ({
  added: [],
  removed: [],
  default_in: null,
  default_out: null,
  ...over,
});

function emitDevice(dataIn: DeviceChangedData): void {
  const payload = { seq: 1, chain: 'listen', gen: 0, ts: 0, type: 'device_changed', data: dataIn };
  for (const cb of h.listeners.get('device_changed') ?? []) cb({ event: 'device_changed', id: '1', payload });
}

async function mountWithBaseline(): Promise<void> {
  render(DeviceLostNotice);
  await waitFor(() => expect(h.listeners.get('device_changed')?.size ?? 0).toBeGreaterThan(0));
  emitDevice(data({ default_in: 'mic-a' }));
  await tick();
}

beforeEach(() => {
  h.listeners.clear();
  h.invoke.mockClear();
});
afterEach(cleanup);

describe('字幕窗设备丢失提示（device_changed → UI）', () => {
  it('会中拔掉正在用的麦克风：固定区上方出现「麦克风断了」+「去设置」', async () => {
    await mountWithBaseline();
    expect(screen.queryByTestId('device-lost')).toBeNull();

    emitDevice(data({ removed: ['mic-a'], default_in: null }));
    await tick();
    expect(screen.getByTestId('device-lost')).toHaveTextContent('麦克风断了');
    const btn = screen.getByTestId('device-lost-settings');
    expect(btn).toHaveTextContent('去设置');

    await fireEvent.click(btn);
    await tick();
    expect(h.invoke).toHaveBeenCalledWith('perms_open_settings', { kind: 'sound_input' });
    expect(screen.queryByTestId('device-lost')).toBeNull();
  });

  it('设备插回 / 改选可用设备后提示消失', async () => {
    await mountWithBaseline();
    emitDevice(data({ removed: ['mic-a'], default_in: null }));
    await tick();
    expect(screen.getByTestId('device-lost')).toBeInTheDocument();

    emitDevice(data({ added: ['mic-a'], default_in: 'mic-a' }));
    await tick();
    expect(screen.queryByTestId('device-lost')).toBeNull();
  });

  it('输出设备变化不打扰：默认输入没变就不出现提示', async () => {
    await mountWithBaseline();
    emitDevice(data({ removed: ['spk-a'], default_in: 'mic-a' }));
    await tick();
    expect(screen.queryByTestId('device-lost')).toBeNull();
  });
});
