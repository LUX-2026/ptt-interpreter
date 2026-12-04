# 状态机转移表 v1·状态、speak/listen 链路、互斥、热插拔、准同传与长会话增补·speak 失败态、门禁与 mic-echo

> 主题：speak 失败态、门禁与 mic-echo｜条数：0｜最后整理：2026-11-28

**S1 阈值与互斥**：短按判定统一 **200ms**（`Capturing` 的 `≤0.3s` 改 `≤0.2s`，与设计 `recording` 的 200ms 可见门槛同一口径；代码常量 `MIN_RECORD_MS` 由 300 改 200，`TAP_LOCK_MS` 仍 250）。**「轻点锁定」与「短按丢弃」互斥**：`tap_to_lock=true` 时，按下 <`TAP_LOCK_MS`(250ms) 松手进入 `Locked`（锁定录音），不按 200ms 丢弃；`tap_to_lock=false` 时不存在锁定，≤200ms 松手即丢弃。两者不可能同时作用于一次松手。`tap_to_lock` 默认值归 `config.schema.json`（车道 1）。

**S4 `Failed` 与既有失败态的关系（优先级）**：`Failed` 是 **speak 单次路**的常驻失败态，取代原先 `tr_err` 耗尽、合成最终失败、写入虚拟麦失败后的瞬态 `Error→Idle`；进入后保留原文与译文成组、不丢稿、不自动消失，唯一整句重发入口是 `RetryFailed`（设计红色感叹号）。`Error` 仍用于设备/权限/模型等**非"这一句没送出去"**的故障。**listen 链路不引入 `Failed`**：该句标「这句没翻成」、字幕保留原文并进入后台补译，继续旁听；等待译文不设超时，只有翻译请求明确失败（重试耗尽）才标这一句。**识别失败不进 `Failed`**（设计 `unrecognized`，走既有 `asr_empty`/`AsrErr`）。**90s 发送预算只对 speak 单次路计**（自确认发送/自动发送同刻起，至 Outputting 完成）。

**S4 实现状态（N-1121）**：当前核心 `Phase` 枚举尚未引入独立的 `Failed` 值，终局失败后状态机回 `Idle`，字幕窗固定区的 `failed` 由前端相位 + `speak_failed{utt_id,code,retryable,stage}` 事件承载（事件在翻译耗尽、合成最终失败、虚拟麦写入失败三个单次路终局发出；**票 07** 起一直说路的翻译最终失败也发 `stage:"translate"`，字幕固定区/滚动行据此显示红点与 `speak_retry`）。`speak_retry{utt_id,src?,dst?}` 由发言 actor 保留失败句的原文/译文上下文；IPC 把用户编辑后的 `src`/`dst` 合并进该上下文（`src` 变了则丢弃 `dst`），再向状态机投递 `RetryFailed{utt_id, text_src, text_dst?}`；状态机在 `Idle`（或同句 `AwaitConfirm`、或 `live_active` 的 `Capturing`）受理：已有译文 → `Synthesizing`，原文已改（无译文）→ `Translating`，不重新识别。IPC 对非当前失败句仍返回 `E_INTERNAL detail=rejected:speak_retry_state`。

**按住说话失败文案区分（GA-4 / BA-2，2026-11-11 裁定；不新增状态位）**：只改文案，不新增「设备在但没声音」这个状态。判定依据是**电平**：①有电平、但识别结果为空/失败 → 「没听清」（既有 `unrecognized`）；②整段持续 0 电平（含麦克风被其他进程独占、设备在、权限已授但采集恒零）→ 「没有声音进来」，并且**不得显示在听/正在收音**（波形不得伪装有输入）。两者都不进 `Failed`、不用红色感叹号。

**`Failed` 态按发言键（2026-11-11 裁定）**：在 `Failed` 态按下发言键（按住说话键按下，或话筒路开始下一句）→ **先按「不说了」的语义放弃当前句，再开始新的一句**，同一手势内完成，**不要求用户先按 Esc**。①放弃 = 当前句原文/译文与改字内容一并丢弃（与 Esc 一致）；②**不发红色感叹号、不发 `mic-stopped`/`hotkey_busy` 之类事实句**——用户是显式动作，不是系统打断；③`Failed` 的「不丢稿」只禁止系统自动丢弃，用户显式按发言键不属于自动丢弃；④**`sending`（`Outputting`）态按下发言键仍无效**（发送中不可撤回），本规则只在 `Failed` 生效。话筒连续路（设计 `mic-live`，状态机仍为 `Capturing`/`live_active`）不受上一句失败阻断，直接开始下一句。

**S14 跨层 Esc 路由**：`hotkeys.cancel` 由 speak 热键层按 `Notice::Phase` 临时注册（见取消行），**不注册全局 Esc**。优先级：①窗口内输入控件（确认窗原文/译文编辑框、IME 组词）先消费 Esc——只退出编辑/收起局部浮层，不放弃整句（`keydown` 在焦点元素上 `stopPropagation`）；②局部层不消费时，才由 `hotkeys.cancel` 放弃整句：`Recognizing/Translating/Synthesizing/AwaitConfirm(ready)/Failed/Capturing/Locked` → `Idle`；③`Holding`（撤回窗口）的 Esc 是撤回（记 cancelled），`Outputting`（`sending`）Esc 无效。窗内 Esc 与全局取消键**同一条状态迁移**，不另造动作。

