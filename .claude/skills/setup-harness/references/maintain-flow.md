# 升级、改选、卸载

> 本文回答：已装 harness 的仓怎么升级、增减包、批量升级、卸载。

## 升级

在 skill 侧：`plan --root <仓>`（不传 `--packs` 就保持现有选择）→ 看计划 → `apply`。

- 计划的 `new_options` 是新版本带来的新规则、红线、检查：**逐项问用户**，要的用 `--accept-new 编号,…`（或 `all`）重出计划；不问、无人值守时只保留原选择。
- v1 → v2：旧安装没有检查清单时 `gate` 只跑内置检查，接管事项提示跑 survey 补；`.scratch/*/spec.md` 提示合进 specs；已有测试没写场景编号的按目录列清单（不编造场景）。
- 计划会打印「这次升级的变化」（从 CHANGELOG 摘取），转述给用户；它也存进 `.harness/adoption.json`，升级后的第一个会话由钩子提示 agent 跟用户说一遍。
- 画像变了（新加了测试、界面平台等）会提示建议加的包或平台；用户不要就 `--packs=-x`，记进 config 的 `declined_*`，以后不再提。
- 上次没做完的接管事项会保留；`adopt` 继续。

- 托管文件被本地改过：不覆盖，旁边写 `<文件>.harness-new`。处理方式：把本地改动迁到 `repo-rules` 后删旁路文件，再跑一次 plan。
- 标记块被手改：plan 报错。确认改动可丢弃后加 `--overwrite-local`；有价值的内容先搬进项目区。
- 新版不再包含的文件：没改过就删，改过就保留并警告。
- **旧版（v0.x，`.harness/common/`）**：plan 会识别为 legacy，删除旧树和旧 `.githooks/pre-commit`。汇报时提醒用户执行 `git config --unset core.hooksPath`（若之前设置过）。旧版的 `rules-local`、`docs/agents/` 等内容按 adopt-guide 搬进 `repo-rules`。

## 增减包、改角色、改平台

`plan --packs +release` / `--packs=-ui-design`（以 `-` 开头时必须用 `=` 写法）/ `--role design=docs/ui/` / `--platforms +mobile`，然后 apply。

**批量升级**：`registry --plans <scratch>/plans` 给每个可升级的仓生成计划（不写盘），逐个看过再 `apply --plan`。随包新建过且没改过的文档入口会在卸包时一起删掉。

## 卸载

`uninstall --root <仓> --out <scratch>/un.json` → 看计划 → `apply`。只删 harness 自己装的、没被改过的东西；标记块从 `AGENTS.md` 移除，其余原样保留。全新装完立刻卸载应完全复原（测试覆盖）。
