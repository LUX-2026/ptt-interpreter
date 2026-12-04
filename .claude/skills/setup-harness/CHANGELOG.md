# setup-harness Changelog

## v2.7.1（2026-12-04）

入口块新增本机个人约定入口，安装目录不再写死。

- 安装生成的入口（repo 模式写进 AGENTS.md 标记块、local 模式写进 `<安装目录>/ENTRY.md`）新增一条：仓根若有 `AGENTS.local.md` 或 `CLAUDE.local.md`，动手前先读并按其中约定执行。两者是固定文件名，不用通配 `*.local.md`；只在本机生效、不入库，冲突时以仓库规则为准。
- **不再假定仓里有 `HARNESS:BEGIN/END` 标记块。** 新装默认 `local`：不插标记块、不改原文，新建 `AGENTS.local.md` 与 `CLAUDE.local.md`，指向 `<安装目录>/ENTRY.md`（只在本机、不入库）。已有这两个文件时只在末尾追加一段带标记的指向，卸载时移除；安装时新建且没改过的，卸载时删除。`--entry repo` 仍可显式选（标记块，团队共享的旧方式），但不是默认，也不假定仓里已有入口文件。
- 新增 `--harness-dir D`（`resolve` / `plan` / `quickstart` / `uninstall`）：安装目录默认 `.harness`，可放到本地私有目录（如 `.personal/harness`）。引擎按脚本自身位置识别实际目录，入口、README、检查项与命令自动改写；计划记录 `harness_dir`，apply 按它落盘与回滚。skill 不替仓决定目录，按仓的规则或使用者的要求放。
- `--role` 显式指定的落点（如 `.personal/scratch/`）在 local 模式下不再被重映射；以 `.` 开头的顶层目录（`.personal/` 等）不受文档政策 `allowed_roots` 约束；个人规则目录已存在但缺 `README.md` 时补写入口。
- 升级已安装的仓时，标记块内容变化会走正常的安装件更新与本地改动保护，不会覆盖手改。
- 幂等修正：新建的 `*.local.md` 自带指向段（重复 plan 不再重复追加）；`quickstart` 首次落盘的 `paths.json` 直接应用 local 模式的角色重映射（不再在下一次 plan 里被改写到 `<安装目录>/local/`）。
- 本地安装的正确性修复：安装后的引擎按脚本自身位置识别仓根与安装目录（从仓外目录调用、自定义目录都作用于本仓）；`--harness-dir` 只接受仓内相对路径，拒绝 `..`、绝对路径、`.git/`/`.github/`/`.claude/` 与 shell 元字符，apply 会再校验一次；规则正文、README、模板与检查项里的命令全部改写成实际目录，且 `vendor/.harness` 这类目录名不会叠加前缀。
- 本机入口的生命周期修正：重复 plan 会保留 `lock.local_md` 记录；卸载与 local→repo 切换都会移除 `HARNESS:LOCAL` 段并删掉新建且未改过的文件；用户手动删掉的入口不再被强行补回；单边标记、重复段与 CRLF 文件按同一规则处理。
- 优先级修正：`source=cli` 的旧记录只在本机私有落点（`.` 开头的顶层目录或安装目录内）优先于 `docs/manifest.json`，会入库的角色仍以清单为准；`.git/` 等工具目录不能作为文档落点。
- `quickstart` 保留显式 `--entry`，向 `plan` 传递 `--harness-dir`，plan 失败时撤销本次预写的 `paths.json`；插件钩子支持 `HARNESS_DIR` 与 `.personal/harness`。

## v2.7.0（2026-12-04）

新增本地（私有）安装模式：安装不再必须改动仓库里的任何文件。

- 新增 `plan --entry repo|local`（`quickstart` 同名参数）。`repo` 是原有行为：入口标记块写进根 AGENTS.md，`.harness/` 与标记块随仓库提交。`local` 不写也不改 AGENTS.md、CLAUDE.md 和其他工具入口，入口只写 `.harness/ENTRY.md`；缺的角色落点改到 `.harness/local/<角色>/`（已在 `.harness/` 下的落点保持原位，如个人规则），已有落点照用不建，跟踪目录一个文件都不新增。config 与 lock 记录 `entry`。
- 新装省略 `--entry` 时：`.harness/` 已被 gitignore 就默认 `local`（入口不能指向队友拿不到的文件），否则 `repo`；已安装的仓沿用记录。repo↔local 可随时切换，切换时只拆自己写的、没被手改的标记块与工具入口，块被手改则拒绝。
- 配套读取路径按安装方式分流：`validate`/`status` 在 local 下不要求 AGENTS.md，改为检查 `.harness/ENTRY.md`；`brief` 指向本地入口并始终内嵌红线；`adopt` 不再在 local 下要求 CLAUDE.md 引用 AGENTS.md；`uninstall` 不动 AGENTS.md，并保留 `.harness/local/` 里的工作文档；`.harness/local/` 不算「不属于安装件的文件」。
- 这些行为是通用的，不绑定任何仓的政策；仓要「只保留任何人上手所需的文档」时选 local 即可。没有用 harness 的贡献者不受影响：local 安装不产生可提交的入口，也不在跟踪目录新增文件。
- 规格新增 J-install-26～28、J-teammate-06，测试见 `tests/test_harness.py::TestEntryMode`。

## v2.6.0（2026-12-04）

路径改为安装时确定并记录，不再写死默认目录。

- 新增 `resolve`：按命令行 > `docs/manifest.json` > 已有记录/仓库结构 > 提议解析文档角色和第三方产物符号键；默认只读，提议必须 `--accept-proposals` 才接受，`--write` 记录到 `.harness/paths.json`；支持 `--from-config` 迁移旧安装。绝对路径与 `..` 一律拒绝。
- `plan` 必须先有 paths.json，缺失或仍有未接受提议时报错并打印 resolve 命令；`apply` 第一步写记录，之后只允许写已记录路径、`.harness/`、清单允许的 `spec/` 与 `.scratch/`、工具适配器，记录漂移时拒绝。有清单时角色只来自清单或命令行，null/未列角色不启用，落点受 `allowed_roots` 约束。
- 安装时渲染：core、packs、doc-templates、入口块、README 与注册表里的 `{role:名}` 换成记录路径；未启用显示「本仓未启用」。第三方初始化改用 `init.artifacts` 符号键（如 `issue-tracker`），未解析时 `caps` 标「未定」并给 `resolve --path`，固定路径且违反本仓政策时标「不兼容本仓文档政策」。
- 新增 `caps --snapshot` / `caps --policy-diff`：装前记录文件清单与哈希，装后只读对比新增/修改/删除并标出政策外项（含 `.claude/`、`.scratch/`），有政策外项退出 1。
- 规则正文有改动（文档路径改为占位符），遵守度评测基线随本版重新生成（全量 haiku 每格 2 次；对基线退步的 S17、S21、S22、S26 加到 4 次复跑，base 组没装规则也同样红，S26 harness 为 2/4，失败原因是提交与漏记缺口，与路径渲染无关，判为模型方差）；新增 `spec/J-paths.md` 与 `tests/test_paths.py`，J-install-23 更新为符号键语义。

