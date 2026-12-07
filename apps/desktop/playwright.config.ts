// Playwright 冒烟配置：对 vite dev server 跑，Tauri IPC 在页面内 mock（见 e2e/smoke.spec.ts）。
// 依赖 @playwright/test（package.json 固定版本）；CI 由 .github/workflows/ci.yml 的 ui-smoke 作业运行。
import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: './e2e',
  // 用例彼此独立（各自 mock、各自页面），允许按文件内并行，worker 上限才有意义。
  fullyParallel: true,
  timeout: 30_000,
  // 有上限的重试与并发：冒烟偶然失败重跑一次即止，CI 上最多两个 worker，本地默认。
  retries: process.env.CI ? 1 : 0,
  workers: process.env.CI ? 2 : undefined,
  reporter: process.env.CI ? [['list'], ['html', { open: 'never' }]] : 'list',
  use: {
    baseURL: 'http://localhost:1420',
    // 失败保留 trace，CI 与本地都能按 play 复现；成功的运行不写 trace。
    trace: 'retain-on-failure',
  },
  webServer: {
    command: 'pnpm dev',
    url: 'http://localhost:1420/src/windows/main/index.html',
    reuseExistingServer: !process.env.CI,
    timeout: 60_000,
  },
});
