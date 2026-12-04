# 状态机转移表 v1·常用语、快捷短语与发言静音

> 主题：常用语、快捷短语与发言静音｜条数：2｜最后整理：2026-11-26（票 08 speak-inline 退役打字）

## 附：常用语与快捷短语（T-0043；实现 `core::state::phrase`、`core::quick_phrase`）
只新增两个入口事件，其余沿用 speak 表（确认/撤回窗口/数字校验/合成/播放/取消一律复用，不复制）。仅 speak 链路受理；`speak.output` 不含语音、或 `sleeping` 时不受理（`handled=false`）。
| 当前 | 事件 | 条件 | 动作 | 下一状态 |
|---|---|---|---|---|
| Idle | `PhraseLive{text_src}` | 常用语未命中预翻译缓存（文本来自 `speak.phrases[]`，非用户键入） | `StartTranslate`（`correction_prefix` 同 PTT 规则）；预算封顶时按 `cap_mode` 处理，同 AsrOk | Translating（之后 `TrOk`/`TrErr`/确认/撤回窗口 全部同 PTT） |
| Idle | `QuickPhraseSend{text_src,text_dst,risk}` | 命中预翻译缓存且 `text_dst` 非空 | 跳过翻译与 `speak.confirm`，`StartTts`（克隆音色）+ 撤回窗口（同 `TrOk` 无确认路径）；`risk=Number` 且 `auto_send_guard` → 强制确认出口（`EmitConfirmRequest{forced}`；票 11 起所有待确认都不倒计时） | Synthesizing / AwaitConfirm |
| Recognizing/Translating/Synthesizing | 上述两事件 | — | **仅常用语现翻入口**：允许直接开始新一句（R9 / U-01 / U-06，2026-11-11 裁定）——当前句转入后台槽继续跑完，按完成顺序进确认队列；新句按 Idle 行受理，全局相位随即只代表新句。**不丢前一句**。发言键（`PttPress/Toggle`）在同样相位按 01 册忽略并提示「上一句还在处理」（票 06） | Translating / Synthesizing（新句） |
| Capturing/Locked/Holding/Outputting/Failed | 上述两事件 | — | **忽略**，发 `hotkey_busy{reason:"processing"}`；不打断当前句（Esc/再按 PTT 的既有规则不变） | 不变 |
| AwaitConfirm | `PhraseLive{text_src}` | — | **说下一句顶掉旧句（票 11）**：旧句按放弃处理（不发送、不落库，发 `DiscardedForRerecord`，前端固定区提示「上一句已丢弃」），随后按 Idle 行受理新句；`speak_muted` 时忽略新句并提示 `hotkey_busy{reason:"muted"}`，旧句保留 | Translating（新句） |
| AwaitConfirm | `QuickPhraseSend{text_src,text_dst,risk}` | — | **忽略**，发 `hotkey_busy{reason:"await_confirm"}` | 不变 |
| 任意（`output_locked=true`，一键全停后） | 上述两事件 | — | **一律拒绝**（不翻译、不合成、不出声），重发 `UiEvent::OutputLocked` 让界面再提示“已全停，按说话键解除”；PTT 再按解除锁定后恢复可用 | 不变 |
**快捷短语预翻译缓存**（`speak.phrases[]`，≤12 条，每条≤200 字，名称≤20 字；热键 ⌃⌥1…⌃⌥6 对应前 6 条）：缓存键 = 原文 + 生效源语言（`lang=auto` 取 `lang.mine`）+ 环境（`lang.mine`、`lang.peer`、翻译模型标识、`PROMPT_VERSION`）。环境任一项变化 → 整体清空，在途结果按 epoch 丢弃；单条原文/语言被改 → 仅该条失效；翻译不可用 → 清空。**命中**才发 `QuickPhraseSend`（`risk` 取自预翻译时的数字一致性校验）；**未命中、在途、失败、过期**一律退回 `PhraseLive`（现翻，按 `speak.confirm` 确认），**绝不把原文当译文发出**。预翻译失败按 30s/2min/5min 退避重试（网络恢复或编辑后立即重试），退避期内发送走现翻。预合成缓存暂不做（待 T-0024 真实 TTS 后评估）。
**重播上一句**：`ReplayLast`（已有）仅 Idle 且输出含语音时受理；app 层持有 `last_played`（仅 Cancel/PanicStop/SessionEnd/退出清空），无可重播内容时不进入 Outputting。重播给会议重发（同一路虚拟麦），`replayed` 记入历史；播放中再按 PTT 照常打断。`tts_replay{utt_id}`（按句重播/补读）归 T-0031，本卡不实现。

## 附：发言静音（快捷操作体系，T-0048 登记；实现在发言 actor，AppState 只持镜像）
运行态标志 `speak_muted`（命令 `speak_mute{muted}`；**不是配置**，不改 `preset`；会话结束/重启复位 false）。仅发言链路受理。
| 当前 | 事件 | 条件 | 动作 | 下一状态 |
|---|---|---|---|---|
| Idle | `PttPress`（hold）/`Toggle`（toggle）/`LiveStart`（live）/`PhraseLive`/`QuickPhraseSend`/`ReplayLast` | `speak_muted=true` | **忽略**，发 `hotkey_busy{reason:"muted"}`（界面一行“发言已静音 [恢复]”），不翻译、不录音、不出声 | 不变 |
| Idle | 与当前触发方式不匹配的按键（hold 模式下的 `Toggle`、toggle 模式下的 `PttPress` 等） | `speak_muted=true` | 本来就无意义：**不提示** `muted`、不受理 | 不变 |
| 非 Idle（在途一句） | 上述事件 | `speak_muted=true` | **忽略新句**并发 `hotkey_busy{reason:"muted"}`；**在途的一句（含后台槽）走完，不被静音打断**（要打断用 `panic_stop`/Esc）。未静音时发言键在识别/翻译/合成/发送中忽略（01 册，票 06），常用语现翻入口仍可把当前句转后台槽；`AwaitConfirm` 按既有 `await_confirm`/重录规则 | 不变 |
| 任意 | `SpeakMute{muted}` | — | 置位/清除 `speak_muted`；`Emit` 状态镜像给 `tray_state`（`speak.muted`） | 不变 |
| Capturing（live 持续采集中，`live_active=true`） | `SpeakMute{muted:true}` | — | 等同 `LiveStop`：置 `live_active=false`，`StopCapture`；**S7：当前尚未到 VAD 句尾的半句丢弃并发 `HalfDiscarded`，不送识别**；已进在途的句子照常走完；另发一次 `hotkey_busy{reason:"muted"}` 作提示；之后 `LiveStart` 被上面第一行拦住直到取消静音 | Recognizing（无半句时 Idle） |
`hotkey_busy.reason` 枚举扩为 `processing`/`await_confirm`/`muted`/`cancelled`/`room_mic`/`room_mic_unset`/`cloud_consent`/`cloud_degraded`（ipc.md 事件表同步；`cancelled` 见上文取消键行：录音/锁定录音被取消时发的一行反馈；`cloud_consent`/`cloud_degraded` 见 05 册）。`panic_stop` 与静音相互独立：全停后的 `output_lock` 解除靠再按说话键、再按 `hotkeys.panic` 或“恢复输出”，静音状态不受影响；全停同时暂停原声直通（`Paused(panic)`，见 audio-pipeline §14.4c），静音则暂停为 `Paused(muted)`，两者界面文案不同。
