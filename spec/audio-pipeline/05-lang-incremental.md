# 音频管线与背压规则 v1·逐句判语种 / 增量识别 / 优先级 / 预缓冲（§2e–§2h）

> 主题：逐句判方向（V2-15/G38）、发言增量识别、共享识别器发言优先、句首预缓冲与旁听译文流式｜条数：3｜最后整理：2026-11-06

## 2e. 逐句判语种与方向（V2-15 / G38，`lang.per_sentence`；代码 `crates/langid`、`speak/lang_dir.rs`、`listen/lang.rs`）
- **开关**：`lang.per_sentence`（默认 **false**，改默认须用户确认，07 §F-4/C-17）。开启时：①识别语种恒 `auto`（§2c 的固定语种让位）；②每句识别完判方向。
- **信号优先级（09c）**：①引擎内置语种标签（SenseVoice `language=auto` 结果 JSON 的 `lang`，同一次解码得到，见下）；②`ptt-langid` 的文字系 + lingua 判定；③文字系粗判兜底。标签只在 `language=auto` 时出现——引擎创建时固定了语种（§2c）就只是输入回显，`SherpaSenseVoice` 直接不报（`lang=None`），固定语种模式因此不会把回显当检测。
- **标签来源与能力位**：标签取自 C API 结果 JSON（`SherpaOnnxGetOfflineStreamResultAsJson`），由 `crates/asr/src/sherpa.rs` 用**同版本** `sherpa-onnx-sys = "=2.0.0"` 薄封装读取（安全封装 2.0.0 的结果结构没有 `lang`；不升级依赖、不重放、不重复解码）。是否可信由模型的能力位 `capabilities.lid` 决定（`spec/models-manifest.json`）：`false` 时引擎不读标签，全链路照旧回退。**现装 `asr` 权重 `lid:true`**（2024-07-17 标准多语种权重，实测 zh/en/ja/ko/yue 标签均与音频相符）；此前的 2025-09-09 粤语微调（实测一律报 `<|yue|>`）已停用。以上均为实测结论。
- **标签映射**（`ptt-langid::parse_label`，先去 `<|`/`|>` 外壳、转小写）：`<|zh|>`→`Pure(Zh)`、`<|en|>`→`Pure(En)`、`<|yue|>`→`Pure(Zh)`（`Tongue::from_code` 的 yue→zh）、`<|zh/en|>`/`<|en/zh|>`→`Mixed`（标签只提供“混说”事实，主导仍交文本判定，定不出 → `Unsure`）、`<|ja|>`/`<|ko|>`/其它单码 → `Verdict::Other`（明确“既不是我的语言也不是目标语言”→ 照常翻译，绝不原样发出；不硬映射成 zh/en）、空/`<|nospeech|>`/`<|Speech|>`/`<|auto|>`/`<|unknown|>` → 无标签（回退，不引入静默默认）。
- **判定器**（`ptt-langid::detect`，无标签时）：`lingua-rs 1.8`（Apache-2.0，2026-03 发布，下载 280 万+，持续维护），**只编入 chinese+english 两个语种模型**（zh+en 模型合计约 5MB，无运行时下载）。流程：①汉字/拉丁字母占比 ≥0.85 → 直接定论（不跑统计模型）；②拉丁为主 → lingua 英文置信度 ≥0.5 才算英文（拼音/代码类字符串判“不确定”而非硬判）；③中间地带（中英混说）→ lingua 逐段切分，按“汉字数 vs 英文字母数×0.5”定主导，主导占比 <0.6 或字母 <2 → “不确定”。结果：`Pure(zh|en)` / `Mixed{dominant}` / `Unsure` / `Other`（仅标签能给）。首次使用时才载入模型（开启时后台预热）。
- **发言链路**（`mine`=`lang.mine`，`target`=`lang.peer`，两者都是 zh/en 时用上面的判定器；否则退回文字系粗判 `classify_sentence`，同文字系语对如 fr↔en 仍分不出，见 backlog）：
  | 判定 | 处理 |
  |---|---|
  | 整句是目标语言（`Pure(target)`） | **原样发出，不调翻译**（原文就是译文；数字校验/串音/确认窗/朗读照旧；不再报“语种设反”`lang_mismatch`） |
  | 我的语言 / 中英混说（含“目标语言为主夹了几个我的语言词”） | 照常翻译（LLM 处理混说） |
  | 明确是其它语言（`Other`：日/韩…，只可能来自标签） | 照常翻译（既不是我的语言也不是目标语言；不适用 `lang.uncertain`，因为不是“判不准”） |
  | 判不准 | 按 `lang.uncertain`：`ask`（默认）= 照常翻译 + 一次轻提示 `lang_hint`（30 s 冷却）；`keep_source` = 原样发出；`drop` = 丢弃本句（识别后、上屏原文之前丢，一条“没听清”横幅回 Idle） |
  `drop` 只对**话筒句**生效：键入发言是用户明确打的字不丢（按照常翻译）；连续监听（live）句已在途、不能丢，退化为 `ask`。“判不准 → 待选＋5 秒暂扣再按原声送出”（N-752）仍未做：`ask` 目前是“翻译 + 提示”，不暂扣。
