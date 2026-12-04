# 状态机转移表 v1·状态、speak/listen 链路、互斥、热插拔、准同传与长会话增补·speak 链路转移表与确认队列

> 主题：speak 链路转移表与确认队列｜条数：1｜最后整理：2026-11-28

## speak 链路（hold/toggle/live）
| 当前 | 事件 | 条件 | 动作 | 下一状态 |
|---|---|---|---|---|
| Idle | press(hold)/toggle/live_start | 无其它发言占用；权限就绪 | 开始录音，计时 | Capturing |
| Idle | press | listen 正在播放朗读 | 暂停朗读，录音 | Capturing |
| Outputting | press/toggle | 任何输出模式 | **忽略**（票 06）：上一句仍在发送时再按说话不发新句、不打断、不排队，发 `hotkey_busy{reason:"processing"}`；当前句保持原状 | Outputting（不变） |
| Recognizing/Translating/Synthesizing | press/toggle | 发言未静音、未睡眠、有麦克风权限 | **忽略**（票 06，取代 2026-11-11 的“转后台槽”口径）：上一句仍在识别/翻译/合成时再按说话不发新句、不覆盖、不排队，发 `hotkey_busy{reason:"processing"}`，固定区就地提示「上一句还在处理」；静音发 `hotkey_busy{muted}`、睡眠发 `hotkey_busy{await_confirm}`、无权限发 E_PERM_MIC，当前句保持原状。**常用语现翻仍按 04 册把当前句转后台槽**，不受本行影响 | 不变 |
| AwaitConfirm | press(hold)/toggle(toggle 模式) | 发言未静音、未睡眠 | **重录（N-862，用户 2026-11-06 反馈 C）**：与 confirm_rerecord 同样丢弃本句旧稿（落库、发 Discarded、注销确认键）并**立即开始录音**——hold：Capturing（按住，松开即结束并识别，**不是**锁定录音）；toggle：Capturing（再按一次结束）；之后正常 Recognizing→Translating→新的 `confirm_request`，确认窗用新稿重开/更新。**静音/睡眠/无麦克风权限时不顶替、旧稿保留**（N-940，按键不该白白丢一份没发出去的稿）：静音发 `hotkey_busy{muted}`、睡眠发 `hotkey_busy{await_confirm}`、无权限发 E_PERM_MIC，仍停在 AwaitConfirm（点确认窗 [重录] 是明确意图，仍丢弃，见下方 confirm_rerecord 行）。旧稿的结束事件记为“被重录顶替”（`DiscardedForRerecord`→`pipeline_stage outcome:"rerecord"`，仅当随后确已进入录音；见 ipc/15 G19），确认窗据此保持不关（N-865）。**用户点 × 关窗不等于丢弃**，但随后再按发言键即走本行，不会卡在“请先发送或丢弃” | Capturing（见左）/ 不变 |
| AwaitConfirm | press/toggle | trigger=live/off | **忽略**，发 `hotkey_busy{reason:"await_confirm"}` 提示"请先发送或丢弃" | 不变 |
| Capturing | press(hold 重复)/toggle(再次按) | hold：重复按键事件忽略；toggle/live：视为结束 | 同 release / live_stop | Recognizing |
| Capturing | release(hold)/toggle/VAD 句尾(live) | 时长>0.2s | 结束录音 | Recognizing |
| Capturing | release | 时长≤0.2s（S1，阈值 200ms） | 丢弃 | Idle |
| Capturing | hotkey_lost(松开事件丢失，超时兜底) | 松开事件缺失超时 | 结束录音，提示 E_HOTKEY_LOST（有可见文案，非静默） | Recognizing |
| Capturing | device_lost | — | **停当前句并丢弃**，**不静默切默认设备**；给一次 E_DEVICE_LOST 回执（LD-3，与设计 `mic-lost` 同口径） | Idle |
| Capturing/Recognizing/Translating/Synthesizing/Outputting/Failed | cancel | — | gen+1；停止在途任务；不发声。**录音期取消（S1/T-0051）另发 `hotkey_busy{reason:"cancelled"}` 作一行反馈**，丢弃本次录音、不翻译不发声。**取消键 `hotkeys.cancel` 在 `Capturing/Locked/Recognizing/Translating/Synthesizing/AwaitConfirm(ready)/Failed` 期间临时注册**（S14，进入即注册、离开即注销，由 `Notice::Phase` 驱动，不注册全局 Esc）；`Holding`（撤回窗口）的 Esc 走撤回（见 03-backlog），`Outputting`（已发送 = 设计 `sending`）Esc 无效、不注册 | Idle |
| Recognizing | asr_ok | 文本非空 | 热词校正 | Translating |
| Recognizing | asr_empty | — | E_ASR_EMPTY | Idle |
| Translating | tr_ok | confirm=true | 发 confirm_request | AwaitConfirm |
| Translating | tr_ok | confirm=false 且 output 含 voice | — | Synthesizing |
| Translating | tr_ok | output=subtitle | 仅显示 | Idle |
| Translating | tr_err | will_retry | 退避重试 | Translating |
| Translating | tr_err | 重试耗尽（speak，S4/S13） | 保留原文与已有译文成组（不丢稿），发 E_TR_*；不自动重试 | Failed（常驻；`RetryFailed` 整句重发） |
| Translating | tr_err | 重试耗尽（listen） | 该句标「这句没翻成」（只读 `failed-mark`，不写原因、不给重试）、字幕保留原文，继续旁听，后台依序补译；**等待译文不设超时、不自动失败** | 该句 Idle（listen 不引入 Failed） |
| AwaitConfirm | confirm_rerecord（确认窗 [重录]，V2-5） | — | 与 confirm_discard 同样丢弃本句（落库、发 Discarded、注销确认键），随后回到“待说话”：`hold` → 进入**免按住的锁定录音**（等价轻点锁定，进入 Locked，再按一次发言键结束并识别）；`toggle` → 直接开始录音（再按一次结束）；`live` → 连续监听本来就在继续（`finish` 自动续录），不另开录音；`off` → 只丢弃。发言静音/睡眠中只丢弃，静音时另发 `hotkey_busy{muted}`；无麦克风权限时发 E_PERM_MIC | Capturing/Locked（见左）或 Idle |
| Idle | confirm_rerecord | 空识别后确认窗仍开着（`E_ASR_EMPTY` 走 Idle，没有待确认句） | 不丢弃任何东西，直接按上一行的触发方式开始录音 | Capturing/Locked 或 Idle |
| AwaitConfirm | confirm_send | — | 用编辑后文本 | Synthesizing（output=subtitle 时 Idle） |
| AwaitConfirm | discard | — | **丢弃本句**（票 06）：不发送、不落库、不进会议记录；发 `Discarded`、注销确认键 | Idle |
| AwaitConfirm | retranslate | — | gen 不变，重新翻译 | Translating |
| AwaitConfirm | 说下一句（发言键 / `OnceStart`） | 票 11：**没有超时**；用户开口说下一句 | 旧稿按放弃处理（不发送、不落库），发 `DiscardedForRerecord`；随后开始新一句（hold 锁定录音再按结束；关闭态的「仅此一次」也走这里） | Locked/Capturing |
| Idle | `OnceStart`（关闭态按发言热键，票 11） | `speak.mode=off`，用户在一次性三选一里选「翻译这一句（仅此一次）」 | **不写配置、不请求翻译**；直接开始**锁定录音**（等价轻点锁定），再按一次发言键结束；第二个发言键按下由运行时折成同一 `OnceStart` 的结束语义 | Locked |
| Synthesizing | 首段音频就绪 | output 含 voice | 短语分块，首块即送出；先显字幕 | Outputting |
| Synthesizing | tts_err | 降级系统声音重试后仍失败（speak，S4） | 保留原文与译文成组，发 E_TTS_FAIL | Failed |
| Synthesizing | 当前来源首块合成>阈值 | — | perf_warning，仅提示（R7 后不再有克隆首句指标） | 不变 |
| Outputting | playback_end | — | 写 sent=1 | Idle |
| Outputting | stop_playback | — | 停止 | Idle |
| Outputting | 发送预算 90s 超时（S4） | 自确认发送/自动发送同刻起算（设计 `sending` 入口） | 停止输出、保留整句，发 E_TR_TIMEOUT（`{X}`=90s） | Failed |
| Failed | RetryFailed | 原文未改且已有译文（S4） | 用**当前编辑后**的译文整句重发（不重新识别）。**显式重发不再二次确认**（`via_confirm` 恒真）：单次路与一直说（`live_active`）都一样，不看 `speak.confirm`、不进确认窗，有语音直接 Outputting | Synthesizing/Outputting |
| Failed | RetryFailed | 原文已改（S4） | 用**当前编辑后**的原文先重新翻译 | Translating |
| Failed | cancel / discard | — | 丢弃整句；不发声，不发 `hotkey_busy{cancelled}`（非录音期） | Idle |
| Failed | press(hold)/toggle（发言键，2026-11-11 裁定） | — | **先按「不说了」放弃当前句**（内容含改字一并丢弃，与 Esc 一致），同一手势内开始新的一句；**不发**红色感叹号/`mic-stopped` 等事实句（见下段）。**话筒连续路不进本态**（其失败是 `mic-failed`，见 live 段），按发言键只是开始下一句，上一句的「没送出去」标记保持到新句开始 | Capturing（hold/toggle） |
| Failed | 改原文/改译文 | —（编辑不是状态迁移） | 只改内容；断网时不清空；不自动发送、**不触发重翻、不离开 `Failed`**；重发时随 `speak_retry{utt_id,src,dst}` 一起提交（原文变了则先重翻，否则用改后的译文合成） | Failed |
| 任意 | virtual_mic 不可用 | output 含 voice | E_DRIVER_*；**speak 单次路保留整句转 `Failed`**（S4），listen 转字幕-only | speak: Failed / listen: Error→Idle |

