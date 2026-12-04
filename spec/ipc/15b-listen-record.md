# IPC 契约·V2 界面改版新增（记录/自测/托盘/界面记忆）·常开旁听、终态与全停

> 主题：常开旁听、终态与全停｜条数：4｜最后整理：2026-11-28

### 常开旁听与记录解耦（G07，V2-1C-a）
**语义**：应用启动即起旁听采集+字幕（`AppState::listen_boot`，lib.rs setup 里调用；**内存态、不建库行、无 `session_id`**）。**记录**才建历史行：记录区间 = 一条历史（旧称“会话”）。任何功能（旁听/字幕/直通/发言/模式 B 自动监听）都不以记录为前提；记录只决定“落不落库”。`scene_on_start` 在 `listen_boot` 时套用一次（D57），不再随记录开始。
| 命令/事件 | 载荷 → 返回 | 语义 |
|---|---|---|
| `record_set` | `{on:bool} -> RecordSetResultDto{record_id?, count?, duration_s?}`（**唯一返回结构**） | `on:true` 建库行并开始落库（返回 `record_id`；已开则幂等返回现有 id）；`on:false` 结束并返回回执 `{count,duration_s}`（本来就没开 → 三项全空）。回执同时写 `state.json` `record.last_receipt{count,duration_s,ended_at}`（G05）。**D8（2026-11-11 裁定）**：`on:false` **透传 `session_end` 的错误**——写库收尾失败时返回 `Result::Err`（`E_DB`/`E_DISK_FULL`），**不返回假回执、不把记录标成已结束**；同时置运行态 `history-stop-failed`（`record_changed` 带 `state:"history-stop-failed"` 或 `TrayState` 同名字段），界面就地给“没保存上 · 重试 / 仍要退出”，与 P-04 `quit_save` 共用同一错误语义 |
| `record_state_get` | `() -> RecordStateDto{on, since_ms?, count}` | `count` = 本记录已入库句数 |
| `recovery_abnormal_get` | `() -> RecoveryAbnormalDto{count, at, session_id?, run_restored}` | 首页崩溃恢复行数据源（WD-5/GC-2）：读 `state.json` 的 `recovery.last_abnormal`；无记录返回 `null`。`run_restored` = 启动时因「崩溃前在记录」把运行恢复为开。该行点进该场后调 `recovery_abnormal_dismiss` |
| `recovery_abnormal_dismiss` | `() -> ()` | 清除 `recovery.last_abnormal`（同一场只提示一次） |
| `unsaved_subtitle_has_content` | `() -> bool` | 本次运行是否已有定稿字幕内容（WB-1：退出告知用）。**事实复位（N-1181）**：记录保存成功（`session_end` 成功、`quit_save` 成功、D8 重试收尾成功）或开新记录（`record_set{on:true}` 成功）时归 `false`；只有「本次运行看过字幕且从未成功保存过记录」才为 `true` |
| 事件 `record_changed`（`chain:"global"`） | `{on, record_id?, since_ms?, count?, duration_s?}` | 开：`record_id/since_ms/count=0`；关：`record_id` + 回执 `count/duration_s` |
| `session_start` / `session_end` | 不变 | **保留为 `record_set` 的包装**（`session_start` 在已有记录时仍 `E_INTERNAL session_already_active`）；旧行为不变；UI 一律调 `record_set` |
- `TrayState.record_on` = 记录开；`meeting_active`（退出确认）只看记录/发言动作，不再因“旁听常开”恒真。
- **“活动中”**（D57）= 记录开 ∨ 翻译开（`speak.mode≠off`）∨ 字幕收听开（旁听常开且未暂停且 `listen.enabled`）；`AppState::activity_active()`。防睡眠（`PipelineHandle::activity_changed`）挂它；模型预热在应用启动（`live_started`）。**清除/卸载/删模型的守卫不直接用“活动中”**（字幕收听常开会让它恒真）：`AppState::cleanup_busy()` = **记录开 ∨ 翻译开（发言方式≠不翻译）** 才返回 `rejected:session_running`；**仅字幕收听在跑**时不拒——`cleanup_pause`（守卫对象）自动暂停收听 → 执行 → drop 时恢复收听，并发一条 toast「清理期间已暂停字幕收听，现已恢复。」（收听本来就暂停则不动、也不替用户恢复）。`preflight_loopback` 的 busy **保持现状仍看记录**（不改）；D59 起其被动口径由 V2-8a-1 接管，届时本条随之作废。
- **`PipelineHandle` 新增**（默认空实现）：`live_started()`（应用启动旁听常开；此后 `session_started/ended` 只代表**记录**起止，发言链路/麦克风泵/防睡眠不再随它启停）、`activity_changed(bool)`。未 boot（旧路径/测试）时 `session_start/end` 仍连带起停旁听（旧行为不变）。
- **自动建「总结」记录与 15 分钟无识别自动停（票 28，2026-11-15；WB-2 / WB-14 / LA-2）**：
  - **WB-2 总结条目即落库理由**：`llm.tasks.minutes.enabled=true` 且旁听常开、记录开关关着时，系统自动为这一场建一条 `sessions.source="summary"` 的记录（只在内部承接旁听落库与纪要线程，**不打开记录开关**：`record_state_get.on` 仍 false、不发 `on:true` 的 `record_changed`）。该场产生第一条内容后，`list_sessions` 按普通场次返回 `source:"summary"`；无内容不返回。用户随后显式 `record_set{on:true}` 时，自动记录先结束、本场改为一条 `source="record"` 的真实记录。
  - **WB-14 15 分钟无识别自动停**：计时按**墙钟**，起点为最近一次产生非空识别结果（空识别不算）；暂停/恢复旁听、记录开始、自动总结记录开始都会重置。连续 15 分钟没有识别结果 → 记录（或自动总结记录）自动停止，**已记内容保留**，并以 `quick://toast` 给一行可见回执「长时间没有声音，记录已停止」（`quick.toast.record_no_sound_stopped`）。真实记录停止走与 `record_set{on:false}` 相同的收尾（写回执、`record_changed` 关）；自动总结记录停止不发 `record_changed`（记录开关从未打开）。未识别期间仍可能有音频/字幕，故不自动暂停旁听。
  - **LA-2 无隐藏时长上限**：记录侧不存在 90s/40s 等隐式强制结束；任何自动结束都有上述文案，不会静默停止。
