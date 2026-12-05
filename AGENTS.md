# AGENTS.md

给 AI 编码代理的入口。人类贡献者先读 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 先读

- [README.md](README.md)：产品、构建、运行、测试
- [CONTRIBUTING.md](CONTRIBUTING.md)：环境、命令、契约与提交规则
- [docs/constraints.md](docs/constraints.md)：不可违反的约束
- [docs/architecture.md](docs/architecture.md)：crate 地图与数据流
- [spec/](spec/)：IPC、配置、错误码、状态机；改行为先改 spec

## 本机补充

- 本地规则**只能用**仓根的 `CLAUDE.local.md` 或 `AGENTS.local.md` 定义（二选一或都用），不接受其他本地规则文件；两个文件已被 git 忽略，不入库。
- 本机所有私人文档（个人规则、`.personal/scratch/`、`.personal/harness/` 安装件）统一放根目录 `.personal/`，它也已被忽略；两个 local 文件负责把 agent 引到 `.personal/README.md`。
- 只对本机生效，冲突时以仓库规则为准；需要团队照做的改正式文档。

## 硬规则

- 会议音频不上云；唯一外联是翻译 LLM 的文本请求。
- 日志不写识别/翻译文本与密钥；密钥只存本地 0600 配置。
- 业务 crate 不出现平台 API 或 `cfg(target_os)`；平台代码只在 `platform-*` 与 `app` 工厂。
- 非测试代码不 `unwrap`；库 crate 用 `thiserror`，`app` 用 `anyhow`。
- 不升级锁定依赖；新增依赖需说明用途、许可与维护状态。
- 前端不手改 `bindings.ts`；不写裸色值；视觉按 `docs/design/DESIGN.md` 与 `docs/design/令牌.md`。
- 改 IPC / config / 错误码 / 状态机：先改 `spec/`，再改代码，同一次提交跑 `scripts/check-contracts.sh`。
- 新增或移动任何产品文档先改 `docs/manifest.json`（新文档先登记 `pending`），PR 需维护者 `docs-approved` 标签。
- 提交前跑 `bash scripts/check.sh`、`scripts/check-contracts.sh`、`scripts/check-platform-isolation.sh`。

## 仓库状态一致性

仓库要保证：任何人拿到最新代码，看到的 spec、设计文档、代码与运行状态互相一致，不会被其他开发者的中间态、计划稿或半成品文档误导。这是仓库可信的前提。

- 仓库只保存已实现且当前有效的状态。计划、任务卡、开发过程记录、调研、临时设计、会议记录、未实现功能的文档，本质都是“尚未实现的东西”，一律不得进入仓库、issue 或 PR；它们只留在本机 `.personal/`。PR 描述只说明本次变更本身，不承载计划或任务卡。
- 文档不得描述已不存在或尚未发生的行为；过时内容直接删除或并入现有文档，不追加历史章节。
- 改代码若影响 `spec/` 或设计文档，必须在同一个 PR 内同步更新；未同步的 PR 不得合入。代码与文档冲突时以 `spec/` 为准，并在该 PR 内当场修正另一侧。
- 以“提交即一致”为准：任何一次合入 `main` 的变更，都必须让文档、契约、代码三者保持同一版本。

## 可选

- `.claude/skills/setup-harness/` 是一个可选的协作规范生成器；项目不依赖它，装不装随意。