live 模式：Capturing 内按 VAD 句尾切分，每句独立走后续流程；多句排队：识别与翻译不丢句，仅朗读队列受 `tts_queue_max`（读配置 `pipeline.tts_queue_max`，默认 3；核心常量 `TTS_QUEUE_MAX`=3 仅作默认，`StepCfg.tts_queue_max` 承载）约束；live 句尾只送识别、采集不中断，句子入在途集合并行处理（超出按“积压阶梯”L2 跳最新，被跳句保留字幕）。**live 的口径（U2，2026-11-02）**：①翻译可重试错误（`will_retry`）按各句自己的原文重试（`Actor::live_sent`，与单句链路的 `tr_src` 分开），不丢句、不落空；②译音写虚拟麦失败：释放该句朗读名额（`PlaybackEnd`）、出虚拟麦横幅，采集与后续句继续（设备恢复即可出声）；③朗读名额满时该句不朗读，发 `tts_skipped{reason:"skip_latest"}`，字幕/落库照常；④live 无确认窗口：**串音（外放对方声音漏进麦）**句只留字幕、不合成（`tts_skipped{reason:"crosstalk"}`），**数字不一致**无法拦截，照常朗读；⑤固定音色合成失败先降级系统中文声重试一次（与单句同口径）；**仍失败（引擎链耗尽 = 合成彻底失败）→ 进 `mic-failed`**：`live_active=false`、`StopCapture`、发 `UiEvent::MicFailed`（IPC `speak_mic_state{state:"failed"}`，带该句原文/译文，红叹号重发走 `speak_retry`；不自动恢复，用户重新开一直说才离开）；**单块失败不算彻底失败**（引擎链内部回退继续合成）；app 层 90 s 兜底 deadline 让挂起句终局时**不算**合成彻底失败，仍按 `tts_skipped{reason:"synth_failed"}` 处理、后续句照常按句序播出；⑥live 不触发“礼让”（`PeerSpeech` 只在 Outputting 生效）：live 本身是半双工（播放期及冷却内麦克风置零），对方插话时的停播由用户 `live_stop`/全停处理，不做按时长自动让路（P3-v2-02-1，v1 取舍）；⑦每句各自落库（原文、译文或缺失）；⑧**多句并行合成、按句序播放（T-01）**：live 各句并发合成，完成顺序不定，但写虚拟麦严格按 `utt_id` 升序出队（`BTreeMap` 就绪队列 + 在途屏障：只有“所有更早的句子都已就绪或已失败”才放行当前句）；取消/全停/代际切换时清空就绪与在途集合，绝不为一个永远不会来的句子等待。⑨**话筒连续失败降级（S5；原声通路定义按 2026-11-11 WD-1 写死）**：live（话筒连续路）**连续 2 句**翻译最终失败 → `MicFallback`：`live_active=false`、`StopCapture`（**只停识别采集，不等于关麦克风**）、切回原声直通（直通不再 `Paused(live)`，见 audio-pipeline §14）、发 `mic_fallback` 事件（IPC `speak_mic_state{state:"fallback"}`，UI 固定两串「翻译断了 · 原声 →」+「要用翻译就重新开一直说」，见 `docs/design/DESIGN.md`）。**原声直通 = 本软件持续采集麦克风 → 写入同传箱麦克风（虚拟麦）**——会议软件的输入就是虚拟麦，本软件不采集则用户的话到不了会议；任何「降级后本软件不再采集、原声走会议本身的麦克风」的表述都是错的，不得实现。**例外（WC-5）**：若虚拟麦写入本身失败（`VmicWriter` 打不开/写入失败/`E_DRIVER_*`），原声同样出不去——此情形**不得进入「原声直通」相位**，必须进入「送不出去」的失败相位（`mic-failed`：停一直说 + 字幕窗固定区明确显示「对方听不到」），不得显示「原声 →」。**不自动恢复**，用户重新开话筒才回 live；重开后第一句必须有回声或「没送出去」，不得静默恢复。**告警与留痕（WC-7 / WD-2 / WD-13）**：降级与送不出去都由 `speak_mic_state` 驱动字幕窗固定区；送不出去（`failed`）额外在菜单栏图标留痕（警标 + 「没送出去」，不复用「一直说」形状），并发**恰好一次**系统通知「一直说已停，后面的话没有送出去」；重开一直说只发 `live`，绝不自动恢复降级态（`speak.mode=auto` 下也不自动重开，见 WD-13 的单次提示）。计数只数"最终失败"（重试耗尽/不可重试），成功一句清零，其他事件不改变（边界同 B-P2-06，见 audio-pipeline §4）。⑩**LiveStop 丢半句（S7）**：`LiveStop` 只丢**当前尚未到 VAD 句尾、未进识别**的半句：不 flush 进识别、不翻译不落库，发 `HalfDiscarded`（IPC `speak_mic_state{state:"half_discarded"}`，UI `mic-stopped`「一直说已停」）；已在 Recognizing/Translating/Synthesizing/Outputting 的句子照常完成（在途不打断）。

