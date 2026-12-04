# IPC 契约·向导增强命令、自动选择与覆盖命令·自动选择覆盖与地基就绪派生

> 主题：自动选择覆盖与地基就绪派生｜条数：2｜最后整理：2026-11-28

## 自动选择与覆盖命令（P3 补；实现在 `ipc_auto.rs`；前端 `settings/perf/AutoPage.svelte`）

三个命令都是白话错误（`rejected:<标签>`，不带错误码），日志只写计数/档位/来源，不含文本与密钥。

- `capability_report() -> {tier?: "A"|"B"|"C", tier_source: "auto"|"override"|"unknown", reasons: string[], measured: bool, perf_defaults?: {diarization: "high"|"mid"|"low"|"off", draft_asr, context_turns}, chip: "apple_silicon"|"intel", mem_gb: number, os?: string, headroom_gb?: number, rerun_reason?: "never"|"expired"|"hardware_changed"|"incomplete", measured_age_days?: number, translate_response?: "fast"|"normal"|"slow", translate_first_token_ms?: number}`：**覆盖优先于自动**——`perf.tier_override` 为 A/B/C 时 `tier_source=override`（Intel 上手动 A 夹到 B）；否则**有可用基准缓存**（`state.json benchmark`，见 G24）时取 `classify` 真实判档（`auto`，原因为白话句、不含“还没做真实自检”），没有就取 `hardware_check` 的预计档位；系统 <15.0 或读不到硬件 → `tier` 空、`unknown`。**`measured=true` ⇔ 有可用缓存**（完整或部分；硬件没变且 ≤30 天）；过期/硬件变了/从没测过 → `false`（此时 `tier` 回到预计档位）。`rerun_reason`：`never`（没记录）/`expired`（>30 天）/`hardware_changed`/`incomplete`（缓存里有不可测项，按最差值判档，补齐模型后应重跑）；`null` = 不需要重跑。`chip`/`mem_gb`（1 位小数）/`os` 恒给（读得到时）；`headroom_gb` = 基准结束时仍可用内存（GB，仅 `measured` 时有，供设置·翻译 A2.3 的 16GB 三色条；三色阈值待真机校准）。`measured_age_days` = 缓存距今整天数。`perf_defaults` 为该档推荐值，实测后按档位表。**识别相关与克隆/合成相关分开判**：实测后 `perf_defaults.draft_asr`（草稿字幕）只看 `ptt_capability::recognition_ok`——内存 ≥ `mem_min_gb`、并发压力 CPU 峰值 ≤ `cpu_bad`、识别 RTF ≤ `asr_rtf_bad`（识别项没测到按最差 = 关）——**合成相关项不参与**，因此"没装克隆 + 识别优秀"的机器整机档位是 C 但草稿字幕**开**；`diarization`/`context_turns` 仍按整机档位。手动覆盖档位（`tier_source=override`）时 `draft_asr` 跟覆盖档位的档位表。本命令**只读**（不跑基准、不写文件）。档位其余部分按需计算（硬件读一次缓存）。同一计算也供 `get_snapshot.tier`、`models_status` 的档位过滤与恢复推荐使用：**有可用缓存取实测档位，无缓存才取硬件预计档位**（`ipc_auto::detected_tier/effective_tier(cfg, 缓存)`）。**翻译接口响应（N-1119）**：`translate_response` = 本进程最近一次成功“测试连接”的首 token 分档——`fast` < 800 ms（对齐既有 `perf_warning{kind:"llm_slow"}` 的 800 ms 门槛）、`normal` 800–2000 ms、`slow` > 2000 ms；`translate_first_token_ms` 为该次实测毫秒数（单次实测，口径见 02 增补）。没有成功实测、或最近一次测试失败 → 两字段省略（`null`），**不报假值**。阈值为**初值，待真机实测回填**（800 ms 沿用 `llm_slow`；2000 ms 为“字幕已能感到停顿”的经验初值，发言链路首 token 硬超时为 5 s）。
- `audio_devices_list() -> {inputs[], outputs[], auto_selected_output?, rejected: [{id, name, reason}], self_monitor: {allowed, reason?}}`：设备项 `AudioDeviceDto{id, uid, name, is_virtual:bool}`（**D14，2026-11-11 裁定**）：`is_virtual` 由平台层按 UID/驱动白名单判定（BlackHole、聚合/虚拟声卡、名字像虚拟声卡者），**不写死具体显示名**；`name` 是运行时从系统读到的设备名，默认设备名/“同传箱麦克风”等文案由前端按 `is_virtual` + 角色映射，后端不硬编码展示名。`rejected` 项同形。`outputs` = 可当“自己耳机”的输出（**含双工设备**：有输出流的设备即为输出设备，与它是否同时有输入流无关；BlackHole、蓝牙耳机、USB 声卡这类双工设备同时出现在 `inputs` 与 `outputs`）；`rejected` = 被安全闸拒绝的输出（虚拟麦本身 / 虚拟或聚合设备 / 名字像虚拟声卡）及白话原因；`auto_selected_output` = **未指定 `devices.tts_out` 时**系统默认输出经 `pick_headphone_target` 判定的设备（被拒或无默认输出时为空，供“跟随系统”提示，不代表已指定偏好时的实际落点）。实际打开设备时若 `devices.tts_out_uid`/`devices.tts_out` 已指定，按 UID 优先、名称回落选中该设备；指定设备不可用时**暂停朗读并提示、不自动切到系统默认输出**（WD-3，2026-11-11），记 `source=tts_out` 日志。判定与实际打开设备共用 `pick_headphone_target` / `headphone_reject_reason`。**`self_monitor`（N-1166）**：自听守卫——按实际播放目标（偏好优先，否则系统默认）算 `allowed`；不是耳机类时 `allowed=false` 且 `reason=output_speaker|output_unavailable`，设置页据此置灰 `speak.self_monitor` 开关并写原因。读不到设备清单 → `rejected:devices_unavailable`。**`warnings?`（票 71）**：可读到的反常识设备组合，元素 `DeviceWarningDto{code, action}`；`code` 目前为 `system_output_is_virtual`（系统默认输出是虚拟/聚合设备，含同传箱麦克风）或 `system_input_is_virtual`（系统默认输入是虚拟/聚合设备）；`action` 为前端认识的动作串：输出问题为 `open_settings:sound_output`（声音 → 输出），输入问题为 `open_settings:sound_input`（声音 → 输入）。**只在默认设备能解析、且设备类型明确是虚拟/聚合时给出**；读不到清单/默认设备/类型判不准时不返回该项（宁可不提示，不可误报）。会议软件自身选了哪个设备**读不到**，不由本命令假装判断。
- `translate_route_status() -> {configured: bool, backend?: string, primary?: string, fallback?: string, on_fallback: bool, reason?: "failures"|"breaker_open"|"offline"|"recovered", switched_from?: string, switched_to?: string, switched_at_ms?: number}`（N-360 A1d）：读翻译任务**此刻实际使用**的路由（`LlmRouter::route_snapshot`），不是配置期望值；`configured=false` 表示路由器还没按当前配置构建成功，其余字段省略。`on_fallback=true` 时设置页显示实际后端、最近一次回落原因与 [切回主服务]。**只读**：不触发切换、不联网、不含文本与密钥。
- `translate_route_reset() -> {switched_back: u32}`：清除翻译路由全部熔断与失败计数，并把仍在备用后端的任务立即切回主后端（不等驻留时间与探测；发 `llm_status` 的 `switched` 事件）。`switched_back=0` 表示本来就在主后端。翻译未配置好 → `rejected:translate_unconfigured`。

