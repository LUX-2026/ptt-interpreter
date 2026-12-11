// 票 10：退出确认收敛到 Button 后，默认焦点与 Esc 取消不能回归（L3-08）。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import QuitConfirm from './QuitConfirm.svelte';
import { QuitFlow, type QuitApi } from './quit.svelte';

afterEach(cleanup);

const fakeApi = {
  request: vi.fn(),
  save: vi.fn(),
  now: vi.fn(),
  subtitleHasContent: vi.fn(),
} as unknown as QuitApi;

const shown = () => {
  const flow = new QuitFlow(fakeApi);
  flow.show({ action: 'confirm', reasons: ['record'], subtitle_notice: false });
  return flow;
};

describe('QuitConfirm 键盘与焦点', () => {
  it('确认态默认焦点落在「先留着」，不是「退出」', async () => {
    const flow = shown();
    render(QuitConfirm, { props: { flow } });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('quit-stay')));
  });

  it('Esc 取消退出并移除确认块；失败态默认焦点落在「重试」', async () => {
    const flow = shown();
    render(QuitConfirm, { props: { flow } });
    await fireEvent.keyDown(window, { key: 'Escape' });
    expect(flow.phase).toBe('idle');
    expect(screen.queryByTestId('quit-confirm')).toBeNull();
    cleanup();

    const failed = shown();
    failed.phase = 'failed';
    render(QuitConfirm, { props: { flow: failed } });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('quit-retry')));
  });
});
