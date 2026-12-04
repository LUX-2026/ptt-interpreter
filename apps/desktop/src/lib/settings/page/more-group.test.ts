// 票 23：「更多」组新增「朗读」小节，收拢语速 / 追赶倍率 / 跳过旧句三个键。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import MoreGroup from './MoreGroup.svelte';
import type { ConfigView } from '../types';

afterEach(cleanup);

const cfg = (voice: Record<string, unknown> = {}): ConfigView => ({
  voice: { speed: 1, catchup: { max_rate: 1.3, skip_to_latest: true }, ...voice },
  perf: { asr_share: 'auto', idle_unload_min: 10 },
  devices: { virtual_mic: '' },
});

const devicesService = { devices: vi.fn(async () => null) };

const mount = (
  view: ConfigView,
  virtualMicStatus: () => Promise<{ installed: boolean; display_name: string; steps: string[]; needs_admin: boolean }> = async () => ({
    installed: false,
    display_name: 'BlackHole 2ch',
    steps: [],
    needs_admin: false,
  }),
) => {
  const patch = vi.fn(async () => undefined);
  render(MoreGroup, { props: { view, ready: true, patch, devicesService, virtualMicStatus } });
  return { patch };
};

describe('票 08：同传箱麦克风以真实探测为准', () => {
  const micCfg = (): ConfigView => ({ ...cfg(), devices: { virtual_mic: 'BlackHole 2ch' } });

  it('配置默认值是 BlackHole 2ch，但探测未装 → 显示未装与安装入口，不显示已安装', async () => {
    mount(micCfg());
    await waitFor(() => expect(screen.getByTestId('set-more-mic-missing')).toBeInTheDocument());
    expect(screen.getByTestId('set-more-mic-install')).toBeInTheDocument();
    expect(screen.queryByTestId('set-more-mic-select')).toBeNull();
  });

  it('探测到已安装才显示设备选择', async () => {
    mount(micCfg(), async () => ({
      installed: true,
      display_name: 'BlackHole 2ch',
      steps: [],
      needs_admin: false,
    }));
    await waitFor(() => expect(screen.getByTestId('set-more-mic-select')).toBeInTheDocument());
    expect(screen.queryByTestId('set-more-mic-install')).toBeNull();
  });

  it('探测失败 → 写「无法确认」并可重试，不冒充已安装/未安装', async () => {
    let calls = 0;
    mount(micCfg(), async () => {
      calls += 1;
      if (calls === 1) throw new Error('ipc failed');
      return { installed: true, display_name: 'BlackHole 2ch', steps: [], needs_admin: false };
    });
    await waitFor(() => expect(screen.getByTestId('set-more-mic-unknown')).toHaveTextContent('无法确认'));
    await fireEvent.click(screen.getByTestId('set-more-mic-recheck'));
    await waitFor(() => expect(screen.getByTestId('set-more-mic-select')).toBeInTheDocument());
  });
});

// P1-4（主窗口 §4.8）：省内存模式 / 空闲时释放只在开始会议时快照，行内标「下一场会议生效」；
// 会中改设置不换识别槽（后端会话快照见 e2e_mid_session_perf_change_does_not_switch_asr_slot）。
describe('P1-4：性能两键标注下一场会议生效', () => {
  it('性能行 applies=session 并声明两键 path', () => {
    mount(cfg());
    const row = screen.getByTestId('set-more-perf');
    expect(row).toHaveAttribute('data-setting-path', 'perf.asr_share,perf.idle_unload_min');
    expect(screen.getByTestId('applies-set-more-perf')).toHaveTextContent('下一场会议生效');
  });
});

describe('票 23：更多 · 朗读小节', () => {
  it('语速滑块：松手按两位小数写 voice.speed', async () => {
    const { patch } = mount(cfg({ speed: 1 }));
    const section = screen.getByTestId('set-more-readaloud');
    expect(section).toHaveTextContent('朗读');
    const row = within(section).getByTestId('set-voice-speed');
    expect(row).toHaveTextContent('语速');
    expect(row).toHaveTextContent('0.8–1.3 倍。');
    expect(row).toHaveTextContent('1.00×');
    const thumb = within(row).getByRole('slider');
    await fireEvent.keyDown(thumb, { key: 'ArrowRight' });
    await waitFor(() => expect(patch).toHaveBeenCalledWith('voice.speed', 1.05, 'set-voice-speed'));
  });

  it('追赶倍率：合法值失焦写 voice.catchup.max_rate', async () => {
    const { patch } = mount(cfg());
    const row = screen.getByTestId('set-voice-catchup-rate');
    expect(row).toHaveTextContent('跟不上时最快加速到几倍');
    expect(row).toHaveTextContent('1.0–1.5 倍。');
    const input = screen.getByTestId('set-voice-catchup-rate-input') as HTMLInputElement;
    expect(input.value).toBe('1.3');
    await fireEvent.input(input, { target: { value: '1.4' } });
    await fireEvent.blur(input);
    await waitFor(() => expect(patch).toHaveBeenCalledWith('voice.catchup.max_rate', 1.4, 'set-voice-catchup-rate'));
  });

  it('追赶倍率越界：就地写范围，不写配置', async () => {
    const { patch } = mount(cfg());
    const input = screen.getByTestId('set-voice-catchup-rate-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: '1.8' } });
    await fireEvent.blur(input);
    expect(screen.getByTestId('set-voice-catchup-rate-input-error')).toHaveTextContent('1');
    expect(patch).not.toHaveBeenCalled();
  });

  it('跳过旧句是朗读小节里的第三个键，写 voice.catchup.skip_to_latest', async () => {
    const { patch } = mount(cfg());
    const section = screen.getByTestId('set-more-readaloud');
    const row = within(section).getByTestId('set-more-skip-old');
    expect(row).toHaveTextContent('跳过旧句');
    await fireEvent.click(within(row).getByTestId('set-more-skip-old-switch'));
    expect(patch).toHaveBeenCalledWith('voice.catchup.skip_to_latest', false, 'set-more-skip-old');
  });
});
