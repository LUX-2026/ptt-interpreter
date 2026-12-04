# 音频管线与背压规则 v1·逐句判语种 / 增量识别 / 优先级 / 预缓冲（§2e–§2h）·旁听译文流式、预缓冲与领先量

> 主题：旁听译文流式、预缓冲与领先量｜条数：3｜最后整理：2026-11-28

## 2h. 旁听译文流式（N-741，`subtitle.trans_stream`，默认开）
旁听翻译与发言同用 `translate_speak`：先流式，增量经 `subtitle_draft{stage:"stable", translated:<增量>}`（`append=true`）逐段上屏，译文重置发空串草稿；首 token/停滞超时或断流 → 清空并**非流式重试一次**。与发言不同：超时不用固定 5 s/12 s，而是沿用用户配置的 `llm.tasks.translate.timeout_s` 作首 token/停滞上限、总预算 2 倍（`SpeakStreamPolicy::from_timeout`），不把慢网用户的长超时悄悄收紧。关 `subtitle.trans_stream` = 回到整句非流式。定稿仍由 `subtitle_final` 整句替换。
- 发言超时横幅 `E_TR_TIMEOUT` 的 `{X}` 填发言翻译**总预算 12 s**（N-744；原填 `timeout_s` 与实际不符）；其它链路/全局错误仍填 `timeout_s`。

## 2i. 句首预缓冲与欠载自适应（N-745，`audio.jitter_buffer_ms`；代码 `speak/jitter.rs`，§7.5/§7.9 的落地）
流水线句（`speak.chunked_send`）开播前先累计已就绪音频 ≥ 目标毫秒（默认 `audio.jitter_buffer_ms`=120，含前导静音）、或整句已到齐、或等满 500 ms（防首句停滞）；**是否还要等第二块按所选引擎的实测 RTF 判定**（票 75，2026-11-27）：仅当「第二块预计合成时长 > 首块时长 − `WRITE_AHEAD_MS`(200ms)」才等（`speak/jitter.rs::needs_second_chunk`，第二块时长按分块器 48/24 单位估）。melo/vctk（RTF 上界 0.16 / 0.097，见 spec 02 §7.8）首块即开播；**Kokoro 与系统朗读仍等第二块**，因为 **N-1148 的原始依据**是 Kokoro：首块被 N-1124 压到 ≤24 单位（≈1 s 音频），而 N-1132 后第二块可达 48 单位、合成 ≈1 s；首块能覆盖的“音频 − `WRITE_AHEAD_MS`(200ms)”盖不住第二块的合成时间，只凭首块开播会在首块边界把虚拟麦缓冲抽干（R2 实测 `tts_underrun=1`，ahead 198 / waited 232）。第二块到手后，后续块长不小于首块、每个后续块的合成耗时 < 前一块时长，流水线重新自持；500 ms 超时兜底仍放行，不让首字无限等（最坏 +500 ms，实测 R2 首写 1597→≈2100 ms，仍低于首字延迟 2.5 s）。开播后下一块没到、取块任务等待（一次停顿只数一次；`ahead_ms` 为进入等待时写入端仍领先播放头的毫秒、`waited_ms` 为实际等待毫秒），按是否真的可听分成两类，**不要混算**：
- **可听断音**：`waited_ms ≥ ahead_ms`（含 `ahead_ms=0`）——等待期间虚拟麦缓冲被吃空、设备侧出现静音填补。记 `tts_underrun{utt,count,kind,ahead_ms,waited_ms}`，`count` 为本句可听断音累计数；**同一句可听断音 >2 次 → 本会话预缓冲目标提到 400 ms**（`SessionEnd` 恢复）。
- **内部取块等待**：`waited_ms < ahead_ms`——设备缓冲里仍有数据，听感没有缺口。记 `tts_internal_wait{utt,count,ahead_ms,waited_ms}`，`count` 为本句内部等待累计数；**不参与欠载计数、不触发预缓冲提升**。

判定函数为 `speak/pacing.rs::starves_device(ahead_ms, waited_ms)`。e2e R2 只把 `tts_underrun`（可听断音）当硬断言，`tts_internal_wait` 只记录（N-1046）。**欠载时不往虚拟麦补静音**（§7.9④：虚拟麦自然静音，写零只会把停顿拉长）——§7.5 原文“补静音”按此订正。