**确认队列（仅常用语现翻；票 06 起发言键不再入队）**：
- **适用范围**：只有 `PhraseLive/QuickPhraseSend` 在 `Recognizing/Translating/Synthesizing` 时把当前句转后台槽（04 册）；发言键（`PressStart/Toggle`）在同样相位一律忽略并提示「上一句还在处理」，不覆盖、不排队。
- **按句推进**：`ChainState.phase` 只代表**当前句**（`ChainState.utt`）；被新句顶到后台的句子进入按句的 `SpeakSlot`（stage = `recognizing | translating | synthesizing`），其 `AsrOk/AsrEmpty/AsrErrFor/TrOk/TrErr/TtsChunkReady/TtsErrFor/PlaybackEnd` 一律按 `utt_id` 推进对应槽，与当前句的相位无关、互不覆盖。
- **后台完成入队**：后台槽翻译完成（`TrOk`）且 `speak.confirm=true` 或命中强制确认（`risk`）→ 置槽 stage=`await_confirm`，**按完成顺序**追加进 `confirm_queue`；任何时刻只有队列头部成为用户面前的唯一 `ready`（状态机 `AwaitConfirm`），其余只暴露深度（行尾「还有 N 句待确认」，N 封顶 3+）。
- **晋升**：当前句发送/放弃/失败结束（离开 `AwaitConfirm`、`Failed` 或 `Outputting` 回 Idle）后，若队列非空，队首自动晋升为当前句：`utt` 指向它、`phase=AwaitConfirm`、发 `EmitConfirmRequest{utt_id,forced}` 并注册确认键；队列空才真正回 `Idle`。
- **关闭「发送前确认」**：`speak.confirm=false` 且无强制原因时，后台槽 `TrOk` 直接 `StartTts`（`output` 含语音）或只出字幕，**不进 `confirm_queue`**；其合成/播放按 `utt_id` 走后台槽，不占用当前句相位。
- **放弃当前句**：`confirm_discard`/Esc/`Retranslate` 只作用于当前句；**队列保留**并在结束后自动接上（见上条晋升）。
- **待确认没有倒计时（票 11）**：句子保留到用户点发送/放弃，或说下一句顶替；**不得因时间自动消失**。普通确认、强制确认（`forced` 非空）、被发送前置门拦下的确认、常用语待确认——同一规则，不再有例外。
- **新句顶替（票 06 / 票 11）**：发言键在 `AwaitConfirm` 按下 = 重录（见 speak 表）；旧稿按放弃处理（不落库），前端固定区给一句短暂「上一句已丢弃」，固定区只剩最新一句。常用语现翻（`PhraseLive`）同样算「说下一句」：旧句发 `DiscardedForRerecord`、新句开始；命中缓存的直发（`QuickPhraseSend`）仍让当前句处理完再受理。
- **删除/清空**：`Cancel`/`PanicStop`/`SessionEnd`/关闭运行会清空全部后台槽与 `confirm_queue`（在途任务一律取消、不再继续识别/翻译/合成，见 LC-1）。**已识别出的内容不丢（N-1317，2026-11-28 裁定）**：清空前，后台槽与 `confirm_queue` 里的**每个排队未确认句**都按「放弃发送、保留内容」逐句落库（`PersistUtterance`，与 `confirm_discard` 的落库口径相同）；**当前 `AwaitConfirm` 句不落库**——全停/取消是用户对着这一句按下的放弃动作，按 `discard` 语义处理。理由：排队句是用户已经说完、系统已识别、只是还没轮到的内容，全停不是对每一句的逐句放弃，丢掉等于吞话；当前句停在确认态上，用户按取消即明确不要。`Holding`（撤回窗口）与 `Synthesizing + undo_pending` 的当前句也会落库，那是「已发送后撤回」的另一条码径（`undone`），与本条无关。落库仍受「有记录区间才写库」的总闸约束（`session_marker==0` 时写入丢弃；结束记录即关闸），与本文其它落库路径一致。**常开模式例外（2026-11-02 用户裁定「会话只管记录，不卡功能」）**：应用启动即已 `listen_boot` 时，结束记录**不下发** `SessionEnd` 到发言链路（`SpeakPipeline::session_ended` 只在未常开时下发），在途句与确认态保持不变；本行的 `SessionEnd` 清空只适用于未常开的旧路径或显式事件。
- **`EmitConfirmRequest` 带 `utt_id`**：字幕窗按 `utt_id` 对账；`ConfirmSend/ConfirmDiscard/ConfirmRerecord/Retranslate` 的 IPC 载荷也都带 `utt_id`，只处理该句（非当前/已出队的 id 无效，不误伤别的句）。
- **队列深度暴露**：队列长度或队首变化时发 `confirm_queue{depth, utt_id?}` 事件，并写入 `SpeakSnap{confirm_depth, confirm_utt}`；字幕窗固定区只据此显示行尾计数，不自行维护第二份队列。

