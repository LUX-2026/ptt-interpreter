# 旅程：安装时确定文档落点

> 本文回答：仓库的文档路径与第三方产物位置怎么在安装前动态确定、记录，并保证安装件里不出现写死的默认路径

## 规则

- 源文件（`harness/core/**`、`harness/packs/**`、`harness/doc-templates/**`、`harness/entry/**`、`harness/capabilities.json`、`harness/adapters.json`）只写占位符 `{role:角色名}`；安装到目标仓时才渲染成实际路径。角色未启用渲染成「（本仓未启用：角色名）」，不留默认路径。
- 优先级：命令行 `--role` / `--path` > 已有记录里 `source=cli` 且落点在本机私有目录（以 `.` 开头的顶层目录或安装目录内） > `docs/manifest.json` 的 `agent_roles` / `install_paths` > 其他已有记录 > 仓库已有结构 > 基于 `doc-roles.json` 的提议。已入库的角色以清单为准，本机记录不能覆盖；提议只有显式 `--accept-proposals`（或 `quickstart --yes`）才接受；永远不回落到默认路径。
- 有 `docs/manifest.json` 时角色落点只能来自清单或命令行：清单里 `null` 或未列出的角色一律不启用，plan 不为它们新建文档；清单可给 `allowed_roots`，所有落点必须在允许根内。本机私有目录（`.personal/` 等以 `.` 开头）不受允许根约束，但 `.git/`、`.github/`、`.claude/` 等工具目录一律拒绝。
- `.harness/paths.json` 是路径记录（schema 1）：`roles`、`symbols`（第三方产物符号键）、`source`（cli/manifest/local/existing/proposal/config）、`kind`、`manifest`、`allowed_roots`、`policy_roots`。只收仓库相对路径，拒绝绝对路径、`~`、盘符和 `..`。
- `plan` 必须先读到 paths.json；缺失或仍有未接受提议时报错，并打印可直接运行的 `resolve` 命令。`apply` 第一步写 paths.json，之后只允许写已记录的角色/符号键路径、`.harness/`、清单允许的 `spec/` 与 `.scratch/`、工具适配器；计划里的 paths 与仓内记录漂移时拒绝执行。
- 第三方产物的初始化按符号键（如 `issue-tracker`）查 paths.json：未解析时 `caps` 标「未定」并给出 `resolve --path` 命令，不推荐安装该来源；来源只支持固定路径且不在本仓文档政策内时标「不兼容本仓文档政策」。
- `caps --snapshot` 记录装前文件清单与哈希；`caps --policy-diff` 只读对比，列出新增/修改/删除并标出政策外项（扫描包含 `.claude/` 与 `.scratch/`），有政策外新增/修改时退出 1。

## 场景

| 编号 | 情境 | 操作 | 结果 | 状态 | 证据 |
|---|---|---|---|---|---|
| J-paths-01 | 仓里没有 docs/manifest.json，也没有 paths.json | `resolve`（只读） | 列出各角色提议与来源；报告待接受提议；退出 1；不写任何文件；`--write` 但不加 `--accept-proposals` 同样不落盘 | 现行 |  |
| J-paths-02 | 用户接受提议 | `resolve --accept-proposals --write`，随后 plan、apply | paths.json 记录角色、来源 proposal、`accepted`；安装件按记录渲染；再跑 `resolve` 不重复要求接受 | 现行 |  |
| J-paths-03 | 仓里有 docs/manifest.json，部分角色为 null 或未列出 | resolve + plan | 只采用清单或命令行给的角色；null/未列出角色不建目录、不建文档，装有它们的包时规则里显示「本仓未启用」；不新建清单外文档 | 现行 |  |
| J-paths-04 | 角色落点不是默认目录 | `resolve --role repo-rules=docs/rules/ --role state=docs/status.md --role scratch=.tasks/ --accept-proposals --write`，再 plan、apply | `.harness/**`、AGENTS.md 里出现解析后的路径，不出现 `docs/repo-rules/`、`STATE.md`、`.scratch/` 等源码默认路径；`role` 命令返回记录值 | 现行 |  |
| J-paths-05 | 还没有 paths.json，或 paths.json 里仍有未接受提议 | plan | 报错并打印应先运行的 resolve 命令；不生成计划；apply 拒绝执行 | 现行 |  |
| J-paths-06 | 清单有 allowed_roots，落点或命令行映射到政策外 | resolve / plan | 报错指出落点不在允许根内，要求改路径或更新清单；政策内路径通过 | 现行 |  |
| J-paths-07 | 第三方来源的产物位置未解析，或只支持政策外的固定路径 | caps | 未解析的符号键标「未定」，给出 `resolve --path 符号键=路径`，该来源不推荐安装；固定路径在政策外时标「不兼容本仓文档政策」；解析后按符号键查初始化产物 | 现行 |  |
| J-paths-08 | 第三方 skill 装完要核对它改了什么 | `caps --snapshot`，安装第三方，`caps --policy-diff` | 前后对比列出新增/修改/删除（含 `.claude/`、`.scratch/`），标出政策外项；有政策外新增/修改时退出 1；全程只读快照与文件系统 | 现行 |  |
| J-paths-09 | 旧版安装只有 config.json，没有 paths.json | `resolve --from-config --accept-proposals --write` | 从旧 config 的角色映射生成记录（来源 config），保留已有落点；缺失角色重新提议；之后 plan 正常升级 | 现行 |  |

## 未决

1. 已定：`docs/manifest.json` 由任何贡献者通过 PR 维护，受 `docs-approved` 标签门禁约束；skill 只读取它，不生成、不改写。
