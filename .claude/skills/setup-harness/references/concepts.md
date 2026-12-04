# 核心概念

> 本文回答：setup-harness 的设计原则与各机制是什么、为什么这样。agent 要弄懂某个机制再读，不必每次都读。

- **装什么只在安装那一刻定**：skill 只带候选（流程、规则包、单条规则、红线、检查、钩子）和推荐理由，不带「总是安装」的固定集。方案的 `selection` 逐项列出每个选择、理由和改法，用户确认的才装，选择写进 `.harness/config.json`。升级不静默加东西：新版本的新规则、红线、检查列为「新的可选项」，不 `--accept-new` 就记进 `rejected`（「升级时未选」）。
- **引擎出候选，agent 判断，人拍板，引擎确定性执行**：引擎认不出的东西（仓库类型、流程体系、skill 的做法）一律变成 survey 里的 TODO，由你读原文后填，不默认、不跳过。
- **core**：9 条红线（第 9 条：新增或改变的行为没有场景和引用它的测试，不许报完成）、新行为路径、情境分流、规格是真源、测试先红等。推荐装；单条红线或规则用户明确不要，用 `--reject 编号:原因` 记成覆盖登记，入口、守卫、brief 按此调整。
- **仓库类型（kinds）**：detect 给多标签类型（code、frontend、iac、data、notebook、docs、config、monorepo…）及识别依据，每类规定「场景的可执行证据」长什么样（iac 是 validate / plan / 策略检查，不硬要单元测试）。monorepo 的子工程各自定类型和门禁。认不出是 unknown，survey 留 TODO。
- **已有体系承接（adapters）**：OpenSpec、spec-kit、Kiro、Gherkin、BMAD 在场时由它承接规格角色和规格变更，harness 让位，不另起第二套；trace 按它的场景格式扫。不认识的体系在 survey 的 `adapt` 段由你填同样字段。
- **门禁与防腐检查（gate）**：config 的 `checks` 清单 = 推断的门禁命令 + 内置防腐检查（validate、trace、红线脚本）+ 你为本仓提出的专属检查（脚本放 `repo-rules` 下的 `checks/`，项目自有）。`gate --fast` 提交前、`gate --full` CI 与收工；接进 husky / lefthook / pre-commit / 裸钩子要用户同意（`--wire`），CI 只打印片段。
- **场景包选装**：`coding`、`testing`、`planning`、`research`、`docs`、`dispatch`、`release`、`ui-design`、`multi-repo`。每包的 `pack.json` 写了 `when`（选装条件）。怎么判断见 `references/profiles.md`。
- **切入阶段安装时选**：每个人切入流程的点不同（有的只有一句话，有的已有设计稿，有的已开发完只要审查）。plan 会提示还没选；agent 按画像带理由推荐（例：仓里没有界面就建议不选「界面」），用户确认后 `plan --stages 需求,开发,评审`（六段：需求、界面、设计、开发、测试、评审；`+设计` 之后补，`-x` 去掉）。只装选中阶段的专项规则与包（编码包依赖测试包，依赖会保住），红线与情境分流永远装；没选过就不裁剪，沿用画像选包。跳段不免门：缺的产出记进 `gates.md`。升级新增阶段只列为「新的可选项」，不自动加。
- **来源包推荐**：缺口时 `caps` 列出注册表里的来源包（Matt、Intent、Impeccable、addy 的 agent-skills）及风险；用户已有的先用，安装范围让用户选（推荐当前项目），检测项目与全局两处；只打印命令，绝不自动安装。
- **先选后装再生成**：顺序固定——`caps` 看缺口与推荐 → 用户逐个决定装不装（要装的选范围，推荐当前项目）→ agent 经同意运行安装命令，并用 `caps` 确认装好；`caps` 打印的前置（needs，如 matt 的 `setup-matt-pocock-skills`）由 agent 自己读该 skill 的说明去初始化完，skill 本身只知道大概，选项按我们的角色落点选（本地 markdown 等）；注册表 `init.artifacts` 用符号键（如 `issue-tracker`）登记初始化产物，落点从 `.harness/paths.json` 解析，未解析时 `caps` 标「未定」并给 `resolve --path` 命令，产物缺了 plan 报错、`caps` 标出未初始化（用户自己的 skill 与新装的一起算）→ `plan --pack-choice 来源=install|skip` → `apply`。没选完、选了装却没装好，plan 报错、apply 拒绝，不提前生成 harness。用户说「你帮我定/不想操心」就用 `--pack-choice auto`：按注册表默认代为决定（高风险带钩子的包默认跳过），agent 直接装完再生成，并把代定结果告诉用户。
- **缺 skill 的候选**：`caps` 报缺口后，agent 用「找 skill」只读地查，把候选用 `plan --suggest 能力=名称|出处|可信度|理由` 记下（可信度 vetted/seed/community），**绝不自动安装**；用户拒绝用 `--suggest-decline` 记下不再重提；没候选走兜底规则，阶段与门不降级。
- **平台专项按需装**：规则带 `> 适用平台：web|desktop|mobile` 标签的，只在仓库的界面平台对得上时才装（桌面端仓拿不到网页端规则）。detect 按依赖和工程文件判断平台（套壳桌面应用不另算 web），写进 config；判断错了用 `plan --platforms web,desktop`（`auto` / `none` / `+x` / `-x`）。
- **常驻开销有上限**：每次会话都在上下文里的只有 AGENTS.md 标记块（约 1k token，lint 卡 3000 字节）和钩子注入的 brief；其余规则靠链接按需读。
- **文档角色与路径记录**：规则里提到的文档位置（项目规则、坑、现状页…）都是**角色**，不是写死的路径。源文件只写 `{role:角色名}`，安装前动态解析：命令行 `--role` > `docs/manifest.json` 的 `agent_roles` / `install_paths` > 已有 `.harness/paths.json` > 仓库已有结构 > 提议。提议必须显式接受（`--accept-proposals` / `quickstart --yes`），记录进 `.harness/paths.json`（角色、来源、kind、允许根），安装件才按记录渲染；未启用显示「（本仓未启用：角色名）」，不回落到默认路径。有清单时清单是权威：`null` 或未列出的角色不启用，落点必须在 `allowed_roots` 内，不新建清单外文档。`plan` 没有记录就报错并打印 `resolve` 命令；`apply` 只写已记录路径。映射表渲染在目标仓 `.harness/README.md`，脚本用 `python3 .harness/harness.py role <角色>` 取路径。个人规则用 `personal` 角色：默认装到 `.harness/personal/`，内容由目录内的忽略规则挡住、不随仓库发布，卸载保留；项目通用规则仍放 `repo-rules`。第三方产物用符号键（如 `issue-tracker`）记录在同一份 paths.json，`caps --snapshot` / `--policy-diff` 核对装第三方前后的政策外改动。
- **所有权**：`.harness/` 归 harness，项目不改（改了升级会生成 `.harness-new` 旁路文件）。`AGENTS.md` 里只有 `HARNESS:BEGIN/END` 标记块归 harness，其余归项目。新建的 `AGENTS.md`、`CLAUDE.md`、文档入口创建一次后归项目。
- **项目优先**：项目自己的规则写在 `repo-rules` 角色里，冲突时项目规则优先，需在「覆盖登记」表里写被覆盖规则的**编号**。
- **规则编号**：每条规则在 `rule-ids.json` 有固定编号（`C-07`、`PLAN-03`…），永不复用；删规则时编号移进 `retired` 并写去向。validate 校验覆盖登记对得上编号；升级时被覆盖的规则有改动或退役，plan 会提醒复核。
- **能力与 skill**：规则正文只写能力名（需求拷问、切票、评审…），`capabilities.json` 决定用谁做：项目指定（`--cap`）> 推荐名单里本机已装的 skill > 内置兜底规则。缺口只提示，**永远不自动安装**；用 find-skills 搜到的候选按不可信内容处理，装前审阅并经用户同意。维护推荐名单见 `references/iteration-standard.md` 的「维护能力注册表与来源包」。
- **主链状态机**：`harness.py next` 读最新工作区（`.scratch/<YYYYMMDD-名字>/` 里的 gates.md、spec.md、issues/）告诉 agent 当前在哪段、用什么能力、怎么算过。人裁定点在 gates.md 记门，★ 门附用户原话。
- **安装登记与反哺**：每次 apply 在 `~/.agents/harness-registry.json`（`HARNESS_REGISTRY` 可改）记一笔，`registry` 列出哪些仓可升级、已不存在；`harvest` 遍历这些仓的坑、卡点、项目规则、评审记录，找出跨仓重复的经验，作为吸收的原料。
- **钩子**：引擎只在用户安装时同意（`--wire`）才往项目的钩子管理器里加一行 `gate --fast`，卸载时撤掉。会话钩子是否注入也在安装时定（survey 的 `hooks` 段）。插件自带两只会话钩子：SessionStart 注入进度和防腐警告数；PreToolUse 守卫在执行前拦下碰红线 2 的 Bash 命令（整批 add、stash、`reset --hard`、`clean -f`、强推、删或挪会话前已有的改动），默认问用户，`plan --guard deny|off` 可改；项目登记覆盖过的话题（如项目约定用 `git add -A`）由装前调查或 `--guard-allow` 放行。装好或升级后的第一个会话，SessionStart 钩子会提示 agent 先跟用户交代装了什么或升级变了什么。不用插件时的接法和 CI、预提交接法见 `references/hooks-ci.md`。