- **旁听链路**（`mine`=译文语言，`peer`=原文语言）：开启时用同一判定器给每句定语种（替代文字系兜底，供 `lang_hint`）；**这句已是我的语言（对方夹了中文）→ 不调翻译，原文作译文定稿**（字幕两行相同，前端可选择隐藏重复行，见 backlog）；`keep_source` 的判不准句同样原样；`drop` 对旁听**按 `ask`**（丢对方的话风险太大）。
- **没开逐句判语种但引擎是 auto**（`lang.peer` 不是 SenseVoice 支持的固定语种，或多语言会议不固定）：标签仍可当这一句的语种，只用于 `lang_hint`，不改变方向（方向仍由 `lang.mine`/`lang.peer` 决定）。
- **增量识别**（§2f）下的整句标签：取**样本最多且带标签**的那一段（一句话里最长段最能代表整句语种），各段不一致时不投票、不混判。
- 关闭（默认）时一切沿用旧行为：方向由 `lang.mine/peer` 决定，`classify_sentence` 只用于“语种设反”告警（N-200）。
- 测试：`ptt-langid` 单测（标签解析/优先级/混说/占位/不支持语种、纯句/混说/过短）；`lang_dir` 表驱动（含 `Other` 与标签决定性）；发言 actor（`speak/tests/lang_sentence.rs`）、旁听 actor（`listen/tests/lang_stream.rs`）、组合根装配 `apps/desktop/src-tauri/tests/e2e_wiring_lang_incremental.rs`（真实 `compose()`：英文句不打翻译接口、关闭时照旧强制确认）；模型能力位 `listen/engines.rs` 单测。

## 2f. 发言增量识别（`speak.incremental_asr`，2026-11-06；代码 `crates/audio/src/pause_split.rs`、`speak/incremental.rs`、`speak/mod.rs`）
**动机**：发言按住期间只攒音频，松键后才整段识别，等待随按住时长线性增长（RTF≈0.06：15 s≈0.9 s，26 s≈1.6 s）。
- **开关**：`speak.incremental_asr` = `auto`｜`on`｜`off`，默认 `auto`：**A/B 档开、C 档关**（C 档 8GB/省内存共享下后台识别会与旁听抢 CPU/排队，收益被抵消；同草稿通道口径），也**不在省内存共享识别器时自动开**。`on`/`off` 直接取。档位来自运行时调参 `Tune::incremental_asr`（`composition/root.rs::tune_of`），`SpeakPipeline::retune` 在调参绑定后重推配置。
- **切点**（`PauseSplitter`，Silero VAD + 平滑/滞回，参数同 `listen.vad.*`）：当前段累计有声 ≥2.0 s，随后连续无声 ≥0.7 s（比旁听 `min_silence_s=0.4` 长：切在句子之间而不是词之间），在“最后有声帧后 0.3 s”处切。输出是**首尾相接的样本区间**，并起来恰好覆盖整段录音，**不丢任何样本**（对比 `Segmenter` 会抠出语音段、丢段间静音）；每段送识别前仍走 §2c 的 `PrepAsr` 裁首尾静音/补零。
- **流程**：按住期间每追加一块 PCM（仅限实际写入 `buf` 的样本）就喂切分器；每切出一段立刻后台识别（`spawn_blocking`，经同一发言识别引擎锁，串行）。松键后：把**尾段**（最后一个切点之后）送识别；等全部段回来 → 按序合并（CJK 边界直接相接，拉丁词间补空格）→ 与整句识别完全相同的后续（热词校正/上屏/翻译…）。原音频整段始终保留在 `last_pcm`。
- **回退整句识别（不降低准确率的兜底）**：任一段识别失败；某段**明显有声**（≥1 s 且峰值 ≥ 静音门限）却识别成空；VAD 不可用/出错（该次录音不再增量，已切段仍有效，尾段起点保持最近切点）。回退 = 对 `last_pcm` 整段识别一次（原行为），记日志 `latency_speak_inc_fallback{reason}`。`Retry` 一律整句。
- **精度**：只用与整句相同的离线 SenseVoice（不用流式草稿模型，后者精度更低；草稿通道仍只服务旁听字幕）。合成句评测（见下）：中文合并文本与整句识别**逐字相同**；英文增量 CER 不高于整句。
- **日志**（只数字）：`latency_speak_inc_part{utt,count,ms}`（按住期间每段）、`latency_speak_inc_tail{utt,count,ms}`（松键后尾段）、`latency_speak_inc_merged{utt,count}`、`latency_speak_inc_fallback{utt,reason}`。
- **评测**：`cargo run -p ptt-app --features sherpa --example asr_incremental_eval -- tests/fixtures/synthetic`（先运行 `bash scripts/gen-fixtures.sh`；本机 M4 Pro 24GB、SenseVoice 固定语种、2 线程，zh/en 合成句拼接、句间停顿 1.0 s）。结果（松键后等待，整段 → 增量尾段）：8.2 s 录音 487→198 ms；17 s 1001→220 ms；26 s 1575→225 ms；按住期间后台识别耗时 235/676/1140 ms（不在松键后）。
- **未做**：用草稿通道在说话中给确认窗出“识别中”文字（本机制只缩短松键后的等待，不改变“按住期间屏幕无字”）；`speak.chunked_send` 的旧语义“长按分段提前送翻译”仍不用（译文要整句才有上下文）。

## 2g. 共享识别器下发言优先（N-761；`composition/asr_hub.rs`）
省内存共享（§2d）时旁听与发言共用一个识别器、互斥串行。**排队顺序发言优先**：发言调用先登记“在等”再阻塞取锁；旁听调用**不排互斥锁队**，只在“没有发言在等”时 `try_lock`，否则让出（2 ms 轮询，最多让 20 s 防饿死）。效果：正在跑的旁听长句仍要跑完（sherpa 的 `decode` 不能中途打断），但它结束后下一个拿到识别器的一定是发言而不是更早排队的旁听句。非共享（A/B 档）两个角色各自一个实例，不受影响。