**块长非增 + 推理线程数（N-1062，2026-11-07）**：本地引擎（Kokoro）不提供引擎级流式，`synth_stream` 的粒度是“整块合成完才交付”。因此首块就绪开播后，第 k+1 块交付时刻 = 第 k 块交付时刻 + RTF × 第 k+1 块时长，而播放只消耗第 k 块时长；块长递增就会欠载。对策两条：
- **分块**：首块之后每块的文本长度不超过首块（`ptt_tts::engine::chunk::split_chunks` 尾部按首块单位数重切，spec 02 §7.1）。RTF ≤1 时这保证每块都在前一块播完前合成好，无需额外预缓冲（因此本节的 120/400/500 ms 参数保持不变——加大预缓冲只把首句延迟拉长，治不了“块比块长”的结构性缺口）。**N-1132 起「块长非增」只在首块之后生效（`later_max_units=48`，首块仍 ≤24）**，首个块边界不再自持，由上面的按引擎 RTF 判定的第二块门槛（N-1148；melo/vctk 不等、Kokoro/系统朗读等）兜住；后续块 ≥ 首块，RTF ≤1 的保证从第二块边界起成立。首块的“早切”**只认弱标点**（≥16 单位处的最早逗号类），无标点时取上限内最晚的空格：若按第一个空格早切，首块只剩十几个字符，块长非增会把整句切成 20+ 块、块间静音叠加（实测 R2 译音 22.8 s / 基线 16.3 s）；改为标点早切后为 9 块、18.2 s。
- **线程数**：`LOCAL_TTS_THREADS = clamp(物理核数, 2, 8)`（装配在 `composition/tts_wiring.rs`；旧值固定 2）。依据：Kokoro int8 离线 RTF 实测 2 线程 0.97、4 线程 0.75、8 线程 0.60–0.64、12 线程 0.72（超过 8 线程回退）；按物理核数取避免超线程超订，弱机（C 档/4 核）自然落在 4。
- **诊断**：每次收到后续块记 `tts_chunk_arrive{utt,count,ms,ahead_ms}`（`ms` = 距上一块到达的毫秒，含合成耗时），用来核对 RTF 与块长是否匹配。
- **回归**：R2 硬断言 `tts_underrun == 0`，`r2.*` 的 `pending` 已删（见 `tests/e2e/thresholds.toml` 的 basis）。`m4b.recorded_char_error` 的 `pending` **保留**：N-1062 逐轮实测确认其波动来自识别原文本身（短句 ASR 误听 + 旧夹具 `Let us`→`LES` 被 Kokoro 当 OOV 跳过），与块长/欠载无关，按“不改判据”另行处理；批次 6a 已换掉含 `Let us` 的夹具句，`pending` 待 20 轮重标定复核。

## 2j. 播放写出端领先量与底噪让路（N-863，用户真机反馈“对方听到的合成声很卡”）
- **写出节拍**（`speak/pacing.rs`）：发言播放任务按 100 ms 块写虚拟麦，写入端**稳定领先播放头 `WRITE_AHEAD_MS`=200 ms**（开播先连写两块，之后按墙钟补写；旧做法“写一块睡一块”只领先 0~1 块，任何调度抖动都会在块边界抽干设备缓冲而断音）。领先量 + 一块（300 ms）须小于写入端环缓冲（≈500 ms，`VmicWriter::new`）。播放途中等后续块造成欠载时，下一次写前自动重基准（不补课、不连写）。整句写完后等写入端领先的那一段播完再 `PlayDone`（回声门控/状态机据此判断“说完了”）。打断仍走 N-029 的 20 ms 淡出尾（以墙钟已播放时长为准，领先量不影响）。
- **底噪线程让路**（`passthrough/idle_floor.rs`，G52）：除“最近 30 ms 内有真实写入”外，**还须 `LevelMeter::ms_queued()==0`**（`MeteredSink` 按每次写入的时长累计“预计播到哪一刻”，`clear()` 归零）才补 −80 dBFS 底噪块。否则译音块之间（间隔 > 30 ms）会被插进 20 ms 底噪块，对方听到“一段语音、一段静音”的断续，且底噪占满环缓冲导致语音块被丢弃。
- 测试：`speak/pacing.rs`（旧节拍每块欠载、领先量吸收抖动、重基准）、`speak/tests/stream_pipeline.rs::playback_keeps_the_writer_ahead_of_the_play_head`（真实 actor+播放任务）、`passthrough/idle_floor.rs::never_inserts_floor_blocks_between_queued_speech_blocks`。真机待验收。