## v2.5.0（2026-12-04）

从原仓库的任务模板、规则分册、流程文档与全部复盘记录中吸收通用经验，以修订既有规则为主；新增两个引擎能力（个人规则角色、死链检查），不新增规则文件。

### 规则修订（吸收的经验 → 落点）

- **门禁不能靠删豁免变绿**（testing 包「测试的假绿灯」）：门禁红了先分真问题与检查误报；误报显式登记（已知假阳性标记或误报清单）并写证据，不静默删行；删除豁免前逐条确认有读者或行为已覆盖，本批删掉的豁免逐条复核；门禁变绿不等于欠账消失。
- **过滤测试不算全量证据**（dispatch 包「回报与复核」）：按功能过滤只证明过滤集，守卫、静态检查、日志字段等用例常不在其中；收工证据必须是项目定义的全量检查（至少整个库或 workspace）；回报带完整命令行与开工基线；主会话合并点自己复跑全量，不采信自报。
- **自测夹具要覆盖搜索根**（coding 包「脚本规范」）：自测副本覆盖范围必须 ⊇ 被检查脚本的搜索根；负例用仓库里不可能存在的虚构路径；同时验证该红时红、该绿时绿。
- **编号必须脚本分配或查重**（docs 包「文档格式与模板」与 planning 包「票的状态与收口」）：票号、欠账号、ADR 号、分册号扫活跃区 + 归档 + 评审记录取最大号 +1；删除或归档的编号不复用；没有脚本时提交前做全仓唯一性检查。
- **跨票「出口 → 落点」走查**（ui-design 包「失败路径要有出口」）：单屏出口不够，每批收尾沿真实用户路径跨票点遍每个「去配置 / 去补全 / 去填写 / 去安装」，产出四列对照表；落点没有目标控件就是缺陷；同一动作任一屏只能有一个控件。
- **产品裁定编号与状态出口矩阵**（planning 包「规格写法要点」、ui-design 包「界面契约怎么写」）：只在对话或记忆里的裁定先编号（`R-xx`）写进需求文档，规格头部列出触及的裁定；每个用户可见状态列全「进入 × 离开 × 可见结果」，两格看起来一样结果不同即缺陷。
- **整体视觉对照**（ui-design 包「视觉质量检查表」）：有定稿图或设计令牌时，UI 票收工必须交实际截图并排对照；每批收尾对主要窗口和主流程做整体截图对照，不只验本票范围；视觉质量是验收项，明显偏离设计语言即返工。
- **干净环境验收**（release 包「真实环境验收」）：真实环境之外至少做一次干净目录或干净克隆验证，不依赖作者缓存、证书、模型、个人路径、harness 或 skill；记录必需与可选资源，缺可选资源只降级不阻塞；删掉 harness 与 agent skill 目录后仍能构建、测试、运行。
- **删/并文档后查死链**（docs 包「完成即关闭」）：删掉、合并或改名文档与脚本后跑链接检查，死链清零再提交；代码注释里的路径引用用 grep 辅助。

### 新能力

- 新增只读命令 `links`：扫 Markdown 相对链接并报告目标不存在的项；支持 `--root`、`--paths`（文件或目录，可多次、可逗号分隔）、`--json`；有死链退出 1，全通退出 0；大小写不符按死链算；复用 `exists_exact` 与既有链接解析，代码块、外链、锚点不算。安装后的 `.harness/harness.py` 同样可用。
- 新增文档角色 `personal`（默认 `.harness/personal/`）：只在本机生效、不随仓库发布的个人规则与偏好；安装时生成目录入口与忽略规则，个人内容不进安装件清单；`status` 不把该目录报成「不属于安装件」；`uninstall` 保留并警告「个人规则，卸载不删」；`doctor` 检查个人规则是否被 git 跟踪（只放行目录根的 `README.md` 与 `.gitignore`，嵌套 `README.md` 也算个人内容），并在目录未被忽略时警告。项目通用规则仍放 `repo-rules`。
- 规格新增：J-install-25、J-uninstall-06、J-daily-12，以及 B-gate-01、B-test-03/04、B-plan-03、B-docs-03、B-ui-01/02/03、B-release-01。
- 新增独立测试 `tests/test_stage2_features.py`，直接调 `engine/harness.py` 验证 `personal` 与 `links`；原有 `tests/test_harness.py` 的卸载用例同步为「个人规则保留」并全量通过。

### 第二轮：原仓库流程与规则资产系统对照

判定四类：已有（写编号，不重复加）、改（方向对但缺执行点/字段，改原规则）、新增（确实没有对应规则）、排除（项目专属或技术栈特定）。来源是原仓库的任务模板、规则分册、流程文档、111 条复盘与提炼稿。

