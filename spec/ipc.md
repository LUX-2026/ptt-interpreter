# IPC 契约（Tauri 命令 + 事件）v1

由 tauri-specta 从 Rust 生成 TS 类型；本文是权威清单，改动先改本文。

> **本文已切成小文件**：全部契约正文（原文一字未改，`##`/`###` 节标题不变，代码注释按 `spec/ipc.md §…` 引用仍有效）在 `spec/ipc/*.md`；下面的“节标题 → 分册”表告诉你每节在哪个分册。`check-contracts.sh` 读“本索引页 + 分册合集”。新增 IPC 命令/事件追加到对应主题分册末尾（快满 ≳10K 就新建 `NN-主题.md`，带头部元数据行），新增后同步本页分册表。

<!-- IPC-INDEX:BEGIN -->
**37 个分册，共 94 条（分册索引；增删分册时同步本表）**

| 分册 | 主题 | 条数 | 体积 |
|---|---|---|---|
| [01-rules-commands-events.md](ipc/01-rules-commands-events.md) | 通用规则、命令表、事件表、核心类型 | 2 | 15.0K |
| [01a-commands-rest.md](ipc/01a-commands-rest.md) | 命令（续，表头见 01） | 0 | 10.2K |
| [01b-events-and-types.md](ipc/01b-events-and-types.md) | 事件与核心类型 | 2 | 7.4K |
| [02-addenda-platform.md](ipc/02-addenda-platform.md) | 增补事件、旧事件名对应、产品复审增补、平台能力、积压/纪要/路由增补 | 4 | 4.6K |
| [02a-backlog-minutes-routing.md](ipc/02a-backlog-minutes-routing.md) | 增补（积压、纪要、路由与小功能） | 1 | 9.3K |
| [02ab-events-backlog.md](ipc/02ab-events-backlog.md) | 事件 | 0 | 8.0K |
| [03-window-diag-speaker-config.md](ipc/03-window-diag-speaker-config.md) | 窗口管理、诊断与隐私、说话人/纪要/导出、配置导入导出与预设 | 2 | 8.0K |
| [03a-speaker-config-export.md](ipc/03a-speaker-config-export.md) | 说话人、纪要、导出与配置导入导出 | 2 | 7.6K |
| [04-settings-subpages.md](ipc/04-settings-subpages.md) | 设置子页：热键/热词/历史/模型/卸载 | 1 | 13.3K |
| [04a-uninstall-and-subpages.md](ipc/04a-uninstall-and-subpages.md) | 模型卸载与设置二级页 | 0 | 5.8K |
| [05-wizard-auto.md](ipc/05-wizard-auto.md) | 向导增强命令、自动选择与覆盖命令 | 1 | 12.1K |
| [05a-auto-and-groundwork.md](ipc/05a-auto-and-groundwork.md) | 自动选择覆盖与地基就绪派生 | 2 | 9.4K |
| [06-impl-status-a.md](ipc/06-impl-status-a.md) | 实现状态（W1）：已实现命令/事件表（上半，含表头） | 1 | 8.8K |
| [06a-status-rest.md](ipc/06a-status-rest.md) | 实现状态（续，表头见 06） | 0 | 7.8K |
| [07-impl-status-b-services.md](ipc/07-impl-status-b-services.md) | 实现状态（W1）：状态机权威、仍为 not_ready 的命令、服务装配与启动顺序 | 0 | 6.6K |
| [08-history-listen-events.md](ipc/08-history-listen-events.md) | 历史详情/检索/纪要（T-0058）、旁听字幕事件与 UiEvent 映射（W2） | 1 | 15.9K |
| [08a-history-rest.md](ipc/08a-history-rest.md) | 历史详情（续，表头见 08） | 0 | 7.0K |
| [08b-listen-events.md](ipc/08b-listen-events.md) | 旁听字幕事件与 UiEvent 映射 | 1 | 10.4K |
| [08c-unread-buffer.md](ipc/08c-unread-buffer.md) | 旁听未念缓冲与字幕事实 | 10 | 11.5K |
| [09-quick-ops-core.md](ipc/09-quick-ops-core.md) | 快捷操作体系：类型、命令、事件 | 2 | 2.8K |
| [09a-commands.md](ipc/09a-commands.md) | 命令 | 1 | 12.8K |
| [09b-events-and-quit.md](ipc/09b-events-and-quit.md) | 事件与退出请求 | 5 | 8.5K |
| [10-quick-ops-supplements-menu.md](ipc/10-quick-ops-supplements-menu.md) | 快捷操作体系：T-0048 补充、增强原生菜单 | 2 | 13.5K |
| [12-u6-settings-wizard-entry.md](ipc/12-u6-settings-wizard-entry.md) | 设置/向导/权限入口（U6）：落点细分、config://changed、音色键（Kokoro 固定音色，R7 起无克隆键）、套场景跳过项 | 1 | 3.6K |
| [12-u8-ux-skeleton.md](ipc/12-u8-ux-skeleton.md) | 会前自检与回环自测 15b、会议检测骨架 15c | 2 | 4.9K |
| [13-window-key-regions.md](ipc/13-window-key-regions.md) | 窗口键盘“按需取得、用完归还”、字幕窗动态交互矩形、键盘入口事件、相关配置键与热键 | 1 | 10.6K |
| [14-window-focus-behavior-rules.md](ipc/14-window-focus-behavior-rules.md) | 键盘焦点规则 F1–F6、`HudDriver` 前端驱动接口、拖动/缩放细节、契约层验收、窗口行为统一规则 | 4 | 5.5K |
| [15-v2-record-selftest-tray.md](ipc/15-v2-record-selftest-tray.md) | V2 界面改版新增的命令/事件/状态载荷——界面记忆 `ui_state_*`、`TrayState` 新字段、发言三态、`llm_status.kind`、`confirm_request` 追加字段；记录/全停恢复/电平/自测等由后续批在此续写 | 8 | 10.2K |
| [15a-confirm-and-levels.md](ipc/15a-confirm-and-levels.md) | 确认窗、字幕窗事件与电平 | 5 | 13.6K |
| [15b-listen-record.md](ipc/15b-listen-record.md) | 常开旁听、终态与全停 | 4 | 12.1K |
| [15c-tray-and-output.md](ipc/15c-tray-and-output.md) | 托盘、输出设备与遗留包 | 4 | 6.7K |
| [16-v2-selftest-autofix-trigger.md](ipc/16-v2-selftest-autofix-trigger.md) | 自测自动修复四项（`selftest_fix` 事件、`selftest_device_revert`）、自动触发调度（G27）、会议软件探针（G26）、`diagnostics_preview`（G25）、`TrayState.selftest` 接线 | 5 | 9.1K |
| [17-windowless-feedback.md](ipc/17-windowless-feedback.md) | 字幕窗默认关时，“需要用户知道”的一次性反馈怎么送到用户眼前；预告语询问的可见与“已问”语义；向导完成/稍后/保存失败；字幕显隐缓存 | 5 | 7.1K |
| [18-e2e-hooks.md](ipc/18-e2e-hooks.md) | 端到端自动测试用的钩子 H1–H4、H6、H7（事件落盘、动作注入、wav 麦克风源、桩翻译、自动自测抑制、朗读输出指定）的特性门、启用条件、文件格式与隐私约束；不是 Tauri 命令/事件，不进 `bindings.ts` | 1 | 10.7K |
| [18-v2-checkup-items.md](ipc/18-v2-checkup-items.md) | `CheckItem` 结果结构、三类检查、零用户动作的主动探测（系统声音回环、麦克风底噪、虚拟麦回环）、判定与原因码 | 4 | 12.3K |
| [19-link-schemes.md](ipc/19-link-schemes.md) | 双同传方案（ADR-0020）：`link_state` / `degraded`、字幕方案字段、端口级 `voice_frame` | 5 | 12.1K |
| [20-lan-captions.md](ipc/20-lan-captions.md) | 局域网字幕页（ADR-0022）：开关命令、三态状态事件、生命周期、访问令牌与事件推送 | 5 | 13.1K |

