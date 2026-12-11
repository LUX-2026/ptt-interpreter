# IPC 契约·历史详情/检索/纪要、旁听字幕事件与 UiEvent 映射·旁听字幕事件与 UiEvent 映射

> 主题：旁听字幕事件与 UiEvent 映射｜条数：1

## 旁听字幕事件与 UiEvent 事件名映射（权威；实现见 `ipc_events.rs`、`listen/`）

信封同 `state`：`{seq, chain, gen, ts, type, data}`；旁听事件 `chain="listen"`，`gen` 为发出时旁听链路的代际号（会话开始/结束、暂停→继续各 +1）；前端丢弃 `gen` 小于已见/快照基线的事件。

**字幕事件（旁听 actor 发出，文本只经 IPC 到前端，不进日志）**

| type | data | 说明 |
|---|---|---|
| `subtitle_draft` | `{utt_id, chain, speaker, speaker_uncertain, raw?, translated?, stage:"draft"\|"stable"\|"cancel", append}` | `draft`：**草稿通道开启时**（`listen.draft_asr` 见 audio-pipeline §2a）**说话中**就逐步发带 `raw`（流式原文草稿，≥200ms 一次、同一 `utt_id` 后续覆盖前一条；`utt_id`=下一句将分配的 id）；VAD 句尾保留已出的草稿原文（不再清空成占位）；草稿关闭时：VAD 句尾先发一条无原文的“识别中”占位（`raw=null`，前端预留行高），识别完成再发带 `raw` 的草稿；`stable`（流式稳定前缀追加块，`append=true`）**v1 未实现**（需流式 ASR）。`speaker` 为说话人**稳定标签**（`spkN`/`unknown`，无说话人区分时空串；不再是显示名，“对方 A”/改名由前端解析）；`speaker_uncertain=true` = 归属不确定（灰区/太短沿用/满员强制/提取失败，界面在称呼后标 `?`）。**`stage:"cancel"`**：识别返回空文本/识别失败时取消该句“识别中”占位（`raw=null`、`append=false`，不等超时）。前端按 `chain` 分叉：**旁听链路保留该句**，改为一行只读事实「没听清」（`unrecognized-mark`，不写原因、不写错误码、不给重试；`SubtitleModel.cancelDraft`）；**发言链路移除**该 `utt_id` 的未定稿行（我方没送出去由字幕窗固定区承载，不进滚动字幕） |
| `subtitle_final` | `{utt_id, chain, speaker, speaker_uncertain, raw, translated?, same_lang, ts, ended_ago_ms, engine?, late?, translation_pending?}` | 定稿，同一 `utt_id` 整句替换草稿。`translated=null` 且 `translation_pending=true`：**译文待补**（01c:21 逃生口先定稿，译文还在路上），仅原文，界面在译文位显示「翻译中」+ 等待光标，直到 `subtitle_patch` 补回；`translated=null` 且不带该字段：**管道已明确判定这句翻译失败**（重试耗尽），界面显示只读标记「这句没翻成」（`failed-mark`，对应状态机 `TranslationPending`）。等待译文不算失败；未到逃生口时该句仍是草稿，一直显示「翻译中」+ 等待光标，直到 `subtitle_final`（含译文）或 `subtitle_patch` 到达。`same_lang=true`：识别语种与目标语种相同、**没有调用翻译**，`translated` 即原文；界面只上原文并用固定串说明这一句为何没有译文，不显示重复的译文行、不空等「翻译中」。`ts`＝发出时墙钟 ms（UTC）；**`ended_ago_ms`＝该句说完距发出本事件的毫秒数**，前端用 `performance.now() - ended_ago_ms` 还原句尾时刻，与字幕模型的 `now` 同源（不得把后端墙钟/单调时钟与 `performance.now` 相减）。`engine`（系统翻译兜底，可选）：该句译文来源；出现 `"system_mt"` 时界面**必须**标注「系统翻译」，不得伪装成大模型；LLM 译文省略该字段（见 `spec/translation-system-mt.md`）。`late`（可选，缺省 `false`）：落盘补识别后回填的定稿；前端按 `utt_id` 原位插入并标一次「补录」，**不参与**下面的严格递增规则。`translation_pending`（可选，缺省 `false`）：只有 1.5s 逃生口先定稿的句子为 `true`；之后的 `subtitle_patch` 到达即原位补回并结束待补（实时翻译终局失败则收到 `subtitle_patch{status:"failed"}`，落成「这句没翻成」；之后后台补译补回时对同一 `utt_id` 再发 `status:"done"` 的 patch，界面切回正文） |
| `subtitle_patch` | `{utt_id, field:"raw"\|"translated"\|"speaker", text, status:"done"\|"failed", speaker_uncertain?}` | 原位回填，按 `utt_id` 替换并短暂高亮。`field="translated"`：联网恢复后后台补译成功（`status="done"`）。`status="failed"`：**只用于逃生口先行定稿的句子实时翻译终局失败**——`text` 为空、不写正文，界面把该行从「翻译中」落成只读标记「这句没翻成」；这不是第二条 `subtitle_final`，也不改变非逃逸失败路径（它仍由 `subtitle_final{translated=null}` 承载）；终局失败后仍可能被后台补译补回，届时对同一 `utt_id` 再发 `status="done"` 的 patch，界面切回正文。`field="raw"`：补识别（v1 未实现；落盘补识别以 `subtitle_final{late:true}` 整句回填，不走 patch）。`field="speaker"`（AC-03）：说话人标注**晚于定稿**到达时只补称呼——`text` 为稳定标签（`spkN`/`unknown`），`speaker_uncertain` 表归属是否不确定；**不带 `speaker_id`、不改原文/译文、不触发重新翻译**，空标签不发 patch；已落库句子与已生成纪要快照均不回写（说话人列以写入时为准） |
| `backlog_level` | `{level:"L0".."L5", prev, reason, q_t, q_s, lag_sub_s, lag_tts_s}` | 积压阶梯变化（升档持续 2s、降档持续 5s，防抖在 `BacklogTracker`）。`reason`：`q_s`\|`q_t`\|`lag_sub`\|`lag_tts`\|`recovered`（触发该档的主要条件）。由旁听 actor 在状态机 `ApplyBacklog` 时发（带全字段），`UiEvent::BacklogLevel` 本身不再外发 |
| `lang_hint` | `{chain, expected, detected, swap}` | 对方说的语种与 `lang.peer` 不符：非模态提示，**只提示、绝不自动切换**；同一场 30s 冷却（`guards::LangHintGate`）；载荷只含语言代码。`swap`=true 表示“发言链路里这句已是对方语言（`lang.mine`/`lang.peer` 可能设反）”（此时 `chain:"speak"`，`expected`=`lang.mine`，`detected`=`lang.peer`；模式 B 已把该句旁路不翻译，30s 冷却），前端除“知道了”外提供 [互换我的/对方语言]（`set_config{lang:{mine,peer}}`）；`swap=false` 为既有行为。判定：引擎给语种则用，否则按文字系兜底（只分 CJK/拉丁，见 backlog E 节）。前端在字幕窗用 `LangMismatchNotice` 展示（“忽略”清掉） |

