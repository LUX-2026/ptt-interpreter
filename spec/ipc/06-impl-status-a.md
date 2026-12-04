# IPC 契约·实现状态（W1）：已实现命令/事件表（上半，含表头）

> 主题：实现状态（W1）：已实现命令/事件表（上半，含表头）｜条数：1｜最后整理：2026-10-30

## 实现状态（W1：app 层组合根接线；以代码 `ipc.rs`/`ipc_settings.rs` 与 `bindings.ts` 为准）

本节**取代**上文各登记节里“app 层接线待办，接线前一律 `not_ready`”的状态说明：以下表中“已实现”的命令不再是 `not_ready`；未列入“已实现”的仍按各节契约待实现，归属见下。

**已实现（真实后端，真机相关部分见「备注」）**

| 命令/事件 | 说明与备注 |
|---|---|
| `get_snapshot` / `get_platform_caps` / `open_window` / `close_window` | 既有；`get_snapshot.session_id` 现为真实会话库 id；`tier` 仍恒 `null`（档位检测由 capability 实测任务接）；`get_snapshot.gen{listen,speak}`（W2）为各链路代际号基线；`get_platform_caps`（W2）读真实平台服务的 `caps`（`platform::services().caps`，不再用 mock 能力表），字段补齐 `can_exclude_self_audio`、`virtual_mic_in_use` |
| `session_start` → `SessionId(u64)` / `session_end` | 经状态机（`ptt_core::step`）；`session_start` 重复调用返回 `E_INTERNAL`，`detail="session_already_active"`；`session_end` 幂等；会话行经 `RetentionPolicy` 写库；`listen.enabled=false` 时会话照开但不采集 |
| `listen_pause` / `listen_resume` | 运行态暂停/继续（**不改**配置 `listen.enabled`，否则预设会被翻成 custom）；无会话返回 `E_INTERNAL`，`detail="no_active_session"`；重复调用幂等 |
| `speak_cancel` | 对发言 actor 投递 `Cancel`；非活动时无事件 |
| `panic_stop`（新增，见「增补」同名条目） | 同时：①调用链路句柄 `PipelineHandle::panic_stop`（旁听停朗读、**发言 actor 收到 `PanicStop`**、在途合成被取消）；②旁听状态机处理 `PanicStop` 并锁定输出；③**发言 actor 宣告锁定**后发 `output_lock{locked:true}`（发言链路的状态机只在发言 actor，见下「状态机权威」）；发言侧因 PTT 再按解锁时，旁听链路同步补发 `OutputUnlock`；~~`speak.trigger=off` 时发言 actor 立即解锁~~（V2-1C-b 起取消：全停保持到明确恢复，见 ipc/15）；发言运行时没起来时旁听锁定立即解除。托盘“全部停止”与热键 `hotkeys.panic`（经 `SpeakEvents::panic_requested` 接管，不再直接投给发言 actor）共用 |
| `speak_press` / `speak_release` / `speak_toggle` / `stop_playback` | W7：薄转发到 `speak::commands`；发言运行时未启动（装配期热键配置非法等）时 `E_INTERNAL` + `detail=unavailable:speak`，`user_message`“发言功能没能启动，多半是快捷键设置有误，请检查快捷键后重启应用”，按钮“导出诊断”（约定见 spec/errors.md 注） |
| `confirm_send{utt_id,raw?,translated?,voice?}` / `confirm_discard{utt_id}` / `confirm_rerecord{utt_id}` / `retranslate{utt_id,raw}` | W7→票 14：真实实现（确认面板按钮；`translated` 为用户编辑后的译文，缺省采用翻译结果）。**按句寻址**：载荷里的 `utt_id` 必须匹配当前确认句；确认队列语义见 spec/state-machine/01「确认队列」（票 08 speak-inline 起仅常用语现翻可入队；发言键处理中忽略、不排队）——任何时刻只有队首是当前 `ready`，发送/放弃后队首自动晋升。`utt_id` 不匹配（已发送/已放弃/仍在后台）→ 无副作用、不回错。`confirm_rerecord` 见 15 册确认窗条目（W7 命令表未列，实际已注册） |
| `speak_phrase{id}` → `{direct}` / `speak_undo` / `replay_last` / `disclosure_answer{play}` | W7：真实实现。被拒原因以白话返回：`E_INTERNAL` + `detail=rejected:phrase_unknown`（`user_message` 即白话，不带错误码展示）；`speak_phrase` 返回 `direct=true`（命中预翻译缓存直发）或 `false`（现翻，按配置确认） |
| `speak_preview{utt_id,text?}` / `voice_preview{lang,engine,voice?,text?}` | **S15 / N-1155**：真实实现。两句都走发言运行时同一试听出口（本机耳机 sink，绝不写虚拟麦），并登记「试听优先」的朗读暂停/续播（N-1127/Q98）。`speak_preview` 先同步校验当前可试听句（否则 `rejected:utt_gone`）；`voice_preview` 先同步探测显式来源可用性（模型缺失 → `rejected:voice_unavailable`，`lang`/`engine` 非法 → `rejected:voice_preview_invalid`），合成不读槽配置、不带系统兜底。两句在合成前都按**本次试听语种**的 `number_style` 做数字读法归一化（`audio.normalize_numbers`，与正式合成同口径）；`voice_preview` 的内置示例是约 10 秒的固定句（含一个数字与一个英文缩写；按常速字数估算，真机时长属人工检查点）。结果都走 `playback{state:"start"/"end",utt_id}`；`voice_preview` 的 `utt_id` 固定 `999999999` |
| `voice_test_tone` | **2026-11-25 新增**：设置·声音「播放测试音」的真实实现。复用发言运行时的耳机试听出口（`SpeakDeps::preview` → `PcmSink`，写 `devices.tts_out`/系统默认输出，拒虚拟麦），生成约 0.4 秒、20ms 淡入淡出的 440Hz 温和正弦音；播完才返回，前端显示「正在播放 → 已播放」。设备错误映射为 `unavailable:output_is_virtual` / `unavailable:output_device`，运行时未装配 → `unavailable:speak`。前端 `VoiceTab.svelte::playTestTone` 消费 |
| `tts_replay{utt_id, chain?}` → `{source:"speak"\|"listen"\|"none"}` | **B-P1-02**：`chain` 显式时直达对应缓存；省略时按缓存归属自动判定（旧行为）。W7/T-0056：发言缓存有该句 → `speak`，走虚拟麦重发（对方会再听到，沿用 T-0043 结论）；否则旁听补读缓存（内存，最近 20 句进入朗读流程的译文，含被“只读最新”略过的，会话结束清空）有该句 → `listen`，重新排队朗读到**自己耳机**（固定音色，不进虚拟麦）；都没有 → `none`（已淘汰/会话已结束） |
| `subtitle_listen{utt_id, chain, text}` / 事件 `tts_listen_failed{utt_id}` | **2026-11-22 新增**：字幕行内「▶ 听」的自听实现。`subtitle_listen` 走发言运行时的 `Input::Preview`（与 `speak_preview` 同一条只到耳机、绝不写虚拟麦的出口），按 `chain` 取语言，起播发 `playback{start}`、成功清该句未念标记、失败发 `tts_listen_failed`（载荷只有 id，无文本），不弹 Banner、不落盘、不产生新字幕。已在 `collect_commands!`/`collect_events!` 注册；前端 `lib/quick/api.ts::subtitleListen` 与 `windows/overlay/feed.ts` 消费。 |
| `local_llm_probe{kind, base_url?}` → `{reachable, state, models:[{name,size_b?}], hint}` | W7：真实 HTTP 探测（`HttpLocalProbe`，只连回环地址）；`state`：`not_installed\|not_running\|no_model\|loading\|ready`；“是否已安装”按 macOS 常见安装位置判断（`platform::local_llm_installed`）；`hint` 为白话引导，只检测不下载 |
| `llm_test{backend}` → `{ok, ms, error?}` | AI 服务设置页：`LlmHub::test_backend`（经 `LlmRouter::test_backend` 单后端测试通道 + `conn_test::connection_test`），语义见上文命令表；真 Key 实测**真机未验证**（待真机验收） |
| `get_config` / `set_config{patch}` | JSON merge patch（对象递归合并，数组/标量整体替换）→ schema 校验 → 重判 `preset` → 原子写 `config.json`（0600）。**密钥以占位 `********` 回传**，patch 里值为占位的密钥视为“不改”；变化的叶子键（点分路径）喂给两条链路的 `ConfigChanged`（`devices.*` 在采集中会触发 `RebuildDevices` 动作）。**热键先试注册、成功再落盘（T-0051）**：patch 若改了 `hotkeys.*`（含 `cancel`/`confirm_*` 等临时键）或 `scenes[].hotkey`，落盘前先做规格/冲突检查（非法、仅 Option、撞保留键、应用内重复）并向系统试注册一次（临时 id，立刻注销）；任一失败 → `E_HOTKEY_CONFLICT`，`detail=hotkey:<键名或 scene_<id>>:<原因>`（原因：`option_only\|no_modifier\|shift_only\|empty\|no_key\|multiple_keys\|unknown_key\|app\|reserved\|refused\|invalid\|register_failed`），**配置不变、旧键保持**。没变化的热键不试注册。`scene_update` 的热键走同一预检。运行中异步上报的 `E_HOTKEY_CONFLICT`（如临时键在录音期间注册失败）为 `detail=hotkey:<配置键名>[:<原因>]`（2026-12-03 票 01：确认期临时键按 `confirm_send/confirm_discard/confirm_retranslate` 逐个上报，不再聚合为 `confirm`；原因同上述枚举，`register_failed` 最常见） |