> 补充（流程审计 P2-5，2026-11-06）：`onboarding.done=true` = 必需部分已就绪、旁听可以起；末步“完成”在语音模型未备齐时不写、翻译未设置/自测未过时需二次确认、保存失败不关窗；done 由 false→true 时补建悬浮球。见 [17-windowless-feedback.md](17-windowless-feedback.md)。

## 地基就绪派生（G14，2026-11-11 裁定）

**唯一派生函数**：`foundation_status() -> FoundationStatus{ system_audio:FoundationItem, microphone:FoundationItem, translate:FoundationItem, models:FoundationItem, ready:bool, degraded:bool, missing:("system_audio"|"microphone"|"translate"|"models")[] }`，`FoundationItem{ok:bool, state:"ok"|"need_action"|"unknown"|"limited", reason?:string}`。**向导完成页、主窗口设备状态、快捷面板三处 UI 必须引用同一结果**（后端命令 + 同一段纯函数），不得各自从原始事实重算一套。

- **四项地基 ← 设备六项**（六项 = 麦克风 / 系统声音 / 同传箱麦克风 / 模型 / 翻译服务 / 权限；同传箱麦克风**不属四项地基**，只是完成页的已知缺口）：
  | 地基 | 由哪些设备检查派生 |
  |---|---|
  | 系统声音 | 「系统声音」设备行 与 「权限」聚合行里的 system_audio 都正常 |
  | 麦克风 | 「麦克风」设备行 与 「权限」聚合行里的 microphone 都正常 |
  | 翻译服务 | 「翻译服务」行正常（已配置且最近一次测试/翻译可用；未配置=need_action，测不通=limited） |
  | 模型 | 「模型」行正常（`delivery=required` 的模型全部 ready） |
- `ready = 四项全 ok`（= `onboarding.done` 的判据）；`degraded = !ready`。`unknown`（权限无法确认等）**不冒充通过**，计入 `missing` 但不判 `limited`；前端按 `state` 显示「无法确认 / 再试一次」（G11）。
- 完成页结论：四项全通且同传箱麦克风已装 → 「可以开会了」；四项全通但 vmic 未装 → 「还差一步 · 只差会前装麦克风」（G2）；有缺口 → `done-degraded`，**不写 `onboarding.done`**（G13）。
- 数据源复用：设备行结论来自 `run_self_check`/`health_check` 与 `models_status`；本命令只读、不联网、不写盘、不含文本。