**发送前置门按通路分（票 16，WC-17 / WC-18）**：门只在“真要发出/真要开始采集”的那一刻查，检查项顺序固定 **①麦克风权限 → ②服务与模型就绪（在线且翻译熔断未开）→ ③同传箱麦克风（虚拟麦）已装**，命中第一个即停、不再往下查。各通路的门如下：

| 通路 | 触发时机 | 检查项 |
|---|---|---|
| 按住 / 轻点开始采集（`PressStart` / `Toggle`） | 第一次开始采集前 | ① |
| 单次路发送（`ConfirmSend`、`QuickPhraseSend` 直发、`speak.confirm=false` 时的自动发送） | **第一次真要发送前**（不是识别/翻译前） | ②③ |
| 一直说开始（`LiveStart`） | **第一次开启一直说、开始采集之前** | ①②③ |

- **常用语不受麦克风门影响**：麦克风被拒不全局拦，常用语现翻与文稿编辑照常可用；但“送出”仍走单次路发送门。
- **同传箱麦克风未装时任何送出方式都发不出去**：按住、轻点、自动发送、常用语现翻一律拦在同一个虚拟麦门上，不提供“另开一条发送路”之类的假替代（会静默失败，比拦住更糟）。
- **命中虚拟麦门**：单次路句子留在 `AwaitConfirm`（不丢稿），发 `UiEvent::VirtualMicSetup` → IPC `speak_mic_state{state:"vmic_setup"}`，字幕窗固定区出安装卡。卡上四步文案（`docs/design/DESIGN.md`）：去安装 → 装好后重启同传箱 → 去会议软件里把同传箱麦克风选成输入 → 回来后**仍需再点一次发送**。点「这次不发送」= `ConfirmDiscard`：丢弃这一句（发 `Discarded`），字幕窗固定区直接回闲置，**不是**回核对态。
- **命中麦克风门**：发 `E_PERM_MIC` 横幅；**命中服务/模型门**：发对应横幅。都不改变已存在的在途句。
- **事实只承载、不检测**：`ChainState.virtual_mic_ready` 由外部检测结果经 `Event::VirtualMicReady{ready}` 写入（装配层复用 T-0015 的 `VirtualMicProvider` 与设备变更探测）；本票不改 T-0015/T-0035 的检测逻辑。
- **一直说首次开启的 UI 侧**：快捷面板「一直说」行在虚拟麦不可用时**不置灰、不无响应**（`docs/design/DESIGN.md`），点它就地在行下出引导：未装 →「去安装」；已装但没在会议软件里选 →「去会议软件里选它」。此时不切换发言方式、不开始采集，用户处理完再点一次才真正开启。

**`mic-echo` 收敛（LA-1，2026-11-11 裁定）**：一直说**已关**时，任何进入 `mic-echo` 的路径（含 `mic-failed` 重发成功、`mic-stopped` 在途句完成）都不得依赖 `mic-live` 作为唯一出口；其 1.5 秒后收敛到 `ready`（设计态；状态机对应 `Idle`，无后续输入即 `hidden`）。状态机不得存在进不去或出不来的态。


**模式切换清理与「重新开一直说」（2026-12-03 用户裁定「几个模式切换状态也要清理切换」）**：`off`/`hold`/`auto` 三态切换时，上一模式无意义的运行态必须清理，不得沿用：
- 核心 `Event::LiveReset`（只清 `mic_fallback`/`mic_failed`/`speak_fail_streak`，不开始采集）在模式变化时派发；离开 `auto` 时若有 `live_active` 先 `LiveStop`（S7 半句丢弃），云端一直说同时停上行。
- actor 侧清 `auto_live_pending`/`auto_live_resume_pending`/`once_recording`。
- **切回 `auto` 必须真正开始一直说**（显式用户动作，不是自动恢复）：即使上一轮 `mic_fallback`/`mic_failed` 仍为真也要真正 `LiveStart`（`LiveStart` 本身会清降级/失败事实）。若被运行总闸/同室收音/云端挂起/模型缺失/静音/全停拦住，必须有可见提示（toast/横幅/常驻提示与恢复入口），不得静默；状态机正忙时等回到 `Idle` 再开（过 `request_live_start` 一次性 pending，不抢占在途句）。
- **三态控件点已是选中态的「一直说」= 显式重开**：`speak_mode_set(auto)` 即使 `speak.mode` 未变化也要向 actor 投递 `Input::LiveResume`（只开始、不切换成关闭），覆盖主窗口/设置/快捷面板/字幕窗底栏四处入口；`mic_failed`/`mic_fallback` 不再造成“点了没反应”。
- 停止原因必须如实可见：`speak_mic_state{state:"fallback"|"failed"|"half_discarded"}` 对应字幕窗固定区的「翻译断了 · 原声 → / 要用翻译就重新开一直说」「这一句没送出去 · 一直说已停」「一直说已停」（`docs/design/DESIGN.md`），并提供「重新开一直说」入口。
