# IPC 契约·测试钩子（e2e-hooks，非公开 IPC）

> 主题：端到端自动测试用的钩子 H1–H4、H6、H7、H9（事件落盘、动作注入、wav 麦克风源、桩翻译、自动自测抑制、朗读输出指定、权限状态覆盖）的特性门、启用条件、文件格式与隐私约束；不是 Tauri 命令/事件，不进 `bindings.ts`｜条数：1
> 来源：e2e 自动化计划。实现 `apps/desktop/src-tauri/src/e2e_hooks/`；用法与架构见 tests/e2e/README.md。

## 测试钩子（e2e-hooks）

**性质**：测试专用后门，**不是公开 IPC**——没有新增任何 Tauri 命令或前端事件，不改 capability。唯一例外是 H6：它把 `PTT_E2E_NO_SELFTEST` 经既有 `get_platform_caps` 的 `e2e_no_selftest` 字段下发给前端（发布构建恒为 `false`，前端只据此跳过首页 `if_stale` 自测），因此 `bindings.ts` 会随该字段重新生成；用户界面不可见。

**特性门（两层，缺一不启用）**
1. **编译期**：Cargo 特性 `e2e-hooks`（默认关）。缺省构建里 `e2e_hooks` 模块只剩空函数（`inert`），二进制中不出现任何 `PTT_E2E_*` 字符串；发布流程由 `scripts/check-e2e-hooks-absent.sh` 断言（`build-dmg.sh` 构建后自动执行，`scripts/check.sh` 有用例）。只有 `scripts/e2e-setup.sh` 构建的测试 app（独立 bundle id `com.local.tongchuanxiang.e2e`）带该特性。
2. **运行期**：环境变量 `PTT_E2E=1` 为总闸；再按各钩子的变量启用。任一变量缺失，对应钩子惰性（不读不写）。

**路径约束**：`PTT_E2E_SINK` / `PTT_E2E_CTRL` 必须是绝对路径、不含 `..`，且位于系统临时目录之下或某个 `.cache/e2e/` 目录之下（`e2e_hooks::path_allowed`，有单测）；不满足 → 钩子关闭并记一条不含路径内容的 warn。落盘文件权限 0600（`ptt_platform::fs_perm::create_private_file`）。