- **无记录时的 id 映射**（01 §8.3-8）：字幕句 id 是内存 id，无记录时没有库行。`speakers_*`/`backfill_undo` 的参数是**库内 id**，只对已保存的历史有意义，无记录的句子没有可操作的库 id。V2-3 落地口径：字幕窗点说话人标签——**当前记录开着时用 `record_changed` 的 `record_id` 取 `speakers_view`，没开记录才回落“最近一场”**，“这句不是 TA”先用 `utt_store_id` 换库内句 id（换不到→行内“没有保存到历史”）；**没开记录时改名只改本次显示（内存，弹层底部写明“没开记录：这个名字只在这次有效，开记录后才会写进历史”），合并/更正不可用**；**开记录后（`record_changed.on=true`）把内存名按 `spkN` 经 `speakers_rename` 回填进当前会话**——新会话的说话人行要等第一句定稿才存在，没写上的在之后出现新 `spkN` 时重试（2-7 落地，N-285）。

> 2026-11-11 用户裁定不做，已移除（原条目见 git 历史）。
- **「我」的本地识别（D58⑤）**：记录开 ∧ 有效发言方式为 `off` 时，麦克风流在**直通之后**旁路一份进本地识别（共用发言识别引擎、独立切句器；不上云、不翻译；有界通道丢帧、专用线程，不影响送出延迟），以 `ChainKind::Speak` + 说话人“我”入历史/纪要；**记录关或改为翻译模式时不识别**（进行中半句丢弃）。一键全停期间/无麦克风权限时不单独开麦（`MicArbiter`）。**开关 `perf.self_recognition`**（schema 新增，默认 `true`，读者 `FeatureFlags.self_recognition`→`SelfRecognizer::configure`）：关 = 记录开也不识别我的话。**与发言共用识别引擎锁的影响**：「不翻译」模式下发言不走识别，二者按模式互斥，只在切换模式的瞬间可能同时存在；为确保不拖慢发言送出，「我」识别**让位于发言**——发言相位非 Idle 时丢弃待识别句，且用 `try_lock`（引擎被占用即丢，不排队等锁）。
- `privacy.no_save_session`：对记录区间照旧生效（记录行 `no_save`，结束时清正文；回执仍按结束前句数给出）。

