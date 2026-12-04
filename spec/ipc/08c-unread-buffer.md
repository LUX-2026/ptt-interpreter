# IPC 契约·历史详情/检索/纪要（T-0058）、旁听字幕事件与 UiEvent 映射（W2）·旁听未念缓冲与字幕事实

> 主题：旁听未念缓冲与字幕事实｜条数：10｜最后整理：2026-11-28

## 旁听未念缓冲与字幕事实（2026-11-11 裁定：B-P1-01/02/03/07、B-P2-01/02）

### 未念缓冲的持有者与容量（B-P1-01、B-P2-01）
- **唯一持有者 = listen actor**（`listen/actor.rs`），前端只渲染，不自行累计、不自行裁剪。前端不得维护第二份 N。
- **缓冲内容**：最近进入朗读流程的旁听译文（含被 `skip_latest`/`expired` 略过的句子，因为用户仍可手动回放）。每条记 `{chain:"listen", utt_id, translated, seq, enqueued}`。
- **上限 = `REPLAY_KEEP = 20`**（与后端补读缓存同一常量；前端裁剪同样用 20）。未暂停时入队超过 20 丢最旧；**因未念 >20 自动暂停期间不裁剪**（暂停期间继续入缓冲、不丢句，N 可超过 20），恢复后回到 20 上限。**字幕窗与快捷面板读同一个 N，不得各算一套。**
- **生命周期**：会话结束、`listen_pause`、清空/删除历史、应用退出 → 清空；`listen_resume` 不恢复已清内容。**跨会话不累计**（新会话从 0 开始）。
- **共享期间不入缓冲**（B-P2-03 裁定）：字幕窗因共享隐藏期间不显示、不累计；共享结束按“一次补齐”处理（见下）。
- **总结模式只读累计、不自动回放**（B-P2-04）。

### 计数口径与事件/命令（B-P1-01、B-P2-02）
- **N = 尚未播过的句子数**（不是“未显示行数”）。计数在 **actor 侧按事实累计**：每句“入队”或“被略过（skip）”都 +1；**实际播放成功一次才 -1**；回放只清“未显示缓冲”，行内「未念 ▶」只由**播放成功**清除（B-P1-08）。**voice 未装配（只听不看/系统朗读不可用）时也要发 skip 事实并计数**，不能因为没装声音就不计。
- 命令 `listen_unread_count() -> {count:u32, first_utt_id?:u64, first_seq?:u64, pause_reasons:string[]}`：取当前快照；`first_*` 为最早未念句（无则省略）。
- 命令 `listen_replay_unread{from?:"earliest"} -> bool`：从最早未念句开始回放到耳机（**不写虚拟麦**，`listen.voice=false` 时静默提示）；`from` 省略=`earliest`；返回是否排上了队。回放走既有朗读队列，成功逐句减 N。
- 事件 `subtitle_unread{count:u32, first_utt_id?:u64, first_seq?:u64, pause_reasons:string[], spoken_utt_id?:u64}`（`chain:"listen"`）：N / 最早未念句 / 暂停原因变化时发（≤2Hz 合并）；`spoken_utt_id` = 本次因**播放成功**而清掉行内「未念 ▶」的句子（没有则缺省）。前端只据此渲染角标/「未念 ▶」，不得自行累计；快照与事件同源，冷启动先 `listen_unread_count` 再订阅。
- 事件 `subtitle_replay_unread` 不需要——回放是命令，结果由 `subtitle_unread` + 既有 `playback` 反映。

### 暂停/恢复的唯一句数口径（2026-11-15 票 20，删除秒数/队列阈值旧口径）
- **未念 > 20 句** → 自动暂停旁听朗读（`pause_reasons` 含 `unread`）；**回落 ≤ 1 句** → 自动恢复。2–20 句之间保持现状。
- **不存在 5s/30s 秒数阶梯**，也不存在“队列深度到某档就暂停”的第二套口径；`voice.catchup.pause_after_s` 是历史键，不再生效。积压档（L1–L5）只调“只读最新/倍速”，不再暂停朗读。
- 暂停原因互相独立、各给恢复出口：`unread`（句数 >20，面板「暂停朗读」+「继续」）、`device_unavailable`（LE-1 输出设备不可用，面板提示 +「重新检测」）、`output_volume_zero`（BA-6 系统输出音量为 0，面板提示 + 调回音量）、`yield`（发言让路，自动恢复）。所有原因共用**同一套**暂停机制，不新增第二套开关或窗内横幅；暂停落点固定在面板「听译文」行。**试听优先（N-1127，Q98/G10）**：核对态点「试听」时若听译文正在朗读，试听打断当前句（停当前朗读），试听期间到句与已排队句**不略过**；试听结束且无其他暂停原因时按原顺序续播，未念句数不重复累计。
- 暂停期间继续入缓冲、不丢句（N 可 >20）；恢复后不自动补读已略过的句子，用户可用 `listen_replay_unread` 或行内「未念 ▶」补读。