| 钩子 | 环境变量 | 行为 |
|---|---|---|
| H1 事件落盘 | `PTT_E2E_SINK=<路径>` | 在 `UiOut::emit`（所有 UI 事件的唯一出口）处，把选定事件写成 NDJSON，每行 `{"t_ms":<进程内单调毫秒>,"event":<事件名>,"data":<整个 IPC 事件信封>}`。清单：`subtitle_draft`、`subtitle_final`、`subtitle_patch`、`confirm_request`、`confirm_backtranslation`、`pipeline_stage`、`mic_ready`、`mic_voiced`、`mute_state`、`speak_mode_state`、`playback`、`playback_backlog`、`backlog_level`、`passthrough_state`、`perm_changed`、`tts_skipped`、`hotkey_busy`、`lang_hint`、`listen_health`、`tray_state`、`sys_stats`、`selftest_progress`、`selftest_done`、`selftest_fix`、`link_state`、`degraded`、`link_recovered`；电平/下载进度等高频或无关事件不落盘。`listen_health`（M1/M2 断言“没声音=等待，不是故障”）与 `backlog_level`（M2-b 断言快速连说朗读不堆积）是低频事件；`selftest_*`（自测链路，低频）；`link_state` / `degraded` / `link_recovered`（e2e L4 C1/C2 的云端方案标识、降级与恢复，低频、只含代号/相位）。另写自有行：`e2e_ready`（**进程/控制通道就绪**，此时模型可能仍在装载、采集尚未打开）、`listen_ready`（**旁听链路就绪**：采集已开、VAD/识别/草稿引擎已装载、分段器已装好；载荷 `{pid,asr,draft}`；用例必须等它再开始播放。云端方案下本地引擎被推迟，`asr/draft` 为 `false`，该事件仍表示采集已开）、`e2e_ack`（每条动作的结果）、`e2e_stub_translate`（桩翻译命中情况）、`e2e_error`。 |
| H2 动作注入 | `PTT_E2E_CTRL=<路径>` | app 每 25 ms 轮询该文件新增的完整行；每行一条 JSON `{"id":<整数>,"kind":<动作>,...}`，处理后向 H1 写 `e2e_ack{id,kind,ok,error,data}`（`data` 仅探测类动作有，缺省不写）。动作走与热键/按钮同一条内部入口（`speak::commands`、`ipc_selftest::start_inner`、确认窗 DOM），**不替代** OS 热键分发。`kind`：`hold_down`（`speak_press`）、`hold_up`（`speak_release`）、`confirm_send`、`discard`（`confirm_discard`）、`speak_cancel`、`panic`、`mic_feed{path}`（把 wav 排进 H3 的麦克风队列）、`set_mic{name,uid}`（切换麦克风，走与 `set_config` 同一条落盘 + `after_change` 路径：`name`/`uid` 缺省为空串＝系统默认；配置校验或热键预检失败 → `ok:false` 与 `error`，配置不变；成功后广播 `config://changed` 并重建设备策略，采集中随之重建采集）、`selftest_start`（手动自测，返回 `SelftestStartResult`）、`window_open{label}`（返回 `{open}`；label 缺省 `confirm`）、`confirm_pin{on}`（在确认窗里 DOM 点击 `confirm-pin` 开关，与用户点击同一条前端路径；`on` 缺省只读，返回 `{pinned,open}`）、`confirm_key{key}`（向确认窗派发 `focus` + `keydown`，走窗内 Enter/Esc 处理同一路径；真实 CGEvent 仍属 `--real-input` 范围）、`perm_state{perm}`（读被测 app 对某项系统权限的当前状态，返回 `{state}`；`perm` ∈ `microphone|system_audio|input_monitoring|accessibility`，缺省 `microphone`；与设置页 `perms_check` 同一实现，不弹框、不探测）、`listen_state`（返回结构化「在听态」：`{phase,tray_listen,health,meeting_active,room_leg}`，分别来自 `Snapshot.state.listen` 链路相位、`tray_state.listen` 用户意图、`tray_state.health` 旁听健康；用于断言“是否真的在听”，不靠界面文案）、`quick_run{action,arg}`（走与按钮/菜单同一条 `AppState::quick_run` 入口，返回 `QuickResult`；与 `ipc::quick_run` 同一出口——执行后广播 `applied` 事件并刷新托盘，动作名放 `action`（信封的 `id` 是消息 id），例如 `action:"cmd.listen.pause_toggle"` 开始/暂停旁听）。未知 `kind` → `ok:false`。 |
| H3 麦克风 wav | `PTT_E2E_MIC_WAV=<wav 路径 \| silence>` | 在 `platform::services()`（平台工厂，唯一允许平台条件编译处）出厂后把 `PlatformServices.mic` 换成 wav 源：`start` 起线程按真实时钟每 20 ms 送一帧（单声道 f32，源 wav 的采样率）；队列空时送静音帧；`silence` 表示无初始内容（由 `mic_feed` 喂）；路径则每次**第一个** `start` 排入该文件。`start`/`stop` 按**消费者计数**配对（真实 CoreAudio 允许多个消费者并存）：已有消费者时 `start` 复用同一送帧线程、`stop` 不排队列；归零才停线程、清队列。**不设该变量时保持真实 CoreAudio 麦克风**（M3-mic 以 `devices.mic_uid=BlackHole16ch_UID` 选设备 + 向该设备播放 wav 覆盖真实采集回路）。 |
| H4 桩翻译 | `PTT_E2E_TRANSLATE_MAP=<json 路径>` | 在 `SwappableTranslator::translate` 处优先于真实后端：`{"map":{"源文":"译文"},"default":"译文","delay_ms":0,"fail":null}`。源文按 `e2e_hooks::normalize`（去空白/标点、小写）后匹配：先**精确**命中；否则取归一后 **CER（编辑距离 / 较长长度）≤ 0.5** 且距离最小的一条为**模糊**命中（实测 en_0 偏差 0.235，复测真机漂移最高归一 CER 0.306 / 词级 0.4444，0.3 无余量会让 M2-a 约 1/5 落 `default`；跨句最近 0.63，0.5 仍留 0.13 余量）；仍未命中用 `default`；两者都无 → 返回 `TrKind::Bad`（显式报错，不静默放过）。`e2e_stub_translate.matched` ∈ `exact|fuzzy|default|miss`。`delay_ms` 注入延迟；`fail` ∈ `timeout|net|server|bad` 注入故障。零网络、零 Key。 |
| H6 自动自测抑制 | `PTT_E2E_NO_SELFTEST=1` | 两路都挡：① `selftest/trigger.rs::AppHost::start` 直接拒绝**后端自动**触发（启动/设备变化/唤醒）；② `get_platform_caps` 返回 `e2e_no_selftest=true`，前端据此**跳过首页/会前准备卡的 `if_stale` 自动自测**（`MainWindow.svelte` 挂载时直接 `selftest_start{trigger:'manual'}`，不经过后端自动闸门）。明确的手动入口（诊断卡“重新自测”、向导、`?selftest=run`、H2 `selftest_start`）不受影响。原因：自动自测会探测麦克风、往虚拟麦写自测音、跑翻译往返，与用例的录回和播放时序抢资源（实测同一 R2 用例的 `tts_underrun` 在 0～5 之间抖动）；自测另有独立用例覆盖。e2e L3 公共驱动在用例结束（`AppDriver.__exit__`）断言**未出现任何 `selftest_*` 事件**（S1 显式豁免）。 |
| H7 朗读输出指定 | `PTT_E2E_TTS_OUT=<输出设备名>` | 把旁听朗读的实际播放目标强制指定为该名字的输出设备，**并绕过“耳机类 / 非虚拟”安全闸**（`pick_headphone_target` 的拒绝与 `PauseSpeakQueue`），也**允许指定虚拟麦本身**。原因：M2 要录回朗读音，而平台写入端只接受 **2 声道**输出，本机唯一可录回的 2 声道回环正是虚拟麦 BlackHole 2ch（BlackHole 16ch 是 16 声道，打不开）；产品规则又禁止普通构建把朗读送到虚拟/非耳机输出（`devices.tts_out` 禁止虚拟麦、虚拟/聚合设备判 `self_loop`、非耳机发 `E_DEVICE_SAME` 并暂停朗读），M2 因此无法自动验证。仅 `e2e-hooks` 特性 + `PTT_E2E=1` 下生效；设备名不存在时按原规则解析（不静默改成别的设备）。 |
| H9 权限状态覆盖 | `PTT_E2E_PERM_OVERRIDE=denied\|not_determined\|granted` | 在平台服务出厂时（`e2e_hooks::wrap_perms`）把 `PlatformServices.perms` 换成覆盖层，使 `PermissionManager::state`/`verify` 恒返回该固定状态；`perms_check`（走 `verify`）与界面渲染读到的 `state` 同源，因此两者一致。覆盖层**自身不触发授权请求、不改真实 TCC**；其余动作（`request`、打开系统设置、事件订阅）仍委托真实实现——用例显式调用 `request` 时仍走系统真实授权流程，**可能弹框**。**只在 `e2e-hooks` 测试构建里存在**（`inert.rs` 为空实现，发布二进制不含 `PTT_E2E_PERM_OVERRIDE`；由 `scripts/check-e2e-hooks-absent.sh` 断言）；未设 `PTT_E2E=1`、未设该变量或取值不认识时权限读取与今天逐字节一致。用途：让用例在不重置/不消耗真实系统授权的前提下进入 denied / not_determined / granted 三种界面态。覆盖的是**全部**权限读取与采集启动路径：`perms_check`/`verify`、`preflight`、`PermissionLost` 回读、向导，以及麦克风采集器 `MicCapture::start` 内部的「Denied 不开设备」判定（平台工厂把权限闭包捕获进采集器，换权限后由平台工厂 `platform.rs` 用同一构造器重建 `mic`/`room_mic`，让采集启动读到覆盖值），不只 `perms_request`；「在听态」是另一件事（`deriveListen` 只表达用户意图，无权限时 `capture.start()` 仍可能成功），用 H2 `listen_state` 的 `phase`/`health` 等结构化字段单独断言，不靠界面文案。 |

