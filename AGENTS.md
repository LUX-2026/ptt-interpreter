# AGENTS.md

给 AI 编码代理的入口。人类贡献者先读 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 先读

- [README.md](README.md)：产品、构建、运行、测试；[CONTRIBUTING.md](CONTRIBUTING.md)：环境、命令、提交与 PR 规则
- [docs/constraints.md](docs/constraints.md)：不可违反的产品约束（C1–C16）；[docs/architecture.md](docs/architecture.md)：crate 地图与数据流
- [spec/](spec/)：IPC、配置、错误码、状态机；改行为先改 spec

## 硬规则

判据以 [docs/constraints.md](docs/constraints.md) 与 [spec/engineering.md](spec/engineering.md) 为准；这里只列禁止项。

- 会议音频默认不出本机；只有用户显式选择「云端实时同传」并完成首次告知后才外发音频（C2、C3）。
- 日志不写识别/翻译文本与密钥；密钥只存本地 0600 配置。
- 业务 crate 不出现平台 API 或 `cfg(target_os)`；平台代码只在 `platform-*` 与 `app` 工厂。
- 非测试代码不 `unwrap`；库 crate 用 `thiserror`，`app` 用 `anyhow`。
- 不升级锁定依赖；新增依赖需说明用途、许可与维护状态。
- 前端不手改 `bindings.ts`；不写裸色值；改界面按 `spec/engineering.md` §10 逐页过审查方向，每页留 spec 行号与截图/测试证据。
- 改 IPC / config / 错误码 / 状态机：先改 `spec/`，同一次提交跑 `scripts/check-contracts.sh`。
- 提交只按路径 `git add <文件>`；共享 worktree 内不用 `git stash`、`reset`、`checkout --`、`clean`。
- 版本、API、许可与性能数字不凭记忆断言：给出来源；未验证就标「未验证」。
- 修缺陷先找该拦住它的层：能机械检查就补检查，否则补 `docs/pitfalls.md`；没有落点不算修完。
- 文档：新增或移动先改 `docs/manifest.json`；只写已实现的行为，计划、过程记录与未实现内容不得入库（见 CONTRIBUTING「文档准入与预算」）。
- 提交前跑 `bash scripts/check.sh --full`；PR 正文由 `PR self-check` 校验，自查见 CONTRIBUTING「合并前会跑什么」。
- 磁盘紧张时先 `bash scripts/clean-build.sh --worktrees --dry-run` 看清单，确认后去掉 `--dry-run` 清编译产物；不手删 `target/`、`.cache/`、`.secrets/`。
- PR 与 Issue 的标题、正文一律用英文，不中英混写（代码、命令、报错与界面文案原文可引用）；模板与判据见 CONTRIBUTING「PR 与 Issue 的语言」。
