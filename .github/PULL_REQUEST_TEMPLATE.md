## 意图

<!-- 这个 PR 解决什么问题？一句话说明。 -->

## 关联 Issue

<!-- 写 Fixes #123 / Refs #123；没有 Issue 时写「无 Issue：<至少 6 字的理由>」。 -->

## 改动内容

<!-- 主要改动点，按模块列。 -->

## 测试证据

<!-- 贴命令与结果摘要，例如 bash scripts/check.sh --full、cargo nextest run、pnpm -C apps/desktop test。
     界面或行为改动还要写真实启动走查：入口 → 操作 → 结果 → 失败 → 退出；截图不算走查。
     无法验证的项写「未验证：<项与原因>」。 -->

## 契约变更

<!-- 写「不涉及」，或列出受影响的 spec/ 路径；改了 spec/ 就必须在这里点名。
     有对应产品约束或裁定时写 C#/R#。 -->

## 安全与隐私

<!-- 一句话：是否涉及密钥/凭据、日志与诊断内容、音频与文本外发。 -->

## UI（仅当改了界面）

<!-- 改了 apps/desktop/src 下的 .svelte / .css 或 apps/desktop/src/windows/*/index.html 时必填：每个改动页面一张 GitHub 附件截图，
     写成 ![页面或组件名](https://github.com/user-attachments/assets/...)，并列出页面清单。
     同时逐页核对 spec/engineering.md §10 的审查方向（十个方向与判据均以 §10 为准），
     每页留 spec 行号与截图/测试证据。 -->

## 平台隔离

- [ ] 业务 crate 未引入平台 API、`cfg(target_os)` 或平台依赖
- [ ] 前端未做平台判断，只读取 `platform_caps`

## AI 辅助声明

<!-- 用了哪些 AI 工具、哪些部分由 AI 生成、你如何验证。没有则写「无」。 -->

## 检查清单

- [ ] 一个 PR 只做一件事
- [ ] 已阅读 `CONTRIBUTING.md`
- [ ] PR 正文已按「PR 正文常见错误」核对
- [ ] 已运行 `bash scripts/check.sh --full`
- [ ] 界面或行为改动已在真实启动里走查（入口 → 操作 → 结果 → 失败 → 退出）
- [ ] 文档已随行为变更同步更新
- [ ] 本 PR 新增/移动文档时已先改 `docs/manifest.json` 并取得 `docs-approved`（不涉及可勾「不涉及」）

<!-- 改动了门禁文件（规则是 scripts/pr-body-check.py 里的 GATE_PATTERNS）或删除/重命名测试时，
     删掉下一行的注释并写清原因。 -->
<!-- 测试变更：<放开了什么、为什么、由哪条测试补上> -->
