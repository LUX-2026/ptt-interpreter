# IPC 契约·离线回放（录音重跑识别与翻译）

> 主题：离线回放命令、可用性判定、输出文件与中断恢复｜条数：1

## 离线回放（票 #135；实现见 `ipc_replay.rs`、`replay/`）

回放一场已录制的 WAV：按句重新分段，按所选模式重跑识别/翻译，结果写在原文件旁边，**从不改写原文件**。回放不启动采集、不占用实时链路；VAD 参数每次调用按 `VadConfig::default()` 现传，不改任何全局默认值。只支持 **WAV（16 kHz 单声道，16-bit PCM 或 32-bit float）**；压缩音频直接拒绝，不新增解码依赖。

| 命令 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `replay_pick_wav` | `{}` | `string \| null` | 打开系统文件框，只允许选一个 `.wav`；取消返回 `null`。只做选择，不探活、不建文件。界面用它取得用户自选的文件路径，不列举、不扫描录音。 |
| `replay_probe` | `{path:string, mode:string, transcript?:string}` | `ReplayProbeDto` | 判是否可回放。`path` = 录音 WAV，`mode` 同 `replay_start`（决定是否要求 `transcript`），`transcript` = 上次回放产出的 `.jsonl`（翻译-only 模式必填）。`enabled=false` 时 `reason` 为 `missing` / `unsupported_format` / `transcript_missing`，界面按码自己映射文案（**不读、也不下发后端文本**）。`duration_ms`/`sample_rate`/`channels` 只要 WAV 头读得出就给（缺转写时不清零）。`latest_jsonl` = 同目录里**这段录音**最新一次回放产出的 `.jsonl`（没有为 `null`），跨会话有效；`latest_jsonl_ms` 是它的修改时刻，仅作诊断、界面不显示。只读，不建任何文件 |
| `replay_start` | `{path:string, mode:string, transcript?:string}` | `ReplayRunDto` | `mode` = `translate_only` / `recognize_translate` / `everything`。`translate_only` 复用 `transcript` 里的识别文本，**不进入 ASR**；`recognize_translate` 重跑分段 + 识别 + 翻译；`everything` 额外尝试说话人标注（无可用标注器时元数据记 `diarization:"unavailable"`，句子照常产出）。同一时间只允许一次未完成的回放（`running` 或中断未结束，**任何录音**）：已有回放在跑 → `E_INTERNAL` + `detail=invalid:replay_running`；只剩中断记录没结束 → `E_INTERNAL` + `detail=invalid:replay_unfinished`（换文件先 `replay_abandon` 再 start，`replay_resume` 仍可续跑）；不可回放原因按 `replay_probe.reason` 返回 `E_INTERNAL` + `detail=invalid:<reason>`（格式与缺转写）；`mode` 非法 → `invalid:replay_mode`。返回运行 id 与两个输出路径；后台线程执行，不阻塞窗口 |
| `replay_current` | `{}` | `ReplayCurrentDto` | 入口三种字（无运行 / 运行中 / 有中断）只看这一条：`run_id`、`state`（`running` / `interrupted`）、`done`；两者都没有（含已跑完、已失败）时 `run_id`/`state` 为 `null`。运行记录只在内存，应用重启后一律 `null`，界面回普通入口态、不显示「重跑中」残留。逐句结果随后用 `replay_status` 取 |
| `replay_status` | `{run_id:string}` | `ReplayStatusDto` | 进度与逐句结果：`state` = `running` / `complete` / `interrupted` / `failed`，`done` = 已写出的句数，`lines` = 最近至多 200 句（`{index,start_ms,end_ms,raw,translated,speaker}`，仅供界面；后端不记日志）；`diarization` = `off` / `on` / `unavailable`，供界面在完成态说明「没有可用标注器」（与 `.meta.json` 同一判定）。`output_jsonl`/`output_meta` = 产物真的存在时给路径，否则 `null`（开始后探活失败、文件被移走等情形不返回指向空处的路径），界面按 `null` 不渲染。运行 id 不存在 → `not_found:replay_run` |
| `replay_cancel` | `{run_id:string}` | `()` | 请求在下一句边界停止；已写出的结果保留，元数据置 `interrupted` 并记录 `next_index`。已在终态 → 幂等成功 |
| `replay_resume` | `{run_id:string}` | `ReplayRunDto` | 从 `interrupted` 的 `next_index` 续跑：追加同一 `.jsonl`，已写出的句子不重跑识别/翻译。只在 `interrupted` 状态可用（`complete`/`running`/`failed` → `invalid:replay_state`）。**对齐输入**不在或打不开（`open` 失败；`translate_only` 是 `transcript` 的 `.jsonl`，其余模式是录音 WAV）→ `E_INTERNAL` + `detail=invalid:missing`，运行保持 `interrupted`、`failure` 仍为空、断点与两份产物都不动（文件可能只是暂时不在，如外接盘没挂上）；文件放回后可继续续跑。**对齐输入读得到但内容与开跑时不同**（开跑时在内存里记下内容摘要，续跑前重算比对；`translate_only` 比 `transcript`，其余模式比录音 WAV）→ `E_INTERNAL` + `detail=invalid:source_changed`，运行变为 `failed`、`failure=replay_source_changed`，两份产物既不追加也不删除。状态检查在这些检查之前：状态不对一律 `invalid:replay_state`。能打开但不是 WAV 的录音 → `invalid:unsupported_format`（裁定 3/4）；`translate_only` 不读录音，录音不在不挡续跑。预检查通过到 worker 打开文件之间文件又消失，同样按失败处理（窗口很窄，属固有竞态）。 |
| `replay_abandon` | `{run_id:string}` | `()` | 结束一段**中断**的回放记录、**不删**任何产物（`.jsonl`/`.meta.json` 原样留着，入口回到「从 WAV 文件重跑…」）。只收 `interrupted`（`running`/`complete`/`failed` → `invalid:replay_state`）；运行 id 不存在 → `not_found:replay_run`。删产物仍只走 `replay_discard` |
| `replay_discard` | `{run_id:string}` | `()` | 丢弃回放产物：删除该运行的 `.jsonl` 与 `.meta.json`，**不删原录音、不动原转写**。运行中拒绝（`invalid:replay_running`）；终态或已丢弃的运行幂等成功，运行 id 不存在也返回成功 |

