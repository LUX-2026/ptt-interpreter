# IPC 契约·V2 自测自动修复 / 自动触发 / 会议软件探针 / 诊断预览（V2-8c）

> 主题：自测自动修复四项（`selftest_fix` 事件、`selftest_device_revert`）、自动触发调度（G27）、会议软件探针（G26）、`diagnostics_preview`（G25）、`TrayState.selftest` 接线｜条数：5｜最后整理：2026-11-03（V2-8c）
> 设计依据：`spec/ipc.md` 与 `spec/config.schema.json`。骨架与写端健康见 `15-v2-record-selftest-tray.md`「自测骨架与写端健康」「阶段③识别验证」。

## 自动修复（D43，`selftest/fix.rs`；只四项，是新逻辑，不是复用旧 `fix_check`）
| `selftest_fix.id` | 触发 | 动作 | 结果表达 |
|---|---|---|---|
| `listen_resume` | 旁听被**系统/故障**暂停 | `listen_resume`（`SessionCore.listen_paused_by_system`） | `done:true`，「旁听已自动继续」，进 `selftest_done.fixes[]` |
| `models_repair` | 语音模型缺失/损坏（`models_broken` 前） | `ipc_models::repair_required_models`：重新备齐当前档位必需模型，**后台下载、不等完成**；无应用数据目录（全内存装配）= 不修、不碰网络 | 已开始 → `done:false`「正在自动重新下载语音模型」，阶段④记 `warn`（准备中，还差一步），**不进 `fixes[]`**；没能开始（磁盘不够…）→ 仍报 `models_broken` |
| `net_retry` | 翻译联通失败（仅 `Down`；`E_TR_AUTH`/`E_TR_QUOTA` 不是网络问题，不重试） | 最多 3 次：`translate_route_reset` → 间隔 1 秒 → 翻译往返；受整体 30 秒时限约束 | 成功 → `done:true`「网络已自动重连」；3 次都失败 → `net_down` |
| `device_fallback_notice` | 所选（固定）麦克风被拔掉、应用已回落到别的设备 | 只**通知**（`DeviceManager::mic_fallback()` 的只读事实）；**不由自测主动切换设备** | `done:true`「已自动改用 {device}（原来的「{old}」被拔掉了）」；原设备回来后**不自动改回**，`can_revert:true` 给 [改回] |

- `selftest_fix`（事件，`chain:"speak"`）`{run_id, id, done, message, can_revert?}`；`message` 是 05 `selftest.fix.*` 白话文案，不含任何识别/译文文本；设备名可进（与 15 号 spec 载荷口径一致）。`selftest_done.fixes[]` = `[{id, message, can_revert?}]`（只含 `done:true` 的）。
- `selftest_device_revert`（命令）`() -> bool`：[改回] 按钮。**只在用户点按钮时调用，自动修复从不调用**；没有可改回的（没在回落/PTT 录音中）= `false`。
- **D55**：`listen_resume` 只恢复系统/故障暂停；用户自己点的暂停（含清理期间的临时暂停）**绝不自动恢复**，作为「还差一步」[继续]（`listen_paused`）。当前生产路径里**没有**故障暂停的来源（`AppState::listen_pause_by_system` 先备好），所以现阶段 `listen_resume` 主要由断言覆盖。
- **不会自动做**（各有"不会发生"的断言，`apps/desktop/src-tauri/tests/e2e_wiring_selftest_fix.rs`）：切麦克风、改系统声音输出、改 BlackHole 采样率/重开写端、改系统设置/权限、强开性能功能（克隆等）。`SelfTestFixer` trait 只有上面四项所需的方法。
- **静音仅手动才报**：`muted` issue 只在 `manual|wizard` 触发时出（自动触发不替用户操心他自己的静音）。

## 自动触发（G27，`selftest/trigger.rs`；窗口全关时也能跑，故在后端）
`trigger` 取值在 15 号 spec 的 7 个之外**增加 `startup`**（应用启动；静默）。

| 触发源 | `trigger` | 挂钩点 | 节流 |
|---|---|---|---|
| 应用启动 | `startup` | `lib.rs` setup | 本进程一次；等 8 秒让服务就绪；仅当引导已完成（`onboarding.done`）且（从没测过 ∨ 上次 `verdict≠ok`）才测——覆盖「装完 BlackHole 重启 Mac 后自动再测」 |
| 设备变化 | `device` | `AppPumpSink::device_changed` | 去抖 3 秒（连续变化只在最后一次之后 3 秒测一次） |
| 会议软件启动 | `meeting` | `meeting_detect::spawn_selftest_probe`（G26） | 同软件 10 分钟 ≤ 1 次；不同软件各算 |
| 从全停恢复 | `resume` | 输出锁解除钩子（`panic_resume`/⌃⌥X/下一次说话键等所有恢复入口） | 每次都测 |
| 系统唤醒 | `wake` | `AppPumpSink::power_note("wake","wake")` | 等 3 秒让设备稳定，去抖 |
| "没声音没字幕"类错误 | `error` | `AppState::error_out`（`E_NO_INPUT_DEVICE/E_DEVICE_LOST/E_PERM_MIC/E_PERM_REVOKED/E_PERM_SYSAUDIO/E_DRIVER_*/E_ASR_FAIL/E_MODEL_*`）与 `QuickService::set_health` 钩子（`NoStream/TooQuiet/AsrDown`；`SharingHidden` 不算故障） | 同因 10 分钟 ≤ 1 次（原因键 = 错误码归类/健康分类） |

