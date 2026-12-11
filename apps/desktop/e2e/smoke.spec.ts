import { expect, test, type Page } from '@playwright/test';

// 页面内 mock Tauri IPC：不依赖真实 Tauri 运行时。
async function mockTauri(page: Page) {
  await page.addInitScript(() => {
    const w = window as unknown as Record<string, unknown>;
    let cb = 1;
    w.__TAURI_INTERNALS__ = {
      // getCurrentWindow() reads this synchronously; without it every window API call throws.
      metadata: {
        currentWindow: { label: 'main' },
        currentWebview: { windowLabel: 'main', label: 'main' },
      },
      transformCallback: () => cb++,
      unregisterCallback: () => {},
      invoke: async (cmd: string) => {
        if (cmd === 'get_snapshot')
          return { api_version: 1, state: { listen: 'idle', speak: 'idle' }, seq: 0, session_id: null };
        if (cmd === 'get_platform_caps') return { needs_virtual_mic_driver: true };
        if (cmd === 'plugin:event|listen') return 1;
        if (cmd === 'plugin:event|unlisten') return null;
        return null;
      },
    };
    w.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  });
}

test.describe('@smoke 四窗口', () => {
  test('主窗口：导航与内容区', async ({ page }) => {
    await mockTauri(page);
    await page.goto('/src/windows/main/index.html');
    await expect(page.getByRole('navigation', { name: '主导航' })).toBeVisible();
    await expect(page.getByTestId('main-content')).toBeVisible();
  });

  test('快捷面板：固定结构', async ({ page }) => {
    await mockTauri(page);
    await page.goto('/src/windows/panel/index.html');
    await expect(page.getByTestId('panel-shell')).toBeVisible();
  });

  test('向导窗口：步骤进度', async ({ page }) => {
    await mockTauri(page);
    await page.goto('/src/windows/wizard/index.html');
    await expect(page.getByTestId('wizard-root')).toHaveAttribute('data-step', '1');
    await expect(page.getByTestId('wizard-progress')).toContainText('第 1 步，共 4 步');
  });

  test('字幕窗口：读屏播报区', async ({ page }) => {
    await mockTauri(page);
    await page.goto('/src/windows/overlay/index.html');
    await expect(page.getByTestId('overlay-shell')).toBeVisible();
    await expect(page.getByTestId('subtitle-live')).toHaveAttribute('aria-live', 'polite');
  });
});