### 历史终态标记（G19，V2-1C-a）
`pipeline_stage` 的 `data` 追加可选 `outcome:"cancelled"|"undone"|"rerecord"`（缺字段=正常走完）：**`rerecord`（N-865）**= 确认期间旧稿被重录顶替且新录音已开始（状态机 `UiEvent::DiscardedForRerecord`，同样带 `stage:"confirm"`+`t_end`、pending 照常清；静音/无权限等没开录音时仍是 `cancelled`）——确认窗据此**保持不关**，内容切“正在录音…”，按 `state{chain:speak}` 相位显示录音/识别中，新稿的 `confirm_request` 到达后更新文字，相位回 `idle` 且无新请求（过短/静音）则关窗，空识别（`E_ASR_EMPTY`）走原“没听清”视图；确认窗口丢弃 → `cancelled`（`stage:"confirm"`）；发言取消键/撤回：撤回窗口内（Synthesizing 且 undo 窗口未到期）→ `undone`，其余非 Idle 阶段 → `cancelled`（有 utt 才发）。落库：db v4 新增 `utterances.undone`（迁移 `STEP_3_TO_4`，见 migrations.md）：撤回 → `cancelled=1,undone=1`，取消/丢弃 → `cancelled=1,undone=0`；历史详情 `UtteranceDto.undone` 供历史页显示「已撤回」/「已取消」。

### 全停与恢复还原（G08，V2-1C-b）
- **全停 = 停一切**：`panic_stop`（⌃⌥X/按钮/`cmd.panic`）在既有行为（停朗读、清队列、锁输出、原声直通 `Paused(panic)` 并释放麦克风，N-140）之外：①**尚未处于全停时**记下快照 `prev{mode,record,listen_visible}`（**全包统一命名**；`mode`=有效发言方式 `off|hold|auto`、`record`=全停前记录是否开、`listen_visible`=字幕窗是否可见）；②记录开则**停记录**（保存本场，`record_changed` 带回执）。已在全停时再触发不覆盖快照。全停**不改写** `speak.mode`/字幕可见性本身：字幕窗可以保持打开，但**功能全部停止**。**2026-11-29 用户裁定（推翻既有「字幕与识别照常」）**：全停时旁听停止采集与识别、在途句不再出字幕、字幕窗不再出新句（显示「已全停」）；窗口不关闭。恢复全停后按快照与既有恢复规则重新开始旁听。
- **`speak.trigger=off`（含全新安装默认「不翻译」）不再“立即解锁”**：全停保持到明确恢复，否则全停形同虚设、快照无从还原。无发言运行时（没有人能恢复）仍立即解除并当场还原快照。
- **`panic_resume`**（命令，`()->PanicResumeDto{resumed, prev?{mode,record,listen_visible}}`）：没在全停 → `resumed:false`；否则解除输出锁定（直通与模式 B 监听随之恢复）并**一次还原** `prev`：发言方式与全停前不同才写回、记录原本开着而现在关着才重开（新的一条历史）、字幕可见性不同才切换；取走快照（幂等）。**恢复入口全部等价**：`panic_resume`、⌃⌥X 再按（`panic_requested`）、`cmd.stop.resume`/旧 `cmd.output.unlock`（仍可用）、**下一次说话键**（发言 actor 自行解锁，由输出锁定钩子 `stop_restore` 还原并提示「已从全停恢复」）。
- `TrayState.stopped` = 输出锁定中；`pill.stopped` 同源，`pill.muted` = 静音。
- **`preflight_loopback`** 的 busy 保持现状（看记录），由 V2-8a-1 的被动口径（读 G53）接管。

### `quick_run` 新 id（G12）与 `mute_state`（G50）
- 新增 id：`cmd.record.toggle`（开 → toast「已开始记录」；关 → 回执「本场已保存：N 句 · M 分钟」，0 句「这次没有可保存的句子」；旧 `cmd.session.start/end` 保留）、`cmd.window.prep`（打开主窗口 `prep` 页）、`cmd.window.diag`（= `prep?selftest=run`）、`cmd.stop.resume`（= `panic_resume`）；`cmd.speak_mode.off`（1A 已有）。`cmd.plan.apply`/`cmd.undo.last` 归 V2-7（D60）。
- `mute_state`（事件，`chain:"speak"`）`{on:bool}`：发言静音变化（`speak_mute`/热键/菜单，由发言 actor 的状态变化广播）→ 供胶囊 #2；与 `TrayState.muted`、`hotkey_busy{muted}` 同源。

