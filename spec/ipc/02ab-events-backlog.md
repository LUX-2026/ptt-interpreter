# IPC 契约·增补事件、旧事件名对应、产品复审增补、平台能力、积压/纪要/路由增补·增补（积压、纪要、路由与小功能）·事件

> 主题：事件｜条数：0

**事件**
- `tts_listen_failed` `{utt_id}`：字幕行内「▶ 听」合成/播放失败。载荷只有句子 id，**不含任何文本**；字幕窗据此就地提示「这句没合成出来，再点一次试试。」，不清该句任何标记；不弹全局 Banner。
- `backlog_level` `{level:"L0".."L5", prev, reason, q_t, q_s, lag_sub_s, lag_tts_s}`：积压阶梯变化（升档持续 2s、降档持续 5s 后才发）。
- `subtitle_patch` `{utt_id, field:"raw"|"translated"|"speaker", text, status:"done"|"failed", speaker_uncertain?}`：补识别/补译/说话人晚到回填，按 seq 原位替换并短暂高亮（`status="failed"` 只用于逃生口句实时翻译终局失败的收尾，不写正文；之后后台补译补回时对同一 `utt_id` 再发 `status="done"` 的 patch，界面切回正文）；`utt.asr_status/tr_status=pending` 时字幕标“补识别中/译文待补”。`field="speaker"`（AC-03）只改称呼与不确定标记，不带 `speaker_id`、不改原文/译文、不触发重新翻译；空标签不发。
- `tts_skipped` `{utt_id, reason:"skip_latest"|"expired"|"paused"|"failed"|"crosstalk"|"synth_failed"}`（后两者为发言 live 链路：串音句不朗读、合成失败）：朗读被略过（字幕仍在，可 `tts_replay`）。`skip_latest`=队列超 `pipeline.tts_queue_max` 或 L2+ 只读最新；`expired`=排队超 `voice.catchup.tts_expire_s` 且已有更新句；`paused`=一键全停闸门/统一自动暂停期间到句或补读（补读命中缓存但被闸住时也发）；统一自动暂停含：未念 >20 句（`unread`）、输出设备不可用（`device_unavailable`）、系统输出音量为 0（`output_volume_zero`）、发言让路（`yield`）；**例外：试听触发的让路（Q98）不标 `paused`**——正在朗读的句与试听期间到句都暂存，试听结束后续播；**不再有 5s/30s 秒数或队列深度阈值触发暂停**（`voice.catchup.pause_after_s` 为历史键，不生效）；`failed`=该句合成/播放失败（降级链用尽）。旁听侧由 `listen/actor.rs` 发出。
- `playback_backlog` 旁听侧：队列因上限/L2 被裁时随 `tts_skipped` 一并发 `{depth, rate, skipped_utt_ids}`；另在**倍速变化时**（积压升档/队列深度变化使追赶倍速改变，及读空后恢复 1.0）发一次 `{depth, rate, skipped_utt_ids:[]}`。`rate` = 旁听朗读当前真实倍速（1.0 = 原速，1.1→`voice.catchup.max_rate` 渐升，上限 1.3；对合成后 PCM 做不变调时间拉伸）。
- `llm_status` `{task, backend, state:"ok"|"degraded"|"down"|"switched", mode, detail?, kind?}`（V2 G54：`kind?` 翻译失败分类，见 [15-v2-record-selftest-tray.md](15-v2-record-selftest-tray.md)；缺字段=旧行为）；`backend_switched` 含在其中（state=switched）。
- `usage_update` `{session_cost_est, day_cost_est, month_cost_est, ratio, level:"ok"|"warn"|"cap"}`。
- `minutes_count`（字幕窗纪要徽标计数）；纪要多轮次变化由纪要页每 5 秒轮询 `minutes_get`，不发专门事件。
- `undo_window` `{remaining_ms}`（与合成并行，自 `StartTts` 同刻发出，`remaining_ms`=窗口时长；状态条“将发送 ▮▮▮ [撤回 Esc]”，非模态）。
- `mic_ready` `{ready:bool}`（`chain:"speak"`）：发言麦克风“准备中→就绪”。每次开始采集（`Action::StartCapture`，按下发言键/开始连续监听）先发 `ready:false`（麦克风冷启动，字幕窗进度条显示“准备中…”，录音计时不走、取消始终可点）；发言 actor 收到**本次采集的第一个麦克风采样块**时发 `ready:true`（仅一次，之后进度条显示“录音中 x 秒”并从 0 计时）。采集开始前到达的帧不算（直通让麦克风常开时也不会提前就绪）。前端消费：`windows/overlay/feed.ts` → `store.micReady` → `SpeakProgress` 的 `micReady`；没收到事件时默认 true（= 从按键起算，旧行为）。无文本，不含任何用户内容。
- 会中体验事件（均为非模态提示，会中无模态框）：`output_lock` `{locked:bool}`（一键全停后锁定/PTT 再按解除，横幅“已全部停止…按说话键恢复”）；`disclosure_ask` `{}`（AI 译音首次发言前非模态询问是否先播说明，回答经 `speak.disclosure` 对应命令/输入，默认不自动播放；**发出询问不等于已问，未答复不记已问、按节流重问，字幕窗隐藏时后端临时显示以保证看得到**，见 17-windowless-feedback.md）。确认面板的强制原因沿用 `confirm_request.forced`（`number`/`length_ratio`/`low_confidence`/`cross_talk`），串音时另发 `E_DEVICE_SAME` 横幅提示戴耳机。
- `power_event` `{kind:"sleep"|"wake"|"thermal"|"network", value}`。
- `virtual_mic_in_use` 能力：`PlatformCaps.virtual_mic_in_use`（未验证，见 platform-abstraction §4）。
- `set_config` 另覆盖 `llm.*`、`minutes.*`、`background.*`、`speak.*`、`duplex.*`、`cost.*`。
- `hotword_add{term, lang?, side:"peer"|"mine"}`：一键把识别错的词加入热词（`hotwords.*`）。

