// 票 27：崩溃恢复行 + 退出四路同义 + 退出/关运行「字幕不会保存」告知。
// 真实 HomePage + HomeStore + QuitFlow，只替换 IPC。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import '@testing-library/jest-dom/vitest';
import type { TrayState } from '$lib/bindings';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import trayIdle from '../../../../../tests/fixtures/quick/tray_state.idle.json';
import HostHarness from './HomeHarness.test.svelte';
import { HomeStore } from './home.svelte';
import { fakeHome } from './testkit';
import {
  QuitFlow,
  quitDestinationKeys,
  quitQuestionKey,
  type QuitApi,
} from '$lib/quit/quit.svelte';

const tray = (over: Record<string, unknown> = {}): TrayState =>
  ({ ...(trayIdle as unknown as TrayState), ai_unconfigured: false, banner: null, speak_mode: 'off', ...over }) as TrayState;

const BASE_CONFIG: Record<string, unknown> = {
  run: { enabled: true },
  subtitle: { enabled: false },
  listen: { enabled: false, voice: false },
  llm: { tasks: { minutes: { enabled: false } } },
  devices: { mic: null, tts_out: null },
  lang: { mine: 'zh', peer: 'en' },
  voice: { fixed_voice: 'default' },
};

const RECOVERY = { count: 12, at: 1_760_000_000_000, session_id: 42, run_restored: true };

async function setup(
  opts: {
    recovery?: import('$lib/bindings').RecoveryAbnormalDto | null;
    subtitleContent?: boolean;
    recordState?: import('$lib/bindings').RecordStateDto | null;
    config?: Record<string, unknown>;
  } = {},
) {
  const t0 = tray();
  const q = fakeQuick({ tray: t0, config: opts.config ?? structuredClone(BASE_CONFIG) });
  const controller = new QuickController(q.api, q.events);
  const h = fakeHome({
    devices: null,
    recordState: opts.recordState ?? null,
    recovery: opts.recovery ?? null,
    subtitleContent: opts.subtitleContent ?? false,
  });
  const home = new HomeStore(h.api, controller);
  const navigate = vi.fn();
  controller.state.applyTray(t0);
  home.applyTray(t0, 'idle');
  const detach = await home.attach();
  render(HostHarness, { controller, home, navigate, aiConfigured: true });
  await tick();
  return { q, h, controller, home, navigate, detach };
}

beforeEach(() => vi.useRealTimers());
afterEach(cleanup);

describe('崩溃恢复行（WD-5 / GC-2）', () => {
  it('有摘要时显示「已保存 N 句」，点进入该场并只提示一次', async () => {
    const s = await setup({ recovery: RECOVERY });
    await waitFor(() => expect(screen.getByTestId('home-recovery')).toBeInTheDocument());
    expect(screen.getByTestId('home-recovery-text')).toHaveTextContent('上次记录异常中断，已保存 12 句');
    expect(screen.queryByTestId('home-recovery-run-off')).toBeNull();
    await fireEvent.click(screen.getByTestId('home-recovery-open'));
    await waitFor(() => expect(s.navigate).toHaveBeenCalledWith('hist?session=42'));
    expect(s.h.api.recoveryAbnormalDismiss).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId('home-recovery')).toBeNull();
    s.detach();
  });

  it('场次已被丢弃（session_id 为空）→ 只陈述事实，不显示「查看这一场」', async () => {
    const s = await setup({ recovery: { ...RECOVERY, session_id: null } });
    await waitFor(() => expect(screen.getByTestId('home-recovery')).toBeInTheDocument());
    expect(screen.getByTestId('home-recovery-text')).toHaveTextContent('上次记录异常中断，已保存 12 句');
    expect(screen.queryByTestId('home-recovery-open')).toBeNull();
    expect(screen.queryByText('查看这一场')).toBeNull();
    s.detach();
  });

  it('崩溃前未在记录 → 运行保持关闭，恢复行写明原因（GC-2）', async () => {
    const s = await setup({
      recovery: { ...RECOVERY, run_restored: false },
      config: { ...structuredClone(BASE_CONFIG), run: { enabled: false } },
    });
    await waitFor(() => expect(screen.getByTestId('home-recovery')).toBeInTheDocument());
    expect(screen.getByTestId('home-recovery-run-off')).toHaveTextContent('上次中断时没有在记录，运行保持关闭');
    s.detach();
  });

  it('崩溃前在记录 → 恢复运行，恢复行不写“保持关闭”', async () => {
    const s = await setup({
      recovery: RECOVERY,
      config: { ...structuredClone(BASE_CONFIG), run: { enabled: true } },
    });
    await waitFor(() => expect(screen.getByTestId('home-recovery')).toBeInTheDocument());
    expect(screen.queryByTestId('home-recovery-run-off')).toBeNull();
    s.detach();
  });

  it('没有摘要时不出现恢复行', async () => {
    const s = await setup();
    await waitFor(() => expect(s.h.api.recoveryAbnormalGet).toHaveBeenCalled());
    expect(screen.queryByTestId('home-recovery')).toBeNull();
    s.detach();
  });
});