| H8 房间麦 AEC（**未实现，待真机**） | 计划变量：`PTT_E2E_ROOM_AEC=1` + `PTT_E2E_ROOM_AEC_TTS_WAV=<wav>` + `PTT_E2E_ROOM_AEC_MIC_WAV=<wav>` | **未实现（待真机）**：仓库没有读取这些变量的代码，也没有自动化用例；`tests/e2e/thresholds.toml` 不再登记 `[aec.*]`（不留无人消费的数字）。原因：该钩子要证伪的是真 VPIO/真设备上的回声路径，CI 假层跑通不能代表 AEC 正确。真机回答下面两个问题后，再按下表落地钩子与判据；真机验收在发布前的真机走查中跟踪（含下面两问）。 |

**H8 待真机的问题**：① 纯输入设备上用 `kAudioOutputUnitProperty_CurrentDevice` 指定设备后，VPIO 能否 `AudioUnitStart`（没有可用输出侧时启动是否失败）；② 参考信号灌入输出元素后，VPIO 会不会把参考二次播放到扬声器（若会，参考抽头会变成自激）。

**H8 待真机的判据**（当前无实现、无消费者，只作真机验收口径）：

| 指标 | 计划判据 | 状态 |
|---|---|---|
| 参考回声衰减 | ≥12 dB | 待真机，当前无消费者 |
| 对方语音保留度 | ≥0.9 | 待真机，当前无消费者 |
| 房间 CER | 不劣于 AEC-off 基线 | 待真机，当前无消费者 |

