# e2e（Playwright）

Playwright 冒烟测试。`smoke.spec.ts` 标 @smoke，Tauri IPC 在页面内 mock，对 vite dev server 运行。

运行：先 `pnpm -C apps/desktop add -D @playwright/test`（尚未加入依赖），再 `pnpm -C apps/desktop exec playwright test --grep @smoke`。
