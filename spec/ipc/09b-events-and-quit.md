# IPC 契约·快捷操作体系：类型、命令、事件·事件与退出请求

> 主题：事件与退出请求｜条数：5｜最后整理：2026-11-28

### 事件
| type | data | 说明 |
|---|---|---|
| `tray_state` | `TrayState` | chain=global、gen=0；任一输入变化后合并发出（≤10Hz、变化后 ≤300ms）；原生菜单、字幕工具条/角标、托盘图标共用，状态一致。除既有字段外另有可选 `permission.system_audio ∈ granted\|denied\|not_determined\|unknown\|not_applicable`、`source ∈ system_audio\|microphone\|none`、`stream{last_frame_at, frames_1s, nonzero_rms_1s, silent_ms, silent_frames_after_ms}`：全部由 preflight 与 tap 的现场证据派生，用来区分「听意在听」与「采集实况」；不在听时这三个可选字段整体缺省。权限按「tap 拒绝 → preflight `Denied` → 本进程见过非零样本 → preflight `Granted` → `NotDetermined` → `Unavailable`（tap `Verified` 或 `unknown`）」逐行取第一条；`denied` 不被历史信号翻案，`NotDetermined` 叠「见过非零样本」按 `granted`（预检陈旧），`unknown` 与 `not_determined` 快照分开、界面同一句。`stream.silent_ms` = 距最近一次非零样本的毫秒数；有帧但从未非零时自本腿第一帧起算（与 `ListenHealth` 的 `zero_since` 同口径）；一帧都未到时缺省；阈值比较用同快照的 `silent_frames_after_ms` |
| `scene_changed` | `{current_id, dirty, name?, receipt?:QuickReceipt}` | 场景/预设套用或配置变动使“已改动”状态变化；`receipt` 供“刚刚已切到…[撤销]”一行反馈（字幕状态栏 3 秒、原生菜单首项 10 秒）；字幕浮层角标据 `name` 显示当前场景名 |
| `listen_health` | `{kind:"ok"\|"idle"\|"perm_lost"\|"silent_frames"\|"playback_paused"\|"too_quiet"\|"asr_down"\|"capture_failed"\|"sharing_hidden", since_ms:u32, tr_fail_streak?:u32, translate_broken?:bool}` | 旁听健康分类（chain=listen）；仅状态**变化**时发。`playback_paused`=平台不能进程级排除本进程输出（`effective_exclude_self=false`）时，听译文外放期间旁听采集已暂停——字幕窗显示「播报中 · 已暂停收听」，播完 + `audio.cooldown_ms` 后自动恢复 `ok`；**不是故障**（不降级托盘、无按钮、不当作「没在听」），语义见 `spec/audio-pipeline/01-capture-asr.md` §5.1。**B-P1-03**：新增可选 `tr_fail_streak`/`translate_broken`（最终翻译失败一句 +1、任意补译成功清零、其他事件不变；`translate_broken = streak ≥ 2`），与 `tray_state.health` 同源；字段语义见 08 册「翻译健康」。`idle`=采集在跑（`listen.enabled` 且未暂停）但连续 ≥3 秒没有系统声音帧——**没有输出流时这是正常空闲，不是故障**，UI 显示“等待对方说话”且不降级托盘状态；`perm_lost`=采集自启动起持续全零 >5 秒（`CaptureEvent::PermissionLost`，疑似“系统音频录制”未授权/授权未生效，UI 回读 `perms_check` 二次确认）；`silent_frames`=有帧但连续 ≥60 秒峰值全为 0（系统输出被静音，或授权未生效）；`too_quiet`=有帧但连续 ≥10 秒峰值低于 −50 dBFS 且非全零（自拟初值，待标定）；`asr_down`=识别引擎连续失败；`capture_failed`=采集重建/打开失败且退避用尽（`CaptureEvent::Snapshot`），需用户“重新检测”；`sharing_hidden`=因 `subtitle.hide_when_sharing` 隐藏了字幕窗。**“对方没说话”不是故障**（`idle` 只是等待态）。语言不符沿用 `lang_hint`。载荷无文本。字幕浮层据此显示分类文案与下一步按钮（具体文案由前端按状态映射）。**实现细则**：`since_ms` = 触发该分类时该状况已持续多久（毫秒，饱和到 u32；`ok` 恒 0）；同一时刻只报一个，优先级 `capture_failed`>`asr_down`>`perm_lost`>`silent_frames`>`playback_paused`>`idle`>`too_quiet`>`sharing_hidden`；`asr_down`=识别引擎**连续 3 次**失败（成功一次清零，自拟初值）；暂停/会话结束/恢复时采集类分类复位（恢复后重新给 3 秒宽限，复位若原先非 `ok` 则补发一次 `ok`）；`sharing_hidden` 只在会话存续期间报（会话结束复位、暂停不复位）；`idle` 不降级托盘状态、不弹故障横幅；发出同时写入 `tray_state.health`。阈值常量见 `listen/health.rs`（`IDLE_AFTER_MS`/`SILENT_FRAMES_AFTER_MS`/`TOO_QUIET_AFTER_MS`/`TOO_QUIET_DBFS`/`ASR_DOWN_AFTER_FAILS`） |


