# 音频管线与背压规则 v1 · 可替换 TTS 合成输出、按语言分槽、降级链、语速、重采样·句级流水线与状态契约

> 主题：句级流水线与状态契约｜条数：4｜最后整理：2026-11-28

### 7.9 句级合成流水线（发言单句）

`speak.chunked_send` 默认开（2026-11-06 性能包 C）：`SpeechSynth::synth_stream` 逐块把 `TtsChunk` 推进通道，**首块就绪即让状态机进入“可出声”并开始播放/写虚拟麦，后续块在后台继续合成并接续**（整句合成完才播的路径保留给旁听朗读/live/`chunked_send=false`）。

口径：

1. 同一句共用一个重采样器（跨块滤波器历史连续，块边界无瑕疵），不重叠、不插静音，`crossfade_ms` 不适用（块是顺序拼接）。
2. 响度：**增益按滑动窗口持续更新（T-08，约 300ms 时间常数）**——每块把门限内均方值并入指数平滑窗口再按 §7.3 公式取增益（±12 dB 夹限），句首响、后半句变轻时也能拉回目标响度；峰值限幅仍按块做，块内从上一块末增益线性渐变到本块增益。
3. 前导舒适噪声与 50 ms 淡入只加在首块前。
4. 播放端欠载（下一块没到）时不写数据，等块到达再续（虚拟麦自然静音；不补噪声）。
5. 取消/撤回/紧急停声：令牌取消 → 合成线程在块间退出；播放任务立即停并走 20 ms 淡出尾；在途块丢弃。
6. 后续块合成失败（含全部引擎失败）：已播的保留，播放在已有块处正常结束并记日志 `tts_tail_failed`（不重复朗读、不出错横幅）。
7. 重播缓存与整句重播取“已渲染的全部块”，句尾为播完后才完整。首块合成耗时由 `latency_speak_synth_first_chunk` 记录。
8. **启动预热（N-1124，T1 改「按方向」）**：应用启动旁听常开（`live_started`）与记录开始（`session_started`）时，`TtsHub::warm_up` 在后台阻塞线程预加载**当前确实会用到的那一个语言方向**，不再无脑同时加载中英两槽：
   - 旁听方向（朗读取 `lang.mine`）：仅当 `listen.voice=true` 时预热；
   - 发言方向（译文语言 `lang.peer`）：模式 A（按住/轻点）在**热键按下的瞬间**预热（按键到松手有几百毫秒到数秒窗口），模式 B（`speak.mode=auto` 连续发言）在生命周期入口预热；
   - 另一槽不必需时不加载；空闲卸载（`perf.idle_unload_min`）后，下次进入相应生命周期/按键会重新预热。
   **不阻塞 UI/调用方**，把冷加载移出首次合成的「松手 → 出声」路径。预热失败只记一行 `tts_warmup_failed` 日志：**不 panic、不向用户弹错**，首次合成仍按 §7.8 降级链重试。可选 Kokoro 未下载时跳过、不报错。

### 7.10 状态、命令、事件与错误码（契约表）

**状态**（权威见 `spec/state-machine/01-states-chains.md`）：

| 链路 | 状态 | 与 TTS 的关系 |
|---|---|---|
| 发言（speak） | `Synthesizing` | 合成中；首块就绪 → `Outputting`；全部引擎失败 → `Failed` |
| 发言（speak） | `Outputting` | 播放/写虚拟麦；`playback_end` → `Idle`，`stop_playback` → `Idle` |
| 发言（speak） | `Failed` | 保留原文与译文成组，发 `E_TTS_FAIL`；可整句重发 |
| 旁听（listen） | 朗读队列 | 只影响朗读名额；失败/跳过不改变字幕与翻译状态 |

**命令**：

