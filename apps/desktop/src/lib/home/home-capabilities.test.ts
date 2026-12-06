// 票 55：设备状态「详情」的能力清单——四行状态、按档位的原因、风险句与就地强开。
// 只测首页真实组件 + 真实 HomeStore，替换 IPC 与体检结果。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import '@testing-library/jest-dom/vitest';
import type { CapabilityReportDto, CheckItem, TrayState } from '$lib/bindings';
import { checkItem, fakeSelfTest, result } from '$lib/selftest/testkit';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import trayIdle from '../../../../../tests/fixtures/quick/tray_state.idle.json';
import { SelfTestStore } from '$lib/selftest/store.svelte';
import HostHarness from './HomeHarness.test.svelte';
import { HomeStore } from './home.svelte';
import { fakeHome } from './testkit';

const tray = { ...(trayIdle as unknown as TrayState), ai_unconfigured: false, banner: null } as TrayState;

function report(tier: string | null): CapabilityReportDto {
  return {
    tier,
    tier_source: 'auto',
    reasons: [],
    measured: false,
    perf_defaults: null,
    chip: tier === 'C' ? 'intel' : 'apple_silicon',
    mem_gb: tier === 'C' ? 8 : 16,
    os: '15.1.1',
    headroom_gb: null,
    rerun_reason: null,
    measured_age_days: null,
  };
}

const granted: CheckItem[] = [
  checkItem('auth.microphone', { state: 'pass', reason: 'granted' }),
  checkItem('auth.system_audio', { state: 'pass', reason: 'granted' }),
];

async function mount(opts: {
  tier?: string | null;
  perf?: Record<string, unknown>;
  items?: CheckItem[] | null;
  capability?: CapabilityReportDto | null;
} = {}) {
  const q = fakeQuick({
    tray,
    config: { perf: opts.perf ?? { diarization: 'low', denoise: false } },
  });
  const controller = new QuickController(q.api, q.events);
  controller.state.applyTray(tray);
  const h = fakeHome({ capability: opts.capability === undefined ? report(opts.tier ?? 'B') : opts.capability });
  const home = new HomeStore(h.api, controller);
  home.applyTray(tray, 'idle');
  await home.attach();
  const k = fakeSelfTest({ last: result({ items: opts.items ?? granted }) });
  const selftest = new SelfTestStore(k.api);
  const detach = selftest.attach();
  const navigate = vi.fn();
  render(HostHarness, { controller, home, navigate, selftest, selfTestActions: k.actions });
  await waitFor(() => expect(selftest.loaded).toBe(true));
  await tick();
  return { q, h, home, navigate, detach };
}

afterEach(cleanup);

describe('四行能力清单（§4.8 固定顺序）', () => {
  it('顺序固定；已启用 / 已降级逐行正确，说话人区分的降级原因写出档位白话名', async () => {
    await mount({ tier: 'B' });
    const list = screen.getByTestId('capability-list');
    const ids = Array.from(list.querySelectorAll('li[data-state]')).map((el) => el.getAttribute('data-testid'));
    expect(ids).toEqual(['capability-diarization', 'capability-denoise', 'capability-screen_share', 'capability-permission']);
    expect(screen.getByTestId('capability-status-diarization')).toHaveTextContent('已降级');
    expect(screen.getByTestId('capability-status-denoise')).toHaveTextContent('已降级');
    expect(screen.getByTestId('capability-status-screen_share')).toHaveTextContent('已启用');
    expect(screen.getByTestId('capability-status-permission')).toHaveTextContent('已启用');
    expect(screen.getByTestId('capability-reason-diarization')).toHaveTextContent('够用');
    expect(screen.getByTestId('capability-reason-diarization')).toHaveTextContent('默认不开高精度');
    // 界面不出现内部档位字母（原因句只写「够用」这类白话档位名）
    expect(screen.getByTestId('capability-reason-diarization').textContent).not.toMatch(/\b[ABC]\b/);
  });

  it('Intel / 低配按「吃力」档说明，永不按「充裕」', async () => {
    await mount({ tier: 'C' });
    const reason = screen.getByTestId('capability-reason-diarization');
    expect(reason).toHaveTextContent('吃力');
    expect(reason).not.toHaveTextContent('充裕');
  });
});

