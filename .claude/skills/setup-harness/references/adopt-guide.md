# 接管已有仓库

> 本文回答：仓库里已经有 AGENTS.md、CLAUDE.md、docs、或旧版 harness 时，怎么装才不丢东西、不重复

## 装前调查（survey）

仓里已有写给 agent 的规则文件（`detect` 的 `instruction_files`：AGENTS.md、CLAUDE.md、GEMINI.md、`.cursor/rules/`、`.claude/rules/`、copilot-instructions、子目录里的 AGENTS.md…）时，先调查再装：

```bash
python3 <skill>/engine/harness.py survey --root <仓> --out <scratch>/survey.json
```

引擎只做机械活：按二级标题把每份文件切成段（标记块和 CLAUDE.md 的 `@` 引用不算）、按关键词找疑似冲突、从 package.json / Makefile / pyproject / go.mod / CI 推断门禁命令、认出已有体系（spec-kit、OpenSpec、BMAD、Kiro、项目自定义 agent / 命令 / 钩子）。**判断都是你的**：

1. **逐段归类** `class`（见下表）。按路径猜到的文档角色已预填 role，核对它回答的问题和角色一致。
2. **逐条裁定冲突** `resolution`。读那一行的上下文，不要只看关键词：
   - `override`：项目做法优先。新建项目规则时自动写进「覆盖登记」（理由先写「待补」，跟用户确认后补上）；对应的守卫话题放行（比如项目约定用 `git add -A`，守卫不再拦）。
   - `harness`：改用 harness 做法。原文先不动，装完记一项接管待办，给用户看原文、同意后再改。
   - `not-conflict`：误报，或同向规则（「不要 git stash」这种含否定词的已预填）。
   关键词会漏（比如「PR 合并后自己 rebase 主干」），读段落时发现的冲突自己加一条，`topic` 用表里最接近的。**怎么裁定是用户的事**：把 override / harness 两种候选连同原文一次问完。
3. **门禁**：每条候选跟用户确认是不是提交前要跑的，`use` 填 true / false。
4. **结论**：`decision` 填 full（装 `packs`）/ lite（只装 core）/ skip（先不装），`reason` 写给用户看的一两句。已有流程体系时建议 lite：两套主链（比如 spec-kit 的 specify→plan→tasks 和 harness 的需求→切票→开发）会让 agent 无所适从；要用 harness 的哪段，装完再 `--packs +x`。

填完 `plan --survey <文件>`。没填完（还有 TODO）、或调查后规则文件又改了，plan 报错。plan 按调查结论定包、平台和角色映射，把裁定和归类变成接管待办（`adopt` 查看）。

## 先分类，再动手

读完仓库后，把每份已有文档（或 survey 里的每一段）归到下面一类：

| 类别（survey 的 class） | 例子 | 处理 |
|---|---|---|
| 已在扮演某个角色（role） | `docs/rules/`、`docs/pitfalls/`、`ROADMAP.md`、`docs/adr/` | `--role <角色>=<路径>` 映射过去，不新建 |
| 项目专属规则（project） | 构建命令、目录约定、本项目红线 | 留在原处，或搬进 `repo-rules`；在 AGENTS.md 项目区保留指针 |
| 和 harness 重复的通用规则（duplicate） | 「先写测试」「不许提交密钥」之类 | 列清单给用户，确认后删掉或改成指向 `.harness/` 的指针 |
| 和 harness 冲突的规则（conflict） | 项目要求直接推主干，harness 默认走评审 | 不删。写进 `repo-rules` 的「覆盖」小节，写明覆盖哪条、为什么 |
| 与协作无关（unrelated） | 产品说明、API 文档 | 不动 |

角色对照参考 `harness/doc-roles.json` 的 `answer` 字段：一份文件回答的问题和某个角色一致，就是它。

## AGENTS.md

- 已有：plan 会把标记块插到第一个 `## ` 标题之前（没有 H2 就追加到末尾），其余内容原样保留。
- 没有：按 `entry/AGENTS.fresh.md` 新建，含标记块和「项目概览、硬约束」两节空位。装完后引导用户或自己（征得同意）填项目概览。
- 已有 CLAUDE.md 但没引用 AGENTS.md：plan 只警告。建议在 CLAUDE.md 开头加一行 `@AGENTS.md`，改之前问用户。

## 旧版 harness（v0.x）

识别：有 `.harness/common/` 而没有 `.harness/lock.json`；或有 `.githooks/pre-commit` 含「setup-harness 预提交校验」。

1. plan 会把旧树、旧钩子、旧标记块列为删除，并全部备份。
2. 删除前先看旧版留下的**项目内容**：`rules-local/`、`docs/agents/`、`docs/_index/`、`docs/spec/` 等。这些不归 harness 管，引擎不会删；但里面的路径约定已过时。把仍有效的项目规则搬进 `repo-rules`，其余进 `archive` 角色或交给用户决定。
3. 提醒用户：若曾设置 `core.hooksPath=.githooks`，执行 `git config --unset core.hooksPath`。

## monorepo 与多仓

- monorepo：在根目录装一份。子包特有的规则写进 `repo-rules` 的分节，不在子包重复装。
- 多仓工作区：根目录装 multi-repo 等包，各子仓按自己的画像单独装。子仓的 `repo-rules` 只写本仓的事。

## 接管进度（adopt）

装完还要人和 agent 一起做的事记在 `.harness/adoption.json`（项目状态，不算安装件，升级保留）：

```bash
python3 .harness/harness.py adopt                                  # 列出
python3 .harness/harness.py adopt --done move-rules --note "搬了 3 条"
python3 .harness/harness.py adopt --skip dedupe --note "用户要保留原文"
```

没做完时 doctor 标 !，会话注入提醒一句（「找合适时机跟用户提」，不是立刻去改）。`claude-ref`（CLAUDE.md 没引用 AGENTS.md）是现场判断的，改好就自动消失。

## 交付前自查

- 原规则文件里的每一段，都能说出它去了哪（留原处 / 搬到哪 / 经同意删除）；survey 的每条冲突都有裁定，并落到覆盖登记或改了原文。
- `adopt` 里没有 □，或每个 □ 都跟用户说过为什么还没做。
- 计划里没有覆盖用户文件的写操作（`base` 不为空的 write 都要看一眼）。
