# 状态机转移表 v1·状态、speak/listen 链路、互斥、热插拔、准同传与长会话增补·listen 链路、听源与双侧降级

> 主题：listen 链路、听源与双侧降级｜条数：3｜最后整理：2026-11-28

## listen 链路
| 当前 | 事件 | 动作 | 下一状态 |
|---|---|---|---|
| Idle | listen_resume/session_start/应用启动(`listen_boot`) | 开系统音频采集（V2 G07：应用启动即常开，**不依赖会话/记录**；记录起止只登记/清除 `session_id`，**不重置链路**） | Capturing |
| Capturing | VAD 句尾 | 切片送识别（采集不中断） | Recognizing（并行，采集仍继续） |
| Capturing | 连续 5s 无系统声音帧（当前没有输出流，正常空闲） | **不是故障**：保持采集、不重建、不退避；健康报 `idle`（等待对方说话） | Capturing |
| Capturing | 采集重建/打开失败且退避用尽（`CaptureEvent::Snapshot`） | **不是终态故障**：保持采集与慢轮询，健康报 `capture_failed`（UI 文案“音频采集暂时失败，正在自动重试”），不弹 `E_DEVICE_LOST` 终态错误；恢复后由 `CaptureEvent::Recovered` 自动清除，无需用户操作（用户仍可手动“重新检测”） | Capturing |
| Recognizing | asr_ok | 说话人标注 → 翻译 | Translating |
| Translating | tr_ok | 出字幕；output 含 tts 则排队合成 | Idle(该句)/Synthesizing |
| 任意 | listen_pause | 停采集，清队列 | Idle |
| 任意 | perm_revoked | E_PERM_REVOKED，暂停 | Error→Idle |
| Idle（因 perm_revoked 停） | 系统声音授权恢复（`perm_changed{granted:true}`）/ 用户“重新检测”（listen_resume） | 重建采集（授权前建的 tap 数据全零，必须重建），**不需要退出重开应用**；用户暂停/会话结束后不再自动拉起（`perm_stopped` 标志） | Capturing |

## 听源与同室收音（ADR-0023，2026-11-27；票 A1）

**听源三态**（`spec/config.schema.json` → `link.listen.source`，默认 `system`；缺省即此值，不写迁移）：

| 值 | 采集 | 用户看到 |
|---|---|---|
| `system` | 现有系统声音 tap（上表 listen 链路不变） | 听源「系统声音」；发言照常 |
| `room` | `link.listen.room_mic` 指定的输入设备 | 听源「房间麦克风（{设备}）」；发言入口不可用并说明 |
| `both` | 系统声音 + 房间麦克风两路，按同一句去重（规则见 audio-pipeline §1d；票 A3 已接入） | 听源「系统声音＋房间麦克风」；发言入口不可用并说明 |

- **设备引用**：房间麦只认 `link.listen.room_mic`（输入设备 UID，默认 `null`，唯一引用、不做名称回落）；**不得复用**发言侧 `devices.mic_uid`。`null`/空 = 未选：room/both 下如实提示、**不回落系统默认输入**；设备拔出 / UID 失效 / 无权限同样如实报错、不自动改道（票 80 口径）。
- **互斥判定点（唯一判据）**：`StepCfg.listen_source` + `StepCfg.listen_room_mic` 经 `StepCfg::room_mic_block()` 得出拒绝原因。room/both 下**所有“开始采集”的发言请求**在状态机入口被拒，**在途句不打断**：
  - `PressStart`（hold，`Idle`/`AwaitConfirm`）、`Toggle`（toggle，`Idle`/`AwaitConfirm`）、`LiveStart`（live，`Idle`）、`OnceStart`（关闭态「仅此一次」，`Idle`/`AwaitConfirm`）→ `hotkey_busy{reason:"room_mic"}`（已选房间麦）或 `hotkey_busy{reason:"room_mic_unset"}`（未选）；不产生 `StartCapture`，相位不变。
  - `Locked`/`Capturing` 的结束按键（松手、再按、取消）不受影响；已开始的单句照常识别、翻译、送出。
  - **不经状态机的入口用同一判据在 app 层拒绝**：发言云端腿的开始（`SpeakRuntime`）、关闭态三选一面板的打开（`OffPromptOpen`）。三选一面板打开后才切成 room/both：选择「翻译这一句」由 `OnceStart` 拒绝，不开始录音。
  - **自动连续发言不启动**：`speak.mode=auto` 且听源 room/both 时，`maybe_auto_live` 不派发 `LiveStart`（不给无用户动作的忙碌提示）；运行中切成 room/both 时，正在进行的连续发言**立即停止**（本地 `LiveStop`，云端停云采集），已切出的在途句完成；切回 `system` 后按自动模式恢复（仍在会话且空闲才自动开始，不追补）。