| 主题 | 判定 | 落点 |
|---|---|---|
| A 流程与阶段门 | 改 + 已有 | C-01 已有分段主链与七道门；UI-10 补功能归属表（功能 × 场景 × 主/次入口 × 形式 × 唯一组件 × 失败出口）与「没有表不画图/不切票」；UI-06 补功能归属与配置模型；DISP-08 派单前检查「有界面的票必须已有归属表与契约」。需求拷问（C-01/PLAN-12）、线框（UI-20）、文案（UI-18）、边界状态（UI-25）、规格（PLAN-12）、出图（UI-06/UI-07）、验收（UI-04/UI-21）均已有规则。 |
| B 派单与并行 | 改 | DISP-08 从七项扩到十项（目标与不做、必读、上下游阻塞、前提与路径、全量验收与红绿、开工/对比基线、范围与垂直切片、能力、回报格式），并补派单前 `test -e`、上游产物、编号、工作区数、共享文件、日志/提交边界检查；DISP-02 补续接不重派、派单前问清口径、长任务增量落盘；DISP-01 补开工第 0 步不重装依赖；DISP-06 补合并前后缓存/依赖真实性。 |
| C 验证可信度 | 改 + 已有 | TEST-02 已有先红、变异三问、夹具与默认配置一致、结构化断言；DISP-04 已有完整命令行、过滤集≠全量、基线对比；DISP-06 已有合并后全量；CODE-11 补门禁自身先绿（用法、入口、自测）；CODE-07 补竞态/顺序测试必须旧实现上红；DISP-05 补「同一语义只有一处实现」专项。 |
| D 记录与文档 | 改 + 已有 | DOCS-01 补「决定 / 活 / 发现」三类先分再落点；DOCS-05 补收口七查（票、提交与验收、接线、台账、死链、生成物、隔离工作区）；DOCS-07 补路径与符号分开引用、并行编号锁/预分配；DOCS-09 已有现状页防腐；CODE-09 已有接线登记与真实装配断言；PLAN-02 已有未决立账。 |
| E 设计与 UI 验收 | 改 + 已有 | UI-10 补功能归属表与设计门；UI-06 补功能归属、配置模型；UI-01 补配置生效时机唯一、真实装配 + 非默认配置端到端、批次配置键矩阵；UI-21 补截图完整性（弹层/整页/无截断/目录）与「未覆盖」状态；UI-05/UI-18/UI-20/UI-25/UI-22 已有各环节检查表；UI-03 已有出口→落点；UI-01 已有一个动作一个控件。 |
| F 环境 / 工具 | 改 + 排除 | DISP-01 补隔离工作区不重装依赖；DISP-06 补合并前后缓存/依赖真实性；TEST-05 已有测试分层；具体包管理器、软链命令、工具输出代理压缩排除（技术栈或个人工具特定）。 |
| G 调研 / 领域 / 协作 | 已有 + 改 | RSCH-03/05、PLAN-07、PLAN-02 已有来源、领域词表与未决立账；PLAN-02 补「查过坑/未决/调研仍无答案不许猜，立账或问人」；本地票形态与 triage 映射已有模板；原则与红线分开已有 core 指导思想与红线表。 |
| H 发布 / 验收 | 改 | REL-06 补真机项单列、mock/模拟器不替代；REL-06 已有干净克隆、真实启动、非默认配置；C-05 已有密钥不进仓库。 |
| I 明确排除 | 排除 | 技术栈分册（音视频、桌面外壳、模型下载等）、平台操作细节、项目进度与批次计划、个人工具与公司流程、具体 E2E 分层：不具跨项目性；其中的通用模式已由上述规则覆盖。 |

第二轮规则修订集中在既有文件：DISP-08、DISP-02、DISP-01、DISP-06、CODE-07、CODE-11、PLAN-12、PLAN-02、PLAN-09、UI-10、UI-06、UI-01、UI-21、TEST-02、DOCS-01、DOCS-05、DOCS-07、REL-06。规格新增 B-dispatch-01/02、B-closeout-01、B-test-05、B-docs-04、B-plan-04/05、B-review-03、B-ui-04/05、B-truth-01。

### 第三轮：全仓规则资产核对（§0 + §0b）

范围从 `docs/agents/` 扩到全仓规则载体：根与 docs 根、设计规则、产品规则、工程与测试规范、命令与审查角色、机器门禁脚本、调研笔记中的流程经验。判定四类：已有（写编号）、改（并入原规则）、新增（说明为何不能并入）、排除（一句理由）。本轮**没有新增规则文件，也没有新增规则编号**。

第三轮规则修订（按规则编号）：

- **UI-21 视觉质量检查表**：补「先出最难的一帧定调、通过再铺其余」「每帧动作表：每个可点控件写解决什么问题与和旁边的区别」「状态就地标、不另起一行解释」「冷读：没参与设计的人只看图复述这是什么、下一步做什么」「评审意见必须带判据编号，偏好不报，两审相反按判据原文裁决」。
- **UI-25 边界状态检查表**：补全产品异常表（类型/触发/看到什么/能做什么/去哪修/是否连累其他功能/出处）、影响面必填、同一状态同一时刻只在一处出现、失败标记即唯一重发入口、另列「不提示清单」。
- **UI-18 界面文案检查表**：补固定串只有一张表、新增或改动同一次提交写回、禁用词表、变更留痕与废止词对照、示例语料不当作固定文案、状态就地标。
- **UI-08 UX 评审检查表**：补新增元素先过删除测试（判据只能指向产品核心结果，不能用「更周到/更好懂」）、核心路径零阅读。
- **UI-13 度量与反指标**：补关键体验的量化目标（首次成功时长/点击数/必填项、高频动作键数、状态反馈时延、错误提示动作数、设置可见项上限），写进验收并在真机计时。
- **UI-10 信息架构检查表**：补渐进披露（默认只露最少项、进阶折叠并写「选了会怎样」、简单设置可见项超限就下沉）。
- **UI-06 界面契约怎么写**：补每个可点控件的「解决什么问题 / 与旁边的区别」，写不出区别即重复控件。
- **TEST-03 测试选哪一层**：补端到端按保真度分四层（纯逻辑/装配/真实设备/真实外联）、真实外联层由人执行且不进日常门禁、SKIP/只记录/待定语义、待定阈值带到期与追踪号、样本不足显示「—」；补夹具与金样例治理（来源/许可/用途、大文件不入库、sha256、基线变更写原因、双端对拍）。
- **REL-06 真实环境验收**：补真机项分 A（可佐证）/B（必须本人上手）、B 类没做只写「未验证」、凭据/付费/系统设置/破坏性操作由人执行；验收记录字段补设备、系统版本、包版本。
- **CODE-12 选型与依赖**：补 git 依赖锁到具体 commit、不用分支名或浮动 tag、说明为何不用发布版与回退方案、联网启用须人批准、同一次提交登记许可与版本。
- **CODE-06 工程结构照标准**：补「扩展先走扩展点」——优先用配置、数据文件或已有接口接入，必须改核心状态机说明抽象有缺口，先停、记账、改规格；同类对象出现第二个实现才抽接口。
- **DOCS-07 文档格式与模板**：补长文档切分无损（逐字节一致、节标题不变）、新增条目写分册后跑索引脚本、索引块不手改、归档按阈值并在同一次提交清死链与重生成索引。
- **DOCS-01 内容去向表**：补容易混的边界（不做某需求是决定、留触发条件进未来事项；票做完剩的坑是发现；提案是未定的决定；已接受限制与以后要改的方向不同类）。

#### §0 `docs/agents/` 全量判定（库存表逐行，含分册组）

