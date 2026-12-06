## 意图

<!-- 这个 PR 解决什么问题？一句话说明。 -->

## 关联 Issue

<!-- 例如 Fixes #123；没有 Issue 时说明背景。 -->

## 改动内容

<!-- 主要改动点，按模块列。 -->

## 测试证据

<!-- 贴命令与结果摘要，例如 cargo nextest run、pnpm -C apps/desktop test、bash scripts/check.sh。 -->

## 契约变更

- [ ] 本 PR 不涉及 `spec/` 契约
- [ ] 本 PR 涉及契约，已先改 `spec/`，并在同一次提交中包含代码与生成物

<!-- 涉及 IPC / config key / 错误码 / 状态机时，请写明变更点并确认已运行 check-contracts.sh 与 check-contract-drift.sh。 -->

## 平台隔离

- [ ] 业务 crate 未引入平台 API、`cfg(target_os)` 或平台依赖
- [ ] 前端未做平台判断，只读取 `platform_caps`

## 安全与隐私

- [ ] 未提交密钥、凭据、模型、音频、安装包或个人信息
- [ ] 日志与诊断输出未包含识别/翻译原文、会议内容或密钥

## UI（如适用）

- [ ] 已按 `docs/design/DESIGN.md` 与 `docs/design/令牌.md` 实现，组件内无裸色值
- [ ] 已在 PR 中附上改动前后截图（确认不含个人信息）
- [ ] 已按 `.claude/skills/ui-review/` 逐页过七个审查方向，每页留 spec 行号与截图/测试证据（缺证据视为未审）
- [ ] 每个按钮的副作用（写入的配置键/一次性标记）与写入时机已列出并核对

## AI 辅助声明

<!-- 是否使用 AI 工具辅助？用了哪些工具、哪些部分由 AI 生成、你如何验证。没有则写「无」。 -->

## 检查清单

- [ ] 一个 PR 只做一件事
- [ ] 已阅读 `CONTRIBUTING.md`
- [ ] 已运行相关测试与提交前检查
- [ ] 文档已随行为变更同步更新
- [ ] 本 PR 新增/移动文档时已先改 `docs/manifest.json` 并取得 `docs-approved`（不涉及可勾「不涉及」）
