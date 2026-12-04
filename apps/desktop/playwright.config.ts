// Playwright 冒烟配置：对 vite dev server 跑，Tauri IPC 在页面内 mock（见 e2e/smoke.spec.ts）。
// 依赖 @playwright/test（尚未加入 package.json，见 e2e/README.md）。
import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: './e2e',
  timeout: 30_000,
  use: { baseURL: 'http://localhost:1420' },
  webServer: {
    command: 'pnpm dev',
    url: 'http://localhost:1420/src/windows/main/index.html',
    reuseExistingServer: true,
    timeout: 60_000,
  },
});
