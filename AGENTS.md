# AGENTS.md

给 AI 编码代理的入口。人类贡献者先读 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 先读

- [README.md](README.md)：产品、构建、运行、测试
- [CONTRIBUTING.md](CONTRIBUTING.md)：环境、命令、契约与提交规则
- [docs/constraints.md](docs/constraints.md)：不可违反的约束
- [docs/architecture.md](docs/architecture.md)：crate 地图与数据流
- [spec/](spec/)：IPC、配置、错误码、状态机；改行为先改 spec

## 硬规则

- 会议音频不上云；唯一外联是翻译 LLM 的文本请求。
- 日志不写识别/翻译文本与密钥；密钥只存本地 0600 配置。
- 业务 crate 不出现平台 API 或 `cfg(target_os)`；平台代码只在 `platform-*` 与 `app` 工厂。
- 非测试代码不 `unwrap`；库 crate 用 `thiserror`，`app` 用 `anyhow`。
- 不升级锁定依赖；新增依赖需说明用途、许可与维护状态。
- 前端不手改 `bindings.ts`；不写裸色值；视觉按 `docs/design/DESIGN.md` 与 `docs/design/令牌.md`。
- 改 IPC / config / 错误码 / 状态机：先改 `spec/`，再改代码，同一次提交跑 `scripts/check-contracts.sh`。
- 新增或移动任何产品文档先改 `docs/manifest.json`（新文档先登记 `pending`），PR 需维护者 `docs-approved` 标签；过程产物、任务卡、调研/临时设计/会议记录不得入库。
- 提交前跑 `bash scripts/check.sh`、`scripts/check-contracts.sh`、`scripts/check-platform-isolation.sh`。

## 可选

- `.claude/skills/setup-harness/` 是一个可选的协作规范生成器；项目不依赖它，装不装随意。