**`TrayState.read_only`（migration-truth/03）**：启动期只读事实，缺省不序列化。`None` = 可写；`Some{reason:"newer_version"|"migration_failed", found}` 表示配置或会话库以只读打开（`spec/migrations.md` §2-4）。来源：config 侧 `ConfigService::notes().read_only`、db 侧 `composition::session_db::OpenedSessionStore.read_only`；两者都报时迁移失败优先。前端据此在主窗口内容区顶部显示只读横幅（逐字见 `docs/design/DESIGN.md`），并把写入被拒（`config_read_only` / `store_read_only`）就地解释为同一条原因文案。

## 退出请求与保存握手

### 单一入口 `quit_request`
- **命令 `quit_request() -> QuitDecision{action:"quit"|"confirm", reasons:("record"|"speak_auto"|"speak_hold")[], subtitle_notice:bool}`**：所有退出路径——`ExitRequested`（关闭主窗口/⌘Q）、Dock 菜单、⌘Q、菜单栏弹层、原生菜单“退出”——**全部先调它**，不得各自判断。判定实现在后端一个纯函数（`quit::decide`），四条路径只调这一个入口。
- **判定矩阵**（按顺序，命中即返回 `confirm`；`reasons` 可同时含 `record` 与 `speak_auto`）：
  | 条件 | action | 说明 |
  |---|---|---|
  | 记录中 | `confirm` | `reason=record`；退出前走 `quit_save` 保存握手 |
  | 「一直说」开着 | `confirm` | `reason=speak_auto`；当前句不保留 |
  | 发言进行中（按住说话，非 Idle） | `confirm` | `reason=speak_hold` |
  | 本次运行字幕有内容且记录关着 | `confirm` | `subtitle_notice=true`；确认里多一句「这次的字幕不会保存」 |
  | 其它（空闲、无字幕内容） | `quit` | 直接退出 |
- **「本次运行有字幕」事实复位**：判定输入 `subtitle_seen` 在**记录保存成功后**（`session_end` 成功、`quit_save` 成功、重试收尾成功）与**开新记录时**（`record_set{on:true}` 成功）复位为 `false`。只有本次运行看过字幕且从未成功保存过记录，才提示「这次的字幕不会保存」；记录已保存后再退出不得仍提示。
- 返回 `quit` = 调用方直接执行退出；返回 `confirm` = 打开主窗口并广播事件 `quit_confirm{QuitDecision}`，由统一的确认块进入 `quit_save` 握手（不再二次询问“确定吗”）。
- **`quit_now() -> ()`**：用户在确认块明确选择「退出」或「仍要退出」后调用，结束应用（`app.exit(0)`）。

### `quit_save{op_id}` 握手
- **命令 `quit_save{op_id:u64} -> QuitSaveResult{state:"saving"|"retrying"|"failed"|"done", error?:AppError}`**：后端执行“flush 并返回错误”的收尾——停止采集/发言、把内存中未落库的句子写库、关闭会话行；**成功才 `done`**，失败 `failed` 并带错误（`E_DB`/`E_DISK_FULL`），**不退出、不丢内容**。
- **三态与前端**：`saving`（按钮在途禁用，禁止重复提交）→ `retrying`（同一 `op_id` 重试，幂等；后端按 `op_id` 去重，重复调用返回当前状态而非再写一次）→ `failed`（显示“没保存上 · 重试 / 仍要退出”，仍要退出 = 明确放弃未保存内容）→ `done`（随后执行退出）。**超时**：前端 10 秒未收到 `done` 显示“还在保存”，不自动退出；**二次点击**：`saving`/`retrying` 期间点击忽略（不重发不同 `op_id`）。
- **重试幂等**：同一 `op_id` 多次 `quit_save` 只执行一次写库；`op_id` 由前端在进入确认块时生成，重试沿用同一个。
- 事件 `quit_save_state{op_id, state, error?}`（`chain:"global"`）：状态变化广播，多窗口一致。
- 退出确认块的视觉承载见设计 `L3-08` 同锚点变体（不新增帧）。

### 未保存句数与清零
- `TrayState.unsaved_utterance_count` 与命令 `unsaved_utterance_count() -> u32` 同源：**只由后端按事实累计**——`record_set{on:true}` 后每产生一句未落库的发言/旁听句 +1，落库成功 -1；`record_set{on:false}` 成功落库后归 0；开新记录区间归 0；会话/应用退出不保留。
- 快捷面板“会话内累计”直接读这个值（不本地自增），确保面板/主窗口/菜单显示同一个数；写库失败（`E_DISK_FULL`）时该值不清零，与 `BannerKind=storage` 一致。
- 清零时机写死：**落库成功、记录结束成功、新记录开始**三处；其它事件（暂停、切场景、开合字幕）不改变。
