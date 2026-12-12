# 音频管线与背压规则 v1（开发直接照做；键名见 config.schema.json 的 `audio.*`、`pipeline.*`、`listen.*`）·实测补充与说话链路增补

> 主题：实测补充与说话链路增补｜条数：4

## 12. 系统音频采集实现决策（已实测）
**决定：方案 B**——在 `platform-macos` 用 `objc2-core-audio` 自写 process tap（`CATapDescription` 进程列表=[本进程] + `exclusive=true` 表示排除，私有聚合设备，`AudioDeviceCreateIOProcID` 取数）。cpal 0.18.2 虽自带 loopback，但进程列表为空（录全部、不排除自己），故不用；cpal 仅用于普通输入/输出。
- **已验证（原型实测）**：本进程播 440Hz + afplay 播 1kHz，tap 录到 1kHz=0.244、440Hz=0.00003；对照组（不排除）440Hz=0.010。排除自播有效。
- **未验证**：拔插耳机/切换输出后重建聚合设备；权限弹窗外观；Intel 机；本进程尚未注册 CoreAudio 时取进程对象 ID 的行为（原型是先开了输出流）。
- 回退：150ms 冷却 + 文本相似度（§5）；备选 ScreenCaptureKit。

## 实测补充
x-asr 流式在句尾取最终结果前须补至少 0.5 秒静音，否则可能丢最后一两个字。SenseVoice 输出无标点、英文全大写，需 ct-transformer 补标点。rubato 48k→16k 实测 1kHz 正弦输出 999Hz，正常。

## 实测补充（M4 Pro，合成语音）
- 流式 x-asr vs SenseVoice（合成 6 句，错误率 clean/20/10/5dB）：zh CER SenseVoice 1.3/1.3/3.4/8.5%，x-asr 加 0.5s 尾静音 1.2/3.6/3.6/3.6%、不加 10.9/13.2/10.9/9.6%；en WER SenseVoice 25.9/30.0/40.5/61.6%，x-asr 加尾静音 14.6/10.9/33.1/65.0%。结论：**x-asr 必须补 ≥0.5s 尾静音**；英文草稿/终稿 x-asr 不劣于 SenseVoice，5dB 以下两者都差。样本仅 6 句合成音。复现：`EVAL_WORK=.cache/eval-work python scripts/py/eval_asr_stream.py`。


## 13. 说话链路增补
- **发言流式 ASR 与串音检测**：按住期间同时跑流式草稿，供确认面板提前显示与 `speak_progress`；若识别文本与最近 5s 对方（listen）文本相似度高，判为串音（对方声音进了麦），转强制确认。实现 `ptt_core::ptt_ux::crosstalk`：对方文本只留内存里最近 5s（≤16 条、单条 ≤300 字符，`Debug` 不输出内容）；比较前去标点/空白/大小写；相似度 = 归一化编辑相似度，较短串（≥6 字符）完整出现在较长串里（只拾到半句）记 1.0；≥0.6 命中（与上文 §5 回灌阈值同为**初值，待语料扫参**）；短于 4 字符不参与。命中走强制确认出口并提示戴耳机（`E_DEVICE_SAME` 横幅）。
- **前导与静噪**：合成输出前插入 `audio.lead_in_ms`(200) 前导，避免会议软件吞首字；虚拟麦常开静噪底 `audio.gate_floor_dbfs`(-80)，避免会议软件噪声门反复开合。实现 `ptt_core::ptt_ux::squelch`：输出流常开时空闲块写 -80dBFS（RMS）确定性白噪（`idle_block`）；**每句前导不是静音而是舒适噪声**（`COMFORT_DBFS=-70`，自拟初值，待 Zoom/Teams/Meet 实测首字不丢后回填），语音本体前 50ms 线性淡入（`FADE_IN_MS`）；总长 = `lead_in_ms` + 语音。`speak/audio.rs::render_for_sink` 已用它渲染。空闲常开写线程需真机验证（待真机验收）。
  - **空闲底噪写线程落地**：`speak/passthrough/idle_floor.rs`。线程按单调时钟的 **20ms 到期表**（`TICK_MS`，`FloorPacer`）唤醒，而不是写完再 sleep 20ms：**仅当**直通状态为 `Passing`/`Translating`（即 `PassController::wants_mic()`：直通开、未静音、未全停、未被 live/演练/风险暂停、有麦克风与虚拟麦）**且**最近 `GAP_MS`（30ms）内没有真实样本写入虚拟麦时，向**虚拟麦写入端**写一个 20ms 的 `squelch::idle_block`（−80 dBFS，24kHz 单声道）。进入空闲时先**预填一块**缓冲（`primed`，首步可写两块，`BLOCK_MS` = `TICK_MS`）；一次唤醒最多写 `CATCHUP_MAX_BLOCKS`（4）块（含预填）追赶抖动用尽的预算，当前到期 tick 不跳过、留到下一次；落后 ≥ 4×20ms（系统睡眠等）时从当前时刻重置排程并重新预填，避免环没有缓冲地空转。直通关闭/静音/全停/未开麦时线程不写（`running()=false`）。底噪**绕过** `MeteredSink`（不污染 `out_dbfs`，也不算"真实样本"），与真实写入共用同一个 `PcmSink`（写入端自身串行）。打不开写入端（无驱动/设备丢失）退避 2 秒、不刷日志。**真机项**（对端录音仅有底噪、直通延迟不变、`vmic_watch` 不受影响）待真机验收
  - **写端统计 `vmic_stats`**：`ptt_platform::VirtualMicWriter::stats() -> Option<WriterStats{callbacks, underruns, cb_age_ms, rate_hz, channels}>`（缺省 `None`；macOS `VmicWriter::render` 回调里累计：每次回调 +1；从环里取到的样本不足整帧 = 欠载 +1；`cb_age_ms` = 距最近一次回调的毫秒，从未回调 = `None`）。`PcmSink::vmic_stats()` 汇总为 `VmicStats{running, cb_age_ms, callbacks, underruns, dropped, is_alive, rate_hz, channels}`：`running` = 底噪写线程在跑；`dropped` = `push_pcm24k`/`flush` 返回的累计丢弃样本；`is_alive` = 写入端已打开且 `check_alive()` 通过。**仅数值，不含音频；不读回、不新增任何输入流**。**「已送出」不得由写端统计冒充**：`callbacks`/`underruns`/`is_alive` 只证明「写入端在跑」，不证明「虚拟麦有人在读、会议软件已收到」；界面/测试音结论不得用这些统计判定「已送出」。没有真实读回通路时，只能如实说「已写进同传箱麦克风」，不得说「已送出/会议已收到」。`underruns` 在底噪线程未运行时会因"没人写"而持续增长，所以**只有 `running=true` 时的增量才有判据意义**（据此把 `running=false` 判为 `unavailable`）。写端判据常量（回调间隔 500 ms、观察窗 1.5 秒、增量>0）为**占位值，需真机标定**。