- **通用闸门**（先于节流表，**不消耗节流额度**）：全停时不触发（`AppState::stopped()`）；运行中不并发（不 join，直接放弃）；排期的（去抖/等待稳定）到点再判一次闸门。
- **绝不跑基准**：自测只读基准缓存（15 号 spec）；自动触发也不会触发 `bench_run`。
- **活动中让路**（02 §4.3b）：自动触发（非 `manual|wizard`）且"活动中"（`AppState::selftest_busy()` = 麦克风近 2 秒有声 ∨ 发言链路非空闲）时，阶段③不跑短语识别、阶段④只读模型状态并跳过翻译往返（`skipped`），结果 `selftest_done.partial=true`（卡标「部分检查已跳过（正在使用中）」）；**空闲后补测**（最多一次，沿用原 trigger，最长等 10 分钟，全停放弃）。②写端指标只读，活动中也做。
- 自动触发**通过 = 只写 `selftest.last`**（不弹窗、不抢焦点）。`selftest_progress/fix/done` 事件照常发（三处自测卡要同步）；`selftest_done` 载荷不带 `trigger`，前端读 `selftest_last_get().trigger` 判断是否自动触发，自动触发一律不弹窗/不抢焦点；不通过 → `TrayState.selftest` + 菜单图标三角角标。
- 实际开始过的自动触发可由 `AutoTrigger::fired_log()` 读到（诊断/测试用，不含用户数据）；`AutoTrigger::set_enabled(false)` 整体关闭（仅测试夹具用：`e2e_wiring_*` 默认关，免得自动自测的翻译往返打到各用例的假翻译接口上干扰其请求断言）。

## 会议软件探针（G26，`meeting_detect.rs`）
**受 `meeting_detect.enabled` 控制**（N-302，2026-11-07 裁定；此前 08 计划按"独立"实现，与 07 §C-4"D21/D40 的会议软件自动自测仅在用户开启后生效"冲突，现按后者收敛）：开关**关闭时不读进程列表**（隐私口径），打开才轮询，运行中切换每轮生效。`spawn_selftest_probe` 每 5 秒读一次"已知会议软件进程是否在运行"（只读进程名，不看麦克风占用/窗口标题/内容），对比上次集合，**新出现**的软件交给自动触发（`Source::Meeting`）；关闭期间清空基线，重新打开后首读只记录，不把关闭期间启动的软件当作"新出现"。不发任何事件/toast；第一次读到只记录（启动时已在运行的由 `startup` 触发覆盖）；读不到进程列表不改变状态。**未暴露 IPC**。

## `diagnostics_preview`（G25）
`() -> {items:[{label,included}], excluded:[string]}`：导出诊断包前的预览。`items` 与 `DiagnosticBundle::manifest()` 的白名单字段一一对应（新增字段没配白话说明 → 单测失败）；`excluded` 明确**不含**：识别出的文字、翻译出的文字、Key/密钥、音频、设备名称与编号、文件路径与日志原文。纯静态清单：不读用户数据、不落盘、不依赖会话。`export_diagnostics` 不变。

## `TrayState.selftest` 接线
`{last_at?, verdict?, issues[]}`（G10 字段）读 `selftest.last`：`verdict` = `problem`（`step|fail`）/ `unverified`（`ok` 但有无法确认的阶段，基本正常）/ `ok`；`issues` = `issues[].id` 按优先级。`verdict=problem` → 菜单图标三角角标（`tray/icon.rs`，形状而非颜色）。自测结束后（先存盘）通知托盘重算。**未接**：菜单头"问题行"/首页问题卡读 `TrayState.selftest` 的 UI 由 9a/9b 接；"②不通过时状态胶囊置「无法送出」"（02 §4.3b）由胶囊输入汇总（V2-7）覆盖，本批未改。

- **翻译联通探测与日志来源（2026-11-06）**：自检阶段④经 `ipc_wizard::run_translate_test(…, "selftest")` 对翻译后端真发一句 “Hello.”（设计如此：启动自动自检 `Source::Startup` 每次启动一次；活动中让路；未配置时本地即得错误、不联网——`translate_test` 按 `link.listen.scheme` 选直连分支，云端文字分支未配置报 `E_TR_UNCONFIGURED`，纯本地分支为系统翻译时可为 `E_TR_SYSMT_*` 专属码，两种情况都不联网）。该函数日志带 `source`（`wizard`=向导试听 / `selftest`=自检）；已完成向导的用户启动日志里的 `translate_test … E_TR_UNCONFIGURED` 来自 `source=selftest`，不是向导页被挂载。