- **原声直通状态事件**：`passthrough_state{state:"off"|"passing"|"translating"|"paused", reason?:"live"|"muted"|"panic"|"speaker_output"|"self_loop"|"rehearsal"|"no_vmic"|"no_mic"|"config_off"}`，状态变化时发（`chain:"speak"`，状态相同不重发）；`off` 可带 `no_vmic`/`no_mic`（无虚拟麦/无麦克风权限），`paused` 必带 `live`/`muted`/`panic`（一键全停，原声也暂停，手动恢复前不解除）/`speaker_output`/`self_loop`/`rehearsal`。只读命令 `passthrough_state_get()` → `{state, reason?}`（页面打开时取当前值，无副作用）。配置 `speak.passthrough`（`"auto"|"on"|"off"`）经通用 `set_config` 修改，无专用写命令；规则见 spec/audio-pipeline.md §14。
- **发言两种模式（规则见 spec/audio-pipeline.md §15）**：事件 `speak_mode_state{mode:"off"|"hold"|"auto", auto_confirm_s:number}`（V2 G01 增 `off`）（`chain:"speak"`；有效模式或 `auto_confirm_s` 变化时发，相同不重发；`mode` 为**有效模式**，旧值 `speak.trigger=live` 报 `auto`；`auto_confirm_s` 为有效值，0=无确认窗口）。`auto_confirm_s` 经通用 `set_config`（`speak.auto_confirm_s`）修改。命令 `speak_mode_set{mode:"off"|"hold"|"auto"}` → `{mode, auto_confirm_s}`：运行态即时切换并落盘（经配置写入通道，同一次写入内把 `speak.trigger` 的 `live`/`off` 在切到 `hold` 时改成 `hold`）；**同值不重写配置，但 `mode=auto` 时无论是否变化都让发言 actor 显式重开一直说**（点已是选中态的「一直说」= 恢复录音，不能因上一轮降级/失败而无反应）；`speak_mode_get()` → `{mode, auto_confirm_s}`（页面打开时取一次）。热键 `hotkeys.speak_mode`（默认 `Ctrl+Alt+M`）= 三态循环（不翻译→A→B→不翻译）并弹白话 toast。模式 B 下“已是目标语言”的句子不调用翻译：字幕原文=译文，沿用 `subtitle`/历史链路；语种不确定时按“我的语言”处理并发一次非模态 `lang_hint{chain:"speak", expected, detected}`（30s 冷却）。前端常驻指示（字幕窗/托盘/悬浮球）读 `speak_mode_state`。
