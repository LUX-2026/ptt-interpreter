// 票 23：自我监听（speak.self_monitor）与发言直通（speak.passthrough）进「说话方式」组。
// 自我监听按后端给出的实际落地值显示：外放/没有耳机输出/读不到设备时置灰并就地写原因，不冒充「已开」。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import SpeakGroup from './SpeakGroup.svelte';
import type { AutoDevices } from '../perf/types';
import type { ConfigView } from '../types';

afterEach(cleanup);

const cfg = (speak: Record<string, unknown> = {}): ConfigView => ({
  speak: { mode: 'off', confirm: true, auto_send_guard: true, ...speak },
  hotkeys: { hold: 'Ctrl+Alt+Return', auto_open_run: false },
});

function devicesService(result: AutoDevices | null) {
  return { devices: vi.fn(async () => result) };
}

const headphone = (): AutoDevices => ({
  outputs: [{ id: 'out-1', uid: 'uid-1', name: 'AirPods' }],
  autoSelected: { id: 'out-1', uid: 'uid-1', name: 'AirPods' },
  rejected: [],
  selfMonitor: { allowed: true, reason: null },
});

const mount = (view: ConfigView, devices: ReturnType<typeof devicesService>) => {
  const patch = vi.fn(async () => undefined);
  render(SpeakGroup, { props: { view, ready: true, patch, devicesService: devices } });
  return { patch };
};

describe('票 23：自我监听进「说话方式」', () => {
  it('接耳机时：显示后果说明，开关写 speak.self_monitor', async () => {
    const { patch } = mount(cfg({ self_monitor: true }), devicesService(headphone()));
    const row = screen.getByTestId('set-speak-self-monitor');
    expect(row).toHaveTextContent('听到自己的译音');
    expect(row).toHaveTextContent('说话时在耳机里同步听到自己被翻译的声音。');
    const sw = screen.getByTestId('set-speak-self-monitor-switch');
    await waitFor(() => expect(sw).not.toBeDisabled());
    expect(sw).toHaveAttribute('aria-checked', 'true');
    await fireEvent.click(sw);
    expect(patch).toHaveBeenCalledWith('speak.self_monitor', false, 'set-speak-self-monitor');
  });

  it('外放时：置灰、显示外放原因，不显示「已开」', async () => {
    const blocked: AutoDevices = {
      ...headphone(),
      autoSelected: { id: 'spk', uid: 'spk', name: 'MacBook 扬声器' },
      selfMonitor: { allowed: false, reason: 'output_speaker' },
    };
    mount(cfg({ self_monitor: true }), devicesService(blocked));
    const sw = screen.getByTestId('set-speak-self-monitor-switch');
    await waitFor(() => expect(screen.getByTestId('set-speak-self-monitor-note')).toHaveTextContent('外放时不能开'));
    expect(sw).toBeDisabled();
    expect(sw).toHaveAttribute('aria-checked', 'false');
  });

  it('读不到设备：给独立原因，不冒充「接上耳机就能开」', async () => {
    mount(cfg({ self_monitor: true }), devicesService(null));
    const note = await screen.findByTestId('set-speak-self-monitor-note');
    expect(note).toHaveTextContent('暂时读不到设备');
    expect(note).not.toHaveTextContent('接上耳机就能开');
    expect(screen.getByTestId('set-speak-self-monitor-switch')).toBeDisabled();
  });
});

describe('票 23：发言直通进「说话方式」', () => {
  it('三态下拉读写 speak.passthrough，并给一句后果说明', async () => {
    const { patch } = mount(cfg({ passthrough: 'auto' }), devicesService(headphone()));
    const row = screen.getByTestId('set-speak-passthrough');
    expect(row).toHaveTextContent('原声送出');
    expect(row).toHaveTextContent('不按发言键时原声也送出；开着时麦克风常开。');
    const select = screen.getByTestId('set-speak-passthrough-select') as HTMLSelectElement;
    expect(select.value).toBe('auto');
    expect(Array.from(select.options).map((o) => o.textContent)).toEqual(['自动送出原声', '始终开', '关']);
    await fireEvent.change(select, { target: { value: 'off' } });
    expect(patch).toHaveBeenCalledWith('speak.passthrough', 'off', 'set-speak-passthrough');
  });

  it('配置缺省按 auto 显示（与后端默认一致）', () => {
    mount({ speak: { mode: 'off' } }, devicesService(headphone()));
    const select = screen.getByTestId('set-speak-passthrough-select') as HTMLSelectElement;
    expect(select.value).toBe('auto');
  });
});
