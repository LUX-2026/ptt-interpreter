# IPC 契约·通用规则、命令表、事件表、核心类型

> 主题：通用规则、命令表、事件表、核心类型｜条数：2｜最后整理：2026-10-30

## 通用规则
- 命令：前端→Rust，返回 `Result<T, AppError>`（见 errors.md）。
- 事件：Rust→前端，信封 `{seq:u64, chain:"speak"|"listen"|"global", gen:u32, ts:i64, type:string, data:{}}`。`seq` 全局单调递增；`gen` 为**该 chain 的**代际号（speak 与 listen 各自独立计数，`global` 事件如 perm_changed/download_progress 恒为 0 且不过滤）。speak 链每次"取消发言""会话开始/结束"加 1，listen 链每次"会话开始/结束""暂停→继续"加 1；前端按 chain 维护当前 gen，丢弃该 chain 内 `gen` 小于当前的事件（防过期异步结果），不同 chain 互不影响。
- 高频事件（level、sys_stats）前端限频渲染 ≤30fps，Rust 侧节流：level 20Hz，sys_stats 1Hz。
- 事实来源在 Rust；前端启动先调 `get_snapshot` 再订阅事件。

**运行总闸（`run.enabled`）的 IPC 语义（2026-11-11 R5；无需新命令）**：读写都走既有配置通道，不新增 `run_*` 命令或事件。
- **读**：`get_snapshot.config.run.enabled`（冷启动）/ `get_config`（窗口打开或重读时）；字幕窗、面板、首页、菜单栏读同一份配置，不存在第二份状态。
- **写**：`set_config{run:{enabled:bool}}`，校验 `config.schema.json`；成功后按既有 `config://changed{paths:["run.enabled"]}`（见 12 册）广播，各窗口重读即可。
- **运行关着时按发言热键（VB-1，2026-11-11 裁定；旧 U-14 已废止）**：条件分支——`hotkeys.auto_open_run=true` 时，后端先走同一配置写入（`run.enabled=true`）并发 `config://changed`，再执行本次 press/live_start；`hotkeys.auto_open_run=false`（默认）时**不写 `run.enabled`、不执行本次触发**，直接发既有提示事件（就地提示「运行已关闭 · 打开面板 › 运行」，见 `state-machine/01-states-chains.md` 运行总闸 #2）。前端不为此另设命令，也不得先弹“请先打开运行”。
  - **断言（两分支各一条）**：①`auto_open_run=true`：注入 press/live_start 后，断言 `run.enabled` 变为 `true`、已发 `config://changed{paths:["run.enabled"]}`、本次触发已执行；②`auto_open_run=false`：断言 `run.enabled` 保持 `false`、未写配置/未发该 `config://changed`、本次触发未执行、且发出既有提示事件。
- 各消费者开关仍用各自既有命令/配置键；关运行不写回任何消费者值（U-13），因此不需要“快照/恢复”专用命令。

