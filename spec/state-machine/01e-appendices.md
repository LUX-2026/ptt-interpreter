# 状态机转移表 v1·状态、speak/listen 链路、互斥、热插拔、准同传与长会话增补·附：准同传、长会话与发言提速增补

> 主题：附：准同传、长会话与发言提速增补｜条数：7｜最后整理：2026-11-28

## 附：准同传增补（产品定位=句级延迟的准同传）
### 草稿态（听链路，仅当 listen.draft_asr 生效）
Capturing 期间流式识别通道（sherpa-onnx 双语 streaming）持续产出部分结果 → 发 `subtitle_draft`（stage=draft，仅原文，灰色斜体）。VAD 句尾 → 整句识别（SenseVoice）定稿 → `subtitle_final` 覆盖同一 utt_id 的草稿。草稿不进上下文、不进历史、不触发朗读。C 档默认无草稿通道，行为与原表一致（"识别中…"占位）。
### 稳定前缀与只追加（listen.stable_prefix）
原文超过 min_chars 时，取"连续 agree_n 次识别一致"的最长前缀（LocalAgreement）作为已确认前缀，分块送翻译；已上屏译文只追加不回改；句尾定稿时对整句做一次最终翻译并整体替换该句（唯一允许的改动，视觉上为淡入替换）。
### 朗读堆积与追赶（voice.catchup）
朗读队列深度 >1：语速 1.1x 起渐升，追赶上限 `voice.catchup.max_rate`(1.3x)，**实际播放倍率 = `voice.speed`（声音页基础语速，默认 1.0）× 追赶倍率；`voice.listen_speed` 已于 2026-11-25 票 04 删除（全仓无读者，见 audio-pipeline §8）**；仍堆积则 skip_to_latest：只读最新一句，被跳过的句子保留字幕并标记灰色“未朗读 ▶”（可点击 `tts_replay` 补读），发 `playback_backlog` 与 `tts_skipped`；朗读排队超过 `voice.catchup.tts_expire_s`(12s) 且已有更新句时作废（无更新句仍读，避免静默）。**旁听侧（U3b 实现，`listen/actor.rs`）**：队列硬上限 `pipeline.tts_queue_max`（超出丢最旧、发 `tts_skipped{skip_latest}`）；积压 ≥L2 且 `voice.catchup.skip_to_latest` 时只读最新；一键全停闸门/统一自动暂停（未念 >20 句）期间到句不入队，发 `tts_skipped{paused}`（暂停期间的补读同样不入队，恢复后再补读；N-1058②）；合成失败发 `tts_skipped{failed}`；**追赶变速（U4b/N-030）**：每句开读前按 `TtsPlanner::plan(积压档位, 队列深度)` 定倍速（L1 起 1.1x，每多一句 +0.1x，封顶 `voice.catchup.max_rate`；L0 或 `catchup.enabled=false` 恒 1.0；档位自带升 2s/降 5s 滞回，积压读空后恢复 1.0），交给 `ListenVoice::speak(rate)`，`EngineListenVoice` 对整句 PCM 做 Signalsmith Stretch 不变调拉伸；倍速变化时发 `playback_backlog{rate}`。字幕永不被朗读阻塞。丢弃只作用于朗读，不作用于字幕、翻译与识别（ADR-0008）。
### TTS 分块
译文流式到达时按逗号/分号/≥12 字切块，首块到达即合成，预缓冲 200–300ms 后开播；块间不出现空洞（不足则继续缓冲）。

## 附：长会话资源管理
1. 重模型（本地 TTS：melo/vctk/可选 Kokoro）空闲 `perf.idle_unload_min`(默认 10) 分钟后卸载，SenseVoice/VAD 常驻（**例外**：8GB/C 档“省内存模式”下 SenseVoice 也按 `perf.idle_unload_min` 空闲卸载，见 audio-pipeline §2d）；再次使用重载并提示"首句稍慢"。
2. 回声判别（`audio.cooldown_ms`）每次判为回灌丢弃计入诊断页计数。
3. 朗读积压超 3 句触发追赶策略（见上）。以上数值为初值，D31 压测后锁定。