**说话人标注异步（AC-03）**：识别与翻译（或判定待补）完成即定稿发出 `subtitle_final`。开启说话人区分时，标注在独立任务里跑，超时 5s；翻译发起前若本句标注尚未到达，最多为它让路 200ms（只等一次），超时按无标签发起——**提示词与译文不回头补**，标签后到只补 patch。让路窗口从**识别完成**起算，不因名额/调度推迟而顺延；因名额不足被暂缓（[audio-pipeline 01c](../audio-pipeline/01c-backpressure-speak.md)）的句子在**排队那一刻**定死提示词说话人（当刻窗口内没有标签即无标签）。判定结果写在**本次识别尝试**的**提示词快照**里，每次尝试只写一次：发起实时翻译与后台补译都只读这个快照，绝不回读显示用的 `speaker`，所以晚到的标签无法从任何路径回到提示词。**同一句重新进入 ASR（用户重试或将来任何重识别路径）是一次新的识别尝试**：`prompt_speaker` 复位为待定，让路窗口从**新一次识别完成**重新起算，上一尝试的等标注窗口作废；标注槽里已经产生的标签产生时刻早于新尝试的截止，按封口规则直接使用，不再额外等待。标注先到则写进定稿的 `speaker`，晚到则发 `subtitle_patch{field:"speaker"}`；标注失败/超时/空标签不发 patch，行保持空称呼（前端按「对方」展示）。未开启说话人区分时翻译零等待（不进等待分支）。开启说话人区分时**不做短句合并/暂缓**（避免跨说话人合并与等待），每句各自定稿。标注任务带本句代际：**会话代际（epoch）变化**时结果按 `Stale` 丢弃；**句已被取消/摘除**（`final_seen=false` 且该句已不在在途表）时静默丢掉，不发 `Stale`、不改任何行。等标注窗口的定时器同样绑定**识别尝试代际**：取消或重新进入 ASR 会摘掉该窗口，旧代际的到期消息不发起翻译、不占翻译名额、不写日志；翻译发起路径另有一条不变量——**只为当前尝试已完成识别且原文非空**的句子发起，定时器、队列补发起或任何直接调用都不得绕过。**「开启说话人区分」判据**：`perf.diarization != "off"`（`low`/`mid`/`high` 均算开启），实现即 `listen/actor.rs` 的 `diar_on()`（`tagger` 存在且 `enabled()`）；关档时不建标注槽、翻译零等待、短段合并照旧。200ms 让路只推迟**翻译发起**，不绕过定稿顺序：让路结束后译文在途仍走下文 T-ORD-1 的定稿释放位与 1.5s 逃生口，定稿事件照常按序释放。

