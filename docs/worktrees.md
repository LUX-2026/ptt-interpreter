# 多 worktree（并行开发）

硬规则与入口在 [CONTRIBUTING.md](../CONTRIBUTING.md) 的「多 worktree」一节；本页是可照抄的命令与为什么。

## 准备

每个 worktree 都是干净检出，`.cache` 下的只读资源（模型、sherpa 预编译库、各 `*-venv`、sccache、评测语料等）、`apps/desktop/node_modules` 与合成音频不在其中。建好后跑一次：

```bash
bash scripts/setup-worktree.sh          # 从主检出软链上述只读资源；--dry-run 预览，--unlink 解链
```

脚本只软链只读子目录。`.cache/e2e`、`.cache/e2e-app`、`.cache/e2e-target`、`.cache/e2e-baseline`、`.cache/target-gen-bindings`、`.cache/bundle-staging`、`.cache/eval-work`、`.cache/evidence-*` 这类可写输出留在各 worktree 自己的目录里，并行 worktree 不会互相覆盖。

软链是本地资源：收尾用 `--unlink` 清掉，不要提交。

长命令用 `scripts/wt-run.sh` 限时并把输出落日志；日志太大时接 `scripts/filter-cargo-output.sh`。

## 删掉 worktree 之后

共享 node_modules 里可能有指向它自己路径的 pnpm 顶层链接，删掉 worktree 就悬空，eslint 起不来。要在**主检出**查——worktree 里 `apps/desktop/node_modules` 是软链，`find` 不下降，查了也是空的：

```bash
find apps/desktop/node_modules -maxdepth 1 -type l ! -exec test -e {} \; -print
```

有输出就在主检出重链；`--frozen-lockfile` 不改 lockfile 与源码：

```bash
cd apps/desktop && CI=true pnpm install --frozen-lockfile
```

## 清磁盘

先看清单，确认后去掉 `--dry-run`；有 cargo 在跑时脚本会拒绝执行。

```bash
bash scripts/clean-build.sh --worktrees --dry-run   # 其他 worktree 的整个 target/（含 release，不含当前检出）
bash scripts/clean-build.sh --caches --dry-run      # .cache 下的编译缓存；保留 sherpa 预编译库与模型
```

两者都不碰 `.secrets/` 与源码；删哪些以 `bash scripts/clean-build.sh --help` 为准。

## 本机环境

```bash
bash scripts/install-hooks.sh   # 可选：装 pre-commit 钩子；暂存符号链接或平台隔离检查失败会拦提交，契约漂移只提醒
bash scripts/doctor.sh          # 工具链、locale、签名证书、打包资源、钩子与工作区状态
```
