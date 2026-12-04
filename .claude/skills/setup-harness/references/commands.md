# 命令速查

> 本文回答：engine/harness.py 各子命令的用途与参数。参数以 `harness.py <命令> -h` 为准，这里只是索引。

| 命令 | 作用 |
|---|---|
| `detect --root R` | 仓库画像（JSON） |
| `survey --root R --out F` | 装前调查骨架：已有规则逐段待归类、疑似冲突待裁定、门禁与检查候选、仓库类型、已有体系、相关 skill、钩子、建议结论 |
| `resolve --root R [--harness-dir D] [--role k=v|none]… [--path 符号键=路径]… [--accept-proposals] [--from-config] [--write] [--json]` | 解析文档角色与第三方产物落点：优先级命令行 > `docs/manifest.json` > 已有记录/仓库结构 > 提议；默认只读，`--accept-proposals` 接受提议，`--write` 记录到 `<D>/paths.json`（默认 `.harness/paths.json`）；有未接受提议不落盘 |
| `plan --root R [--harness-dir D] [--survey F] [--packs P] [--platforms L] [--kinds K] [--adapters A] [--checks C] [--wire W] [--reject 编号:原因]… [--accept-new all|编号,…] [--guard ask|deny|off] [--guard-allow T] [--stages 需求,界面,设计,开发,测试,评审|+x|-x|all|none] [--suggest 能力=名称|出处|可信度|理由]… [--suggest-decline 能力=名称]… [--entries cursor,copilot|+x|-x|none] [--entry repo|local] [--role k=v|none]… [--path 符号键=路径]… [--cap 能力=skill|none|]… [--overwrite-local] --out F` | 安装/升级/改选计划；`--harness-dir` 改安装目录（默认 `.harness`，可放 `.personal/harness` 等本地私有目录）；没有 `<D>/paths.json` 或仍有未接受提议时报错并给 resolve 命令 |
| `gate [--fast|--full] [--root R]` | 跑安装时定下的检查清单；任一失败退出 1，带来源和修法 |
| `adopt [--root R] [--done ID]… [--skip ID --note 原因] [--json]` | 接管进度：装完还要做的事 |
| `apply --plan F` | 落盘（校验、备份、回滚） |
| `status --root R` | 已装版本、包、角色、改动 |
| `validate [--strict] --root R` | 校验安装完整性、断链、角色路径 |
| `links [--root R] [--paths P]… [--json]` | 只读：扫 Markdown 相对链接，目标不存在即死链；`--paths` 限定文件或目录，有死链退出 1 |
| `uninstall --root R [--harness-dir D] --out F` | 卸载计划 |
| `role NAME [--root R]` | 打印角色路径；角色关闭时退出码 3 |
| `rules [编号或名字] [--root R] [--json]` | 规则清单与编号，标出本项目已覆盖的；带参数时打印路径 |
| `caps [--root R] [--json] [--snapshot] [--policy-diff]` | 每项能力用哪个 skill、缺口与兜底规则；第三方初始化产物按 paths.json 符号键查；`--snapshot` 记录装前文件清单与哈希，`--policy-diff` 只读对比装后新增/修改/删除并标出政策外项（含 `.claude/`、`.scratch/`），有政策外项退出 1 |
| `next [--root R] [--work 名字] [--json]` | 主链当前在哪段、下一步做什么；scratch 关闭时退出码 3 |
| `registry [--prune] [--plans D]` | 列出本机装过 harness 的仓（最新 / 可升级 / 已不存在）；`--plans` 给可升级的仓批量出计划 |
| `harvest [--repo R]… [--roles …] [--threshold 0.25] [--min-repos 2] [--all] [--out F] [--json] [--mark-seen]` | 从各仓收集可回流的经验（只读） |
| `doctor [--root R] [--json]` | 环境体检，✓ / ! / ✗ 加白话修复提示；有 ✗ 退出码 1；钩子没启用只提示不算错，并附「用处」一行 |
| `stats [--root R] [--json]` | 这东西有没有用：守卫拦下几次、场景覆盖 x/y、近 30 天复盘落盘几条 |
| `quickstart [--root R] [--survey F] [--yes]` | 小白一条龙：体检 →（有已有规则时）装前调查 → 白话方案；加 `--yes` 才安装，装完打印接管事项和验收题 |
| `pack-plugin --out D` | 打包成 Claude Code 插件（自带 marketplace.json） |
| `brief [--root R] [--hook]` | 一屏摘要：主链进度、项目规则位置、防腐警告数（插件钩子用它注入上下文；`--hook` 读钩子输入，新会话时记下已有改动） |
| `guard [--root R] [--mode ask|deny|off]` | PreToolUse 钩子：读 stdin，命令碰红线 2 时让 Claude Code 问用户或拒绝；config 的 `guard_allow` 里的话题放行 |
| `trace [--root R] [--specs D] [--self] [--map] [--changed] [--json]` | 规格追溯：场景编号 ↔ 测试引用，报缺测试、孤儿引用、重复编号；`--changed` 看本次改动有没有动测试；没有规格时退出 0 |
| `preflight [--skip-tests] [--allow-stale-evals 原因] [--allow-no-spec 原因]` | 本 skill 发版前的门 |
| `lint [--quiet]` | 校验 harness 源码（发版前必须过） |
| `absorb --draft-dir D --pack P [--bump] [--replace] --scenario B-xxx… --note N` | 吸收规则草稿；草稿要有「服务情境」，并用 `--scenario` 附一个能证明它有用的 B- 行为场景 |

目标仓里的 `.harness/harness.py` 支持 `status`、`validate`（含文档防腐警告、检查项失效）、`role`（读 paths.json）、`resolve`（只解析第三方符号键）、`caps`、`next`、`rules`、`doctor`、`links`、`stats`、`brief`、`guard`、`adopt`、`trace`、`gate`、`uninstall`、`apply`；`survey`、`plan`、`quickstart`、`lint`、`absorb`、`registry`、`harvest`、`pack-plugin`、`preflight` 只能在 skill 侧跑。
