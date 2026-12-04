import { expect, test, type Page } from '@playwright/test';

// 页面内 mock Tauri IPC：不依赖真实 Tauri 运行时。
async function mockTauri(page: Page) {
  await page.addInitScript(() => {
    const w = window as unknown as Record<string, unknown>;
    let cb = 1;
    w.__TAURI_INTERNALS__ = {
      transformCallback: () => cb++,
      unregisterCallback: () => {},
      invoke: async (cmd: string) => {
        if (cmd === 'get_snapshot')
          return { api_version: 1, state: { listen: 'idle', speak: 'idle' }, seq: 0, session_id: null };
        if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
        if (cmd === 'plugin:event|listen') return 1;
        if (cmd === 'plugin:event|unlisten') return null;
        if (cmd === 'session_start')
          throw { code: 'E_INTERNAL', user_message: 'x', buttons: [], retryable: false, detail: 'not_ready:session_start' };
        return null;
      },
    };
    w.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  });
}

test.describe('@smoke 四窗口', () => {
  test('主窗口：导航与未就绪提示', async ({ page }) => {
    await mockTauri(page);
    await page.goto('/src/windows/main/index.html');
    await expect(page.getByRole('navigation', { name: '主导航' })).toBeVisible();
    await page.getByRole('button', { name: '开始会议' }).click();
    await expect(page.getByRole('alert')).toContainText('还没准备好');
  });

  test('确认窗口：空态', async ({ page }) => {
    await mockTauri(page);
    await page.goto('/src/windows/confirm/index.html');
    await expect(page.getByTestId('confirm-empty')).toBeVisible();
  });

  test('向导窗口：6 步', async ({ page }) => {
    await mockTauri(page);
    await page.goto('/src/windows/wizard/index.html');
    await expect(page.getByRole('progressbar')).toHaveAttribute('aria-valuemax', '6');
  });

  test('字幕窗口：字幕区', async ({ page }) => {
    await mockTauri(page);
    await page.goto('/src/windows/overlay/index.html');
    await expect(page.getByTestId('subtitles')).toHaveAttribute('aria-live', 'polite');
  });
});
