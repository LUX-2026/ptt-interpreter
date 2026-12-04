# 状态机转移表 v1·事件×状态矩阵、并发与模型共享、核心事件与动作

> 主题：事件×状态矩阵、并发与模型共享、核心事件与动作｜条数：3｜最后整理：2026-11-28

## 事件×状态矩阵（异常与外部事件；开发与测试逐行实现）
状态简称：S=speak 链路，L=listen 链路。"熔断"= translate 熔断器，参数见 core-api.md §Translator（连续失败 5 次或 60s 内失败率≥50% 且≥4 次→Open 30s；Open 期间请求直接 E_TR_BREAKER；30s 后 Half-Open 放 1 个探测请求，成功→Closed 并清零计数，失败→再 Open 30s；用户点"重试"或"测试连接"成功也复位；配置变更 base_url/key/model 复位）。

| 事件 | Idle | Capturing | Recognizing | Translating | AwaitConfirm | Synthesizing | Outputting |
|---|---|---|---|---|---|---|---|
| 网络断开/翻译超时（E_TR_TIMEOUT，重试 2 次） | — | S/L 不受影响（仅翻译受影响） | — | 退避重试；耗尽→保留原文，S: `Failed`（常驻、可整句重发，S4）；L: 该句标"译文待补"，字幕只显原文，继续旁听，后台依序补译（≤3 次） | — | — | — |
| 熔断 Open（E_TR_BREAKER） | 下一句直接失败 | 同左 | — | 当前句按"耗尽"处理 | 面板保留，点"重新翻译"时提示熔断 | — | — |
| listen 处于 Error（如 E_PERM_REVOKED、E_DEVICE_LOST 重建失败） | 停采集，横幅+按钮；speak 不受影响 | L 进入 Error→Idle；采集已停 | L 在途句继续完成 | 同左 | — | — | — |
| listen 翻译失败（单句） | 该句"译文待补"，L 状态不变 | — | — | 见第一行 | — | — | — |
| 识别失败/补识别耗尽（`E_ASR_FAIL`，N-286） | — | 该句摘出在途、取消“识别中”占位；**旁听字幕窗把该句留成一行只读事实「没听清」（`unrecognized-mark`，WB-3：不静默消失、不编造原因、不给重试）**；音频不丢：落盘标 `asr_status=failed`，等用户 `asr_retry`（命中保留音频即重投、次数清零）或过 `privacy.audio_retention_hours` 清理；旁听已暂停/过期/已识别完 → `rejected:audio_gone`。其余句不受影响 | 同左；队列满时该段先落盘标 `pending`，空闲按 seq 补识别（≤3 次，超限标 failed、音频仍保留） | — | — | — | — |
| speak 按下时 listen 正在朗读 | 暂停 listen 朗读（不丢队列，speak 结束后恢复），字幕继续 | — | — | — | — | — | — |
| speak Capturing 期间对方发言 | listen 采集与字幕继续；朗读暂停；对方内容不丢 | 同左 | 同左 | 同左 | 同左 | 同左 | 同左 |
| 配置变更（热更新） | 即时生效 | 影响本句的项（语言/方向/设备）下一句生效；设备项触发重建 | 同左 | 同左；翻译接口变更→当前句用旧配置完成 | 面板不变，重新翻译用新配置 | 同左 | 同左 |
| 听源变更（`link.listen.source` / `link.listen.room_mic`，ADR-0023） | 生效；room/both 下发言开始请求 → `hotkey_busy{room_mic\|room_mic_unset}`，不开始采集；旁听按新源重建（采集归 A2） | 本句继续，下一句用新源；live（本地/云端）立即 `LiveStop` / 停云采集，在途句完成 | 同左 | 同左 | 同左；确认面板保留，再按发言键仍被拒、不丢稿 | 同左 | 同左 |
| 房间麦克风未选/失效/无权限（听源 room/both；实现归 A2/A3） | room：旁听停并报 `E_LISTEN_ROOM_UNSET/LOST/PERM`，**不回落默认输入**；发言仍被拒。both：系统声音腿继续，`tray_state.room_leg` 写 `failed` + 原因（`unset/perm/lost/model`），听源行写「只听电脑声音」，错误只报一次（A3 内部 `ListenRoomLegFailed` 只弹一次横幅、不 `StopCapture`；状态展示归 A4）；采集停止 / 切走清空该字段；发言仍被拒 | 本句继续；之后按新源 / 错误态 | 同左 | 同左 | 同左 | 同左 | 同左 |
| 预设切换 | 即时应用 | 本句不变，下一句生效 | 同左 | 同左 | 同左 | 同左 | 同左；output 变为 subtitle 时当前播放继续至结束 |
| 权限被撤销（perm_changed→denied） | 对应链路不可启动，提示 | 立刻停止采集，丢弃本句，E_PERM_REVOKED | 在途继续 | 在途继续 | 在途继续 | 输出权限无影响 | 同左 |
| 设备被移除（device_changed） | 下次使用时按用户重选/重新检测，不静默切默认 | 停当前句并丢弃、**不静默切默认设备**，E_DEVICE_LOST 回执（LD-3） | — | — | — | — | 输出设备不自动切系统默认，暂停朗读+提示+「重新检测」（LE-1）；虚拟麦克风丢失→E_DRIVER_*，转字幕-only |
| 模型加载失败（E_MODEL_*） | 见 core-api.md "模型加载失败回退" | 同左 | 本句 Error→Idle | — | — | 降级系统声音，仍失败→字幕-only | — |
| 磁盘满 E_DISK_FULL（写库失败） | 会话保存暂停（内存保留，字幕/翻译照常），横幅；每 10s 探测写一次，成功即自动恢复并撤横幅；新会话重置（见 errors.md 注） | 同左 | 同左 | 同左 | 同左 | 同左 | 同左 |

