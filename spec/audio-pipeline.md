# 音频管线与背压规则 v1（开发直接照做；键名见 config.schema.json 的 `audio.*`、`pipeline.*`、`listen.*`）

数值为初值，M0/M1 回放测试校准后锁定；校准只改 schema 默认值，不改规则。


> **本文已切成小文件**：正文（一字未改）见下方分册一览；节标题不变。分册原文拼接与切分前逐字节相同。

<!-- AP-INDEX:BEGIN -->
**13 个分册，共 48 条（分册索引；增删分册时同步本表）**

| 分册 | 主题 | 条数 | 体积 |
|---|---|---|---|
| [01-capture-asr.md](audio-pipeline/01-capture-asr.md) | 采集、VAD、识别后处理、背压、重叠说话、说话输入 | 6 | 14.1K |
| [01a-sentence-draft.md](audio-pipeline/01a-sentence-draft.md) | 断句与草稿识别 | 3 | 8.7K |
| [01b-asr-threads.md](audio-pipeline/01b-asr-threads.md) | 识别线程、发言前处理与端点裁决 | 4 | 8.5K |
| [01c-backpressure-speak.md](audio-pipeline/01c-backpressure-speak.md) | 识别后处理、背压与说话链路 | 5 | 13.0K |
| [02-synthesis-tts.md](audio-pipeline/02-synthesis-tts.md) | 可替换 TTS 合成输出、按语言分槽、降级链、语速、重采样 | 8 | 11.2K |
| [02a-source-slots.md](audio-pipeline/02a-source-slots.md) | 出声来源、分槽与降级链 | 1 | 7.5K |
| [02b-pipeline-contract.md](audio-pipeline/02b-pipeline-contract.md) | 句级流水线与状态契约 | 4 | 10.1K |
| [03-measured-addenda.md](audio-pipeline/03-measured-addenda.md) | 实测补充与说话链路增补 | 4 | 10.3K |
| [03a-pass-through.md](audio-pipeline/03a-pass-through.md) | 原声直通 | 1 | 14.0K |
| [03b-speak-modes.md](audio-pipeline/03b-speak-modes.md) | 发言两种工作模式 | 1 | 7.0K |
| [04-closed-loop.md](audio-pipeline/04-closed-loop.md) | 闭环自测（无设备 e2e；应用内“全面自测”已于 2026-11-03 删除） | 5 | 2.7K |
| [05-lang-incremental.md](audio-pipeline/05-lang-incremental.md) | 逐句判方向（V2-15/G38）、发言增量识别、共享识别器发言优先、句首预缓冲与旁听译文流式 | 3 | 10.0K |
| [05a-trans-stream-jitter.md](audio-pipeline/05a-trans-stream-jitter.md) | 旁听译文流式、预缓冲与领先量 | 3 | 7.7K |

**节标题 → 分册**（原各节标题，代码注释与文档按标题引用）：

