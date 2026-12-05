# IPC 契约·发言链路权威与服务装配

> 主题：发言链路权威与服务装配｜条数：0

**状态机权威**：旁听链路的唯一状态机是 `AppState` 里的 `ptt_core::step`（旁听 actor 执行动作并回灌事件）；**发言链路的唯一状态机是发言 actor**（决策与动作同在一个串行队列）。`AppState` 持发言链路的**镜像**（相位、输出锁定、代际号），只经发言 actor 的通知（`Notice` → `SpeakObs`）更新，**从不自己对发言链路 `step`**；`AppState::dispatch(Chain::Speak, …)` 被拒绝（记警告）。外部事件（网络/睡眠/热管理/预算上限/后端切换）经 `AppState::broadcast_event` 同时交给旁听状态机与发言 actor（`Input::External`），两边都会 `Emit` 的全局事实（`NetworkStatus`/`BackendSwitched`/`BreakerChanged`）只由旁听那份对外发，避免成对重复事件。

**服务装配与启动顺序（`composition/`）**：配置 `ConfigService`（`<app_data_dir>/config.json`，目录不可用降级为内存）→ 会话库（`SqliteStore`；损坏/打不开时回落 `MemoryStore` 并发 E_DB 横幅）→ 链路句柄 `PipelineHandle`（由 `composition::root::compose` 统一装配：`FanOutPipeline[旁听 actor, 发言运行时, TTS 生命周期, 翻译路由器生命周期, 平台事件生命周期]`，`lib.rs` 与集成测试 `tests/e2e_wiring.rs` 共用同一条路径；句柄除 `run_actions/panic_stop/session_*` 外还有 `run_ui`（状态机 `UiEvent` 的落地，字幕正文只有 actor 有）与 `configure`（每次分发前推送配置快照））。启动顺序：single-instance 插件持锁 → `register_instance` 读旧 pid 记录 → 遗留孤儿进程清理（pid 记录，名称+启动时间核对，主人已死才杀）→ `startup_recovery`（持锁、一次）→ 心跳定时器（15 s）→ 之后才可能有新会话。会议进行中经托盘退出会弹确认框（tauri-plugin-dialog），确认后 `session_end` 再退出。

**崩溃恢复**：启动时 `startup_recovery`（`crates/store/src/recovery.rs`）按心跳判断上次是否异常结束，标记中断、清理无内容的会话、把可恢复会话写进 `ui_state` 的 `recovery.last_abnormal`；首页用 `recovery_abnormal_get` / `recovery_abnormal_dismiss` 展示与关闭该提示（会话 id 已不存在时读取结果为 `None`）。不存在独立的 `session_resume` 命令或 `session_recovered` 事件。