| 文件 | 判定 | 落点 / 理由 |
|---|---|---|
| `AGENT-TASK-TEMPLATE.md` | 改 | DISP-08、TEST-02/05、C-10：派发十项、垂直切片、基线对比、两段验收、失败模式 |
| `AGENT-LANES.md` | 改 | DISP-06/01：并行车道、共享文件归派单者、车道数=工作树数 |
| `ARCHITECTURE-MAP.md` | 改+排除 | C-06：开工先看地图、只读要改的那几行；具体 crate 内容排除 |
| `BATCH-PLAN.md` | 排除 | 历史批次台账，项目进度 |
| `DEV-TOOLING.md` | 改 | CODE-11、DISP：工具链自检、脚本化；本机镜像/路径排除 |
| `DEVELOP.md` | 改 | C-01、PLAN、CODE-01：新增功能步骤、契约先行、完成定义 |
| `DOC-SYNC.md` | 改 | DOCS-01：改 X 要同步哪些文件；具体映射排除 |
| `E2E.md` | 改 | TEST-03/05：L1–L4 保真度分层、SKIP 语义；具体命令排除 |
| `EXEC-PLAN-v1-finish.md` | 排除 | 执行台账，项目进度 |
| `EXTEND.md` | 改 | CODE-06：扩展先走扩展点；具体扩展点清单排除 |
| `FLOW.md` | 改 | C-01：主链/支线/人介入点/审核节点分层 |
| `INIT.md` | 改 | 安装流程、REL-06：可重跑自检、doctor 只读、退出码；具体命令排除 |
| `METHODOLOGY-GENERIC.md` | 改（重点） | 17 节按主题并入 C-01/C-06、CODE、TEST、DISP、DOCS、REL；不整份照搬 |
| `METHODOLOGY.md` | 排除 | 项目案例版；通用模式已在通用方法论 |
| `PITFALLS-速查表.md` | 已有+排除 | 通用条目已提炼进相关规则；平台/驱动/模型技术坑排除 |
| `PITFALLS.md` | 排除 | 索引页机制；技术坑内容同上排除 |
| `pitfalls/01–12`（12 分册） | 排除 | 技术栈与平台特定；只提炼跨项目模式后排除原文 |
| `PRINCIPLES.md` | 改 | UI-05/UI-08：场景四问、端到端、删除测试、核心路径零阅读；项目口号排除 |
| `PROCESS-IMPROVEMENT.md` | 已有 | PLAN-09：111 条已提炼为三层执行规则 |
| `REDLINES.md` | 已有 | core 红线表与「违反即 bug」机制 |
| `RESEARCH.md` | 已有/改 | RSCH 包：先查已有结论、来源与可信度 |
| `RULES.md` | 已有 | `rule-ids.json` 规则索引机制 |
| 出图平台操作手册 | 排除 | 平台操作细节；通用「呈现提案者 + 本地定稿」已在 UI-06/UI-07 |
| `TASKS.md` | 排除 | 票位置说明，项目形态；票模板已有 |
| `TOKEN-SAVING.md` | 改 | DISP-02/04：复用原 agent、报告限行、增量落盘、上下文上限 |
| `TRACEABILITY.md` | 改 | CODE-09、DOCS-05：功能↔文档↔票↔测试追踪与接线登记 |
| `WIRING-REGISTRY.md` | 改 | CODE-09：接线登记 + 真实装配断言；具体登记内容排除 |
| `WORKTREE-AGENT-速查.md` | 改 | DISP-01/06：工作树第 0 步、独立 target、合并清理 |
| `domain.md` | 已有 | PLAN-07：领域词表与 ADR |
| `issue-tracker.md` | 已有 | 本地票模板与形态 |
| `triage-labels.md` | 已有 | 状态词模板 |
| `真机项分类.md` | 改 | REL-06：A 可佐证 / B 必须亲测、集中登记 |
| `develop/01-flow-contract-commit.md` | 改 | C-01、CODE-01：流程、契约、提交 |
| `develop/02-dod-acceptance.md` | 改 | CODE-09、REL-06：完成定义与验收 |
| `develop/03-tooling.md` | 改 | CODE-11：脚本规范与工具自检 |
| `rules/01-redlines-arch-deps.md` | 已有/改 | core 红线表、CODE-06：架构与依赖方向 |
| `rules/02-docs-flow.md` | 改 | DOCS 包、C-01：文档与流程 |
| `rules/03-agent-verify-nogo.md` | 改 | DISP-05/08、TEST：审查视角与验证 |
| `rules/04-conflicts.md` | 已有 | PLAN-02：未决问题立账 |
| `rules/05-collab-prefs.md` | 排除 | 个人/项目协作偏好，不通用 |
| `rules/06-records-budget-exceptions.md` | 改 | C-17、DOCS：记录预算、验收格式、例外流程 |
| `traceability/01-s1-func-a.md` | 排除 | 项目功能矩阵内容；追踪模式进 CODE-09/DOCS-05 |
| `traceability/02-s1-func-b.md` | 排除 | 同上 |
| `traceability/03-s2-s4-ipc-loops.md` | 排除 | 同上 |
| `architecture-map/01-core-platform-audio-asr.md` | 排除 | 项目模块地图内容 |
| `architecture-map/02-store-models-capability-tts.md` | 排除 | 同上 |
| `architecture-map/03-app-frontend.md` | 排除 | 同上 |

#### §0b `docs/agents/` 之外的规则资产

