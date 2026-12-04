# IPC 契约·实现状态（W1）：状态机权威、仍为 not_ready 的命令、服务装配与启动顺序

> 主题：实现状态（W1）：状态机权威、仍为 not_ready 的命令、服务装配与启动顺序｜条数：0｜最后整理：2026-10-30

**状态机权威（W7，FT-72）**：旁听链路的唯一状态机是 `AppState` 里的 `ptt_core::step`（旁听 actor 执行动作并回灌事件）；**发言链路的唯一状态机是发言 actor**（决策与动作同在一个串行队列）。`AppState` 持发言链路的**镜像**（相位、输出锁定、代际号），只经发言 actor 的通知（`Notice` → `SpeakObs`）更新，**从不自己对发言链路 `step`**；`AppState::dispatch(Chain::Speak, …)` 被拒绝（记警告）。外部事件（网络/睡眠/热管理/预算上限/后端切换）经 `AppState::broadcast_event` 同时交给旁听状态机与发言 actor（`Input::External`），两边都会 `Emit` 的全局事实（`NetworkStatus`/`BackendSwitched`/`BreakerChanged`）只由旁听那份对外发，避免成对重复事件。

**仍为 `not_ready`（已注册，返回 `not_ready:<命令名>`）与未注册命令的归属**

| 命令 | 归属（后续 agent / 任务） |
|---|---|
| 快捷短语管理（增删改查 `speak.phrases`，经 `set_config` 可改，无专用命令）/ `subtitle_jump_latest` / `speak_progress`、`level`、`stage_timing` 事件 | 未做（见 spec/）；发言命令与确认面板事件 W7 已接，见上表 |
| `listen` 链路事件中的 `level`、`pipeline_stage`（旁听侧）、`stage_timing` 与 `subtitle_jump_latest` | 旁听 actor 后续（电平/阶段计时未做）；`subtitle_draft/final/patch`、`backlog_level`、`lang_hint` 已在 W2 实现，见「旁听字幕事件」一节 |
| `perms_check{kind}` → `PermState` 名 / `perms_request{kind}` → `PermState` 名 / `perms_open_settings{kind}`（T-0052a 已接；`perms_request` 票 36 已接） | `kind ∈ microphone\|system_audio\|input_monitoring\|accessibility`；返回 `granted\|denied\|not_determined\|not_applicable\|needs_system_settings`。`perms_check` 只读、不弹系统授权框；`perms_request` 只在未决时**触发一次**系统授权请求（WA-4），已在授权列表里的状态直接返回、不重复弹，**不自绘授权窗**；`perms_open_settings` 经平台层 `PermissionManager::open_settings` 打开系统设置对应面板（业务层不拼系统 URL）；权限管理未装配时三个命令都返回 `not_ready:<命令名>`（“没法检查”不能冒充“不需要授权”；向导把 not_ready 显示为“还没准备好”，不放行） |
| `confirm_pending() -> ConfirmRequestData?`（T-0052a 新增） | 确认窗按需创建、关闭即销毁，刚建好时会错过创建前发出的 `confirm_request`：后端先存最近一条请求、再打开确认窗（**不抢焦点**，`WindowKind::takes_focus`）、再广播；窗口加载后调本命令取回，之后靠事件拿重译后的新请求；该句 `pipeline_stage{stage:"confirm",t_end}` 到达即清；确认窗被关（`close_window{confirm}`）或会议结束（`session_end`）时无条件清（丢弃语义，不留给下一次开窗） |
| `devices_list` / `play_test_tone` / `overlay_probe` | 平台层（platform-macos 接线 agent，真机）；`driver_status/install/repair/loopback_test` 已由波 4b-D 接（`ipc_wizard.rs`，见「向导增强命令」，真机未验证） |
| `models_status` / `models_verify` / `models_repair` / `models_download` / `models_cancel` / `download_progress` | **已实现**（`ipc_models.rs` + `composition/models_svc.rs`，见「设置子页·模型」；波 5 P1） |
| `models_disk_free` | 不做（磁盘检查用 `models_disk_check`，下载前内部复用） |
| `llm_compare` / `local_llm_pull` | 翻译 agent（需真实后端/网络；`local_llm_probe` W7、`llm_test` 已接，见上表；`translate_test` 已由波 4b-D 接） |
| `capability_*`（`bench_run` 基础版已由波 4b-D 接，`bench_cancel` 与逐项 `bench_step` 事件未做） | 能力实测 agent（真机） |
| `get_session` / `search_history` / `minutes_get` / `minutes_refresh` / `minutes_item_edit/pin/delete` / `minutes_export` / `speakers_view` / `speakers_rename/merge/reassign` / `backfill_undo` | **T-0058 已实现**，见下方「历史详情 / 检索 / 纪要 / 说话人回填（T-0058）」 |
| `minutes_copy` | **票 15（C5）已实现**：纪要多格式复制（HTML / RTFD / Markdown 纯文本一次写入），语义与失败口径见 08 册 |
| `export_session`（后端写文件版） / `edit_utterance` / `utterances_search`（已由 `search_history` 取代） / `context_*` / `background_*` / `minutes_set_enabled`（开关走 `set_config llm.tasks.minutes.enabled`） | 未做（前端自带纯函数导出，见 T-0042 一节） |
| `history_replace_preview` / `history_replace` / `history_undo` | **票 13（C3）已实现替换，票 12（C2）已实现撤销**：语义、错误口径与整批单事务/`history_undo` 复用见 08 册 |
| `uninstall_plan` / `uninstall_run`（**F1 已实现**，见「设置子页·卸载与清除」） | `ipc_models.rs` |
| `data_clear_all`（等价 `run_erase` 全选） / `get_outbound_log` / `get_network_peers` / `clear_outbound_log` / `diagnostic_bundle`（等价 `export_diagnostics`） | 安装与隐私收尾 agent |
| `session_resume` / `session_recovered` 事件 | 已实现（启动恢复已落，`composition/startup.rs`；UI 事件未发，待后续接线） |

**服务装配与启动顺序（`composition/`）**：配置 `ConfigService`（`<app_data_dir>/config.json`，目录不可用降级为内存）→ 会话库（`SqliteStore`；损坏/打不开时回落 `MemoryStore` 并发 E_DB 横幅）→ 链路句柄 `PipelineHandle`（W7 起由 `composition::root::compose` 统一装配：`FanOutPipeline[旁听 actor, 发言运行时, TTS 生命周期, 翻译路由器生命周期, 平台事件生命周期]`，`lib.rs` 与集成测试 `tests/e2e_wiring.rs` 共用同一条路径；句柄除 `run_actions/panic_stop/session_*` 外还有 `run_ui`（状态机 `UiEvent` 的落地，字幕正文只有 actor 有）与 `configure`（每次分发前推送配置快照））。启动顺序：single-instance 插件持锁 → `register_instance` 读旧 pid 记录 → 遗留孤儿进程清理（pid 记录，名称+启动时间核对，主人已死才杀）→ `startup_recovery`（持锁、一次）→ 心跳定时器（15 s）→ 之后才可能有新会话。会议进行中经托盘退出会弹确认框（tauri-plugin-dialog），确认后 `session_end` 再退出。

