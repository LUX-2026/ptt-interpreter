# 音频管线与背压规则 v1（开发直接照做；键名见 config.schema.json 的 `audio.*`、`pipeline.*`、`listen.*`）·采集、VAD、识别后处理、背压、重叠说话、说话输入·断句与草稿识别

> 主题：断句与草稿识别｜条数：3｜最后整理：2026-11-28

## 2. 断句（VAD）
- Silero VAD，参数取 `listen.vad.*`（threshold 0.5、min_silence 0.4s、end_grace 400ms、speech_pad 0.3s、max_speech 15s）。`speech_pad` 起点侧要盖住 VAD 触发滞后（`smooth_frames` + 模型窗口约 0.2s）：2026-11-07 M1 实测 0.1s 时每句少 1–2 字、首句少半句，0.3s 后 6 句全对（发言链路同一配置）。
- **句尾宽限（`listen.vad.end_grace_ms`，默认 400）**：静音达到 `min_silence_s` 只是“待确认句尾”，再持续静音 `end_grace_ms` 才真正 emit；宽限内重新出现语音 → 取消切分、同一段继续（`Segmenter` 的静音计数清零即可，不需要额外状态机）。有效句尾 = 0.4+0.4=0.8s，落在 whisper_streaming VAC 500ms / mlx-audio 500ms / parrots ≈960ms 之间。`min_silence_s` 本身保持 0.4s；`end_grace_ms=0` 等价于旧行为。
- **强制切（超过 max_speech）**：SenseVoice 离线模型**没有可靠词级时间戳**，故不按"词边界"切。规则：取 `[max_speech-3s, max_speech]` 窗口内 VAD 语音概率最低的一帧作切点；两侧各保留 `speech_pad`。
- **提前切（`listen.early_split`）**：仅当草稿通道（流式 zipformer 有 token 时间戳）在 `max_speech-5s` 之后出现句末终止符（。！？.!?）时，在该终止符对应时间切。草稿通道关闭则本功能自动不生效。
- **短段合并（`listen.merge_gap_ms`，默认 1000）**：定稿识别完成、段尾**无句末标点**时，先不发起翻译，等**下一段在音频时间线的起点**是否落在「本段终点 + `merge_gap_ms`」内；是则把两段原文拼成一个翻译单元再翻译（只调一次翻译，合并后只显示一行；第二段的占位行撤销），否则按原段翻译。窗口按音频推进判定而不是固定墙钟：暂缓期间每收到音频就检查，越过窗口且没有窗口内的下一段/下一段识别结果 → 立即释放（正常情况下 VAD 判句尾时已消耗 0.8s 静音，额外延迟约 0.2s；只有采集停摆不再来帧时，才由兜底定时器释放——兜底只等**窗口剩余部分 + 1s**，识别返回时窗口已在音频时间线上越过的直接释放、不等定时器；这样合并暂缓不会把翻译的超时/失败路径推迟到用户等待上限之外）。窗口内已切出的下一段在识别返回前不释放暂缓句。第二段本身也允许继续向后合并，但合并单元原文超过 `MERGE_MAX_CHARS=60` 或已合并 ≥2 段即停止。段尾有句末标点（标点恢复后）→ 立即翻译，不增加延迟。两条完整句子间 >1s 的停顿必须各自翻译，不得粘连。
- <0.3s 的语音段丢弃（咳嗽、点击声）。