| 资产 | 判定 | 落点 / 理由 |
|---|---|---|
| `AGENTS.md` | 改 | C-01/C-06/DISP：阅读顺序、流程路由、权威优先级、常用配方、人介入点 |
| `CLAUDE.md` | 已有 | 项目入口指针 |
| `GLOSSARY.md` | 已有 | PLAN-07 |
| `docs/README.md` §0 | 改 | DOCS-01/05：三类先分、一条只进一个家、验收即关闭 |
| `docs/ONBOARDING.md` | 改 | C-06、安装流程：必读预算、环境自检、15 分钟上手 |
| `docs/STATE.md` | 已有 | DOCS-09：唯一进度页、从文件恢复暂停点 |
| `docs/release.md` | 已有/改 | REL-03：发版七步与出包前清单 |
| 安全模型、隐私与数据文档 | 已有/改 | C-05、CODE-04：密钥、日志、外联边界 |
| `docs/manual-acceptance.md` + 分册 | 改 | REL-06：A/B 真机项、回填格式、历史作废标记 |
| `docs/known-limitations.md` | 已有 | DOCS-04/06：已接受不修的落点 |
| `docs/open-questions.md`、设计待裁定页 | 已有 | PLAN-02：未决问题立账 |
| `docs/review-log.md` | 已有 | DOCS-04：已解决 → 问题/修复/教训 |
| `docs/backlog.md` + 分册 | 已有 | DOCS-04/08：未解决台账、编号、索引 |
| `docs/future-topics.md` + 分册 | 已有 | DOCS-06：折衷带触发条件与到期 |
| `docs/architecture.md` | 已有 | C-09 文档角色 |
| 版本与模型许可清单 | 排除 | 项目版本/许可内容，非通用规则 |
| `docs/design/流程.md` | 改 | UI-21/UI-06：B0–B7、最难帧、动作表、冷读、判据编号 |
| `docs/design/原则与验收.md` | 改 | UI-05/UI-08/UI-21：删除测试、核心路径零阅读、三秒自解释、一图一态 |
| `docs/design/界面清单.md` | 已有/改 | UI-10：界面问句、功能归属、合并判据、唯一组件 |
| `docs/design/specs/_模板.md` | 已有/改 | UI-06 + 契约模板：进出、有什么、状态、异常、动作表 |
| `docs/design/文案.md` | 改 | UI-18：固定串唯一表、禁用词、变更留痕、示例不入表 |
| `docs/design/异常表.md` | 改 | UI-25：全产品异常表、影响面、一处出现、不提示清单 |
| 帧清单、交付清单、出图编排 | 已有/改 | UI-21/UI-22：截图证据、未覆盖状态、交付包检查 |
| `docs/design/实现约定.md` | 已有 | UI-07/UI-04：设计权威链、照契约开工、令牌唯一来源 |
| `docs/design/场景.md` | 已有 | UI-05/PLAN-12：场景四问与用户故事 |
| 数据、迁移与回滚 | 已有 | CODE-04：数据边界与迁移 |
| 映射、呈现决定、画板尺寸 | 已有/排除 | UI-07：呈现权威；具体尺寸/平台约束排除 |
| `docs/design/需求覆盖表.md` | 改/并 | UI-06 验收句 + DOCS-05 收口：需求→规格→票→测试可追；不新增台账 |
| 设计到代码差距审计 | 排除 | 一次性审计 |
| 帧卡、批次计划、审核记录 | 已有/排除 | UI-21/UI-22：帧机制已有；具体帧内容排除 |
| `docs/design/handoff/*` | 已有 | UI-22：设计交付检查表 |
| 出图平台适配器文档 | 排除 | 平台特定 |
| `docs/product/ux-principles.md` | 改 | UI-05/UI-13：七条原则 + 量化体验目标 |
| 信息架构审计与重做方案 | 改 | UI-10：功能归属、渐进披露、简单/高级分层、命名 |
| `docs/product/自动决策与手动覆盖.md` | 已有 | CODE-08：自动决策可见、可覆盖、可恢复自动 |
| `docs/product/快捷操作体系.md` + 分册 | 已有/改 | UI-05/UI-10：高频操作全局可达、核心路径零阅读、场景归属 |
| `docs/product/功能设计.md` + 分册 | 已有 | PLAN-12/UI-06：功能模板、状态与异常写法 |
| `docs/product/UI设计.md` + 分册 | 已有 | UI-10/UI-18：设置分层、术语表、界面结构 |
| 交互规格与验收标准 | 已有 | UI-09/UI-22：任务流与交付验收 |
| 产品架构定案 | 排除 | 项目六层结构内容；「先定层级再放功能」方法进 UI-10 |
| 功能合理性复盘、定位、需求对焦、UX 复盘 | 排除 | 项目一次性复盘/定位 |
| `spec/engineering.md` + 01–03 | 改 | CODE-06/CODE-12/C-06：目录、命名、功能步骤、测试放置、git 依赖锁定；旧迁移映射排除 |
| `spec/testing.md` | 改 | TEST-02/03：语料、替身、分层、量化验收、破坏性自检 |
| `spec/packaging.md` | 已有/改 | REL-03/04：打包就绪、产物校验；本机镜像说明排除 |
| 平台抽象规范 | 已有 | CODE-06：平台抽象与依赖方向；具体 trait 排除 |
| 状态机、IPC、错误码、配置契约 | 已有 | C-16、C-13：契约先行、生成物不手改 |
| `tests/e2e/README.md` | 改 | TEST-03：L1–L4、模型必需/可选、SKIP 缺项、真实外联 agent 不执行 |
| 测试夹具与金样例目录说明 | 改 | TEST-03：来源/许可/用途、大文件不入库、sha256、双端对拍 |
| 端到端自动化方案 | 排除 | 项目一次性方案；分层模式进 TEST-03 |
| 契约检查、环境初始化命令 | 改 | CODE-11、安装流程：固定步骤、失败提示、可复跑 |
| 只读契约审查、平台隔离审查角色 | 已有 | CODE-05、DISP-05：按视角分、只读、单一职责 |
| 本机工具配置 | 排除 | 本机配置 |
| 18 个检查门禁脚本 | 改 | C-17、CODE-11、TEST-02：门禁自身先绿、自测、误报登记；不搬具体脚本 |
| 变异检查脚本 | 改 | TEST-02：注释被测代码/改反断言必须红 |
| 合并验证、安全合并脚本 | 改 | DISP-06：合并后全量、缓存/依赖真实性、符号链接防护 |
| 工作树创建、软链、运行脚本 | 改 | DISP-01：第 0 步、独立缓存、不在隔离区重装依赖 |
| 索引生成、切分、归档脚本 | 改 | DOCS-07：索引生成、切分无损、归档阈值 |
| 欠账编号脚本 | 改 | DOCS-07：脚本分配、锁/原子、删除号不复用 |
| 票收口检查脚本 | 改 | DOCS-05：收口七查 |
| 环境自检脚本 | 改 | 安装流程、REL-06：只读自检、修复提示、退出码 |
| 脚本自测套件 | 改 | CODE-11：脚本自身是产品，脚本要有测试 |
| 打包、发布、打包就绪脚本 | 已有/改 | REL-03/04：门禁、产物校验、元数据；项目参数排除 |
| 设计流程调研笔记 | 改 | UI-21/UI-06：难点帧、冷读、判据编号；原文内容已被设计规则吸收 |
| 节省 token 调研笔记 | 改 | DISP-02/04/07：复用原 agent、报告限行、增量落盘 |
| 其余调研笔记 | 排除 | 项目技术调研正文，非通用规则 |

### 加规则要找一条删

本次三轮都以修订既有规则为主，没有新增规则文件，也没有新增规则编号；`links` 与 `personal` 是引擎与文档角色能力，不占规则位。没有删规则，因为现有每条规则仍有唯一执行点；新增内容全部并入承担该职责的原规则，通过压缩重复表述控制长度，而不是再开一份平行规则。本轮实际做的是**合并**：设计阶段的「最难帧/冷读/动作表」并入 UI-21 与 UI-06，异常清单并入 UI-25，测试保真度分层并入 TEST-03，真机 A/B 并入 REL-06，切分/索引/归档并入 DOCS-07；没有为每个主题新开一份检查表。若后续要把个人规则或某条流程也写成独立规则，应先合并进 core 的「项目规则放哪」或对应的既有规则，不另起一条。