## 1. 采集 → 识别输入（旁听链路） → [01-capture-asr.md](audio-pipeline/01-capture-asr.md)
### 1a. 采集空闲与故障（2026-11-07 实测） → [01-capture-asr.md](audio-pipeline/01-capture-asr.md)
### 1b. 休眠唤醒（GA-5，2026-11-11 裁定） → [01-capture-asr.md](audio-pipeline/01-capture-asr.md)
### 1c. 采集恒零（GA-4 / BA-2，2026-11-11 裁定） → [01-capture-asr.md](audio-pipeline/01-capture-asr.md)
### 1d. 听源（同室收音，ADR-0023；票 A1 契约、A2 采集、A3 合流） → [01-capture-asr.md](audio-pipeline/01-capture-asr.md)
### 1e. 按应用采集系统音频（A6，2026-11-28） → [01-capture-asr.md](audio-pipeline/01-capture-asr.md)
## 2. 断句（VAD） → [01a-sentence-draft.md](audio-pipeline/01a-sentence-draft.md)
### 2a. 草稿通道（流式识别，V2 接线；v1 既有需求） → [01a-sentence-draft.md](audio-pipeline/01a-sentence-draft.md)
### 2a.1 快/慢分层与模型能力矩阵（卡 14，出处 Cicada `Recognition.swift:88-100`、Sokuji `modelManifest.ts`） → [01a-sentence-draft.md](audio-pipeline/01a-sentence-draft.md)
### 2b. 识别推理线程与预加载 → [01b-asr-threads.md](audio-pipeline/01b-asr-threads.md)
### 2c. 发言识别前处理（`speak/` 侧 `PrepAsr`，2026-11-06；旁听定稿不做） → [01b-asr-threads.md](audio-pipeline/01b-asr-threads.md)
### 2d. 8GB/C 档“省内存模式”（2026-11-06；`composition/asr_hub.rs`） → [01b-asr-threads.md](audio-pipeline/01b-asr-threads.md)
### 2g. 端点裁决分层（卡 20：本地「候选停 → 定稿」两级语义） → [01b-asr-threads.md](audio-pipeline/01b-asr-threads.md)
## 3. 识别后处理（顺序固定） → [01c-backpressure-speak.md](audio-pipeline/01c-backpressure-speak.md)
## 4. 背压与并发（听链路；`pipeline.*`） → [01c-backpressure-speak.md](audio-pipeline/01c-backpressure-speak.md)
## 5. 重叠说话与回灌 → [01c-backpressure-speak.md](audio-pipeline/01c-backpressure-speak.md)
### 5.1 排除本进程输出（GA-3，2026-11-11 架构级；必须实现） → [01c-backpressure-speak.md](audio-pipeline/01c-backpressure-speak.md)
## 6. 说话链路输入 → [01c-backpressure-speak.md](audio-pipeline/01c-backpressure-speak.md)
## 7. 合成输出（说话链路与旁听朗读） → [02-synthesis-tts.md](audio-pipeline/02-synthesis-tts.md)
### 7.1 文本归一化与分块 → [02-synthesis-tts.md](audio-pipeline/02-synthesis-tts.md)
### 7.2 采样率与声道 → [02-synthesis-tts.md](audio-pipeline/02-synthesis-tts.md)
### 7.3 响度 → [02-synthesis-tts.md](audio-pipeline/02-synthesis-tts.md)
### 7.4 分块交叉淡化 → [02-synthesis-tts.md](audio-pipeline/02-synthesis-tts.md)
### 7.5 抖动缓冲 → [02-synthesis-tts.md](audio-pipeline/02-synthesis-tts.md)
### 7.6 取消与淡出 → [02-synthesis-tts.md](audio-pipeline/02-synthesis-tts.md)
### 7.7 播放队列与堆积追赶 → [02-synthesis-tts.md](audio-pipeline/02-synthesis-tts.md)
### 7.8 出声来源、按语言分槽与降级链 → [02a-source-slots.md](audio-pipeline/02a-source-slots.md)
### 7.9 句级合成流水线（发言单句） → [02b-pipeline-contract.md](audio-pipeline/02b-pipeline-contract.md)
### 7.10 状态、命令、事件与错误码（契约表） → [02b-pipeline-contract.md](audio-pipeline/02b-pipeline-contract.md)
## 8. 语速与追赶 → [02b-pipeline-contract.md](audio-pipeline/02b-pipeline-contract.md)
## 11. 重采样库说明 → [02b-pipeline-contract.md](audio-pipeline/02b-pipeline-contract.md)
## 12. 系统音频采集实现决策（D2 已实测，见 ADR-0005） → [03-measured-addenda.md](audio-pipeline/03-measured-addenda.md)
## 实测补充（D-deps，2026-10-26） → [03-measured-addenda.md](audio-pipeline/03-measured-addenda.md)
## 实测补充（M4 Pro，合成语音） → [03-measured-addenda.md](audio-pipeline/03-measured-addenda.md)
## 13. 说话链路增补（ADR-0008，ux-meeting） → [03-measured-addenda.md](audio-pipeline/03-measured-addenda.md)
## 14. 原声直通（用户 2026-10-30 拍板；**U7 已实现（2026-11-02）**，全部数值为自拟初值，待真机标定；代码 `apps/desktop/src-tauri/src/speak/passthrough/`、装配 `composition/pass_wiring.rs`） → [03a-pass-through.md](audio-pipeline/03a-pass-through.md)
## 15. 发言两种工作模式（用户 2026-11-02 明确；**U7b 实现**；代码 `ptt_core::speak_mode`、`speak/mod.rs` 的连续模式同语种旁路/确认窗口、`composition/pass_wiring.rs`） → [03b-speak-modes.md](audio-pipeline/03b-speak-modes.md)
## 16. 闭环自测（N-230，用户 2026-11-02：“在自己的软件上得能完整测完，而不是每次开 Zoom 去测”） → [04-closed-loop.md](audio-pipeline/04-closed-loop.md)
### 16.1 判定口径（三处共用 `loopback_analysis`） → [04-closed-loop.md](audio-pipeline/04-closed-loop.md)
### 16.2 逐环诊断（出错时指出哪一环；先后顺序即信号流向） → [04-closed-loop.md](audio-pipeline/04-closed-loop.md)
### 16.3 应用内“全面自测”——**用户裁定删除（2026-11-03，理由：没有用）** → [04-closed-loop.md](audio-pipeline/04-closed-loop.md)
### 16.4 新自测（V2-8a-1，软件测自己；与 16.3 已删的"全面自测"无关） → [04-closed-loop.md](audio-pipeline/04-closed-loop.md)
## 2e. 逐句判语种与方向（V2-15 / G38，`lang.per_sentence`；代码 `crates/langid`、`speak/lang_dir.rs`、`listen/lang.rs`） → [05-lang-incremental.md](audio-pipeline/05-lang-incremental.md)
## 2f. 发言增量识别（`speak.incremental_asr`，2026-11-06；代码 `crates/audio/src/pause_split.rs`、`speak/incremental.rs`、`speak/mod.rs`） → [05-lang-incremental.md](audio-pipeline/05-lang-incremental.md)
## 2g. 共享识别器下发言优先（N-761；`composition/asr_hub.rs`） → [05-lang-incremental.md](audio-pipeline/05-lang-incremental.md)
## 2h. 旁听译文流式（N-741，`subtitle.trans_stream`，默认开） → [05a-trans-stream-jitter.md](audio-pipeline/05a-trans-stream-jitter.md)
## 2i. 句首预缓冲与欠载自适应（N-745，`audio.jitter_buffer_ms`；代码 `speak/jitter.rs`，§7.5/§7.9 的落地） → [05a-trans-stream-jitter.md](audio-pipeline/05a-trans-stream-jitter.md)
## 2j. 播放写出端领先量与底噪让路（N-863，用户真机反馈“对方听到的合成声很卡”） → [05a-trans-stream-jitter.md](audio-pipeline/05a-trans-stream-jitter.md)
<!-- AP-INDEX:END -->