| 命令 | 参数 | 语义 |
|---|---|---|
| `tts_pause` / `tts_resume` | — / `{from:"latest"}` | 通用朗读闸；暂停期间到句发 `tts_skipped{paused}`；不碰采集与识别 |
| `tts_replay` | `{utt_id, chain}` | 把旁听译音重新排到耳机朗读队列；命中补读表/重播缓存 |
| `speak_preview` | `{utt_id, text?}` | 一次性试听某句译文，只播到本机耳机/系统输出，绝不写虚拟麦；`text` 非空时按前端当前编辑后的译文合成（N-1129） |
| `speak_cancel` / `stop_playback` | — | 立即停播并按 §7.6 淡出 |

**事件**：

| 事件 | 载荷 | 语义 |
|---|---|---|
| `tts_skipped` | `{utt_id, reason:"skip_latest"\|"expired"\|"paused"\|"failed"\|"crosstalk"\|"synth_failed"}` | 朗读被略过；字幕仍在，可 `tts_replay` |
| `playback_backlog` | `{depth, rate, skipped_utt_ids[]}` | 队列被裁或倍速变化 |
| `tts_paused` | `{paused:bool}` | 朗读闸状态变化（`chain:"global"`、gen=0） |
| `playback` | `{state:"start"\|"end"\|"stopped", utt_id}` | ON AIR / 试听 / 重播共用 |
| `speak_failed` | `{utt_id, code, retryable, stage:"translate"\|"synth"\|"write"}` | 发言单次路终局失败（断在翻译/合成/写入虚拟麦哪一步）；界面据 `code` 显示整句重发（`retryable=false` 时不显示重发入口） |
| `error` | `AppError` | 携带 `E_TTS_FAIL` / `E_MODEL_MISSING` 等 |

**错误码**（权威表见 `spec/errors.md`）：

| 错误码 | 含义 | 处理 |
|---|---|---|
| `E_TTS_FAIL` | 合成失败（降级链已用尽或该句失败） | 降级；发言链路进 `Failed` 可重发 |
| `E_MODEL_MISSING` | TTS 模型缺失/不完整 | 修复；已降级系统朗读 |
| `E_MODEL_HASH` | 模型校验失败 | 修复 |
| `E_DL_FAIL` | 模型下载失败（全部镜像） | 重试 / 换镜像；期间系统声兜底 |
| `E_DRIVER_NOT_LOADED` / `E_DEVICE_LOST` | 输出设备不可用 | **暂停朗读并提示，不自动切到系统默认输出**（WD-3，2026-11-11）；字幕/翻译照常；**提供「重新检测」恢复动作**（LE-1：重读设备清单并重试打开，成功即恢复朗读），也可重选输出设备或等设备恢复 |

**配置键**（权威定义与默认值见 `spec/config.schema.json`）：

| 键 | 默认 | 用途 |
|---|---|---|
| `audio.out_sample_rate` | 48000 | 输出采样率（BlackHole 以其标称值为准） |
| `audio.out_channels` | 2 | 输出声道 |
| `audio.target_dbfs` | -20 | 每句 RMS 目标 |
| `audio.peak_limit_dbfs` | -1 | 峰值上限 |
| `audio.crossfade_ms` | 10 | 流式块交叉淡化 |
| `audio.jitter_buffer_ms` | 120 | 句首预缓冲 |
| `audio.cooldown_ms` | 400 | 播放结束后回声门控冷却 |
| `pipeline.tts_queue_max` | 3 | 朗读队列上限 |
| `voice.engine` | `auto` | 全局出声来源（auto/melo/vctk/kokoro/system）；auto=按语言分槽（zh→melo、en→vctk、其它→system） |
| `voice.zh_engine` | `auto` | 中文槽来源（auto=跟随 `voice.engine`） |
| `voice.en_engine` | `auto` | 英文槽来源（auto=跟随 `voice.engine`） |
| `voice.vctk_sid` | `259` | VCTK 说话人编号（p259）；仅 vctk 槽生效 |
| `voice.zh_kokoro_voice` | `default` | 中文 Kokoro 音色 id（default→回落 `fixed_voice`→82） |
| `voice.en_kokoro_voice` | `default` | 英文 Kokoro 音色 id（default→回落 `fixed_voice`→0） |
| `voice.fixed_voice` | `default` | 旧版单标量 Kokoro 音色 id；仅 kokoro 槽、且槽键无效时作为回落 |
| `voice.speed` | 1.0 | 合成基础语速（0.7–1.5）；发言译音直接取它，旁听朗读在同一份合成音频上再乘追赶倍率 |
| `voice.catchup.enabled` | true | 启用堆积追赶 |
| `voice.catchup.max_rate` | 1.3 | 追赶倍率上限 |
| `voice.catchup.skip_to_latest` | true | 堆积时只读最新 |
| `voice.catchup.tts_expire_s` | 12 | 朗读排队作废阈值 |
| `speak.chunked_send` | true | 句级合成流水线开关 |
| `speak.self_monitor` | true | 自听监听（同时从 `devices.tts_out` 播放；仅耳机类输出可用，外放时置灰并拒绝开启） |
| `perf.idle_unload_min` | 10 | 空闲卸载本地 TTS 模型（0=不卸载） |