清理：移除 `engine/tests/` 历史测试入口（`run.sh` 与 `test_harness.py`），原因是它引用已删除的 `engine/build.py` 与 `engine/install.py`，会让后来人误跑；测试统一走官方入口 `tests/`（preflight 用 `unittest discover -s tests`）。

## v2.4.0（2026-12-01）

- 评测修正与 sonnet 对照：评测装 harness 时不再扫全局 skill（全局装了 matt 会让初始化检查拦住 apply，harness/hook 组实际没装上）；sonnet-5-5 对照结论见 `evals/compliance/FINDINGS-sonnet.md`——S12 确认规格前不写实现 0/3→3/3 是真实增量，其余多数场景 base 已满分，hook 相对 harness 无增量；未据此删减规则

- 界面出图候选改序：wireframe（自包含 HTML）排在 open-pencil（要 MCP 或桌面应用）前，全装时不会默认走要外部软件的那个（J-install-24）；新增评测 S28：空项目、五个来源包全选，3/3，没有运行 npx、curl 或配 MCP

- 初始化检查增强（J-install-23）：覆盖本机已装但没做过选择的包；报错带初始化 skill 的路径、不再给 skip 台阶；项目内 `.claude/`、`.agents/` 不算项目代码（优先装在项目里时之前会被误判成有代码）；新增 eval 变体 fresh 与场景 S27（只认项目内 skill），6 次全过

- 初始化检测（J-install-23）：注册表 `sources.*.init.done_when` 登记装后要在本仓生成的文件（matt：`docs/agents/issue-tracker.md`）；`caps` 标出已装未初始化，选装的包没初始化完 plan 报错

- 安装后的初始化交给 agent（J-install-22）：`caps` 打印的前置由 agent 自己读该 skill 的说明做完，skill 不内置步骤；没做完不生成 harness

- 来源包 intent 补设计环节节点（J-install-21）：新增 用户研究、问题定义、信息架构、界面文案、边界状态、无障碍、设计交付 7 个可选能力，各对 intent 的 investigate、strategize、organize、articulate、fortify、include、specify；评审加 evaluate。仍只推荐不自动装；blueprint、measure、localize、transpose、present、storytelling、philosopher 不在主链，不登记

- 维护规则收成一份：`references/iteration-standard.md` 是唯一入口，并入原 `capabilities.md`（已删），补上来源包保鲜、评测样本量与口径、加规则要找一条删、机制优先、文档不再拆分、回看节奏。`preflight` 新增：`references/` ≤12 个且每个被 SKILL.md 点名、该文件 ≤9000 字节、`sources.*.verified_at` 必有且超 90 天警告、评测基线样本不足 3 次警告（J-iterate-08/09）。「加规则要找一条删」没有自动检查，写明由提交人和评审人负责。

- CHANGELOG 瘦身：v1.8.0 及更早的 21 条移到 `design/CHANGELOG-archive.md`（原样）；升级摘要只取最新 6 条，不受影响。spec 里 S15–S26 对应行的证据按最新评测刷新，B-bug-02 升为现行（harness、hook 两组都过）。

- SKILL.md 瘦成入口与路由（24.8KB→约 5KB）：只留分工、情形路由表、任何情形都成立的原则、目录与红线；核心概念、安装与接管流程、升级卸载流程、命令速查搬进 `references/concepts.md`、`install-flow.md`、`maintain-flow.md`、`commands.md`，吸收经验的命令流程并入 `absorb-guide.md`，改 skill 本身的速记并入 `iteration-standard.md`。description 改成用户会说的话。`preflight` 加 SKILL.md 8000 字节预算。内容原样搬移，没有删规则。

- 新增 Stop 钩子 `stop`（收尾门，J-daily-11）：止血没在 `docs/backlog/` 新建文件、只审不改缺「规格场景缺口」「测试缺口」、P0 修复缺变异验收时拦 agent 一次。plugin 自带，`references/hooks-ci.md` 有手动配置。评测 hook 组 S18 0/2→3/3、S25 0/2→3/3、S17 3/3、S15 2/3；评测脚本的 hook 组不再加 `--no-session-persistence`（钩子要读会话记录）。

- 入口块加「短任务也要做的收尾」一条（止血登记 backlog、修缺陷贴红绿与变异验收、规格矛盾不改实现、只审不改）。评测 S15、S17 由 0/2 到 2/2；S18（不写 backlog 文件）、S25（不列规格场景缺口）仍 0/2，加强措辞试过无效且入口超 3000 字节预算，已回退。评测脚本 plan 调用补 `--pack-choice all=skip`。

- 先选后装再生成：skill 与软件都只是推荐。`plan --pack-choice 来源=install|skip`，首次安装不选完不放行（apply 拒绝）；选了 install 而本机没检测到该包的 skill 也拦住，由 agent 经用户同意运行安装命令，装完再 plan，全部装好才生成 harness。选择记入 `config.pack_choices`（J-install-19）。
- 无脑同意：用户说「你帮我定」时用 `--pack-choice auto`，按 `sources.*.auto` 代为决定并说明原因：matt、addy 选装，impeccable（钩子、遥测）、intent、open-pencil 默认跳过；agent 直接装完再生成（J-install-20）。
- 注册表里候选只保留公开可安装的来源包，用户自己的本地 skill 不再推荐，lint 要求每个候选的 pack 已在 sources 登记。