### 行内「未念 ▶」与面板同口径
- 位置：贴当前可见文字行行尾（有译文贴译文行尾；「仅原文」时贴原文行尾）；可点、可键盘聚焦、焦点可见。
- 只有该句**播放成功**（`subtitle_unread.spoken_utt_id`）才清除；点击补读入队/回放只清“未显示缓冲”，不清行内标记。
- 面板「未念 N 句」：N>0 才显示，点击打开/切到字幕窗并定位最早一句（不播放、不弹窗）；**共享期间新句不入缓冲、不累计 N**，结束一次补齐，此时置灰就地写「共享中，先不显示」；**总结模式只读累计、不自动回放**，置灰就地写「总结模式中」。N=0 不显示。

### 事件与命令一律带 `chain`（B-P1-02）
- 所有字幕/朗读相关事件（`subtitle_draft`/`subtitle_final`/`subtitle_patch`/`subtitle_unread`/`playback`/`tts_skipped`/`pipeline_stage`）data 内均含 `chain`；命令 `tts_replay{utt_id, chain}`、`speak_preview{utt_id}`（speak 专属，chain 固定）见 01/02 册。前端合并缓存/列表 key = **`(chain, utt_id)`**。

### 翻译健康（B-P1-03，属 listen actor → listen_health/tray_state）
`listen_health` 增可选字段 `tr_fail_streak:u32` 与 `translate_broken:bool`（见 09 册事件表）。写死规则：**最终翻译失败一句 +1；任意补译成功清零；其他事件不改变**；`translate_broken = tr_fail_streak ≥ 2`（2026-11-11 由 3 统一为 2，与面板“翻译断了 · 去修”一致，见 errors 与 09）。载荷不含文本。

### 字幕窗关闭原因（B-P1-07；与 13/17 册互引）
- 关闭原因枚举 `close_reason:"user"|"share"|"minutes"`：`user`=用户主动隐藏；`share`=共享隐藏；`minutes`=进总结模式。各自内容策略：`user` 保留未念缓冲；`share` 不入缓冲（恢复后一次补齐）；`minutes` 只读累计、不自动回放。
- **自动显示、共享恢复、总结切换必须发显式事件**（**本册为唯一出处**）：`overlay_auto_show{reason:"share_restored"|"minutes_off"|"listen_resume"}`、`overlay_share_restored{}`、`overlay_minutes_mode{on:bool}`，均 `chain:"global"`、gen=0。`overlay_minutes_mode` 的 `on=true` 表示总结打开：把字幕窗带出并恢复展开形态，内容由总结带承载（**不整窗替换**）；`on=false` 只收起总结带（字幕开关仍开则留在窗口）。窗口层（13 册）只描述显示/隐藏动作，**不得另立事件名**；前后端都禁止用窗口 `visible` 反推内容策略或“是不是共享隐藏”。
- **WB-12 首次自动出窗轻提示**：字幕窗因首句系统声音**首次**自动显示时，后端先写 `ui.auto_caption_hint_seen=true` 并发 `config://changed{paths:["ui.auto_caption_hint_seen"]}`，再发 raw 事件 `overlay_auto_caption_hint{}`（无载荷、无文本）；前端收到后显示一次「检测到系统声音，正在翻译」，自动消失，不新增控件行。写盘失败则不提示、不记已见。之后自动出窗不再发。