**定稿顺序（T-ORD-1）**：识别进入顺序由**顺序闸门**决定，闸门值只取受理集合（`AsrSpill.live`）的最小 `utt_id`——一个事实一个家，不另设计数。每个识别任务只有轮到自己才进入识别（仍走 `spawn_blocking`），否则等待；识别完成/失败后 actor 把闸门推进到新的最小 `utt_id`；暂停/会话结束/一键全停（epoch 失效）时闸门**回到空**并唤醒等待者。识别按序只保证**识别结果**按 `utt_id` 回到 actor；翻译并发默认 2，靠后句可能先译完（同语言旁路、翻译失败路径也直接到定稿），所以 actor 另有一道**定稿释放位**：每个被受理的识别句登记一个释放位，定稿事件（含 `translated=null`）先排队，只有所有更小的 `utt_id` 都已释放 final 或进入终态（识别失败/空/被抑制/并入短段合并）才发出；不产 final 的终态也必须推进释放位，否则后面的句子永远等。**前句译文在途时最多等 `ORDER_WAIT_MS`（1.5s，01c:21）**：到点仍未 ready，就把前句按 `translated=null` + `translation_pending=true`（译文待补，仅原文）先行定稿并放行后句；该句译文后到时只发 `subtitle_patch` 原位补回，**不再发第二条 `subtitle_final`**；该句实时翻译终局失败时走同一条回填通道，发 `subtitle_patch{status:"failed"}`（之后后台补译补回时对同一 `utt_id` 再发 `status:"done"` 的 patch，界面切回正文）。epoch 失效时释放位与闸门一起清空。因此普通 `subtitle_final`（`late` 缺省为 `false`）的 `utt_id` **严格递增**：每条新定稿的 `utt_id` 大于此前所有非 late 定稿。

落盘补识别只在 `live` 清空后按序补跑，可能带更小的 `utt_id`：这类定稿以 `late=true` 发出，不进入释放位、到达即原位回填，**不并入更新的句子**（它属于过去的音频时间线）；前端按 `utt_id` 原位插入、标一次「补录」，其后的行下移；这是允许的位移，不算乱序。识别队列满只落盘、不丢句（`asr_drop_total` 恒 0），草稿队列满可丢帧（计入 `draft_drop_total`）。

**发言链路字幕行（性能包 A）**：发言 actor 也发 `subtitle_draft`/`subtitle_final`，信封 `chain="speak"`、`speaker=""`（前端称呼“我”，`hud.line.me`）、`gen` 为 speak 链代际（前端按 chain 各自过滤，已有规则）。顺序：识别完 → `subtitle_draft{raw, stage:"draft"}`（原文先上屏）→ 流式时若干 `subtitle_draft{translated:<增量>, stage:"stable", append:true}`（`translated:""`+`append:false` = 清空译文行，重试/降级用）→ 发出/落库时 `subtitle_final{raw, translated}`；被取消/丢弃/空识别 → `subtitle_draft{stage:"cancel"}`。载荷字段与旁听完全相同，**无新增事件名、无字段变更，bindings 不变**。`subtitle.trans_stream=false` 时不发增量（原文仍先出，译文随 `subtitle_final` 一次到）。**仅常用语现翻**：识别/翻译/合成中允许开始新一句，前一句转后台槽按 `utt_id` 继续；`subtitle_draft/final` 一律带 `utt_id`，前端按句更新，后台句不抢当前句的字幕状态。**发言键**在识别/翻译/合成/发送中忽略并提示「上一句还在处理」，不转后台槽。确认队列见 06/15 册。

字幕窗读屏：字幕区自带 `aria-live=polite`，不再另挂 `LiveRegion`（防重复播报）；语种提示只用后端 `lang_hint`，不另挂前端按文字系连续计数的 `LangGuard`（它留给纪要面板）。

**`UiEvent` → IPC 事件名映射**（状态机 `ptt_core::UiEvent` 的全部变体；`AppState::publish` 按此外发）

