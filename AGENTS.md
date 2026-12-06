# AGENTS.md

给 AI 编码代理的入口。人类贡献者先读 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 先读

- [README.md](README.md)：产品、构建、运行、测试；[CONTRIBUTING.md](CONTRIBUTING.md)：环境、命令、契约与提交规则
- [docs/constraints.md](docs/constraints.md)：不可违反的约束；[docs/architecture.md](docs/architecture.md)：crate 地图与数据流
- [spec/](spec/)：IPC、配置、错误码、状态机；改行为先改 spec

## 本机补充

- 个人规则与过程产物由本机 harness 管理，不在仓库内；仓库只保留已实现状态。
- 如需跨 worktree 共用个人文件和目录，自动生成并安装当前 agent 支持的 worktree setup 机制（agent 无此机制时用 git `post-checkout` 钩子）；新 worktree 创建时用系统符号链接接入，不复制，并把实际链接路径写入 `.git/info/exclude`，确保不被 git 跟踪。
- 只对本机生效，冲突时以仓库规则为准；需要团队照做的改正式文档。

## 硬规则

- 会议音频默认不出本机；默认外联是翻译与纪要的文本请求；仅当用户显式选择「云端实时同传」并完成首次告知后，音频才发给所选服务商。
- 日志不写识别/翻译文本与密钥；密钥只存本地 0600 配置。
- 业务 crate 不出现平台 API 或 `cfg(target_os)`；平台代码只在 `platform-*` 与 `app` 工厂。
- 非测试代码不 `unwrap`；库 crate 用 `thiserror`，`app` 用 `anyhow`。
- 不升级锁定依赖；新增依赖需说明用途、许可与维护状态。
- 前端不手改 `bindings.ts`；不写裸色值；视觉按 `docs/design/DESIGN.md` 与 `docs/design/令牌.md`；改界面按 `.claude/skills/ui-review/` 逐页过审查方向（归属、去重、副作用时机、状态一致、空态降级、键盘朗读、视觉令牌），每页留 spec 行号与截图/测试证据，缺证据视为未审。
- 改 IPC / config / 错误码 / 状态机：先改 `spec/`，再改代码，同一次提交跑 `scripts/check-contracts.sh`。
- 新增或移动任何产品文档先改 `docs/manifest.json`（新文档先登记 `pending`），PR 需维护者 `docs-approved` 标签。
- 仓库只保存已实现且当前有效的状态：计划、任务卡、过程记录、调研、临时设计、会议记录、未实现功能的文档都是“尚未实现的东西”，不得进入仓库、issue 或 PR（只留本机 `.personal/`）；文档不得描述已不存在或尚未发生的行为。
- 改代码若影响 `spec/` 或设计文档，必须在同一 PR 内同步更新，未同步不得合入；冲突以 `spec/` 为准并当场修正；合入 `main` 的变更须让文档、契约、代码同版本。
- 提交前跑 `bash scripts/check.sh`、`scripts/check-contracts.sh`、`scripts/check-platform-isolation.sh`；`check.sh` 默认按改动路径选组，`--all` 强制全跑。

## 可选

- `.claude/skills/setup-harness/` 是一个可选的协作规范生成器；项目不依赖它，装不装随意。