### 2a. 草稿通道（流式识别，V2 接线；v1 既有需求）
- **是否启用**（开始旁听时判一次）：`listen.draft_asr`=`on`→开、`off`→关、`auto`→看识别档位：`ipc_auto` 的 `capability_report.perf_defaults.draft_asr`（实测后只看识别相关项 `recognition_ok`，未实测按硬件预计档位 A/B 开、C 关）且 `perf.draft_asr≠false`。流式模型（`asr_stream`，可选包）没装/加载失败 → **静默无草稿**（不弹横幅，不影响旁听与定稿）。关闭时旁听行为与未接线前逐字节一致（无 `draft` 事件带原文）。
- **数据流**：系统声音 16kHz（回声门控之后，与 VAD 同一份样本）→ **只在 VAD 判“正在说话”期间**喂给草稿线程（说话起点前补 0.4s 前导环，免得吞掉首字）。草稿线程是**专用 OS 线程**（独占一个流式引擎实例，1 个推理线程，不与定稿引擎共锁），输入为**有界 `sync_channel`（容量 64 块≈1.3s 音频）**：actor 用 `try_send`，满了就**丢帧**、绝不阻塞 actor 与定稿；每 ≥200ms（文本变了才）吐一次整段假设给 actor。草稿的积压/丢帧**先于定稿让路**（草稿可丢，定稿不丢，§4）。
- **字幕行绑定**：草稿行 `utt_id` = 下一句将要分配的 id（`next_utt`），所以 VAD 句尾产生的这一句 **同一 `utt_id`**：句尾占位保留已出的草稿原文（不清成“识别中”空行），识别定稿后同行覆盖为定稿原文，再由 `subtitle_final` 整句替换（同行替换，ipc `subtitle_draft`/`subtitle_final`）。
- **取消**：VAD 把这段丢弃（<0.3s 的咳嗽/点击）、暂停/停止采集、识别为空/失败 → 发 `subtitle_draft{stage:"cancel"}` 撤掉未定稿行。
- **边界**：草稿**只是 UI 事件**：不进状态机、翻译、历史/落库、说话人标注、串音比对（`peer`）、热词校正；不占 `asr_queue_max`。
- **提前切（`listen.early_split`，随草稿通道生效；卡 09 起为长草稿自切）**：按 Cicada `ListenEngine.swift:1503-1590` 的常量与判断顺序，对“正在说的长句”叠一层切点裁决（不替换 Silero VAD / 0.4s 静音基线 / 碎句合并）：
  1. **长句门槛**：中文 ≥24 字或其它语言 ≥10 词才进入裁决。
  2. **判断顺序**（先命中先切）：句末标点（终止符须在草稿尾部 5 字符内、已落后 ≥0.5s）→ 段尾静音（说 ≥8s 时 0.15s，否则 0.3s）→ 最近停顿中点（停留 ≥ needed、中点距段首 >1.5s）→ 从句/词间边界（中文 24 字起从句、60 字上限后词间；其它 20 词起从句、25 词上限后词间；边界须首次出现 ≥0.4s）→ 久无新词（说 ≥8s 时 0.6s，否则 1.2s）。
  3. **执行**：把切点时间换算成绝对样本，调 `Segmenter::early_cut` 切出 `forced` 段、余段按 continuation 继续；同一草稿 2s 内不重复切，切点落在段首 `min_speech_s` 内或段尾外时不切。
  4. **出处**：常量与边界定义见 `crates/audio/src/draft_cut.rs`（`clause_from` / `capped` / `CONNECTIVES` / `PARTICLES`）；边界时间取“草稿首次看到该边界”的时刻（Cicada `noteBoundaries`）。
  草稿关闭或模型无时间戳 → 终止符分支自动不生效；其余分支仍按草稿文本工作。

### 2a.1 快/慢分层与模型能力矩阵（卡 14，出处 Cicada `Recognition.swift:88-100`、Sokuji `modelManifest.ts`）
- **两档结果分层，不强行一致**：草稿位只服务字幕“快”（流式 zipformer，`asr_stream`，自带标点）；定稿、记录/导出、说话人标注、翻译上下文一律取**离线慢档**（SenseVoice `asr`，不赶时间、不套草稿截断）。屏上草稿与记录文本可以不同；记录以定稿为准。
- **记录不使用草稿**：草稿只是 UI 事件（§2a「边界」），不落库、不进导出。Cicada 的“第二识别器整场重听”依赖保存整场音频，本项目不存整场音频（用户裁定：会后重听是明确例外），所以记录来源 = 同一句的离线定稿，**不额外跑第二遍识别**；将来若做会后重听，另立票（N-1215）。
- **能力矩阵**：`spec/models-manifest.json` 每个模型用 `capabilities` 显式登记 `streaming` / `offline` / `punctuation` / `word_times` / `lid`（缺省全 `false`，比缺省按能力保守）。选型按能力过滤（`Manifest::ids_with(Capability, tier, arch)`），不按 id 猜。
  - `asr_stream`：streaming + punctuation + word_times；`asr`：offline + word_times（`lid` 见下）；`punct`：punctuation。
  - **`lid`（09c）**：该权重的内置语种标签（`language=auto` 时结果 JSON 的 `lang`）能不能当逐句语种信号。现装 `asr` 权重 `lid:true`（2024-07-17 标准多语种权重，实测 zh/en/ja/ko/yue 标签与音频相符）。此前 2025-09-09 的粤语微调权重实测一律报 `<|yue|>`、`lid:false`，已于 2026-11-27 换掉；`lid:false` 时引擎不读标签、全链路回退（§2e/05 §2e）。
  - **低配降档**：A/B 档可选流式草稿；C 档 `ids_with(Streaming, "C", arch)` 为空 → 无草稿、只用离线定稿（与 §2d「C 档默认关草稿」一致）。Sokuji 的 WebGPU→WASM 在本项目对应“可选流式模型→只用离线模型”，不引入新运行时。
- **与 09 衔接**：同一段音频只解码一次——草稿流式解码同时喂屏上草稿与长草稿自切（§2a 提前切），标点/切句不再对同一片段重复跑识别。切句读到的草稿文本自带标点（`asr_stream` 的 `punctuation` 能力位）；标点模型只处理文本，不重新解码音频。