describe('关运行的字幕告知（WB-1）', () => {
  it('有字幕且未记录 → 先问一句，取消则运行不变', async () => {
    const s = await setup({ subtitleContent: true, recordState: { on: false, since_ms: null, count: 0 } });
    await fireEvent.click(screen.getByTestId('run-switch'));
    await waitFor(() => expect(screen.getByTestId('run-off-confirm')).toBeInTheDocument());
    expect(screen.getByTestId('run-off-subtitle')).toHaveTextContent('这次的字幕不会保存');
    await fireEvent.click(screen.getByTestId('run-off-cancel'));
    expect(screen.queryByTestId('run-off-confirm')).toBeNull();
    expect(s.q.api.setConfig).not.toHaveBeenCalled();
    s.detach();
  });

  it('确认关运行 → 真的关；没有字幕内容时不多问', async () => {
    const a = await setup({ subtitleContent: true, recordState: { on: false, since_ms: null, count: 0 } });
    await fireEvent.click(screen.getByTestId('run-switch'));
    await waitFor(() => expect(screen.getByTestId('run-off-confirm')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('run-off-confirm-off'));
    expect(screen.queryByTestId('run-off-confirm')).toBeNull();
    await waitFor(() => expect(a.q.api.setConfig).toHaveBeenCalled());
    expect(a.q.api.setConfig.mock.calls.at(-1)?.[0]).toEqual({ run: { enabled: false } });
    a.detach();
    cleanup();

    const b = await setup({ subtitleContent: false });
    await fireEvent.click(screen.getByTestId('run-switch'));
    await waitFor(() => expect(b.h.api.unsavedSubtitleHasContent).toHaveBeenCalled());
    expect(screen.queryByTestId('run-off-confirm')).toBeNull();
    b.detach();
  });
});

describe('退出四路同义（P-03 / P-04）', () => {
  const fakeQuit = (over: Partial<QuitApi> = {}) => {
    const api: QuitApi = {
      request: vi.fn(async () => ({ action: 'quit', reasons: [], subtitle_notice: false })),
      save: vi.fn(async () => ({ state: 'done', error: null })),
      now: vi.fn(async () => {}),
      subtitleHasContent: vi.fn(async () => false),
      ...over,
    };
    return api;
  };

  it('确认问题与数据去向按原因取（记录 > 一直说 > 按住说话）', () => {
    expect(quitQuestionKey([])).toBe('quit.question.other');
    expect(quitQuestionKey(['record'])).toBe('quit.question.record');
    expect(quitQuestionKey(['speak_auto'])).toBe('quit.question.auto');
    expect(quitQuestionKey(['record', 'speak_auto'])).toBe('quit.question.record_auto');
    expect(quitQuestionKey(['speak_hold'])).toBe('quit.question.hold');
    expect(quitDestinationKeys(['record'])).toEqual(['quit.dest.record']);
    expect(quitDestinationKeys(['record', 'speak_auto'])).toEqual(['quit.dest.record', 'quit.dest.speak']);
    expect(quitDestinationKeys(['speak_hold'])).toEqual(['quit.dest.speak']);
  });

  it('空闲 → 直接退出；有事 → 只调一次后端判定并进入同一份确认', async () => {
    const idleApi = fakeQuit();
    const idle = new QuitFlow(idleApi);
    await idle.request();
    expect(idleApi.request).toHaveBeenCalledTimes(1);
    expect(idleApi.now).toHaveBeenCalledTimes(1);
    expect(idle.open).toBe(false);

    const busyApi = fakeQuit({
      request: vi.fn(async () => ({ action: 'confirm', reasons: ['record'], subtitle_notice: false })),
    });
    const busy = new QuitFlow(busyApi);
    await busy.request();
    expect(busyApi.request).toHaveBeenCalledTimes(1);
    expect(busyApi.now).not.toHaveBeenCalled();
    expect(busy.open).toBe(true);
    expect(busy.phase).toBe('confirm');
    busy.cancel();
    expect(busy.open).toBe(false);
  });

  it('保存失败 → 就地失败态；同一 op_id 重试成功后才退出（D8 / WD-7）', async () => {
    const error = { code: 'E_DB', user_message: '没保存上', buttons: [], retryable: true, detail: null };
    let saved = 0;
    const save = vi.fn(async (opId: number) => {
      saved += 1;
      expect(opId).toBeGreaterThan(0);
      return saved === 1 ? { state: 'failed', error } : { state: 'done', error: null };
    });
    const api = fakeQuit({
      request: vi.fn(async () => ({ action: 'confirm', reasons: ['record'], subtitle_notice: false })),
      save,
    });
    const flow = new QuitFlow(api);
    await flow.request();
    await flow.confirm();
    expect(flow.phase).toBe('failed');
    expect(flow.error?.code).toBe('E_DB');
    expect(api.now).not.toHaveBeenCalled();
    await flow.retry();
    expect(save).toHaveBeenCalledTimes(2);
    expect(save.mock.calls[0]?.[0]).toBe(save.mock.calls[1]?.[0]);
    expect(api.now).toHaveBeenCalledTimes(1);
  });

  it('字幕告知只在判定给出 subtitle_notice 时出现（WB-1 的事实由后端提供）', async () => {
    const api = fakeQuit({
      request: vi.fn(async () => ({ action: 'confirm', reasons: [], subtitle_notice: true })),
    });
    const flow = new QuitFlow(api);
    await flow.request();
    expect(flow.decision?.subtitle_notice).toBe(true);

    const quiet = fakeQuit({
      request: vi.fn(async () => ({ action: 'confirm', reasons: ['record'], subtitle_notice: false })),
    });
    const f2 = new QuitFlow(quiet);
    await f2.request();
    expect(f2.decision?.subtitle_notice).toBe(false);
  });
});
