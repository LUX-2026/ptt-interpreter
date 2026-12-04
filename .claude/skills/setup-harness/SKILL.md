---
name: setup-harness
description: 给仓库装协作规范（harness）、升级或卸载它、接管已有的 AGENTS.md / CLAUDE.md，或把项目复盘出的经验沉淀回全局规则。用户说「给这个仓库装 harness」「帮我装一下规范」「升级 harness」「卸载 harness」「接管已有规则」「把复盘吸收进去」「检查 harness 装好没」时使用。
---

# setup-harness

> 本文回答：拿到一个仓库和这个 skill，先判断属于哪种情形、每种情形读哪份细则、哪几条原则任何时候都不能破。

**分工**：skill 负责「装、改、卸、吸收」；装进仓库的 `.harness/` 负责「平时被读、被遵守、被 validate」。引擎 `engine/harness.py` 只做确定性的事（画像、计划、哈希校验、事务落盘、回滚、校验），判断归你。命令用法以 `python3 engine/harness.py <命令> -h` 为准，索引见 `references/commands.md`。

## 先判断是哪种情形

| 用户说的 | 走哪条 | 细则 |
|---|---|---|
| 「帮我装一下」「给这个仓加规范」，没提包和角色 | 小白一条龙：`quickstart`，不问包和角色 | `references/install-flow.md` |
| 仓里已有 AGENTS.md / CLAUDE.md / .cursor/rules，或要精细选包选角色 | 完整流程：detect → survey → plan → apply → 接管 → 验收 | `references/install-flow.md` |
| 「升级」「加个包」「改映射」「卸载」 | plan（不传 `--packs` 保持原选择）→ apply；卸载走 uninstall | `references/maintain-flow.md` |
| 「把复盘吸收进去」「收集各仓经验」 | harvest 收集 → 去项目化 → absorb | `references/absorb-guide.md` |
| 「检查一下」「装好没」 | `doctor`，用 ✓ / ! / ✗ 白话转述 | `references/acceptance.md` |
| 要改这个 skill 本身 | 规格先行：spec → 测试 → 代码，发版前 `preflight` | `references/iteration-standard.md` |

不知道下一步：在目标仓里跑 `python3 .harness/harness.py next`；每项能力用哪个 skill：`caps`。

## 任何情形都成立的原则

- **装什么只在安装那一刻定。** skill 只带候选和理由，不带「总是安装」的固定集。每个选择、理由和改法列在方案的 `selection` 里，用户确认的才装；升级不静默加东西，新规则只列为「新的可选项」。
- **skill 与软件都只是推荐，要不要由用户定，绝不自动安装。** 顺序固定：`caps` 看缺口与推荐 → 用户逐个决定（要装的选范围，推荐当前项目）→ agent 经同意运行安装命令，并用 `caps` 确认装好；`caps` 打印的前置（needs，如 matt 的 `setup-matt-pocock-skills`）由 agent 自己读该 skill 的说明去初始化完，选项按我们的角色落点选（本地 markdown 等）；注册表 `init.artifacts` 用符号键（如 `issue-tracker`）登记初始化产物，落点从 `.harness/paths.json` 解析，未解析时 `caps` 标「未定」并给 `resolve --path` 命令，产物缺了 plan 报错 → `plan --pack-choice 来源=install|skip` → `apply`。没选完、选了装却没装好，plan 报错、apply 拒绝，不提前生成 harness。用户说「你帮我定」就用 `--pack-choice auto`（高风险带钩子的包默认跳过），agent 直接装完再生成，并把代定结果告诉用户。
- **只补流程的关键节点，只推荐公开可安装的来源。** 用户自己有的 skill 先用；不推荐用户本地独有的 skill。
- **路径不写死。** 文档角色和第三方产物落点在安装前动态解析（命令行 > `docs/manifest.json` > 已有记录 / 仓库结构 > 提议），用户接受后记录到 `.harness/paths.json`；安装件按记录渲染，未启用的角色显示「本仓未启用」，不回落到默认路径。`plan` 没有记录就报错并打印应先跑的 `resolve`。
- **安装目录也不写死。** 默认 `.harness/`；仓或使用者要求把本地东西收进一个目录时，用 `plan --harness-dir .personal/harness`，并用 `--role` 把个人规则、scratch 等落到同一目录下（如 `.personal/`、`.personal/scratch/`）。引擎按脚本自身位置识别安装目录，命令、入口、检查项自动指向实际路径；以 `.` 开头的顶层目录不受文档政策 `allowed_roots` 约束。skill 不替仓决定放哪，只按仓的规则或使用者的要求放。
- **引擎出候选，agent 判断，人拍板，引擎确定性执行。** 引擎认不出的东西变成 survey 里的 TODO，读原文后填，不默认、不跳过。
- **`.harness/` 归 harness，项目不改。** `AGENTS.md` 只有 `HARNESS:BEGIN/END` 标记块归 harness；项目规则写在 `repo-rules` 角色里，冲突时项目优先，并在「覆盖登记」写被覆盖规则的编号。入口方式安装时定：**新装默认 `local`**——无论仓里有没有入口文件，都不插标记块、不改原文，新建 `AGENTS.local.md` 与 `CLAUDE.local.md` 指向 `<安装目录>/ENTRY.md`（已有这两个文件时只在末尾追加一段带标记的指向，卸载时移除）。`--entry repo` 仍可显式选（写 AGENTS.md 标记块，团队共享的旧方式）。安装目录放哪由仓的规则或使用者要求决定，skill 不替仓假定 `.personal/` 之类的目录。
- **规则靠自觉，机制才可靠。** 钩子（SessionStart 注入进度、PreToolUse 守卫红线 2、Stop 收尾门）是兜底；不装钩子的仓缺这层保护，装好后要告诉用户。接法见 `references/hooks-ci.md`。
- 其余概念（切入阶段、仓库类型、已有体系承接、门禁、规则编号、能力映射、反哺登记等）见 `references/concepts.md`，用到再读。

## 目录

```text
setup-harness/
├── SKILL.md                 # 本文：入口与路由
├── VERSION、CHANGELOG.md
├── engine/harness.py        # 唯一引擎（也会拷进目标仓 .harness/harness.py）
├── harness/                 # 规则源码：core/、packs/<包>/、entry/、capabilities.json、rule-ids.json…
├── references/              # 细则：concepts、install-flow、maintain-flow、commands、adopt-guide、absorb-guide、acceptance、hooks-ci、profiles、rule-authoring、iteration-standard
├── plugin/                  # Claude Code 插件源：commands、hooks
├── spec/、tests/            # 规格先行与测试
└── evals/compliance/        # 遵守度评测 + baseline.json
```

## 红线（对本 skill 自身）

- 只用只读 git（rev-parse、remote、config、ls-files、status、log、rev-list、diff）；不 commit、不 push、不改 hooksPath，除非用户明确要求。
- 不打印环境变量值、密钥。
- 改用户原有文本（AGENTS.md 项目区、已有文档）前先列清单征得同意。
- validate 不过、或盲测没过，不许报「已完成」。