H5（窗口几何 `e2e_windows`）属 P2，本版未实现；H6/H7/H8 是后续新增，编号不复用 H5。

**引擎打点（日志而非事件）**：`PTT_E2E=1` 时，每次真正合成前记一条 `stage="tts_engine"` 日志，字段只有 `lang`（`zh`/`en`/…）与 `engine`（解析后的槽来源：`melo`/`vctk`/`kokoro`/`system`，全部不可用记 `none`）。`lang`/`engine` 已在 `logging.rs` 字段白名单内；两者都不含识别/翻译文本。e2e 报告在每个 L3 场景块写 `tts.engine.zh` / `tts.engine.en`（`auto` 已解析成具体引擎；同场景中途换源记为 `a,b`），用例据此断言默认槽实际生效（中文=melo、英文=vctk）。声音试听（`voice_preview`）不走该打点。

**滞后两轴**：`backlog_level` 里的 `lag_tts_s` 与 `lag_sub_s` 是两条不能合并的口径——前者是朗读队列前端排队时长（用户耳朵），后者是“说完 → 字幕定稿”的端到端时长（用户眼睛，含 ASR 与翻译两个阶段；`dst` 已有值的已定稿句不计）。e2e 报告分别写 `max_lag_tts_s` / `max_lag_sub_s`，并同时写 `max_q_s` / `max_q_t`；M2-b 分轴断言（朗读 2.0s、字幕 6.0s，后者对齐产品 L3 自愈线），任一条超限都 FAIL 并打印实测秒数。不得再用单一“滞后”合并判定，也不得因偶发高负载放宽任一轴。

**隐私（铁律）**：识别/翻译文本**只进** H1 的落盘文件（及 H4 的 `e2e_stub_translate` 行），**不进 tracing**，`logging.rs` 字段白名单不动；诊断包采集清单不包含该文件（路径在 `.cache/e2e/` 或临时目录，不在应用数据/日志目录）。报告默认只回显相似度与长度，不回显全文。

**度量口径**：断续判定与 `loopback_analysis.rs`（`spec/audio-pipeline` §16）同口径（100 ms 窗、−50 dBFS、缺口 >150 ms）；Python 度量库 `tests/e2e/ptt_e2e/metrics.py` 与之对拍（`tests/e2e/fixtures/parity.json` + `apps/desktop/src-tauri/tests/e2e_metrics_parity.rs`）。R2 用差分法：同一句译文由本地 TTS 离线合成成基线 wav，录回与基线比较，判定量是“录回 − 基线”。