## 并发与模型共享规则
1. listen 与 speak **共享同一个 SenseVoice 实例**，识别请求经单一 `AsrScheduler` 串行：speak 请求优先级高于 listen（listen 在途段可被推迟≤1 段；推迟超过 `pipeline.asr_queue_max` 时按 audio-pipeline §4：音频落盘、后台补识别，不丢）。
2. TTS 同一时刻仅一个合成任务；speak 合成优先于 listen 朗读合成（listen 朗读合成排队，不取消）。**speak 后台槽（票 14，仅常用语现翻）**：`PhraseLive/QuickPhraseSend` 在识别/翻译/合成中开始时，前一句转后台槽按 `utt_id` 继续；后台句的合成与播放由 app 层按 `utt_id` 串行排队（同一时刻仍只有一个合成任务、一个播放任务），全局 `phase` 只代表当前句。**发言键在识别/翻译/合成/发送中一律忽略**（票 06，发 `hotkey_busy{processing}`），不转后台槽。
3. 同时最多 2 个活跃会话链路（listen+speak 各 1）；第二个 `session_start` 在已有会话时返回 `E_INTERNAL`("session_already_active")。**V2（G07）：会话 = 记录区间**——`Phase`/旁听/发言/字幕与 `session_id` 解耦：应用启动即起旁听（`listen_boot`，无 `session_id`），`session_start/end`（= `record_set`）只开/关落库区间，旁听链路不重置、不停采集；未 boot 的旧路径下 `session_start/end` 仍连带起停旁听。**票 28（WB-2）**：即时总结自动建的 `source="summary"` 记录走同一条链路通知（`PipelineHandle::session_started/ended(id)`，让旁听落库与纪要线程工作），但**不进入** `SessionCore` 的会话相位、不设置快照 `session_id`、不发 `record_changed`；它和真实记录互斥（开真实记录前先结束自动记录），因此不改变上面的“最多 1 条记录”不变式。
4. 会话音频缓冲（供手动重识别）上限：内存环形 60s + 磁盘缓存 `<AppData>/cache/session_audio/` 上限 `privacy.audio_cache_mb`（默认 500MB，超限删最旧；会话结束且保存关闭时立即清除）。