**LA-2 录音无时长上限（2026-11-11 裁定，票 48；2026-12-03 用户再次裁定）**：`Capturing`/`Locked` **不得因录音时长自动结束**（设计写「记录无上限」，以设计为准）。原 `max_record_s`（90s/40s 两处）隐藏强制结束已删除；`speak.max_record_s` 仅保留键位作历史/迁移兼容，不再触发自动结束。**「一直说」同样没有累计时长上限**：持续采集直到用户停/失败/全停；累计数据由用户经「卸载与清理 / 清除数据」手动处理，不得自动停。**`PttTracker::max_hold_ms` 只是「松开事件丢失」的兜底，与 `speak.max_record_s` 无关**：平台能报告发言键仍按住（`HotkeyService::pressed() == Some(true)`）时**不得**因超时结束正常长按；只有平台无法查询按住态（`held=None`）时才用 `max_hold_ms` 合成松开（`synthesized=true`）。合成后若真实 `Released` 丢失，宽限（`release_lost_grace_ms`，默认 2s）过后接受新的 `Pressed`，**不得永久吞键**；平台能报告已松开（`held=Some(false)`）时按真实松开收尾（非合成，不报 `hotkey_lost`）。任何自动结束（如 `hotkey_lost` 兜底）**必须有可见文案告知**，不允许静默强制停。