describe('可强开项先给风险说明，确认后才写既有配置键', () => {
  it('降噪：点「开启」原地进入确认态；风险句只出现一次；确认前不写配置，确认后写 perf.denoise', async () => {
    const { q } = await mount({ tier: 'B' });
    await fireEvent.click(screen.getByTestId('capability-enable-denoise'));
    expect(screen.getByTestId('capability-confirm-denoise')).toBeTruthy();
    expect(screen.queryAllByText(/可能影响识别准确度/)).toHaveLength(1);
    expect(q.api.setConfig).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('capability-confirm-yes-denoise'));
    await waitFor(() => expect(q.api.setConfig).toHaveBeenCalledWith({ perf: { denoise: true } }));
  });

  it('说话人区分（高精度）：确认态同样不复制风险句；确认后写 perf.diarization=high', async () => {
    const { q } = await mount({ tier: 'B' });
    await fireEvent.click(screen.getByTestId('capability-enable-diarization'));
    expect(screen.queryAllByText(/占用更多 CPU，可能卡顿/)).toHaveLength(1);
    await fireEvent.click(screen.getByTestId('capability-confirm-yes-diarization'));
    await waitFor(() => expect(q.api.setConfig).toHaveBeenCalledWith({ perf: { diarization: 'high' } }));
  });

  it('屏幕共享检测与权限没有开启动作，只写不能手动开启', async () => {
    await mount({ tier: 'B' });
    expect(screen.queryByTestId('capability-enable-screen_share')).toBeNull();
    expect(screen.queryByTestId('capability-enable-permission')).toBeNull();
    expect(screen.getByTestId('capability-manual-screen_share')).toHaveTextContent('不能手动开启');
    expect(screen.getByTestId('capability-risk-screen_share')).toHaveTextContent('只能确认当前窗口的共享');
    expect(screen.getByTestId('capability-risk-screen_share')).toHaveTextContent('字幕可能被一起送出');
    expect(screen.getByTestId('capability-manual-permission')).toHaveTextContent('不能在这里开启');
  });
});

describe('读不到 ≠ 已降级（spec/ipc/05a:22）', () => {
  it('档位读不到：说话人区分写「无法确认」，不把未知说成已降级', async () => {
    await mount({ capability: null });
    const status = screen.getByTestId('capability-status-diarization');
    expect(status).toHaveTextContent('无法确认');
    expect(status).not.toHaveTextContent('已降级');
    expect(screen.getByTestId('capability-reason-diarization')).toHaveTextContent('还没测出');
    expect(screen.getByTestId('capability-diarization')).toHaveAttribute('data-state', 'unknown');
  });

  it('权限读不到：写「无法确认」，不编造缺哪一项', async () => {
    await mount({ tier: 'B', items: [checkItem('auth.microphone', { state: 'need_you', reason: 'not_determined' })] });
    const status = screen.getByTestId('capability-status-permission');
    expect(status).toHaveTextContent('无法确认');
    expect(status).not.toHaveTextContent('已降级');
    expect(screen.getByTestId('capability-reason-permission')).toHaveTextContent('读不到授权状态');
    expect(screen.getByTestId('capability-permission')).toHaveAttribute('data-state', 'unknown');
  });
});

describe('权限行读体检事实', () => {
  it('权限被拒 → 已降级并说明系统没允许', async () => {
    await mount({
      tier: 'B',
      items: [
        checkItem('auth.microphone', { state: 'fail', reason: 'denied' }),
        checkItem('auth.system_audio', { state: 'pass', reason: 'granted' }),
      ],
    });
    expect(screen.getByTestId('capability-status-permission')).toHaveTextContent('已降级');
    expect(screen.getByTestId('capability-reason-permission')).toHaveTextContent('系统还没允许');
  });
});
