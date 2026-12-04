# 状态机转移表 v1·积压阶梯与新增状态事件

> 主题：积压阶梯与新增状态事件｜条数：2｜最后整理：2026-10-30

## 附：积压阶梯 BacklogLevel（ADR-0008；数值为初值，D18/D31 校准）
状态 `BacklogLevel ∈ {L0..L5}`，输入量 `q_s`（朗读队列深度）、`q_t`（翻译待处理数）、`lag_sub_s`（字幕轴滞后：**尚未出字幕的句子里最早一句**从“说完”到现在的秒数；已定稿上屏的句子不计——否则不记录的纯旁听会按最早一句无限累积，见 N-1162）、`lag_tts_s`。**升档需条件持续 2s，降档需恢复持续 5s**（防抖）；变化发 `backlog_level`。
| 档 | 进入条件 | 动作 |
|---|---|---|
| L0 | 正常 | 无 |
| L1 | q_s≥2 | 朗读加速 1.1x→`voice.catchup.max_rate`(Signalsmith Stretch 时间拉伸；旁听侧 U4b 已实现)；**实际播放倍率 = `voice.speed`（声音页基础语速，默认 1.0）× 追赶倍率；`voice.listen_speed` 已于 2026-11-25 票 04 删除（全仓无读者，见 audio-pipeline §8）** |
| L2 | q_s≥3 或 lag_tts>8s | 朗读只读最新；中间句灰色“未朗读 ▶”；排队>`tts_expire_s` 作废 |
| L3 | q_t≥3 或 lag_sub≥6s | `translate.backlog.merge_short`：短句（<12字、间隔<1.5s、同说话人）合并翻译，编号返回，解析失败退回逐句 |
| L4 | q_t≥5 或 lag_sub≥10s | 切 `translate.backlog.fast_model`（翻译调度改走该后端；档位回落后解除、回主模型，切换写结构化日志）；仍不及则仅显示原文并标“译文待补”入补译队列，**绝不丢句** |
| L5 | L2 且 L4 持续 **30s（固定常量；不引用 `voice.catchup.pause_after_s`，schema 已声明该键不生效）** | **不另设自动暂停**（LD-1/LB-1，2026-11-11）：自动暂停朗读统一由唯一规则「未念 >20 句暂停 / ≤1 句恢复」控制（设计 U-30）；L5 仅保留加速/跳过/合并翻译。**档位自身回落时按降档防抖逐档下降，不得 L5→L0 瞬跳；朗读恢复只看未念 ≤1 句，降档不参与朗读恢复判定** |
**滞回**：已在某档时按较低“保持阈值”维持（L1 q_s≥1；L2 q_s≥2 或 lag_tts>6；L3 q_t≥2 或 lag_sub≥4.5；L4 q_t≥3 或 lag_sub≥7.5），低于保持阈值后才走 5s 降档防抖。实现 `core::backlog` / `core::catchup`。
字幕滞后：v1 不提示（需求对焦 Q65）；仅保留 >`subtitle.auto_jump_s` 自动跳。`lag_hint_s`（`translate.backlog.lag_hint_s` / `subtitle.lag_hint_s`）不生效，保留仅为兼容旧配置。识别积压不在阶梯内：ASR 排队深度超阈只落盘并标“补识别中”，空闲后按 seq 回填（`subtitle_patch`）。

## 附：新增状态与事件（ux-meeting / ux-reliability，ADR-0008）
**speak 链路新增**
- `Holding`：译文已合成、输出闸门关闭的撤回窗口（`speak.undo_window_ms`，默认 1200）；窗口内 Esc / `panic` / 再按 PTT → 丢弃记 cancelled；`UndoExpired` → 开闸进入 Outputting。confirm=true 时无此窗口（确认面板即撤回点）。**票 06（2026-11-26）**：按住说话的自动发送（`speak.confirm=false` 的 `TrOk` 无确认路径）与常用语现翻不提供撤回，直接开闸；撤回窗口只保留给命中预翻译缓存的常用语直发（`QuickPhraseSend`）。
  **常用语直发的撤回窗口与合成并行（T-0032）**：`QuickPhraseSend` 在 `StartTts` 的同一刻 `CloseGate + StartUndoTimer`（`ChainState.undo_pending=true`），窗口不在合成完成之后才开始。两种先后都要处理：① 合成先好（`TtsChunkReady` 时窗口未到期）→ `Holding`，闸门保持关，`UndoExpired` 才开闸；② 窗口先到期（合成慢）→ `Synthesizing` 内 `UndoExpired` 只清 `undo_pending`，`TtsChunkReady` 直接 `OpenGate`，不再补一个窗口。窗口内（含 `Synthesizing`）Esc/`PanicStop`/再按 PTT 都是撤回：`CloseGate + ClearTtsQueue + PersistUtterance`（cancelled），不出声；窗口已过、仍在合成时再按 PTT 仍是 `hotkey_busy{processing}`（PITFALLS 第 7 条）。新入口若仍需要撤回，应在 `StartTts` 后调用 `begin_undo_window`。
