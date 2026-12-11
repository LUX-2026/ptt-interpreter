# 前端目录（Svelte 5 + Vite 多入口），结构见 spec/engineering.md §3

- `windows/{main,overlay,panel,wizard,close-hint}/`：每个窗口一个入口（index.html + main.ts），在 vite.config.ts 的 rollupOptions.input 登记；窗口行为见 `spec/engineering.md`。
- `lib/`：窗口无关的代码（stores、utils、bindings），不得依赖 windows/。
- `lib/bindings.ts` 由 tauri-specta 生成（`scripts/gen-bindings.sh`，`--check` 校验无漂移），禁止手改。
- `windows/<main|overlay|panel|wizard|close-hint>/`：五个窗口入口 + 根组件；各窗口的创建、隐藏（保留 WebView 与状态）和销毁生命周期以 `src-tauri/src/windows.rs` 为准，不在此复述。确认窗已退役，`speak.confirm` 的确认面板在 overlay 内呈现。
- e2e（Playwright）见 `apps/desktop/e2e/`（@smoke，页面内 mock Tauri IPC）。
