// 票 06（2026-12-03）：一直说降级/失败/半句丢弃的停止原因必须如实可见，并给「重新开一直说」入口。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import zh from '$lib/i18n/zh-CN.json';
import type { QuickController } from '$lib/quick/controller.svelte';
import { liveStoppedStep, type LiveStoppedFeed } from './liveStopped';
import LiveStoppedNotice from './LiveStoppedNotice.svelte';

afterEach(cleanup);

function fakeController(mode: string) {
  const run = vi.fn(async () => null);
  const controller = {
    state: { tray: { speak_mode: mode } },
    run,
  } as unknown as QuickController;
  return { controller, run };
}

function fakeFeed() {
  let cb: ((state: string) => void) | null = null;
  const feed: LiveStoppedFeed = {
    listen: vi.fn(async (fn: (state: string) => void) => {
      cb = fn;
      return () => {};
    }),
  };
  const emit = (state: string) => cb?.(state);
  return { feed, emit };
}

async function mount(mode: string) {
  const { controller, run } = fakeController(mode);
  const { feed, emit } = fakeFeed();
  render(LiveStoppedNotice, { controller, feed });
  await waitFor(() => expect(feed.listen).toHaveBeenCalled());
  await tick();
  return { run, emit };
}

describe('liveStoppedStep', () => {
  it('live 清空；三种停止原因各自覆盖；vmic 引导等其它状态不改动', () => {
    expect(liveStoppedStep(null, 'fallback')).toBe('fallback');
    expect(liveStoppedStep('fallback', 'failed')).toBe('failed');
    expect(liveStoppedStep('failed', 'half_discarded')).toBe('half_discarded');
    expect(liveStoppedStep('fallback', 'live')).toBeNull();
    expect(liveStoppedStep('fallback', 'vmic_setup')).toBe('fallback');
  });
});

describe('字幕窗一直说停止原因', () => {
  it('降级：显示「翻译断了 · 原声 →」与「要用翻译就重新开一直说」，点按钮重开一直说', async () => {
    const { run, emit } = await mount('auto');
    emit('fallback');
    await tick();
    const row = screen.getByTestId('live-stopped');
    expect(row.textContent).toContain(zh['overlay.live_stopped.fallback']);
    expect(row.textContent).toContain(zh['overlay.live_stopped.fallback_hint']);
    await fireEvent.click(screen.getByTestId('live-stopped-reopen'));
    expect(run).toHaveBeenCalledWith('cmd.speak_mode.auto');
  });

  it('送出失败与半句丢弃各有如实文案；重开后（live）消失', async () => {
    const { emit } = await mount('auto');
    emit('failed');
    await tick();
    expect(screen.getByTestId('live-stopped').textContent).toContain(
      zh['overlay.live_stopped.failed'],
    );
    emit('half_discarded');
    await tick();
    expect(screen.getByTestId('live-stopped').textContent).toContain(
      zh['overlay.live_stopped.half'],
    );
    emit('live');
    await tick();
    expect(screen.queryByTestId('live-stopped')).toBeNull();
  });

  it('已切离一直说（mode=hold）不显示旧模式的停止原因', async () => {
    const { emit } = await mount('hold');
    emit('fallback');
    await tick();
    expect(screen.queryByTestId('live-stopped')).toBeNull();
  });
});
