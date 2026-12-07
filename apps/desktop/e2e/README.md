# 前端冒烟（Playwright）

`smoke.spec.ts` 标 @smoke，Tauri IPC 在页面内 mock，对 vite dev server 运行；CI 的 `ui-smoke` 作业在前端路径变化时跑同一套用例，失败即阻断合并。
`@playwright/test` 固定在 `apps/desktop/package.json`，装包后先 `pnpm -C apps/desktop exec playwright install chromium`。
运行：`pnpm -C apps/desktop exec playwright test --grep @smoke`。
它只验证界面渲染与 mock 的 IPC 边界，**不是 e2e 证据，也不满足发布门禁**；真实设备上的 e2e 见 [tests/e2e/README.md](../../../tests/e2e/README.md)。