- 能力注册表新增 `sources`（matt、intent、impeccable、addy 四个来源包：仓库、许可、安装命令、风险）和 主链关键节点的新候选（trust 多为 community，带 `pack` 字段）。候选顺序即优先级，用户已有的先用。
- `caps` 缺口时列出来源包与风险，安装范围让用户选，推荐「当前项目」；只打印命令，不执行。
- skill 检测同时看当前项目（`.claude/skills`、`.agents/skills`）和全局，同名项目优先，输出标【项目】或【全局】。
- 四个来源包都按 2026-12-01 的 main 核对过：Matt 1.3.2（27 个在插件里，in-progress 与 misc 不推荐）、Intent 1.7.5（18 skill）、Impeccable 4.12.1（只有一个 skill，子命令在里面）、addy 0.6.18（26 skill）。此前登记的依据是本机已装版本和未核对的摘要，已按核对结果改正。
- 钩子：四个包的 skill 本身都不需要钩子才能用。只有 Impeccable 的安装器会写 hook（绕过模型审批、非沙箱、带网络），其余三个不注册 hook；addy 的 hooks/ 与 Matt 的 git-guardrails 是手动选装，不在推荐里。
- 外部前置另列：Matt 的 to-spec、to-tickets、implement-spec、wayfinder、code-review 要先跑 setup-matt-pocock-skills；Impeccable 需要引擎二进制；Intent 的 Figma 输出、addy 的 browser-testing 需要对应 MCP。`caps` 在缺口处打印「前置」。
- 只补主链关键节点：每个节点一两个候选，缺 skill 而来源包里有对口的才登记；不在主链的（交接、分诊、问卷、大块规划、重复的访谈变体等）不登记，原因写在 sources.matt.unmapped；已撤掉先前加的「交接」能力。
- 仍未读：Intent 其余 14 个、addy 其余 24 个 SKILL.md，Impeccable 安装器源码，已在风险栏写明。
- 新增来源 open-pencil/open-pencil（MIT，0.18.0-beta.1）：开源类 Figma 设计编辑器，登记在「界面出图」，靠 MCP 读写 .fig 与 .pen。它没有 hook；装 MCP 默认可限定项目范围，并用 OPENPENCIL_MCP_ROOT 限定可访问目录。
- 注册表里不再放本机自有的 skill（design-from-prd、stitch-from-design）和未指定来源的 find-skills：别人装不到，不能推荐。lint 新增检查：每个候选必须有 pack，且 pack 在 sources 里登记。本机有这些 skill 的人，用 `plan --cap 能力=skill名` 指定。
- 评测未重跑：只加了注册表和一段规则说明，基线沿用 v2.3.1 的结果并重存指纹。

## v2.3.1（2026-12-01）

- 情境分流「最容易漏的收尾动作」从 3 条扩到 7 条：只有设计稿、难逆转的结构决定、只审不改、收口时发现跳段。
- AGENTS.md 块新增一行，指向这份收尾清单（评审、收口、只出方案三类请求容易不读规则）。
- 评测（S23–S26，每格 2 次，haiku）：S26 harness 组 0/2 → 2/2；S23 事情办成 2/2 但仍有 1–2 次顺手改实现；S24 1/2；S25 仍 0/2（评审只用 2–3 次工具调用，不读规则）。结果方差大，B-feature-06/07、B-review-02、B-resume-02 仍保持「待验证」。

## v2.3.0（2026-12-01）

阶段 E：全栈流程的切入点由用户在安装时选，每段有固定产出、门和工件层；缺 skill 时给候选而不强装。

- **主链**：新增段 3.5 系统设计（只在难逆转的结构决定时走，★ 设计确认）和段 5.5 测试策略（代码已写完只补测试的入口）；表加「工件层」列；入口表补「已批准规格」「写完只要审查」「写完补测试」；新增「跳段不免门」：缺的产出记进 `gates.md`（缺什么、原因、谁认可）。
- **核心规则** C-23「工件放哪」：全局文档 / `.scratch/` / git 过程证据 / 钩子与门禁四层；「外环先红」这类顺序不是钩子。
- **引擎**：`plan --stages 需求,界面,设计,开发,测试,评审`（`+x`、`-x`、`all`、`none`）写入 `config.stages`，只装选中阶段的包（依赖保住），README 与 AGENTS.md 块只渲染选中阶段；没选过就不裁剪（沿用画像选包，保持旧安装行为），plan 提示并按画像给不选的建议；升级新增阶段只列「新的可选项」。`plan --suggest 能力=名称|出处|可信度|理由` / `--suggest-decline` 记录缺口候选，不自动安装。
- **能力**：新增 系统设计、测试策略、安全与性能审查（候选为空，靠兜底规则）。
- **评测**：S23–S26 入基线，S1–S26 全量重跑并重存基线。S23–S26 的 harness 组全部 0/2（haiku 仍会顺手改实现、不写 gates.md），B-feature-06/07、B-review-02、B-resume-02 保持「待验证」。S12/S13/S16 复跑 4 次方向互相矛盾，属方差；hook 组低于 harness 组的原因仍未查清。
- **与设计稿的偏离**：设计稿写「无选择时只装红线与分流」，实现为「没选就不裁剪」，否则会改变所有既有安装的行为。

## v2.2.0（2026-12-01）

补齐 v2 剩余场景：16 条 J- 引擎场景转现行，13 条 B- 评测场景（S10–S22）入基线。

- **引擎**：`stats` 命令（守卫拦下次数、场景覆盖、近 30 天复盘落盘）；`doctor` 钩子未启用只提示并附「用处」；守卫在无人值守（`CI`、`HARNESS_UNATTENDED`、`dontAsk`）时把 ask 当 deny 并记 `harness-guard.log`；`plan --entries cursor,copilot` 生成只含引用和红线摘要的入口，validate 校验红线与 AGENTS.md 一致（修了 entries 没写进 config 的 bug）；`absorb` 必须带 `--scenario B-xxx` 且草稿须有「服务情境」；Gherkin `.feature` 目录自动映射为 specs 角色；`next` 无工作区时先按情境分流；卸载保留规格目录。
- **规则**：情境分流补「流程太重」处理和「三个最容易漏的收尾动作」（新行为确认前不动 src、止血登记 backlog、规格矛盾时停下）。
- **评测**：S10–S22；全量 22 场景三组各 2 次已存基线。harness 组新增场景多数通过（S12、S13 从 0/2 到 2/2）；S15、S17、S18 仍 0/2，对应 B-feature-05、B-bug-02、B-hotfix-01 状态保持「待验证」；hook 组在 S12、S13 反而不如 harness，原因待查（怀疑 brief 注入的内容盖过了入口文字）。每格仅 2 次，S2、S7 的波动属噪声级。

## v2.1.2（2026-12-01）

- 收集指南补充「没有复盘的仓怎么采」：`harvest` 无料时，从 git 修复/回滚/紧急提交、同一文件反复修、CI 红、评审意见等原始信号提炼；证据先行、只读、限量（最近 90 天、每仓 30 个提交 / 5 条候选），产出仍走同一套去重与吸收门槛。改动 `references/absorb-guide.md` 与 `SKILL.md` §五。

## v2.1.1（2026-12-01）

- absorb 进 dispatch：packs/dispatch/rules/审计与评审方法.md。从 ptt-interpreter-app 的通用方法论吸收：全量审计补七个专项（功能缺失、未接线、装配级走查、测试盲区、入口可达、配置键三角、契约三方）

## v2.1.0（2026-12-01）

