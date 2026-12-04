# 旅程：首次安装

> 本文回答：作者给一个仓装 harness 时，skill 和引擎必须做到什么

## 场景

| 编号 | 情境 | 操作 | 结果 | 状态 | 证据 |
|---|---|---|---|---|---|
| J-install-01 | 普通代码仓，从没装过 | detect → plan → apply | 生成 `.harness/`、AGENTS.md 标记块、`.harness/README.md` 角色表、lock 与 config；validate 通过 | 现行 |  |
| J-install-02 | 仓里已有项目自己写的 AGENTS.md / CLAUDE.md | 安装 | 只插入标记块，项目原文一字不改；CLAUDE.md 没引用 AGENTS.md 时给警告而不是改写 | 现行 |  |
| J-install-03 | 仓里已有坑记录、决定记录等文件 | 安装 | 文档角色映射到已有文件，不另建默认路径 | 现行 |  |
| J-install-04 | 作者指定包，或写错包名 | plan --packs | 按指定装，依赖包自动带上；未知包名报错且不出计划 | 现行 |  |
| J-install-05 | 装完后 skill 目录不在了 | 在仓里跑 `.harness/harness.py` 各命令 | 照常可用，不依赖 skill | 现行 |  |
| J-install-06 | 仓有界面、测试、发版脚本等特征 | detect | 画像与建议包与仓的实际特征一致 | 现行 |  |
| J-install-07 | 桌面端仓 | 安装 | 只装带对应平台标签的平台规则，不装网页端、移动端专项 | 现行 |  |
| J-install-08 | plan 之后、apply 之前，文件被人改了 | apply | 拒绝执行，提示重新 plan | 现行 |  |
| J-install-09 | apply 写到一半出错 | apply | 自动回滚到安装前，报「已回滚」，退出码非零 | 现行 |  |
| J-install-10 | 安装成功 | apply | 在安装登记里记一笔，`registry` 能列出 | 现行 |  |
| J-install-11 | 装完并提交 | 跑 core 的违规检查脚本 | 能跑，不把 harness 自己的文件当违规 | 现行 |  |
| J-install-12 | 仓里已有 BDD 特性文件（`.feature`）或规格目录 | detect / plan | 建议把 specs 角色映射过去，编号沿用 tag，不另建 `docs/specs/` | 现行 |  |
| J-install-13 | 仓里没有任何规格 | 安装 | 新建 specs 角色目录和一份示例格式说明，不生成假规格 | 现行 |  |
| J-install-14 | 纯文档或纯配置仓 | 安装 | 画像标出 TDD 豁免，入口和分流表写明豁免理由 | 现行 |  |
| J-install-15 | 任意仓 | plan / quickstart | 方案逐项列出流程、规则包、红线、检查、钩子，每项带推荐与理由；只装用户确认的，选择写进 config；引擎不靠「默认」静默选 | 现行 |  |
| J-install-16 | 用户在安装时不要某条红线或某条规则（例：TDD） | plan | 记覆盖登记并要求写原因；入口、守卫、分流表、trace 按此调整，之后不静默恢复 | 现行 |  |
| J-install-17 | 任意仓安装 | plan | 方案问「从哪些阶段切入」：需求/界面/设计/开发/测试/评审，agent 按画像给带理由的推荐，用户确认；选定写入 `config.stages`，README 与入口块只渲染选中的阶段，未选阶段只装共用规则（红线、分流） | 现行 |  |
| J-install-18 | 仓里没有设计稿也没有界面 | plan | 推荐不选「界面」并说明理由；无人值守 `--yes` 沿用已有选择，没有则只装红线与分流 | 现行 |  |
| J-install-19 | 缺口里有推荐的来源包 | plan / apply | skill 与软件都只是推荐，装不装由用户定：首次安装必须每个来源都选了 install 或 skip，没选完 plan 报错、apply 拒绝，不生成 harness；选 install 的，本机（项目与全局）检测到它的 skill 才放行，没装好同样拦住；装好后的选择记入 `config.pack_choices`，重装不再问 | 现行 |  |
| J-install-20 | 用户说「你帮我定」，不想操心 | plan | `--pack-choice auto` 按注册表 `sources.*.auto` 替用户定并说明原因：覆盖面大的无钩子包（matt、addy）选装，带钩子遥测或需额外前置的（impeccable、intent、open-pencil）默认跳过；agent 经此授权直接运行安装命令（项目范围）并用 caps 确认装好，再 plan，全部装完才生成 harness | 现行 |  |
| J-install-21 | 设计环节缺节点，来源包 intent 有对口的 skill | caps | 注册表补 7 个设计节点（用户研究、问题定义、信息架构、界面文案、边界状态、无障碍、设计交付）与评审里的 evaluate，全部来自 intent 包、`needs` 不含额外前置；仍只推荐、不自动装，blueprint、measure 等非主链的不登记 | 现行 | `tests/test_harness.py::test_intent_design_nodes` |
| J-install-22 | 选了装的包，其 skill 带前置初始化 | caps → 安装 | 初始化由 agent 照 `caps` 打印的 needs 自己读该 skill 说明完成，harness 不内置初始化步骤；选项按我们的角色落点选；没初始化完不生成 harness | 现行 | `tests/test_harness.py::test_install_needs_left_to_agent` |
| J-install-23 | 选了装的包已装好，但它要在本仓初始化（如 matt 的 tracker 配置） | caps、plan | 注册表 `sources.*.init.artifacts` 用符号键（如 `issue-tracker`）登记初始化产物，落点从 paths.json 解析；未解析时 `caps` 标「未定」并给 `resolve --path` 命令，首次安装 plan 报错、再 plan 只警告；补好文件才放行；没登记 init 的包不检查；报错带上初始化 skill 的本机路径，不给 skip 的台阶；项目里装的 skill（`.claude/`、`.agents/`）不算项目代码；真实评测 S27 在只认项目内 skill 的条件下 6/6 | 现行 | `tests/test_harness.py::test_pack_init_gate` |
| J-install-24 | 空项目，推荐来源包的 skill 全放在项目里，用户全选 | 安装 | 所有节点都映射到首选 skill；不需要外部软件或 MCP 的候选排在需要的前面（界面出图先 wireframe 后 open-pencil）；agent 不运行 npx、curl、配 MCP；matt 仍要初始化；真实评测 S28 3/3（缺的包放占位，只测映射与流程） | 现行 | `tests/test_harness.py::test_self_contained_candidates_first` |
| J-install-25 | 任意仓安装 | apply | 建立个人规则角色目录：目录入口与忽略规则一并生成，个人规则内容不随仓库发布、不进入安装件清单；`status` 不把该目录里的文件报成「不属于安装件」 | 现行 | `tests/test_stage2_features.py`（`personal` 用例） |
| J-install-26 | 公共/共享仓，安装不能改动或新增任何会被提交的文件 | plan --entry local → apply | 不写也不改 AGENTS.md、CLAUDE.md、其他工具入口，也不在跟踪目录新增任何文件（缺的角色落点改到 `.harness/local/<角色>/`，已在 `.harness/` 下的落点保持原位如 `personal`，已有落点照用不建）；入口写进 `.harness/ENTRY.md`（链接相对 `.harness/`，从仓根跑的命令不变），config/lock 记 `entry=local`；`.harness/` 没被忽略时警告；validate 通过，brief 指向本地入口并内嵌红线；uninstall 不动 AGENTS.md，保留 `.harness/local/` 与 `.harness/personal/` 里的工作文档 | 现行 | `tests/test_harness.py::TestEntryMode::test_local_entry_keeps_agents_untouched` |
| J-install-27 | 已安装的仓要换入口方式 | plan --entry 另一方式 → apply | repo→local：移除自己插入的标记块、删掉自己新建且未改的 CLAUDE.md 与工具入口；local→repo：重新写标记块与工具入口、删掉本地入口（`<安装目录>/ENTRY.md` 与两个 `.local.md` 里的 HARNESS 段；新建且未改的文件一并删除）；标记块被手改时拒绝执行 | 现行 | `tests/test_harness.py::TestEntryMode::test_switch_between_repo_and_local`、`test_switch_refuses_hand_edited_block` |
| J-install-28 | 任意仓新装，plan 没给 --entry | plan | 一律默认 local：不往跟踪文件写入口；`--entry repo` 仍可显式选。不按 `.harness/` 是否被忽略改变默认 | 现行 | `tests/test_harness.py::TestEntryMode::test_default_local_when_entry_files_exist` |
| J-install-29 | 任意仓安装（repo 或 local） | apply | 入口（AGENTS.md 标记块与 `.harness/ENTRY.md`）写明本机个人约定入口固定为 `AGENTS.local.md`、`CLAUDE.local.md` 两个文件：存在就先读、按其中约定执行，只对本机生效、不入库、冲突时仓库规则优先；不用通配 `*.local.md` | 现行 | `tests/test_harness.py::TestEntryMode::test_entry_points_to_local_notes` |
| J-install-30 | 仓只想对外暴露一个本地目录（如 `.personal/`） | plan --harness-dir .personal/harness --role personal=.personal/ --role scratch=.personal/scratch/ → apply | 安装件、入口、个人规则、scratch 全部落在该目录下，根上不出现 `.harness`、`.scratch`；安装目录里的规则正文、README、检查项与命令全部指向实际目录（不再出现 `.harness/`）；`validate`、`status` 不误报；以 `.` 开头的顶层目录不受文档政策 `allowed_roots` 约束，但 `.git/`、`.github/`、`.claude/` 一律拒绝；`--harness-dir` 必须是仓内相对路径，拒绝 `..`、绝对路径与 shell 元字符 | 现行 | `tests/test_harness.py::TestEntryMode::test_custom_harness_dir_under_personal`、`test_harness_dir_rejects_unsafe_values` |
| J-install-31 | 仓里已有 AGENTS.md / CLAUDE.md，新装没给 `--entry` | plan → apply | 默认 local：不往已有文件插标记块、原文一字不改；新建 `AGENTS.local.md` 与 `CLAUDE.local.md`，指向 `<安装目录>/ENTRY.md`，并写明只在本机生效、不入库；两文件未被 git 忽略时计划警告。新装一律 local，不假定仓里有标记块 | 现行 | `tests/test_harness.py::TestEntryMode::test_default_local_when_entry_files_exist` |
| J-install-32 | 仓里已有 local md（AGENTS.local.md 或 CLAUDE.local.md） | 安装 / 卸载 / 切换 | 安装：只追加一段带标记的指向，用户原文一字不改；另一个不存在则新建。重复安装幂等，不重复追加；用户删掉其中一个后不再强行补回。卸载或切回 repo：移除追加段，删除安装时新建且没被改过的文件，被改过的保留并警告；清理完成后才丢记录 | 现行 | `tests/test_harness.py::TestEntryMode::test_existing_local_md_gets_appended_and_removed`、`test_reinstall_then_uninstall_cleans_local_entry` |
| J-install-33 | 装完后从仓外目录调用仓里的 `<安装目录>/harness.py`，或安装目录是自定义路径 | 各日常命令 | 引擎按脚本自身位置识别仓根与安装目录，不依赖 cwd：`status`/`validate`/`role`/`brief` 都作用于该仓；不会误读或误写另一个仓 | 现行 | `tests/test_harness.py::TestEntryMode::test_installed_engine_locates_itself` |

## 未决

1. 新建 specs 时是否从已有测试名反推候选场景（只作草稿，人确认才入规格）？倾向：做，放在接管事项里。