**节标题 → 分册**（原各节标题，代码注释与文档按标题引用）：

## 通用规则 → [01-rules-commands-events.md](ipc/01-rules-commands-events.md)
## 命令 → [01-rules-commands-events.md](ipc/01-rules-commands-events.md)
## 事件 → [01b-events-and-types.md](ipc/01b-events-and-types.md)
## 核心类型（简） → [01b-events-and-types.md](ipc/01b-events-and-types.md)
## 附：准同传增补事件 → [02-addenda-platform.md](ipc/02-addenda-platform.md)
## 与 07 §17 旧事件名的对应（07 §17 已改为引用本文） → [02-addenda-platform.md](ipc/02-addenda-platform.md)
## 增补（产品复审） → [02-addenda-platform.md](ipc/02-addenda-platform.md)
## 平台能力（跨平台预留） → [02-addenda-platform.md](ipc/02-addenda-platform.md)
## 增补（积压/纪要/路由/小功能，ADR-0007~0009） → [02a-backlog-minutes-routing.md](ipc/02a-backlog-minutes-routing.md)
## 窗口管理与最小子集（T-0007 增补） → [03-window-diag-speaker-config.md](ipc/03-window-diag-speaker-config.md)
## 诊断与隐私命令（T-0038 登记；app 层接线待办，接线前一律 `not_ready`） → [03-window-diag-speaker-config.md](ipc/03-window-diag-speaker-config.md)
## 说话人、纪要面板、导出与历史搜索（T-0042 登记；app 层接线待办，接线前一律 `not_ready`） → [03a-speaker-config-export.md](ipc/03a-speaker-config-export.md)
## 配置导入导出与预设（T-0046 登记；app 层接线待办，接线前一律 `not_ready`） → [03a-speaker-config-export.md](ipc/03a-speaker-config-export.md)
## 设置子页：热键/热词/历史/模型/卸载（T-0025 登记；app 层接线待办，接线前一律 `not_ready`） → [04-settings-subpages.md](ipc/04-settings-subpages.md)
## 向导增强命令（T-0039 登记；波 4b-D 已接 `translate_test`/`bench_run`/`driver_*`/`models_disk_check`，实现在 `ipc_wizard.rs`；模型下载见「设置子页·模型」，波 5 P1 已接） → [05-wizard-auto.md](ipc/05-wizard-auto.md)
## 自动选择与覆盖命令（P3 补；实现在 `ipc_auto.rs`；前端 `settings/perf/AutoPage.svelte`） → [05a-auto-and-groundwork.md](ipc/05a-auto-and-groundwork.md)
## 地基就绪派生（G14，2026-11-11 裁定） → [05a-auto-and-groundwork.md](ipc/05a-auto-and-groundwork.md)
## 实现状态（W1：app 层组合根接线；以代码 `ipc.rs`/`ipc_settings.rs` 与 `bindings.ts` 为准） → [06-impl-status-a.md](ipc/06-impl-status-a.md)
## 历史详情 / 检索 / 纪要 / 说话人回填（T-0058，权威；实现见 `ipc_history.rs`、`composition/history_svc.rs`、`composition/minutes_svc.rs`） → [08-history-listen-events.md](ipc/08-history-listen-events.md)
## 旁听字幕事件与 UiEvent 事件名映射（W2，权威；实现见 `ipc_events.rs`、`listen/`） → [08b-listen-events.md](ipc/08b-listen-events.md)
## 旁听未念缓冲与字幕事实（2026-11-11 裁定：B-P1-01/02/03/07、B-P2-01/02） → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
### 未念缓冲的持有者与容量（B-P1-01、B-P2-01） → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
### 计数口径与事件/命令（B-P1-01、B-P2-02） → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
### 暂停/恢复的唯一句数口径（2026-11-15 票 20，删除秒数/队列阈值旧口径） → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
### 行内「未念 ▶」与面板同口径 → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
### 事件与命令一律带 `chain`（B-P1-02） → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
### 翻译健康（B-P1-03，属 listen actor → listen_health/tray_state） → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
### 字幕窗关闭原因（B-P1-07；与 13/17 册互引） → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
### 说话人标签映射与稳定性（D12） → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
### 说话并入字幕（2026-11-25 票 01，契约先行） → [08c-unread-buffer.md](ipc/08c-unread-buffer.md)
## 快捷操作体系（场景 / 增强原生菜单 / 字幕内联 / 菜单栏弹层；T-0048…T-0052 登记，契约先行；实现前一律 `not_ready`） → [09-quick-ops-core.md](ipc/09-quick-ops-core.md)
### 类型 → [09-quick-ops-core.md](ipc/09-quick-ops-core.md)
### 命令 → [09a-commands.md](ipc/09a-commands.md)
### 事件 → [09b-events-and-quit.md](ipc/09b-events-and-quit.md)
## 退出请求与保存握手（P-03/P-04，2026-11-11 裁定） → [09b-events-and-quit.md](ipc/09b-events-and-quit.md)
### 单一入口 `quit_request`（P-03，票 27） → [09b-events-and-quit.md](ipc/09b-events-and-quit.md)
### `quit_save{op_id}` 握手（P-04） → [09b-events-and-quit.md](ipc/09b-events-and-quit.md)
### 未保存句数与清零（P-11） → [09b-events-and-quit.md](ipc/09b-events-and-quit.md)
### T-0048 实现补充（契约澄清，2026-10-29） → [10-quick-ops-supplements-menu.md](ipc/10-quick-ops-supplements-menu.md)
### 增强的原生菜单（v1 入口，永远保留为降级入口） → [10-quick-ops-supplements-menu.md](ipc/10-quick-ops-supplements-menu.md)
### U6 补充（设置/向导/权限入口，2026-11-02） → [12-u6-settings-wizard-entry.md](ipc/12-u6-settings-wizard-entry.md)
### 会议检测 15c（U8；实现 `meeting_detect.rs`，平台探针见 spec/platform-abstraction/05） → [12-u8-ux-skeleton.md](ipc/12-u8-ux-skeleton.md)
### 会前自检 15b（U8；实现 `preflight.rs`、`ipc_preflight.rs`，前端 `lib/preflight/`，挂在主窗口“会议”页未开会时） → [12-u8-ux-skeleton.md](ipc/12-u8-ux-skeleton.md)
## 窗口键盘焦点与字幕窗交互区（前端整体设计批 0） → [13-window-key-regions.md](ipc/13-window-key-regions.md)
## 4.1 焦点规则 F1–F6（既定前提） → [14-window-focus-behavior-rules.md](ipc/14-window-focus-behavior-rules.md)
## 4.2 前端驱动层 `lib/window/hud.ts` → [14-window-focus-behavior-rules.md](ipc/14-window-focus-behavior-rules.md)
## 4.5 拖动与缩放细节 / 4.6 契约层验收 → [14-window-focus-behavior-rules.md](ipc/14-window-focus-behavior-rules.md)
## 03 窗口行为统一规则（评审检查项；逐窗口矩阵以本文为准，其中未落地的行为以 v2 为准） → [14-window-focus-behavior-rules.md](ipc/14-window-focus-behavior-rules.md)
## V2 新增契约（批 V2-1A 已落地部分） → [15-v2-record-selftest-tray.md](ipc/15-v2-record-selftest-tray.md)
### 发言三态（G01） → [15-v2-record-selftest-tray.md](ipc/15-v2-record-selftest-tray.md)
### `hotkeys.mute`（G02） → [15-v2-record-selftest-tray.md](ipc/15-v2-record-selftest-tray.md)
### 界面记忆 `ui_state_get` / `ui_state_set`（G05；唯一出处） → [15-v2-record-selftest-tray.md](ipc/15-v2-record-selftest-tray.md)
### `TrayState` 新字段（G10，**只声明不接线**） → [15-v2-record-selftest-tray.md](ipc/15-v2-record-selftest-tray.md)
### `llm_status.kind`（G54，D61①） → [15-v2-record-selftest-tray.md](ipc/15-v2-record-selftest-tray.md)
### `confirm_request` 追加（G17） → [15-v2-record-selftest-tray.md](ipc/15-v2-record-selftest-tray.md)
### 确认窗后端填充与回译（V2-5 补完） → [15-v2-record-selftest-tray.md](ipc/15-v2-record-selftest-tray.md)
### 确认窗落点与窗口属性（V2-5 补完，B-P2；**票 17 已退役确认窗**，本节省略的行为仅作历史记录，不再生效） → [15a-confirm-and-levels.md](ipc/15a-confirm-and-levels.md)
### 确认队列与按句寻址（票 14 常用语现翻；票 06 起发言键不入队） → [15a-confirm-and-levels.md](ipc/15a-confirm-and-levels.md)
### 字幕窗事件与窗口记忆（G13–G16、G48、G51） → [15a-confirm-and-levels.md](ipc/15a-confirm-and-levels.md)
### 向导 `onboarding` 枚举（G06，只增不改） → [15a-confirm-and-levels.md](ipc/15a-confirm-and-levels.md)
### 电平与"检测到你的声音"（G09 `audio_levels`/`levels_watch`、G49 `mic_voiced`；V2-1C-c） → [15a-confirm-and-levels.md](ipc/15a-confirm-and-levels.md)
### 常开旁听与记录解耦（G07，V2-1C-a） → [15b-listen-record.md](ipc/15b-listen-record.md)
### 历史终态标记（G19，V2-1C-a） → [15b-listen-record.md](ipc/15b-listen-record.md)
### 全停与恢复还原（G08，V2-1C-b） → [15b-listen-record.md](ipc/15b-listen-record.md)
### `quick_run` 新 id（G12）与 `mute_state`（G50） → [15b-listen-record.md](ipc/15b-listen-record.md)
### 菜单栏/托盘（V2-7；02 §1、06 §3；原生 NSStatusItem+NSMenu，Rust `tray/*`） → [15c-tray-and-output.md](ipc/15c-tray-and-output.md)
### 输出设备读取（G46，保留） → [15c-tray-and-output.md](ipc/15c-tray-and-output.md)
### 后端遗留包（N-280…N-284/N-286/N-290/N-301/N-304/N-305/N-351/N-352/H9/H11） → [15c-tray-and-output.md](ipc/15c-tray-and-output.md)
### 待后续批续写（占位，不在本批落地） → [15c-tray-and-output.md](ipc/15c-tray-and-output.md)
## 自动修复（D43，`selftest/fix.rs`；只四项，是新逻辑，不是复用旧 `fix_check`） → [16-v2-selftest-autofix-trigger.md](ipc/16-v2-selftest-autofix-trigger.md)
## 自动触发（G27，`selftest/trigger.rs`；窗口全关时也能跑，故在后端） → [16-v2-selftest-autofix-trigger.md](ipc/16-v2-selftest-autofix-trigger.md)
## 会议软件探针（G26，`meeting_detect.rs`） → [16-v2-selftest-autofix-trigger.md](ipc/16-v2-selftest-autofix-trigger.md)
## `diagnostics_preview`（G25） → [16-v2-selftest-autofix-trigger.md](ipc/16-v2-selftest-autofix-trigger.md)
## `TrayState.selftest` 接线 → [16-v2-selftest-autofix-trigger.md](ipc/16-v2-selftest-autofix-trigger.md)
## 无窗口反馈面（P1-3，`notify_user.rs`） → [17-windowless-feedback.md](ipc/17-windowless-feedback.md)
## 预告语询问必须看得到、未答复不算已问（P1-2） → [17-windowless-feedback.md](ipc/17-windowless-feedback.md)
## 字幕显隐（P2-1/P2-2/P3-1） → [17-windowless-feedback.md](ipc/17-windowless-feedback.md)
## 字幕默认关的一次性提示（N-806①，2026-11-06，取代首页“字幕默认关闭”卡） → [17-windowless-feedback.md](ipc/17-windowless-feedback.md)
## 向导（P1-1/P2-4/P2-5） → [17-windowless-feedback.md](ipc/17-windowless-feedback.md)
## 测试钩子（e2e-hooks） → [18-e2e-hooks.md](ipc/18-e2e-hooks.md)
## `CheckItem`（载荷；`SelftestDoneData.items`，`selftest_explain.items`） → [18-v2-checkup-items.md](ipc/18-v2-checkup-items.md)
## 检查项与原因码（顺序 = 展示顺序） → [18-v2-checkup-items.md](ipc/18-v2-checkup-items.md)
## 零用户动作的主动探测（`selftest/probes.rs`；平台访问只经 platform trait，业务 crate 无 `cfg(target_os)`） → [18-v2-checkup-items.md](ipc/18-v2-checkup-items.md)
## 与 D53/D59 的关系（用户 2026-11-06 决定） → [18-v2-checkup-items.md](ipc/18-v2-checkup-items.md)
## 方案级事件（IPC） → [19-link-schemes.md](ipc/19-link-schemes.md)
## 字幕事件新字段（`subtitle_draft` / `subtitle_final`） → [19-link-schemes.md](ipc/19-link-schemes.md)
## 字幕出字节奏（消费侧，票 19） → [19-link-schemes.md](ipc/19-link-schemes.md)
## 端口级事件：`voice_frame`（不跨 IPC） → [19-link-schemes.md](ipc/19-link-schemes.md)
## 消费者登记（本批预登记） → [19-link-schemes.md](ipc/19-link-schemes.md)
## 局域网字幕页命令与状态 → [20-lan-captions.md](ipc/20-lan-captions.md)
## 访问令牌（票 08） → [20-lan-captions.md](ipc/20-lan-captions.md)
## 页面字幕事件流（SSE，票 08） → [20-lan-captions.md](ipc/20-lan-captions.md)
## 手机页面（票 09） → [20-lan-captions.md](ipc/20-lan-captions.md)
## 本地服务骨架（票 07 边界，票 08 收紧；票 09 换正式页面） → [20-lan-captions.md](ipc/20-lan-captions.md)
<!-- IPC-INDEX:END -->