输出约定：

- 文件名：`<原文件名>.replay-<run_id>.jsonl` 与同名 `.meta.json`，与原文件同目录；`create_new` 打开，绝不覆盖已有文件。
- `.jsonl` 每行一句：`{index,start_sample,start_ms,end_ms,forced,speaker,raw,translated}`；每行写完即 `flush`，中断后已写内容可读。
- `.meta.json` 记录 `created_at_ms`/`finished_at_ms`、`state`、`mode`、完整 VAD 参数（`sample_rate/threshold/hysteresis/smooth_frames/min_silence_s/end_grace_ms/speech_pad_s/max_speech_s/min_speech_s/force_window_s`）、语言对、上下文预算与 `next_index`。音频文本不进日志、不进诊断包。

边界：

- 保留期不参与重跑门槛：`privacy.audio_retention_hours`（默认 24，1–168）只约束 `asr_spill` 单句副本的清理，回放只读用户自己的录音，录音再旧也能回放。
- 界面要显示的「模式」取自用户在这次回放里的选择（`replay_start` 的 `mode` 入参），不是命令返回：`replay_current`/`replay_status` 都不含 `mode`，界面不读 `.meta.json` 取它，也不为展示新增字段。
- 回放使用独立的 VAD 与识别实例；并发进行中的实时会话仍用自己那份 `VadConfig`，分段结果不受回放影响（OFF-4）。
- 相同 PCM + 相同 `VadConfig` 下，回放的分段边界与实时链路逐样本一致（OFF-3）。
- 回放只在本地解码与推理；`translate_only` 只发文字，识别与翻译路径与实时链路共用既有实现。
