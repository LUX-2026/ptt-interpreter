# 音频管线与背压规则 v1（开发直接照做；键名见 config.schema.json 的 `audio.*`、`pipeline.*`、`listen.*`）·采集、VAD、识别后处理、背压、重叠说话、说话输入·识别后处理、背压与说话链路

> 主题：识别后处理、背压与说话链路｜条数：5｜最后整理：2026-11-28

## 3. 识别后处理（顺序固定）
`ASR 原文 → 标点/大小写还原 → 热词校正 → 说话人标注 → 翻译`
- **SenseVoice 的 `use_itn`**：默认 `listen.use_itn=true`，在识别引擎创建/重建时读取（`SherpaSenseVoice::new_with_opts`）。**已取证（golden 语料）**：`use_itn=true` 下 SenseVoice 原文仍无标点（中文「请在明天会议开始之前把报告发给我」、英文「LEAE SEDE REPORT BEFORE THE MEETING STARTS」），因此 itn 不能替代标点恢复。
  - `listen.punctuation=true`（默认）且标点模型已安装 → 定稿在识别线程内调 `SherpaPunctuator`（ct-transformer zh-en）补标点；原文已含句末标点则**跳过模型**（省一次推理，满足旧文“仅检测不处理”的意图）；模型缺失/推理失败 → 降级原文，不丢句。
  - **标点预算（出处 Sokuji `sentenceCut.ts` `PUNCTUATION_BUDGET_MS`）**：标点模型在独占 worker 线程里跑，调用方最多等 **3000ms**；超时**不取消推理**、只按原文放行，后续句子可继续用同一 worker（若仍忙则在各自预算内等待，不阻塞采集/切句）。失败与超时同一降级路径：原文原样输出。
  - 标点模型只补中文标点；非 CJK 文本应用标点后把中文标点归一为 ASCII（`，→,` `。→.` `！→!` `？→?` `；→;` `：→:` `、→,`），避免英文字幕以「。」结尾。全大写文本按句首/句末标点恢复首字母大写（只处理“所有带大小写字符均为大写”的文本，保留 API 等缩写风险由翻译提示词兜底）。
  - `listen.punctuation=false` → 不加载/不调用标点模型，输出与旧行为一致（排错用）。
  - 若 M0 评测英文大小写仍不足（D22 对照实验），再作为 M1 任务新增 CNN-BiLSTM 类模型；manifest `punct`（ct-transformer）不恢复大小写，不得假定它能。
  - 两者都不可用 → 兜底：整句转小写后首字母大写 + 译文 prompt 的 ASR 容错句（见 prompts §1）。
- 热词校正：整词、大小写不敏感替换，仅同语言纠错项（见 prompts §2）；中文热词另有拼音模糊匹配（同音/近音，`hotwords.pinyin`，`crates/asr::hotword`）。识别侧按总字符预算（`MAX_HOTWORD_CHARS`，默认 16384）约束，不按条数截断（多表合并可 >200 条）。
- **译后数字校验（旁听）**：定稿译文（含后台补译）用与发言同一套 `ptt_translate::numcheck::check_numbers(原文, 译文)` 比对缺失/多余数值；命中只做**标记与记录**（结构化日志，仅数值条数，不写原文/译文），**不改写译文正文**（旁听没有发言的确认窗，数字不一致不阻断上屏/朗读）。

## 4. 背压与并发（听链路；`pipeline.*`）
| 环节 | 规则 |
|---|---|
| ASR 队列 | 容量 `asr_queue_max=3` 句。满时**不丢音频**：新段先落盘（`utterances.audio_path`，`asr_status=pending`），字幕行显示“补识别中”，记一次 `perf_warning{kind:"asr_backlog"}`（`value` = 进入落盘那一刻的队列深度；同一积压只报一次，队列与落盘都清空后才允许再报）。空闲时后台按 seq 补识别，结果以 `subtitle_final{late:true}` 回填（**不走 `subtitle_patch`**；补识别失败 ≤3 次后标 `failed`，音频仍保留，用户 `asr_retry` 可重来）。落盘音频按 `privacy.audio_retention_hours`(24) 清理。<br>**定稿顺序（T-ORD-1）**：旁听句进入识别的先后由**顺序闸门**决定——闸门值 = 受理集合 `AsrSpill.live` 的最小 `utt_id`，与线程数、谁先抢到识别器无关；未轮到本轮次的句子等闸门放行，不越过前句先定稿。非补录定稿的 `utt_id` 严格递增；`late:true` 的补录句不参与严格递增（它本来就晚到，按 `utt_id` 原位插入并标「补录」）。`asr_drop_total` 恒为 0（定稿句不丢）；草稿通道有界队列满时丢草稿并计入 `draft_drop_total`——草稿先于定稿让路（草稿可丢，定稿不丢）。 |
| 翻译并发 | `translate_concurrency=2`，按 `utt_id` 顺序上屏：后一句先完成则最多等前一句 1.5s，超时前一句显示"译文待补"，后一句先上屏；前一句完成后原位补回。 |
| 翻译队列 | 容量 `translate_queue_max=6`：翻译调度同时最多发起 `translate_queue_max` 句（在途执行 + 等并发许可），超出的句子先按原文上屏、进入 FIFO 待发起队列，**不丢句、不阻塞采集**；每有一句完成（成功/失败）就按序补发起下一句。队列深度（`q_t`）同时喂给 state-machine「积压阶梯」：L3 合并短句→L4 切 `translate.backlog.fast_model`（解除后回主模型）。翻译优先于纪要/背景（纪要为低优先级任务，积压时先暂停）。 |
| 朗读队列 | `tts_queue_max=3`，规则见 state-machine.md 的"朗读堆积"（加速到 `voice.catchup.max_rate`，仍堆积 `skip_to_latest`）。丢弃只作用于朗读，不作用于字幕。 |
| 说话链路 | 单次发言串行（录音→识别→翻译→[确认]→合成→输出）；重复按键规则以 state-machine.md speak 表为准：Outputting 时停止播放并开始新录音；Recognizing/Translating/Synthesizing/AwaitConfirm/Failed 时忽略并提示（`hotkey_busy`）；不排队、不并行。live 模式的多句才有队列（上限 3）。 |