- `Locked`：`speak.tap_to_lock` 按下<250ms（常量 `ptt_core::state::TAP_LOCK_MS`，**待真机标定**，见 backlog；按住时长由 `PttTracker` 的 `held_ms` 给出）松开转锁定录音，再按一次结束（等同 toggle）；锁定录音期间 `hotkeys.cancel` 同样临时注册（T-0051）；**录音无时长上限，不因时长自动结束**（LA-2，2026-11-11 裁定；原 `speak.max_record_s`(40) 强制结束已删除）。
- `RegisterConfirmKeys`：进入 AwaitConfirm 时注册临时全局键 `hotkeys.confirm_send/confirm_discard/confirm_retranslate`（默认 ⌃⌥Y/N/R），离开时注销。AwaitConfirm 期间**暂停 listen 朗读**（字幕照常）。
- **强制确认出口**：数字/金额/日期、串音命中、风险句（`speak.auto_send_guard`）共用同一出口——临时转确认面板并标原因。**票 11 起所有待确认都没有倒计时**：句子保留到用户发送/放弃或说下一句，不得因时间自动消失；被发送前置门拦下的确认同样保留到用户处理完。一直说（`live_active`）的失败句重发（`RetryFailed`）恒按自动送出，不进确认窗。
- `Replay`：Idle + `ReplayLast` → 用 PCM 缓存重发上一句，进入 Outputting，记 `replayed`。
- `PanicStop/OutputHold`：`PanicStop` 事件（`hotkeys.panic`）任何状态有效：停朗读、清 TTS 与合成队列、取消在途请求、关输出闸门，回 Idle；旁听同时停采集、在途句作废、不再出字幕（2026-11-29 裁定），字幕窗保持打开；全停恢复后旁听重新开始（见 spec/ipc/15b G08）。
  **输出锁定（T-0032）**：`PanicStop` 同时给两条链路置 `output_locked`，speak 链路发 `UiEvent::OutputLocked`（只由 speak 宣告一次）。锁定期间：旁听不朗读、也不再出字幕（`listen_tts_allowed` 为假；2026-11-29 裁定：停采集/识别、在途句作废）、`ReplayLast` 被拒（`handled=false`）；**speak 的 `PressStart/Toggle/LiveStart` 先解除锁定（发 `OutputUnlocked`）再按常规流程处理**，即“PTT 再按解除”并开始新一句。`Event::OutputUnlock` 供上层把解除同步给旁听链路（`output_locked=false` 才处理，否则 `handled=false`）。音频侧 `ptt_core::ptt_ux::panic::OutputGuard`：20ms 线性淡出、之后恒 0，触发到归零 ≤150ms（`zero_latency_ms = 淡出 + 设备已缓冲`，超限必须硬清缓冲——Actor 的 `StopPlayback` 即 `sink.clear()`）。
- **串音横幅**：`TrOk` 带 `RiskReason::CrossTalk` 时，除强制确认外追加 `ShowBanner(E_DEVICE_SAME)`（提示戴耳机，非模态）；串音由 Actor 在 `on_translated` 以 `PeerTextWindow`（对方文本最近 5s，相似度 ≥0.6）判定，优先于数字不一致。
**双向并发（第 5 条互斥）**：Outputting 期间 listen 的 VAD 检测到对方连续语音 ≥`duplex.yield_after_ms` → `PeerSpeech{dur_ms}`：按 `duplex.on_interrupt`（finish_sentence|stop_at_chunk|ignore）处理，stop_at_chunk 在下一个 TTS 块边界 20ms 淡出收尾，字幕该句标“被打断 · [重播全句]”；下一句按 `speak.correction_prefix` 自动加更正前缀（上句 sent=partial 且间隔<20s）。
**新增外部事件**：`SystemSleep` / `SystemWake`（睡眠前停止采集与输出闸门关，唤醒后重探设备/网络并恢复 session，不重复朗读）；`NetworkPath{online,kind}`；`ThermalChanged{level}`（触发 `perf.adaptive` 降级阶梯：关克隆→关草稿→降 ASR 档）；`BackendSwitched{task,from,to}`；`BudgetExceeded{scope}`（按 `llm.budget.on_cap`）；`BacklogChanged{level}`。
**矩阵新增行**
| 事件 | 状态 | 行为 |
|---|---|---|
| 预检失败（模型缺失/密钥无效/本地后端未运行/虚拟麦被占） | 开始会议前 | 不进入 Running；弹预检结果，一键修复或“仅字幕”继续 |
| 网络离线 | 任意 | translate 走 `llm.tasks.translate` 备用/本地；`never_cloud_fallback` 时仅原文；恢复后补译 |
| 设备降质（HFP/热/独占） | 任意 | 发 `E_DEVICE_DEGRADED`，按 `perf.adaptive` 降级，不中断会议 |
| SystemSleep | Running | 保存游标，停采集、取消在途翻译与朗读队列（在途句作废）；Wake 后继续，晚到结果丢弃 |
| BudgetExceeded | 任意 | 降级阶梯：暂停纪要与背景→缩短上下文→切备用或本地→继续并提示；`on_cap=stop` 才停翻；`source_only`=识别不停、新句仅出原文字幕（不翻译、不朗读），`stop`=取消在途翻译且新句只落库不出字幕 |
**崩溃恢复（GC-2，2026-11-11 裁定）**：每句定稿即写库；`session.heartbeat_at` 每 10s 更新，启动发现 status=running 且超 60s → 标 interrupted。**仅当崩溃前正在记录（status=running 的场次存在）时，才把运行恢复为开**；否则运行保持关闭，并在崩溃恢复行写明「上次记录异常中断，已保存 {N} 句」。**不新增确认弹窗**；不因恢复而自动开录（记录保持关闭，用户要点「开始记录」才继续）。

