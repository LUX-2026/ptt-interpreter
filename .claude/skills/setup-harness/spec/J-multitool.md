# 旅程：多工具混用

> 本文回答：团队同时用 Claude Code、Cursor、Copilot、Gemini 等时，怎样让各工具读到同一套规则

## 场景

| 编号 | 情境 | 操作 | 结果 | 状态 | 证据 |
|---|---|---|---|---|---|
| J-multitool-01 | 仓里有 `.cursorrules`、`.cursor/rules/`、copilot-instructions、GEMINI.md 等 | detect / survey | 全部列入已有规则文件，进入装前调查 | 现行 |  |
| J-multitool-02 | 已有 CLAUDE.md 没引用 AGENTS.md | plan | 警告，不改写 CLAUDE.md | 现行 |  |
| J-multitool-03 | 团队用 Cursor 或 Copilot | 安装时选了这些工具 | 生成或更新它们的入口文件，只放一段指向 AGENTS.md 的引用和红线摘要；各入口的红线与 AGENTS.md 一致，validate 校验 | 现行 |  |
| J-multitool-04 | 工具不支持会话钩子 | 读 hooks-ci 说明 | 有预提交和 CI 两种替代接法 | 现行 | 手工：按 references/hooks-ci.md 接一次 |