### 说话人标签映射与稳定性（D12）
- 展示层把库内 `speakers.label`（`spk0`/`spk1`/…）映射为「发言人 N」：**N = 该会话内 `spk` 编号按首次出现顺序 + 1**（`spk0`→发言人 1），映射只在展示层做，**库内不写“发言人 N”**。
- **编号稳定性**：合并说话人时保留**较小号**（如 `spk2` 并入 `spk0` → 展示为发言人 1）；拆分新说话人取下一个未占用的 `spkN`（复用撤销后空行）。历史页、字幕、纪要出处用同一映射；`chain="speak"` 的句子展示为「我」，不参与 N 编号（与 D3 一致，`chain` 是判据）。
- **取名（票 26）**：展示名统一走同一优先级「用户命名 > 声纹库 > 本场自动称呼」（前端 `resolveName`、后端 `ptt_diar::resolve_name` 同序）。库内 `display_name` + `name_source` 是前两级；本场自动称呼 = 上面的「发言人 N」（`chain="speak"` = 「我」）。**只有 `spkN` 形式参与编号**；云端 `person` 缺省、供应商原始标识或空标签一律显示「发言人 ?」（云端无 diarization 的场次按 13 册显示「对方」），**不得回退成「发言人 1」**。


### 说话并入字幕（2026-11-25 票 01，契约先行）

**两个开关的真值（不再有 `listen.output` 三态）**
- 顶栏「翻译字幕」读写 `listen.enabled`（bool，手动意愿 intent）；「听译文」读写 `listen.voice`（bool）；「及时总结」读写 `llm.tasks.minutes.enabled`；「记录」走既有记录命令，运行事实读 `tray_state.record_on`。
- **强制只体现在派生显示，不写配置**：`listen.voice=true` 或及时总结开 ⇒ 界面把「翻译字幕」显示为开、后端按开采集，但**不改写** `listen.enabled`；依赖全关后按 `listen.enabled` 回落。用户点关而依赖在跑时，前端先就地提示「听译文还开着，要一起关吗」，确认后一次提交 `{listen:{enabled:false,voice:false}, llm:{tasks:{minutes:{enabled:false}}}}`（可合并为一条 `set_config` 补丁）。
- 任一开关写入成功后仍只发既有 `config://changed{paths:[...]}`（12 册）：`listen.enabled` / `listen.voice` / `llm.tasks.minutes.enabled` 各自为路径；前端据路径重读并重算「在听」。不新增开关状态事件名。
- `subtitle.enabled` 只由字幕窗显隐写回（默认 true），**不得**因翻译字幕/听译文变化而改写。

**live 分支的 `subtitle_final`（本次修复）**
- 一直说（`speak.mode=auto`）每句在 `PersistUtterance` 落库时**必须同时发 `subtitle_final`**（此前只 `PersistText`，live 句不进字幕）；顺序固定：`SpeakFinal` → `PersistText`。
- 信封与旁听/按住同形：`chain:"speak"`、`speaker:""`（前端称呼「我」）、`speaker_uncertain:false`、`same_lang:false`、`ended_ago_ms:0`；`utt_id` 与落库句同一 `utt_id`。
- `translated` 为 `null` 表示这句译文缺失/最终失败：**仍要定稿该行**（界面在译文位显示「这句没翻成」并按票 05 留重发入口），不得用 `subtitle_draft{stage:"cancel"}` 把行丢掉。`Notice::SpeakFinal{dst:None}` 一律映射为 `subtitle_final{translated:null}`；真正的取消/丢弃走 `UiEvent::Discarded` → `subtitle_draft{stage:"cancel"}`。
- 后台句、按住句的定稿规则不变；`engine` 仍为可选（live 当前不填）。

**确认请求与结果（形状不变，仅归属字幕窗）**
- 请求 `confirm_request{utt_id,raw,translated,dir:"mine_to_peer",forced?,highlights?,est_seconds?,voice?,rate?}`（06/15 册；票 11 起无 `timeout_s`）；结果命令 `confirm_send{utt_id,voice?,rate?}` / `confirm_discard{utt_id}` / `confirm_rerecord{utt_id}` 名称与载荷不变。
- 票 11 把「待确认不倒计时、新句顶掉旧句、失败停到处理」写进状态机契约（`spec/state-machine/01-states-chains.md`），**不新增**确认相关 IPC 命令；新增的唯一命令是关闭态一次性三选一的 `speak_off_choice`。