## 命令
| 命令 | 参数 | 返回 | 说明 |
|---|---|---|---|
| get_snapshot | — | Snapshot{api_version:u32,state,gen:{listen:u32,speak:u32},config,tier,perms,devices,session?} | 前端冷启动同步；`gen` 为两条链路当前的代际号，前端据此初始化“丢弃 gen 更小的事件”的基线（晚打开的窗口不会把快照之前的旧 gen 事件当成有效）；`api_version` 为契约版本（命令/事件/类型有破坏性变更时 +1，当前 1）；前端内置期望值，不一致则提示“前后端版本不符，请重新安装”，不做兼容（ADR-0011） |
| get_config / set_config | Config / patch | Config | 校验 config.schema.json；改开关自动置 preset=custom |
| apply_preset | PresetId | PresetApplied{config,changes[]} | 一键覆盖开关，预设表见本文「配置导入导出与预设」；不改 AI 路由与快捷键 |
| restore_recommended | — | Config | 恢复推荐设置（性能取当前档 tier_defaults），**不动密钥、历史、热词、短语、音色、热键、设备、语言与界面、云端方案/凭据/听源**；范围与保留项见下文 |
| session_start / session_end | — | SessionId / `Result<SessionEndReceipt, AppError>` | **D4（2026-11-11 裁定）**：`session_end`（及包装 `record_set{on:false}`）**返回 `Result`**——写库收尾成功才返回回执；失败返回 `E_DB`/`E_DISK_FULL` 错误并**保留会话待重试**，不得静默成功。退出流程必须先等这个结果再关窗（见 09 册 `quit_request`/`quit_save`）。失败同时发 `error` 事件（或 `record_changed` 带 `error`），界面保留确认块给重试 |
| listen_pause / listen_resume | — | () | 旁听**采集**暂停/继续（与原声直通、朗读无关）。与 `tts_pause`/`tts_resume`、`listen_voice_pause`/`listen_voice_resume` 严格区分：本对只停“听系统声音进 VAD/识别” |
| speak_press / speak_release | — | () | PTT；toggle/live 模式用 speak_toggle |
| speak_toggle | — | () | |
| speak_cancel | — | () | 任意阶段取消，不发声 |
| speak_retry | {utt_id, src?, dst?} | () | **S4 新增**：整句重发：对处于 `failed` 相位的句子，或一直说路 `mic-failed` 时后端保留的那条失败句受理（状态机 `RetryFailed`，见 `state-machine/01-states-chains.md`；N-1128：`mic-failed` 的红色感叹号与 `failed` 共用同一重发入口）；从发送阶段重走，成功回 `receipt`/`hidden`，再失败回 `failed`。`src`/`dst` 为**用户当前编辑后**的原文/译文（缺省 = 失败瞬间的后端快照，前端应主动带上当前值）：`src`（去空白后）与快照不同 → 视为原文已改，**忽略 `dst`、先按新原文重新翻译**；否则 `dst` 非空 → 直接用该译文合成，`dst` 缺省/空 → 按快照重走（无译文时重翻）。重发**必须**用编辑后的文本，不得再用失败瞬间的旧稿。`utt_id` 不是当前失败句/链路非 `failed` → `E_INTERNAL detail=rejected:speak_retry_state`（不静默） |
| speak_off_choice | {choice:"once"\|"always"\|"keep"} | () | 关闭态按发言键后一次性三选一（票 11）：`once`=只这一句锁定录音（`speak.mode` 不变）；`always`=写 `speak.mode=hold` 并开始本句；`keep`=本会话不再弹。事件 `speak_off_prompt{show}` 打开/收起面板；非法 choice → `E_INTERNAL detail=invalid_choice` |
| tts_replay | {utt_id, chain?} | `{source:"speak"\|"listen"\|"none"}` | 见 02 册（补读/重播；发言句走虚拟麦、旁听句只到耳机） |
| subtitle_listen | {utt_id, chain:"speak"\|"listen", text} | () | **2026-11-22 新增**：字幕行内「听」——每一条有译文的句子（我方/对方一致）点一下，把该句译文**只合成并播到本机耳机/系统输出，绝不写虚拟麦、不重发、不产生新字幕**；点即合成，不落盘。`chain` 决定译文语言（listen → `lang.mine`，speak → `lang.peer`），`text` 为该句完整译文。异步，起播/结束走既有 `playback{state:"start"/"end",utt_id}`；合成失败发 `tts_listen_failed{utt_id}`（字幕窗就地提示，不清「未念」）。播放期间按既有回声门控（`EchoGate`/进程级排除）抑制自采。非法 `chain`/空文本 → `rejected:subtitle_listen_invalid`；发言运行时未装配 → `unavailable:speak` |
| speak_preview | {utt_id, text?} | () | **S15 新增**：试听某句译文：用该句将用的声音合成并**只播到本机耳机/系统输出，绝不写虚拟麦、不发往会议**；`text` 为前端当前编辑后的译文（**N-1129**）：非空则用它合成，缺省/空则按后端快照（`pending.dst`）。异步，结果走既有 `playback{state:"start"/"end",utt_id}`（可据此打断/结束）。`utt_id` 不在缓存/已淘汰 → `rejected:utt_gone`。与 `tts_replay{utt_id,chain}`（把旁听译音重新排到耳机朗读队列）区分：preview 是一次性试听、不入队列 |
| voice_effective_get | — | {lang,engine,voice?,degraded,reason?,previewable} | **N-332/N-370 新增**：声音页「当前音色」只读取**发言目标语言**（`lang.peer`）此刻真实会用的来源与音色，不返回配置里的期望值。`engine` 为 `melo`/`vctk`/`kokoro`/`system`；`voice` 为 VCTK 的 `pNNN` 数字串或 Kokoro 音色 id（melo/system/默认音色为空）。解析出的来源模型缺失时正式合成本来就会退到系统声音，这里同样返回 `engine:"system"` 且 `degraded:true`，`reason` ∈ `unsupported_lang`（非中英目标语言）\|`vctk_for_zh`（中文槽选了只读英文的 VCTK）\|`model_missing`（来源模型缺失）\|`unavailable`（系统声音也不可用）。`previewable` 与 `voice_preview` 的同步探测同口径。只读，不合成、不改配置 |
| voice_preview | {lang:"zh"\|"en", engine:"melo"\|"vctk"\|"kokoro"\|"system", voice?, text?} | () | **N-1155 新增**：声音列表试听**某一项声音**（与 `speak_preview` 按句试听区分）：用指定来源/音色合成一句约 10 秒的固定示例（`text` 非空则用它，缺省用内置示例），**只播到本机耳机/系统输出，绝不写虚拟麦、不发往会议**。内置示例是约 10 秒的固定句，**含一个数字与一个英文缩写**（中文「会议在 3 点开始，我们用 AI 记录重点。」／英文同一句式），用来听出数字读法与音色差异；送合成前按该试听语种的 `number_style` 做数字读法归一化（`audio.normalize_numbers`，与正式合成同口径，不改字幕/配置）。`voice` 为 VCTK 的 `pNNN` 数字串或 Kokoro 音色 id；`melo`/`system` 忽略。**不读当前槽配置、不带系统兜底**：点的是哪一项就合哪一项。`lang` 是这项声音所属的语言槽（`zh`/`en`）；其它语种没有可试听的声音项 → `rejected:voice_preview_invalid`（可读原因，不静默失败）。异步，结果走既有 `playback{state:"start"/"end",utt_id}`，`utt_id` 用固定哨兵 `999999999`（与真实句子 id 从 1 递增不冲突；前端只按 `state` 显示 ON AIR，不回查该 id）。与听译文同时发生时按 N-1127/Q98「试听优先」：暂停朗读、播完续播。该来源当前不可用（模型缺失，如 Kokoro 未下载）→ `rejected:voice_unavailable`；`lang`/`engine` 非法 → `rejected:voice_preview_invalid`；发言运行时未装配 → `unavailable:speak` |
| voice_test_tone | — | () | **2026-11-25 新增**：设置·声音「播放测试音」。在当前朗读输出设备（`devices.tts_out`/`tts_out_uid`，缺省系统默认输出）上放一段约 0.4 秒、带 20ms 淡入淡出的温和正弦提示音（440Hz，−16dBFS 量级），**只写耳机/系统输出，绝不写虚拟麦**；开播前先作废在途试听、暂停旁听朗读，播完恢复（与试听同一套「试听优先」）。同步等待播完再返回，前端据此显示「正在播放 → 已播放」。输出是虚拟麦克风 → `unavailable:output_is_virtual`；设备被拔掉 → `unavailable:output_device`；其他设备失败同样 `unavailable:output_device`（均带可操作的白话 `user_message`）。发言运行时未装配 → `unavailable:speak` |
| listen_voice_pause / listen_voice_resume | — | () | **S15 新增**：暂停/恢复**旁听译音朗读**（`listen.voice=true` 时）：只停“把译文念出来”，字幕、识别、翻译照常；与 `listen_pause`（采集停）、`tts_pause`（通用朗读闸）区分。暂停期间到句按 `tts_skipped{paused}` 处理并计入未念缓冲（不丢句），恢复后不自动补读已略过的（暂停原因与句数口径见 08 册「唯一句数口径」，`listen_voice_pause` 记 `yield` 原因）。**例外（N-1127，Q98/G10 试听优先）**：试听触发的暂停不略过——正在朗读的那句立即停并暂存，试听期间到句与已排队句保留，试听结束后按原顺序续播（不标 `tts_skipped{paused}`、不重复计入未念）；该行为只针对试听，`listen_voice_pause` / GA-1 一直说让路仍按“暂停期间到句标 `paused`、恢复不自动补读”执行 |
| tts_pause / tts_resume | — / `{from:"latest"}` | () | **F-P1-02 新增**：通用朗读闸：`tts_pause` 停一切朗读（发言译音入虚拟麦与旁听译音入耳机都停），`tts_resume{from:"latest"}` 恢复到最新一句（`from` 仅允许 `"latest"`；省略也按 latest）。**与 `listen_pause`/`listen_resume`（采集暂停）严格区分**：本对不碰采集、不碰识别。暂停期间到句发 `tts_skipped{paused}`；`tts_paused` 事件广播当前闸状态。与 `panic_stop` 的区别：全停是紧急总闸（还锁输出/直通），本对只停朗读 |
| tts_paused_get | — | `{paused:bool}` | 读当前朗读闸状态（页面/面板打开时取一次，无副作用） |
| confirm_send | {utt_id,raw?,translated?,voice?,rate?} | () | `translated` 为用户编辑后的译文（缺省采用翻译结果）。**本句音色/语速覆盖（V2-5，只影响这一句、不写配置、不改 `voice.*`）**：`voice` ∈ `"fixed"`（固定音色）、`"system"`（系统朗读）；缺省/空串=按设置（固定音色）。`rate` 0.7–1.5（与 `voice.speed` 同范围，**替换**而非相乘 `voice.speed`；与追赶倍率仍相乘），缺省=`voice.speed`。非法取值（未知 `voice` 串、`rate` 非有限数或越界）→ `E_INTERNAL`，`detail=rejected:confirm_voice_invalid`/`rejected:confirm_rate_invalid`，**不发送、不丢弃**（窗口保持）。覆盖在该句 `StartTts` 时一次性消费，丢弃/重录/重译/下一句到来时清除；模式 B 确认窗口（`live_hold`）里的句子同样生效 |
| confirm_discard | {utt_id} | () | |
| confirm_rerecord | {utt_id} | () | 确认窗 [重录]（V2-5）：丢弃本句并回到待说话，语义见 state-machine/01 speak 表 `confirm_rerecord`（hold=免按住锁定录音、toggle=直接开始、live=连续监听继续、off=只丢弃）；模式 B 确认窗口里 = 丢弃队首（只留字幕不朗读）。`utt_id` 仅作前端对账 |
| confirm_backtranslate | {utt_id,text} | () | 确认窗“回译核对”（V2-5，`speak.backtranslate` 打开时前端调用）：把 `text`（当前译文，可能已被用户编辑）经**既有翻译通道**（同一 `Translator`、同一 `llm.*` 任务级路由与预算）从 `lang.peer` 译回 `lang.mine`；**异步**——命令立即返回 `()`，结果经事件 `confirm_backtranslation` 回来；绝不阻塞确认窗弹出/发送。不新增外联类型（仍是唯一允许的“文本翻译”云调用；文本只在内存里，不进日志）。`text` 为空白或超过 500 字 → `E_INTERNAL detail=rejected:backtranslate_text`；发言链路没起来 → 同其他发言命令的 `not_ready`。**票 17 起确认窗已退役，本命令暂留后端、暂无前端承载**（见 `scripts/contract-exemptions.txt`） |
| overlay_persist_size | — | () | 字幕窗把当前尺寸写回 `subtitle.size`（N-187）：前端在用户拖动 ◢ 缩放把手后去抖 400ms 调用。后端读 `inner_size` 折算逻辑像素、取整并夹到最小 360×80 / 最大 4000，写配置（值未变则不写）。**只应由用户缩放路径调用**：胶囊/顶部条/临时撑高/「回到默认大小」等程序化尺寸不写（见 13 册配置键说明） |