- **停顿与语速**：逗号/句号/段落停顿 `audio.pause_ms.{comma,period,para}`；译文语速上限 `speak.max_rate`(1.15)。
- **数字归一化**：`audio.normalize_numbers` 把数字/金额/日期转为朗读友好写法后再合成；确认面板高亮这些片段。实现 `ptt_tts::numeric_norm::normalize(text, ReadingStyle)`：风格取自 `languages.json` 的 `number_style`（`cjk`→一千二百/二零二四年/百分之五十/一百二十万美元；`western`→one thousand two hundred/twenty twenty-four/fifty percent/one million two hundred thousand dollars/third），**只改朗读文本，字幕与确认面板仍显示原译文**；紧跟字母的数字（`Q3`、`GPT-4`、`H264`）原样保留；多于 15 位或前导零逐位读；`555-1234` 类号码逐位读、`3-5` 读作范围。西方年份只在有线索（in/since/by/from/月份名/“5, 2024”）时按年份读，否则按数量读。**单位换算只提示**（`unit_hints`：英制↔公制、℉↔℃，界面自行本地化文案），绝不写进朗读文本。**补充**：同一 `normalize` 内按序识别 URL/邮箱→「链接/邮箱」（西文 link/email，不逐字朗读）；全大写常见缩写按中文读法展开（AI→人工智能、API→接口、GDP→国内生产总值）；单位符号按读法给出（kg/km/cm/mm/mg/ml/℃/°C/km/h → 千克/公里/厘米/毫米/毫克/毫升/摄氏度/公里每小时；西文 kilograms 等），**只读音、不换算**；中文读法下词表外英文词逐字母拼读（`Kubernetes`→`K U B E R N E T E S`），常用词与型号/代码（Q3、GPT-4、H264、v1.2.3）保留；全角/半角数字、全角 `％`、全角小数点与逗号等价。规范化保持幂等，规则与折衷见 `numeric_norm/lexicon.rs`。翻译 prompt 注入今日日期（`PromptOptions.today`，由组装层按本机时区经 `ptt_core::ptt_ux::today::civil_date` 生成，只用于理解相对日期，译文仍保持相对说法）与大数换算（原文含 ≥1 万的数时追加“35,000 = 3.5万 = 35 thousand”对照，≤4 条，`numcheck::big_number_hints`）；译后 `numcheck::check_numbers` 不一致 → 强制确认并以 `missing/extra` 数值高亮。
- **重播缓存**：内存保留最近 `audio.replay_cache_n`(5) 句译音 PCM，会话结束清除，供 `replay_last` / `tts_replay`。
- **输出闸门**：合成与撤回窗口并行，窗口内闸门关，`UndoExpired` 开闸；`panic_stop` 立即关闸并淡出。窗口自 `StartTts` 同刻起计时（不是合成完成后），细则见 state-machine 附录；`panic_stop` 淡出 20ms、触发到输出归零 ≤150ms（`ptt_core::ptt_ux::panic`），之后输出锁定直至 PTT 再按。
- **虚拟麦占用**：`PlatformServices::virtual_mic_in_use()`（未验证）用于预检提示“会议软件尚未选择虚拟麦”。macOS 上读 `kAudioDevicePropertyDeviceIsRunningSomewhere`，探针内部用本进程写入标记（`self_streaming`）排除自占用：**只表示设备上有 IO 在运行，不能指出是哪个进程**（录音软件、本进程自己的输出流都会使其为真），所以界面只说“在被读”，不说“会议软件已选择”；本进程正在写入时直接返回 false，不判占用；这个 false 与“确实没人在读”同形，所以该接口只服务会前预检提示，会话进行中不要据此下“没人在读”的结论。“暂时没人读”持续 10s（自拟初值）才提示。实现 `ptt_core::ptt_ux::vmic_watch`（边沿触发、`Unsupported`/出错不提示）。