- **用户看到什么**：拒绝发 `hotkey_busy`，固定区 / 无窗口通知一行「同室收音中，发言用不了；要说话先把听源切回系统声音。」（未选设备：「还没选房间麦克风，同室收音没法开始；去设备状态选一个。」，逐字见 `docs/design/DESIGN.md`）。首页/面板的发言方式行与按住说话提示行写只读事实「同室收音中」，不写命令式（界面由票 A4 交付）。
- **切换语义**：听源 / 房间麦改动在**下一个句边界**生效，不打断在途句，不重启应用；切 room/both 后旁听采集重建为麦克风源，切回 system 重建为系统 tap（采集实现归票 A2）。
- **与 `MicArbiter` 的关系**：room/both 下旁听链路是麦克风的占用方（A2 接入）；发言采集（PTT、直通、自识别）不得再向麦克风发起开始，仲裁器不为此扩成「双占用」。本票只落判定与拒绝；采集接入 / 仲裁归 A2，合流去重与噪声门归 A3（均已接入）。
- **错误码**（本票定义，产生归 A2）：未选 `E_LISTEN_ROOM_UNSET`、设备丢失 `E_LISTEN_ROOM_LOST`、无权限 `E_LISTEN_ROOM_PERM`；`both` 下房间腿失效时系统声音腿继续（听源状态另写「只听电脑声音」），错误只报一次、不回落默认输入。设备在、权限已授但采集恒零 = 「没有声音进来」（audio-pipeline §1c），不新增错误码。

## 双侧降级相位（R10，2026-11-11；阈值统一为连续 2 句）

**原声通路的唯一正确定义（WD-1，写死）**：**原声直通 = 本软件持续采集麦克风 → 写入同传箱麦克风（虚拟麦）**。会议软件的输入是虚拟麦，因此「本软件不再采集、原声走会议本身的麦克风」在架构上不成立，任何相位都不得这样表述或实现。`StopCapture` 只停识别采集，不改变麦克风→虚拟麦的直通采集。

**发言侧（`原声 →`）**：live / 一直说连续 **2 句**翻译最终失败 → `MicFallback`（见上文 live 段⑨）：停止识别采集与翻译，切回原声直通（`原声 →`；直通仍由本软件采集麦克风并写虚拟麦），一直说开关回关；**不自动恢复**，用户重新开一直说才回 live（U-02：往外送不自动恢复）。**例外（WC-5）**：虚拟麦写入本身失败时原声也出不去，不得进入本相位（不显示 `原声 →`），必须进 `mic-failed`「送不出去」失败相位（停一直说 + 明确「对方听不到」）。

**旁听侧（`原声 ←`）**：listen 连续 **2 句**翻译最终失败 → `ListenFallback`（旁听降级相位）：停止 TTS 朗读、译文不再上屏（字幕只显原文），用户直接听对方原声（`原声 ←`）；后台翻译重试/补译照常进行以探测恢复。字幕顶栏显示 `翻译断了 · 原声 ←`，面板结论行同一事实。**自动恢复**（U-02：往里收自动恢复）——任意一句补译成功或翻译服务恢复探测成功即自动退出降级，无需用户操作。

**例外（单次按住说话）**：单次路没有可回退的持续原声通路，翻译失败走 `Failed`（保留原文与译文成组、可整句重发），不进入本降级相位；“发言侧降级”只适用于 live / 一直说。

**降级态的唯一真相（IA-1，2026-11-11）**：`MicFallback` 是**运行态降级相位**，不是配置写入。进入 `MicFallback` 时：`live_active=false`（连续监听停止），**直通暂停原因 `Paused(live)` 同时失效**（连续路已不在跑），直通回到 `Passing`，原声才真正送得出去；`speak.mode` 保持 `auto`（用户意愿不被静默改写），但 `MicFallback` 期间**不得**再由 `auto` 反推 `Paused(live)`。二者不可同时成立：要么 `live_active=true`（译音中，直通暂停），要么 `MicFallback`（原声直通，连续翻译已停）。字幕窗固定区写「翻译断了 · 原声 →」时，必须同时满足「直通为 `Passing` 且虚拟麦写入可用」；任一不满足则不得写「原声 →」，改走 `mic-failed`「送不出去」。

**计数口径（两处一致）**：只数“最终失败”（重试耗尽/不可重试），成功一句清零，其他事件不改变；listen 与 speak 各自独立计数（见 `spec/audio-pipeline/01-capture-asr.md` §4）。