## 8. 语速与追赶

> 2026-11-11 用户裁定不做“语速与追赶”的独立设计条，原条目已移除（见 git 历史）。现行只剩播放倍率上限规则：

**播放倍率（2026-11-25 票 04 修订，取代 B-P1-06 / S12 / D6 的 `min(追赶, listen_speed)` 口径）**：`voice.listen_speed`
（听译文倍速上限）已删除——全仓无读者，实际倍速从来不是它。现行口径：**总播放倍率 = `voice.speed` × 追赶倍率**
（`voice.speed` 是「声音」页的合成基础语速 0.7–1.5、默认 1.0，合成时生效；追赶倍率按积压档位计算——L0→1.0，L1 起 1.1x、
每多一句 +0.1x，封顶 `voice.catchup.max_rate`，见 §7.7 与 state-machine 03，播放前对整句 PCM 做不变调时间拉伸）。
无积压时追赶倍率为 1.0，只剩用户选的基础语速；想要更慢/更快就调「声音」页的语速。

## 11. 重采样库说明

`rubato` 锁定 5.0.1。已对照官方仓库源码核实（2026-10-26）：5.x 起 `SincFixedIn` 已移除，改为 `Async::new_sinc(ratio, max_relative, &SincInterpolationParameters, chunk_size, channels, FixedAsync)`；参数结构含 `sinc_len`、`f_cutoff: Option<f32>`（默认自动）、`oversampling_factor`、`interpolation`、`window`（`WindowFunction::BlackmanHarris2` 仍在）；音频数据经 `audioadapter` 的 `Adapter/AdapterMut` 读写。旧的 `f_cutoff=0.95` 改为自动。

调用方式（已对照 docs.rs/rubato/5.0.1 核实）：`Resampler::process_into_buffer(&mut self, buffer_in: &dyn Adapter<T>, buffer_out: &mut dyn AdapterMut<T>, indexing: Option<&Indexing>) -> ResampleResult<(usize, usize)>`，返回（读入帧数，写出帧数）；实时路径用它（不分配内存），输出缓冲按 `output_frames_max()` 预分配，每次所需输入帧数用 `input_frames_next()` 获取（`FixedAsync::Input` 时固定为 chunk_size）；会话切换时调用 `reset()`；一次性处理整段（如 TTS 输出重采样）用 `process_all`。

**实现选型更新（2026-10-27，实际接入）**：生产路径用 `Fft`（`FixedSync::Input`）而非上文的 `Async::new_sinc`，理由见 §1.2；`Async` sinc 的构造参数说明保留，供将来需要可变比例（时钟漂移补偿）时使用。已验证（单测）：48k 10kHz 正弦→16k 后无 6kHz 混叠伪频（<-60dBFS）、1kHz 通带幅度误差 <0.02、流式任意分块与整段输出一致（<1e-5）、帧边界无跳变、长时间喂入输出长度精确不漂移、脉冲时间对齐（延迟已裁）。
