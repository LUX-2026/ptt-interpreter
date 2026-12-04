# IPC 契约·设置/向导/权限入口（U6）

> 主题：设置/向导/权限入口（U6）：落点细分、config://changed、音色键（Kokoro 固定音色，R7 起无克隆键）、套场景跳过项｜条数：1｜最后整理：2026-11-02

### U6 补充（设置/向导/权限入口，2026-11-02）
- **`QuickResult.skipped?: Skipped[]`**（B416）：套场景（`scene.<id>` / `scene.restore`）有被跳过的键时，除 toast 文案“有 N 项没能套用”外，把 `Skipped{key,reason}` 列表一并带回（无则省略）；前端据 `reason` 给出路按钮：`backend_missing`→[去 AI 服务]、`voice_pack_missing`→[去声音]、`blocked_by_privacy`→[去隐私设置]、`lang_unsupported`→[去语言设置]、`needs_ack`→无按钮仅说明（同 `Skipped` 约定）。`scene_apply` 命令本身的 `SceneApplied.skipped` 不变。
- **缺项横幅的落点细分**（B364②/B436）：`cmd.window.permissions`（出路 `window="wizard"`、`route="wizard/permissions"`）、`cmd.window.models`（`window="main"`、`route="settings/models"`）、`cmd.window.vmic`（与 `cmd.window.wizard` 同义，`route="wizard/vmic"`）。横幅动作：`perm`→`cmd.window.permissions`，`model`→`cmd.window.models`，`vmic`→`cmd.window.vmic`；清单损坏（`manifest_broken`）仍是 `cmd.window.settings`。向导窗口的落点同主窗口一样**拉取式**：窗口已开→发 `quick://open`（仅发给 `wizard` 窗口，载荷 `wizard/<步骤>` 路由字符串）；未开→存为 `pending_wizard_route`（单槽、后写覆盖）再开窗，向导挂载后调新命令 `wizard_open_pending() -> string?` 取一次（取走即清）。向导识别 `wizard/vmic`（落到虚拟麦步骤）与 `wizard/permissions`（落到权限步骤）；未识别的路由忽略。
- **`wizard_open_pending`**（命令，无参，返回 `string?`）：向导窗口挂载并订阅 `quick://open` 之后取一次“创建前被请求的落点”，语义同 `quick_open_pending`（取走即清；无则 `null`）。
- **`config://changed` 事件**（N-044）：`set_config`/导入/恢复推荐/预设等任何改动配置的命令成功后，后端向所有窗口广播 `config://changed`，载荷 `{paths: string[]}`（本次变化的点分路径，**不含值**，空变化不发）；字幕窗等订阅后重读配置即可，不必轮询。与 `quick://toast` 同为无信封的普通事件（无 seq/gen）。
- **`config_import` 来源**（P3-v2-09-2）：`text` 与 `path` 严格二选一；两个都给 → `E_INTERNAL`，`detail=config_import_both_sources`（以前静默取 `text`）；都没给 → `config_import_no_source`。
- **登录时自动启动**（W-07）：设置页只写 `general.autostart`（`set_config`）；后端 `after_change` 对 `general.autostart` 的变化切系统登录项（既有行为，`integration::set_autostart`，幂等）。无新命令。
- **用量/预算展示**（W-08）：设置页“用量”子页（`usage`）调既有 `usage_get{range}` / `clear_usage` 并订阅 `usage_update`；`cost.show_usage`（设置项）控制会议页状态栏是否显示“本场用量”。无新命令。
- **`subtitle.mode`**（W-03）：设置页**不再暴露**“字幕样式”控件（字幕窗只有浮层一种形态，`bar` 形态登记 FT）；配置键保留（schema 不变，取值恒按 `overlay` 行为）。
- **配置落不了盘的提示**（P3-v2-09-4）：配置文件打不开、回落内存配置时，挂一条 `Storage` 类横幅 `quick.banner.config_unsaved`（“设置本次不会保存”，出路 `cmd.window.data`）；会话库的提示优先。