**旁听翻译连续失败计数**：listen actor 维护 `tr_fail_streak` 与派生 `translate_broken`，经 `listen_health` / `tray_state` 广播（字段名与 IPC 载荷归车道 3，**语义在此写死**）。**计数边界（全列）**：
1. **最终失败 +1**：该句翻译在重试 2 次后耗尽，或遇不可重试错误（鉴权/额度/未配置/熔断）。**只数"最终"一次**，重试过程本身不再加。
2. **成功翻译一句清零**：任一句译出即 `tr_fail_streak=0`，**含后台补译成功**（L4 的"译文待补"补上即清零）。
3. **其他事件一律不改变**：翻译发起/在途、退避重试中、排队、`tr_status=pending` 待补译、流式增量、暂停/恢复、会话起止、配置/预设变更、识别为空、句被丢弃/取消、语言旁路（该句已是我的语言、不调翻译）、串音/回灌丢弃。
4. `translate_broken = tr_fail_streak >= 2`（连续 2 句最终失败，对应字幕窗顶栏/面板"翻译服务好像断了"）；补译成功立即回 `false`。
5. **双侧阈值统一为连续 2 句**：listen 旁听侧与 speak 话筒连续路（live/一直说）各自独立计数、互不影响，但阈值同为 2 句；旧文档中旁听侧的三句阈值已废止。
6. **旁听侧降级相位（`ListenFallback`，`原声 ←`）**：listen 连续 2 句最终失败 → 停止 TTS 朗读、译文不再上屏（字幕只显原文），用户直接听对方原声；后台重试/补译继续以探测恢复。**自动恢复**：任意一句补译成功或恢复探测成功即退出降级，无需用户操作。发言侧 live 的 `MicFallback`（`原声 →`）见 `spec/state-machine/01-states-chains.md`「双侧降级相位」；两处相位都必须存在。

## 5. 重叠说话与回灌
- **重叠说话**：系统音频是混合单声道，v1 **不做语音分离**。VAD 不拆分重叠段；说话人嵌入若与最近簇的余弦距离落在 `[update_distance, assign_distance)` 灰区（标定 0.40–0.50）则标 `?` 并计入待回填；能力报告注明"多人同时说话时识别与说话人标注会变差"。**重叠检测与提示（两人同时说话时给用户轻提示）v1 不做**：可行性评估用真实 CAM++ 实测段级/窗级嵌入与 ASR 置信度均无法在"误报优先"下可靠区分重叠（0.8s 窗嵌入受语音内容支配；单人与重叠分布重叠），且仓库无真实重叠语料可标定；需专用模型或新特征 + 语料，登记为待办。
- **冷却与对方发言不丢**：采集始终写入环形缓冲，**不静音丢弃**。播放期间（我方朗读/译音）及结束后 `audio.cooldown_ms`(400ms) 内产生的语音段标 `echo_suspect`；识别后与最近一次 TTS 文本做归一化编辑相似度，≥0.6 判为回灌丢弃，否则正常上屏。仅 `devices.allow_same_device_with_cooldown=true`（朗读与采集同设备）时启用；设备分离时本规则不触发。
- **相似度低但时间对齐兜底**：段起点落在"最近一次 TTS 播放区间 + cooldown"内，且文本相似度在 [0.4, 0.6) 时，不丢弃，标 `echo_suspect_soft` 并在字幕中以淡色显示、不进入翻译与朗读；该规则可被 `devices.allow_same_device_with_cooldown=false` 一并关闭。
- **漏判率指标**：回放"外放回声样本 + 对方真实发言"混合语料，回灌漏判率（回声被当作对方发言上屏）≤5%，误丢率（对方发言被丢）≤2%；0.6/0.4 阈值为**初值，待 M0 用该语料扫参校准**（见 `spec/testing.md` 待校准项）。BlackHole 回环与扬声器串音的真实泄漏电平需 M0 实测后回填。
- tap 只采集**其他进程**音频（排除本进程），因此向 BlackHole 输出的译音不会进入旁听链路。