## 核心事件与动作（Rust 草案；`core` crate，纯函数式状态迁移，便于单测）
```rust
pub enum Event {
    // speak
    PressStart, PressRelease, Toggle, LiveStart, LiveStop, HotkeyLost, Cancel,
    ConfirmSend { utt_id: UtteranceId, text_src: String, text_dst: String }, ConfirmDiscard { utt_id: UtteranceId }, ConfirmRerecord { utt_id: UtteranceId } /* V2-5：AwaitConfirm/Idle 受理，见 01 speak 表 */, Retranslate { utt_id: UtteranceId, text_src: String },
    RetryFailed, /* S4（新增）：Failed 态整句重发；原文未改→直接重发，原文已改→先重翻 */
    StopPlayback,
    // pipeline
    VadSentenceEnd { utt_id: UtteranceId, pcm_ref: PcmRef },
    AsrOk { utt_id: UtteranceId, text: String, lang: Lang }, AsrEmpty { utt_id: UtteranceId }, AsrErr(AppError),
    // listen 专用：带 utt_id 的识别失败（V2-02/N-007）。`AsrErr` 无 id、按最老在途句归属，会误摘正在翻译的句子；旁听 actor 一律发 `AsrErrFor`。
    AsrErrFor { utt_id: UtteranceId, err: AppError },
    // listen 专用（票 A3）：`both` 去重摘除的在途句——房间腿副本，或先行房间句已上屏时同句晚到的系统句（N-1291）。只 take_inflight：不翻译、不定稿、不落库、无用户可见事件。
    AsrSuppressed { utt_id: UtteranceId },
    // listen 专用（票 A3）：`both` 房间腿失效（未选/丢失/无权限/模型失败）。只 ShowBanner 一次，**不** StopCapture；系统声音腿继续。
    // N-1293：同一事实经 `ListenSink::room_leg` 写 `tray_state.room_leg`（failed + 原因）；就绪写 active，采集停止清空。
    ListenRoomLegFailed(AppError),
    TrOk { utt_id: UtteranceId, text: String }, TrErr { utt_id: UtteranceId, err: AppError, will_retry: bool },
    TtsChunkReady { utt_id: UtteranceId }, TtsErr(AppError), TtsErrFor { utt_id: UtteranceId, err: AppError } /* speak 后台槽带 id，V2-14 */, PlaybackEnd { utt_id: UtteranceId },
    // listen
    ListenResume, ListenPause, SessionStart, SessionEnd,
    // 外部
    PermChanged { kind: PermKind, granted: bool }, DeviceChanged,
    ConfigChanged { keys: Vec<String> }, PresetChanged, ModelLoadFailed { model_id: String },
    BreakerChanged { open: bool },
}
pub enum Action {
    StartCapture, StopCapture, StartAsr(UtteranceId), StartTranslate { utt_id: UtteranceId, text: String },
    EmitConfirmRequest { utt_id: UtteranceId, forced: Option<RiskReason> }, StartTts { utt_id: UtteranceId, text: String, voice: VoiceSel }, StopPlayback,
    Emit(UiEvent),           // 全部经 ipc.md 事件
    BumpGen(Chain),          // chain = Speak | Listen，只加本链路代际号
    PersistUtterance(UtteranceId), ScheduleRetry { utt_id: UtteranceId, after_ms: u64 },
    ShowBanner(ErrorCode),
}
// 实际签名（crates/core/src/state.rs）：fn step(state:&ChainState, ev:Event, cfg:&StepCfg) -> Transition{state,actions,handled}  // 无 IO；handled=false 表示非法/过期事件，状态不变
// 以上枚举为草案，以代码为准。实现差异：Error 为瞬态，直接 ShowBanner 并回 Idle（无 Phase::Error）；增 Phase::Locked/Holding；事件带 held_ms/risk/ModelRole 等；listen 链路用 inflight 计数并行；L5 与防抖在 backlog.rs（BacklogTracker）。**S4/S5/S7 为新增契约**：`Phase::Failed` + `Event::RetryFailed`（S4，**尚未实现**）；S5 发言侧已实现（票 15）——`live_active` 下连续 2 句翻译最终失败进 `MicFallback`（`ChainState.mic_fallback`，发 `UiEvent::MicFallback` → IPC `speak_mic_state{state:"fallback"}`；WC-5 虚拟麦写失败改走 `UiEvent::MicFailed`，不复用降级；N-1135：live 合成引擎链耗尽（合成彻底失败）同样走 `UiEvent::MicFailed`——停一直说、带该句重发上下文，单块失败与 app 层 90s deadline 兜底不触发，见 01 live 段⑤）；S7 发言侧已实现——`LiveStop`/静音丢弃未到句尾的半句并发 `UiEvent::MicStopped`（→ `speak_mic_state{state:"half_discarded"}`，不进状态机 Event）；旁听侧 `ListenFallback` 仍归 T-0076，两侧计数互不影响。**WC-17/WC-18 为新增契约（票 16）**：`ChainState.virtual_mic_ready`（事实）+ `Event::VirtualMicReady{ready}`（外部检测写入）+ `UiEvent::VirtualMicSetup`（→ IPC `speak_mic_state{state:"vmic_setup"}`，字幕窗固定区出安装卡）；发送前置门按通路分与触发时机见 01「发送前置门按通路分」。
```


