# 安装与接管流程

> 本文回答：装 harness 的具体步骤——小白一条龙，以及有已有规则时的画像、装前调查、出计划、落盘、接管、验收。

## 小白模式（用户不懂 harness 时）

用户只说「帮我装一下」「给这个仓加上规范」，没提包、角色、能力时，走这条，**不问包和角色**：

1. `python3 <skill>/engine/harness.py quickstart --root <仓>`：体检 + 解析文档路径 + 自动选包 + 白话方案，不动任何文件。路径先按命令行、`docs/manifest.json`、仓库已有结构解析，其余给提议并标「提议」；`--yes` 安装时才写到 `.harness/paths.json`，角色未启用就显示「本仓未启用」，不回落到默认路径。体检有 ✗ 就按提示先处理。
   仓里已有写给 agent 的规则文件（AGENTS.md、CLAUDE.md、.cursor/rules、copilot-instructions…）时，它先停在「装前调查」并写出调查骨架：按第一节第 2 步填好（冲突怎么裁定要问用户），再 `quickstart --survey <文件>`。
2. 把方案原样转述给用户（这个仓是什么样、会装什么、仓里能看到哪些变化、可回滚可卸载），问一句「装吗？」。
3. 用户说装，再跑同一条命令加 `--yes`。它会安装并自检，打印「接下来直接说」三句话、没做完的接管事项和验收题，转述给用户。
4. 接管事项（搬项目规则、去重、改冲突原文、补门禁、盲测）记在 `.harness/adoption.json`，`adopt` 查看；按第一节第 6、7 步做完一项就 `adopt --done <项>`。没做完之前 doctor 和会话注入会一直提醒。

任何时候用户说「检查一下」：跑 `doctor`（skill 侧或 `.harness/harness.py doctor` 都行），用 ✓ / ! / ✗ 白话转述。用户有明确偏好（要关某包、映射到特定目录）时改走第一节。

插件形态：`pack-plugin --out <目录>` 打出 Claude Code 插件（含 `/harness-init`、`/harness-next`、`/harness-check`、`/harness-harvest` 四个命令、SessionStart 与 PreToolUse 两只钩子和本 skill），本身也是插件市场，可用 `/plugin marketplace add <目录>` 后 `/plugin install setup-harness@setup-harness` 安装。打包产物不进 git。钩子在装了 harness 的仓里每次开会话、清屏、压缩上下文后注入 `brief`（主链进度、项目规则位置、防腐警告数；红线已在 AGENTS.md 里时只提一句），每条 Bash 命令执行前过一遍 `guard`；没装的仓静默跳过。

## 完整流程（有已有规则、要精细选择时）

1. **画像**：`python3 <skill>/engine/harness.py detect --root <仓>`。读输出里的拓扑、has_ui/has_tests/has_code/has_release、`instruction_files`（已有写给 agent 的规则文件，含子目录）、`existing_harness`（spec-kit、OpenSpec、BMAD、项目自定义 agent/命令/钩子等已有体系）、`gates`（推断的提交前命令）、`role_candidates`、`suggested_packs`、legacy 状态。
2. **装前调查**（`instruction_files` 非空时必须做；首次安装没做 plan 会警告并记一项接管待办）：`survey --root <仓> --out <scratch>/survey.json` 写出骨架，引擎只给候选和证据，**判断由你做**：
   - 读每一段原文，`class` 定为 role / project / duplicate / conflict / unrelated；
   - 逐条读疑似冲突的上下文，裁定 override（项目做法优先）/ harness（改用 harness 做法）/ not-conflict；关键词漏掉的冲突自己补一条；**怎么裁定要问用户**，一次问完；
   - 门禁候选跟用户确认后 `use` 填 true / false；`checks` 段可追加本仓专属检查（生成物与源同步、迁移文件不许改、锁文件一致…），要脚本就写进 `<repo-rules>/checks/`；
   - `kinds` 里的 TODO：读仓后选最接近的类型；`adapt` 里的 TODO：读那套体系后填 verdict（use / keep-separate / ignore）和它承接的角色、场景格式；
   - `skills` 段：**读每个 skill / 命令 / 子 agent 的正文**再裁定 use（填 capability 或 situation）/ conflict（违背红线或主链，填 resolution 与 note）/ ignore；
   - `hooks` 段：`wire:*` 要写用户的钩子配置，先问用户再填 true / false；
   - `decision` 定 full / lite / skip，`reason` 写给用户看的一两句。已知体系在场时建议 full 并由它承接；只有不认识的流程体系时建议 lite；空仓建议 skip。
   填法和例子见 `references/adopt-guide.md`「装前调查」。调查结论和项目做法有出入时，以用户的话为准。