## 附：发言链路提速增补（性能审计包 A/C/E，2026-11-06；代码 `speak/mod.rs`、`ptt_translate::stream`）
状态机（`ptt_core::state`）**不新增状态与事件**：下列都发生在发言 actor 内、状态机“之外”，只改“什么时候向 UI 发什么”与“翻译/合成怎么调用”，`TrOk`/`TrErr`/`TtsChunkReady` 的语义不变。
1. **原文先上屏（恒开，不受开关控制）**：`AsrDone` 文本非空 → 热词校正后**先**发 `Notice::SpeakSrc{utt_id, src}`（→ `subtitle_draft{chain:"speak", raw, stage:"draft"}`），再 `dispatch(AsrOk)`。空识别/取消 → `subtitle_draft{stage:"cancel"}` 撤占位。字幕窗该行显示“翻译中…”（`hud.line.translating`）。
2. **译文流式（`subtitle.trans_stream`，默认开）**：`StartTranslate` 走 `Translator::translate_stream`（rust-genai `exec_chat_stream`）；增量以 `Notice::SpeakDelta{utt_id, text}`（→ `subtitle_draft{chain:"speak", translated, stage:"stable", append:true}`）逐段发出。**只用于显示**：`clean_output`、串音/语种/数字校验仍只在流结束后对**整句**做一次，之后才 `TrOk`；确认窗/朗读只认整句，所以确认窗“发送”仍要等整句译文完成。流重置（重试/降级）发 `subtitle_draft{translated:"", append:false}` 清空译文行。开关关 = 与旧行为一致（一次返回，不发增量，原文仍先出）。
3. **字幕行收尾**：`PersistText{dst:Some}` → `subtitle_final{chain:"speak"}`；`dst:None`（取消/失败/丢弃）→ `subtitle_draft{stage:"cancel"}`。
4. **LLM 超时结构（发言链路，常量 `ptt_translate::stream::SpeakStreamPolicy::SPEAK`）**：流式首 token 上限 5 s（含响应头；分 `phase=header`/`first_token`），流中停滞（读超时）上限 5 s（`phase=read`）；任一超时或流中断 → **重置显示、改非流式重试一次**（`translate`，上限=总预算剩余）；总预算封顶 12 s（`detail=budget`）。预算用尽或重试仍失败 → 返回 `E_TR_*`，且**发言侧不再叠加状态机的 3 连重试**（`will_retry=false`），按既有“保留原文 + 错误横幅”降级。非重试类错误（鉴权/额度/未配置/熔断）立即返回，不重试。
5. **按下即预热**：`Action::StartCapture`（按下发言键/开始连续监听）并行调 `Translator::warm()`：对当前后端 base_url 发一次不带 Key、不带正文的 `HEAD`，预热 DNS/TLS/连接池，结果丢弃、失败静默；不含任何用户文本（守 C2/C3）。同一后端 10 s 内只预热一次。
6. **耗时打点（只写阶段名与毫秒）**：`latency_speak_asr_done`（既有）、`latency_speak_src_shown`（识别完→原文发出）、`latency_speak_translate_first_delta`（翻译发起→首个增量）、`latency_speak_translate`（既有，翻译总耗时）、`latency_speak_translate_retry`（降级重试发生）、`latency_speak_synth_first_chunk`（合成发起→首块就绪）、`latency_speak_synth`（既有，改为全部块完成）、`latency_speak_vmic_first_write`（既有）、`latency_speak_warm`（预热耗时）。
7. **合成流水线**（`speak.chunked_send`，默认开；细则见 audio-pipeline §7 第 9 条）：`Synthesizing` 内首块就绪即发 `TtsChunkReady`（状态机语义本就是“首段音频就绪”），后续块继续合成并接续播放。取消/紧急停声：`self.job` 取消令牌同时打断合成线程与播放任务。