### 5.1 排除本进程输出

系统音频采集**必须使用进程级排除**：`CATapDescription` 的进程列表 = `[本进程]` 且 `exclusive=true`（见 §12），使本软件自己播放的译音**不进入**旁听采集。外放是默认配置，不得把自采自翻留给「概率很低」。

采集侧按平台采集句柄上报的 `CaptureHandle.effective_exclude_self` 二选一，不靠相似度回灌过滤冒充已排除：

1. **正常路径**（`effective_exclude_self=true`）：采集照常运行；本进程输出由 tap 在源头排除，播报期间**不停采集、不产生暂停提示**。
2. **退化路径**（`effective_exclude_self=false`，平台做不到进程级排除）：**听译文外放期间暂停旁听采集**——播报开始即停止向 VAD/识别/草稿送帧（tap 保留、不重建、不退避），播完最后一句 + `audio.cooldown_ms`(400ms) 后自动恢复；连续多句播报期间不中途恢复。暂停期间不产生识别/翻译/云请求；恢复后从下一句开始，不补发暂停期间的音频。
3. **不得静默**：退化路径在暂停期间发出 `listen_health{kind:"playback_paused"}`（`since_ms` = 暂停已持续毫秒），字幕窗顶栏/提示行显示「播报中 · 已暂停收听」；恢复后回 `ok`（或采集侧真实的健康分类）。该分类不是采集故障：不降级托盘状态、不给按钮、不当作「没在听」。
4. **判据与兜底**：本链路掌握朗读的起止（播放边界可靠），因此退化走第 2 条，**不强制耳机**。`SelfLoopGuard`（强制耳机输出 + 冷却判别）只保留给“既不能进程级排除、也无法可靠识别播放边界”的场景（本链路不产生）。能力报告「回声防护」一行的界面承载见 `spec/`。

## 6. 说话链路输入
- 物理麦克风按设备原生格式采集 → 下混 → 重采样 16k（同 §1），`perf.denoise` 开时先过 webrtc NS。
- 按住期间连续写缓冲；**松键后先保留 0.25s 尾音宽限**（Cicada `SpeakEngine.swift:504-513`：`speak` actor 延迟派发松开事件，窗口内到达的麦克风帧仍进本段，避免切掉最后一个音节），再整段送识别（识别前先做 §2c 的裁首尾静音/短音频补零/固定语种）。**增量识别（`speak.incremental_asr`，§2f，A/B 档默认开）**：按住期间在 ≥0.7s 停顿处把已说完的部分切出来后台识别，松键后只识别最后一段并合并，失败/可疑回退整句。单段上限 `audio.mic_segment_max_s=25`：超过则在末 8s 窗口内找 ≥200ms、能量 < -45dBFS 的最长静音处切段，找不到硬切并保留 0.3s 重叠；各段分别识别后拼接（中文直接连接，英文用空格），重叠处用最长公共子串去重。**总录音无时长上限**（不再因 `speak.max_record_s` 自动结束、不产生 `E_REC_TOO_LONG`）；仅单段按 `audio.mic_segment_max_s` 切分。（注：这是**说话链路**的单段上限；与旁听/回放“识别分块”层的 30–40s 停顿分块（`crates/audio` chunking）是不同层，各自独立实现。）
- **电平统一来源**：`audio_levels` 的 `mic_dbfs` / `voiced_recent` / `mic_voiced` 只有一个电平源——**同一条麦克风采集帧流**（`PassEngine::on_frame` 喂给 `LevelMeter::feed_mic`）。直通、发言采集、一直说（话筒连续）三处**都读它、不自算**：三处只是同一麦克风帧的不同消费者，电平不随“当前哪一路在用”切换，也不为某一路另开输入流。**采样口径**：每帧算 RMS → dBFS（夹 -120..0）；超过 400ms 无帧读作 -120；`voiced_recent` = 最近 2 秒内有帧 RMS ≥ -45 dBFS（门限为初值 `speak/passthrough/levels.rs`）。**节流**：`audio_levels` 只在至少一个窗口 `levels_watch{on:true}` 时发、≤8Hz（最小间隔 125ms）；`mic_voiced` 边沿不依赖订阅。`out_dbfs`（虚拟麦写入端 `MeteredSink`）与 `sys_dbfs`（系统播放电平）**不属本电平源**。