3. **定选择**：包按 survey 的 `packs` 或 `references/profiles.md` 定；角色映射按第 2 步的 role 归类定；detect 输出的 `capabilities.gaps` 是缺 skill 的能力，项目已有别的 skill 做同一件事就用 `--cap 能力=skill名` 指定，明确不要就 `--cap 能力=none`。拿不准、或要关掉建议包、或要映射到非常规位置时，**问用户一次**，把方案一次讲清。
4. **定路径**：`python3 <skill>/engine/harness.py resolve --root <仓>` 只读列出各角色落点、来源与提议；确认后加 `--accept-proposals --write` 记录到 `.harness/paths.json`（有 `docs/manifest.json` 时以清单为准，null 或未列出的角色不启用；第三方产物用 `--path issue-tracker=<路径>` 指定）。没有记录或仍有未接受提议时，`plan` 会报错并打印该跑的命令。旧安装先 `resolve --from-config --accept-proposals --write` 迁移。
   装第三方 skill 前后：装前 `caps --snapshot` 记文件清单，装完 `caps --policy-diff` 只读对比；政策外新增或修改（含 `.claude/`、`.scratch/`）退出 1，汇报里列出并问用户怎么处理。来源只支持固定路径且在政策外时 `caps` 标「不兼容本仓文档政策」，不推荐安装。
5. **出计划**：
   ```bash
   python3 <skill>/engine/harness.py plan --root <仓> --survey <scratch>/survey.json --role frictions=none --out <scratch>/plan.json
   ```
   给了 `--survey`：包、平台、角色映射取调查结论（命令行参数优先）；调查没填完、或调查后规则文件又变了，计划带错误。裁定 override 的冲突：新建项目规则时自动写进「覆盖登记」，对应的守卫话题放行（`guard_allow`）；确认过的门禁写进「门禁与命令」表。
   读计划的 `summary`、`warnings`、`errors`、`adoption`（装完还要做的事）、每个 op 的路径。有 `errors` 不许 apply。把要写、要删的文件清单给用户看。计划里的 `.harness/paths.json` 与仓内记录不一致（计划生成后被人改了）时 apply 拒绝。
   **入口方式**（`--entry`）在出计划前跟用户定一次：**新装默认 `local`**——无论仓里有没有 `AGENTS.md` / `CLAUDE.md`，都不插标记块、不改原文，新建 `AGENTS.local.md` 与 `CLAUDE.local.md` 指向 `<安装目录>/ENTRY.md`，已有这两个文件时只在末尾追加一段带标记的指向，卸载时移除。`--entry repo` 仍可显式选：写根 AGENTS.md 标记块、随仓库提交，队友 clone 即得（团队共享的旧方式）。`local` 不改也不新增任何会被提交的文件——缺的角色落点改到 `<安装目录>/local/<角色>/`，已有落点照用不建，适合公共/开源仓或不是 owner 的共享者，代价是队友各自安装。安装目录被 gitignore 时新装同样默认 `local`；没被忽略而选了 `local`，计划会警告先补 `.gitignore`。已装过的仓省略 `--entry` 沿用记录，换方式用 `--entry repo|local`：切换会拆掉另一种方式写的入口（repo→local 只拆自己插入的标记块与新建未改的 CLAUDE.md；local→repo 移除 `<安装目录>/ENTRY.md`、两个 `.local.md` 里的指向段，并删掉安装时新建且未改的文件，不留死指针）。这是通用模式，不预设任何仓的政策；某个仓要「只留必要文档」就选 local。日常产出的过程文档（现状、术语、欠账、调研、工作区…）也要完全不入库时，把对应角色的落点映射到 `<安装目录>/local/<角色>/` 或设为 none——这属于仓的政策，由清单或 `--role` 决定，不由 skill 替仓做主。
   **安装目录**（`--harness-dir`）同样在出计划前定：默认 `.harness/`；仓或使用者要求把本地内容收进一个目录（如 `.personal/`）时给 `--harness-dir .personal/harness`，并用 `--role` 把个人规则、scratch 等落到同目录下（如 `.personal/`、`.personal/scratch/`）。只接受仓内相对路径：拒绝 `..`、绝对路径、`.git/` / `.github/` / `.claude/` 和 shell 元字符。引擎按脚本自身位置识别安装目录，把规则正文、README、检查项与命令一并改写成实际目录（`vendor/.harness` 这类名字也不会叠加前缀）；以 `.` 开头的顶层目录不受文档政策 `allowed_roots` 约束，但 `.git/` 等工具目录一律拒绝。skill 不替仓决定目录，只按仓的规则或使用者的要求放。
6. **落盘**：`python3 <skill>/engine/harness.py apply --plan <scratch>/plan.json`。先写 `<安装目录>/paths.json`，再校验每个文件的基线哈希（期间被改过就拒绝），只允许写已记录的角色/符号键路径、`<安装目录>/`、清单允许的 `spec/`、工具适配器与本机入口文件；备份到 `<gitdir>/harness-backup/<时间>/`，失败自动回滚。
7. **接管**：`python3 <仓>/.harness/harness.py adopt` 列出装完还要做的事（搬项目规则、删重复段、改裁定为 harness 的冲突原文、补覆盖登记和门禁、CLAUDE.md 引用、补项目概览、盲测）。保留原文意思，不改写含义；**动用户原文前先列清单给用户确认**。做完 `adopt --done <项> [--note …]`；用户不要的 `adopt --skip <项> --note 原因`。
8. **验收**：按 `references/acceptance.md` 做完全部项目（validate、断链、入口可达、盲测题），通过后 `adopt --done acceptance`，在报告里逐项写结果。
9. **汇报**：装了哪些包、角色映射、新建了哪些文件、搬了哪些项目规则、警告及处理、没做的事。不 commit、不 push，除非用户明确要求。
