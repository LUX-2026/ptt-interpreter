// 听不到声音的分类提示（主窗口版）：一句白话 + 按钮实际走统一动作（重新检测）。
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import { QuickController } from './controller.svelte';
import { fakeQuick } from './testkit';
import HealthNotice from './HealthNotice.svelte';
import type { TrayState } from './types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';

afterEach(cleanup);

describe('HealthNotice', () => {
  it('asr_down：显示分类提示，按钮走 quick_run 重新检测', async () => {
    const f = fakeQuick();
    const c = new QuickController(f.api, f.events, { navigate: () => {} });
    c.state.applyTray({ ...(trayMeeting as unknown as TrayState), health: 'asr_down' } as TrayState);
    render(HealthNotice, { controller: c });
    expect(screen.getByTestId('health-notice').getAttribute('data-kind')).toBe('asr_down');
    await fireEvent.click(screen.getAllByTestId('health-action')[0]!);
    await waitFor(() => expect(f.api.quickRun).toHaveBeenCalledWith('cmd.listen.recheck', undefined));
  });
});