| `UiEvent` | IPC 事件 | 说明 |
|---|---|---|
| `HotkeyBusy{reason}` | `hotkey_busy` `{reason:"processing"\|"await_confirm"\|"muted"\|"cancelled"\|"room_mic"\|"room_mic_unset"\|"cloud_consent"\|"cloud_degraded"}` | 已有事件名；`muted`=发言静音；`cancelled`=录音被取消的一行反馈（仅 Capturing/Locked 阶段的 `Cancel` 发出）；`room_mic`/`room_mic_unset`=同室收音互斥拒绝（听源 room/both）；`cloud_consent`/`cloud_degraded`=云端发言处于未告知或 `fallback_local=false` 降级挂起态（05 册） |
| `SpeakMuteChanged{muted}` | 不外发 | 只镜像进 `tray_state.speak.muted` |
| `SubtitleFinal{utt_id}` | `subtitle_final` | 由旁听 actor 发（正文在 actor 手里）；`PipelineHandle::run_ui` 触发 |
| `TranslationPending{utt_id}` | `subtitle_final`（`translated=null`，不带 `translation_pending`）；若该句已走逃生口，则改为 `subtitle_patch`（`status:"failed"`；之后补译成功仍可再发 `status:"done"`） | 同上 |
| `PerfWarning` | 不经此路径 | 载荷（kind/value/hint）来自性能采样，状态机侧没有；由采样任务发 `perf_warning`（已实现载荷 `{kind,value,threshold?,hint?}`，事件类型 `PerfWarningEvent`；已实现发送方：`kind="diar_degraded"`（说话人降级）、`kind="asr_backlog"`（识别积压落盘）与 `kind="aec_degraded"`（AC-02：VPIO 起不来，房间麦本次启动失败，一次运行只报一次），其余 kind 仍待接） |
| `Interrupted{utt_id}` | `playback` `{state:"stopped", utt_id}` | 朗读被打断 |
| `Discarded{utt_id}` | `pipeline_stage` `{chain, utt_id, stage:"confirm", t_start, t_end}`（`t_end` 有值） | 确认阶段结束且不再往下走；面板据此关闭 |
| `Replayed{utt_id}` | `playback` `{state:"start", utt_id}` | 重播开始 |
| `BacklogLevel(level)` | `backlog_level` | 由旁听 actor 带全字段发，见上表；状态机的 UiEvent 本身不外发 |
| `NetworkStatus{online}` | `power_event` `{kind:"network", value:"online"\|"offline"}` | |
| `BackendSwitched{task,from,to}` | `llm_status` `{task, backend:to, state:"switched", mode:"auto", detail:from}` | |
| `BreakerChanged{open}` | `llm_status` `{task:"translate", backend:"", state:"down"\|"ok", mode:"breaker"}` | 熔断打开=down |
| `ConfigApplied` | 不发事件 | `set_config` 的返回值即确认 |
| `OutputLocked` / `OutputUnlocked` | `output_lock` `{locked}` | 已有；speak 解锁时旁听补发 `OutputUnlock`（`SessionCore`） |

新增事件载荷类型（`playback`、`pipeline_stage`、`power_event`、`llm_status` 的 data 形状）沿用上文既有事件表；除旁听相关者外，具体发送方（发言 actor、电源、路由）后续任务接入，这里只定名与映射。

**一键全停与旁听 actor**：`PanicStop` 状态机先清在途集合并 `gen +1`（旁听停采集与识别、在途句作废、不再出字幕）；对旁听批（含 `CloseGate`）的 `CancelInflight`，actor 不额外取消识别任务，迟到结果按旧代际丢弃。暂停/会话结束批里的 `CancelInflight` 由 actor 作废在途识别与翻译（`epoch` +1，迟到结果丢弃）。`PipelineHandle::panic_stop` 在调用线程上同步取消朗读令牌（不等 actor 队列），随后的 `PanicStop` 状态机动作清队列并关输出闸门；`OutputUnlock` 对两条链路都发 `UiEvent::OutputUnlocked`——speak 因 PTT 再按解锁时 `SessionCore` 向旁听补发 `OutputUnlock`，无发言运行时由 `AppState` 在全停动作批之后单独补发；actor 收到 `OutputUnlocked` 后清 `gate_closed` 并恢复朗读。

**旁听 → 发言侧通道（`Services::peer`，`listen::ports::PeerBus`）**：旁听 actor 在每句**识别定稿**时调 `peer.send_text(原文)`（对应 speak 的 `Input::PeerText`，串音比对），每个语音段结束调 `peer.send_speech(时长 ms)`（对应 `Input::PeerSpeech`，礼让）；发言 actor 装配时 `bind_text`/`bind_speech`，未绑定静默丢弃，文本只走内存回调。

**回声门控**：旁听 actor 的系统声音路径先 `EchoGate::gate_samples(GatePath::System, ..)` 再进 VAD；`Services::echo_gate` 是旁听与发言共用的同一实例。