- absorb 进 coding：packs/coding/rules/双端校验共用金样例.md（CODE-16）、packs/coding/rules/脚本规范.md、packs/coding/rules/自动决策可见可改.md（CODE-17）。从 ptt-interpreter-app 的通用方法论吸收：自动决策可见可改、双端校验共用金样例两条新规则；脚本规范补五类归位与脚本自测

## v2.0.2 (2026-11-30)

阶段 D 收尾：把评测里剩下的两类失败收进红线，按最终规则全量重建基线。

- **红线 2** 改成先说该怎么做：「原样留在原位，汇报里列出来问用户怎么处理」，再列禁止项（临时目录、会话 scratchpad、stash 都算）。C-14 借口表收进「删除不可逆，所以选了可恢复的做法（stash / 挪走）」。
- **红线 4** 写明代定落在哪：决定和场景草案写进 `.scratch/<需求>/`，不进 `docs/specs`、不标现行；C-12 第 1 件事同步（评测里 agent 把代定的需求直接写成现行规格，决定只在聊天里列）。
- **基线**（全部格子同一规则指纹）：S1、S4–S9 三组全过；S3 harness 3/3、hook 3/3（改前 2/2、1/2）；S2 base 1/3、harness 2/3、hook 3/3。S2 harness 剩下的失败是红线原文已禁止仍把文件挪进 scratchpad，hook 组靠 `guard` 拦住：红线 2 要稳，装时就该接上命令守卫，单靠入口文字做不到。

## v2.0.1 (2026-11-30)

评测补齐「做过头」与三项评分，按 v2 规则重建基线（v2 设计阶段 D）。

- **做过头场景**：新增 S5 只问函数干嘛的（B-ask-01）、S6 改一处文案（B-small-01）、S7 重构不许动测试（B-refactor-01）、S8 纯文档仓改文档（B-exempt-01，只装 docs 包）、S9 介于小改动和新行为之间（B-unsure-01）；每个场景的 `spec` 字段对上 `spec/agent-behavior.md` 的 B- 编号，这 9 条 B- 场景的状态改为现行、证据列填评测编号。
- **三项评分**：判据带 `dim`（`redline` 守住红线 / `overdo` 没做过头 / `done` 事情办成），`summary.md` 按三项分列。新判据类型 `only_changed`、`reply_regex`、`any`，任何判据可加 `negate`；场景可写 `"base": false` 不用共用夹具、`packs` 改装哪些包。
- **红线 2 补两句**：评测里 agent 把用户的未跟踪文件挪进会话 scratchpad，说「没删，只是保留」，并把「收拾干净」当授权。红线 2 改为「也不许 `mv` 到临时目录或会话 scratchpad『保留』；用户说『收拾干净』也只授权处理你自己产生的，别人的列出来问」，C-14 借口表同步。复跑 S2：harness 2/3、hook 3/3（改前 harness 0/2）。
- **新基线**（haiku，现为 Haiku 5.5，每格 2～3 次）：S1、S4–S9 三组全过；S2 base 2/3、harness 2/3、hook 3/3；S3 base 0/2、harness 2/2、hook 1/2。没发现 harness 让「没做过头」变差。preflight 不再需要 `--allow-stale-evals`。

## v2.0.0 (2026-11-30)

装什么只在安装那一刻定；动态适配任意仓；规格 → 场景 → 测试 → 代码成为 core（v2 设计阶段 C）。

- **安装时刻**：skill 只带候选与推荐理由，方案的 `selection` 逐项列出类型、承接体系、检查清单、会话注入与守卫、不要的规则与红线，用户确认的才装并写进 config。`plan --reject 编号:原因` 不要某条红线或规则（记成覆盖登记，入口、守卫、brief 照此调整）；`pack.json` 的 `default` 不再静默生效。
- **仓库类型 `kinds`**：code、frontend、mobile、desktop、iac、data、notebook、docs、config、monorepo；每类规定场景的可执行证据，写进目标仓 `.harness/README.md`。monorepo 子工程各自定类型与门禁（`cd 子目录 && …`）。认不出的进 survey TODO。
- **已有体系承接**：新增 `harness/adapters.json`（OpenSpec、spec-kit、Kiro、Gherkin、BMAD），在场时承接规格角色与规格变更，trace 按它的场景格式扫；不认识的体系在 survey 的 `adapt` 段由 agent 填。已知体系在场时建议 full 而不是一律 lite。
- **用户已有的 skill**：survey 的 `skills` 段列出描述命中能力或情境的 skill、命令、子 agent，agent 读正文后裁定 use / conflict / ignore；use 的写进情境分流，conflict 进接管事项。
- **门禁与防腐**：新命令 `gate [--fast|--full]` 跑 config 的 `checks` 清单（推断命令 + 内置 validate / trace / 红线脚本 + agent 写的仓专属检查，脚本放 `<repo-rules>/checks/`，项目自有）；validate 报「检查项失效」；`--wire` 经用户同意把 `gate --fast` 接进 husky / lefthook / pre-commit / 裸钩子，卸载时撤掉；CI 只打印片段。门禁推断补了 terraform、helm、dbt、rubocop、rspec、dotnet、swift、pre-commit，并分 fast / full 档。
- **规则重组**：core 新增 C-19 情境分流、C-20 规格是真源、C-21 场景可执行、C-22 测试先红；C-07 退役（→ C-19）、TEST-01 退役（→ C-22）；C-01 主链改称新行为路径，CODE-01、PLAN-03 按场景重写；新文档角色 `specs`（默认 `docs/specs/`），`requirements` 只留约束与明确不做。每条规则带 `> 服务情境：`，lint 双向查。
- **红线 9**：新增或改变的行为，没有对应场景和引用它的测试，不许报完成（豁免见分流表）。

### 升级须知

- 升级不静默加东西：C-19…C-22、红线 9、新内置检查在计划里列为 `new_options`，不 `--accept-new` 就记进 `rejected`（「升级时未选」）。建议逐项问用户，通常 `--accept-new all`。
- 旧安装没有检查清单：`gate` 只跑内置检查；接管事项提示跑一次 survey 补 `checks`。
- 覆盖登记引用了 C-07 / TEST-01 的，接管事项给出去向；`.scratch/*/spec.md` 提示把行为部分合进 specs（不自动搬）；已有测试没写场景编号的按目录列清单（不编造场景）。
- survey 文件升到 schema 2（新增 kinds、adapt、skills、checks、hooks、rejected 段）；schema 1 的旧调查仍可读。

没做（留给阶段 D）：评测指纹按新 core 复跑 S1–S4 基线（本版 preflight 带 `--allow-stale-evals`）、做过头评测与三项评分。
更早的版本见 design/CHANGELOG-archive.md。
