# IPC 契约·一键体检的结构化检查项（A 环境 / B 授权 / C 必设项）与零用户动作探测（N-990）

> 主题：`CheckItem` 结果结构、三类检查、零用户动作的主动探测（系统声音回环、麦克风底噪、虚拟麦回环）、判定与原因码｜条数：4｜最后整理：2026-11-06（N-990）
> 依据：用户 2026-11-06 产品要求——软件内“一键体检”检测**用户环境是否就位**，**不得要求用户播放声音或说话**，且要真测通路。
> 与 15/16 号分册的关系：阶段 `mic/out/listen/asr_tr/bench`、`issues`（16 项）、`verdict`、`selftest_*` 事件**全部保持不变**；本分册只**增加** `items[]` 并**补充主动探测**。**取代**：15 号「自测骨架」的“不向虚拟麦写任何样本、不开任何新输入流”与设计基础 D53/D59 的“不注入任何新声音”（见下「与 D53/D59 的关系」）。状态机（`spec/state-machine/`）**无改动**：探测只读 `speak≠Idle`/会话存在作为让路闸门。

## `CheckItem`（载荷；`SelftestDoneData.items`，`selftest_explain.items`）
`{id, category, state, reason, proof, title, message, fix?}`
- `category`：`env`（A 环境与通路）｜`auth`（B 系统授权）｜`setup`（C 必设项）。
- `state`：`pass`（通过）｜`need_you`（需你配合：做一步，或确认一件软件测不了的事）｜`fail`（没通过）｜`na`（本次不适用/不能测，**不是通过**，`message` 说明为什么）。
- `reason`：机器可读原因码（见下表；`pass` 时也给，说明依据）。
- `proof`：证据来源，如实标注——`probe`（本次主动探测**真测了通路**）｜`status`（只读了已有状态/指标，没有主动测）｜`hint`（软件无法检测，只给指引；**不改变 `verdict`**）。
- `title`/`message`：白话，不含设备名、识别/翻译文本、密钥。
- `fix?`：`{label, action}`，`action` 语法同 `issues[].primary.action`（`open_settings:*`、`open_route:settings/…`、`driver_install`、`models_repair`、`selftest_retry`…）。缺项逐项给出修复入口（跳到对应设置）。
- `SelftestDoneData.items` 为 `#[serde(default)]`：旧 `state.json selftest.last`（无该字段）照常读出，`items=[]`。`selftest_explain.items` = 上次结果的 `items`（从没测过 = `[]`）。
- **verdict 叠加规则**：先按 16 号分册得出原 verdict；再叠加——任一 `items[].state=fail` → `fail`；任一 `need_you` 且 `proof≠hint` → 至少 `step`。`proof=hint` 与 `na` 不影响 verdict。这样“体检通过”（`ok`）= 没有任何 fail/需配合项，仅可能剩下“软件测不了、请自己确认”的 hint 项。

## 检查项与原因码（顺序 = 展示顺序）
| id | 类别 | 探测方式（零用户动作） | 原因码 → state |
|---|---|---|---|
| `env.vmic_driver` | env | 读驱动状态 | `ok`→pass；`driver_missing`→fail(`driver_install`)；`driver_restart`→need_you(`driver_recheck`)；`driver_unknown`→na |
| `env.output_device` | env | 读系统默认输出 | `ok`→pass；`out_is_bh`→fail(`open_settings:sound_output`)；`no_output`→na |
| `env.capture_path` | env | **回环自测**：旁听没在跑且系统声音录制已授权时，应用自己经系统输出放一段短自测音，由系统声音采集通路收回并做频谱比对；旁听在跑时只读 `CaptureSignal` | `loopback_ok`→pass(probe)；`listening_heard`→pass(status)；`tone_not_heard`→need_you（`open_settings:screen_audio`；帧在来但没收到自测音：多半授权没生效，需重开应用，仍不行则在系统设置里把同传箱**移除再添加**）；`no_frames`→need_you（同上）；`listening_quiet`→na（旁听中、此刻无系统声音，且旁听采集排除本应用自己的声音，无法回环；停止旁听后体检会自动回环）；`auto_silent`→na（自动触发不放测试音，点「一键体检」才回环）；`output_is_bh`/`in_use`/`perm_pending`/`probe_unavailable`→na |
| `env.mic_path` | env | **不要求说话**：麦克风流没开且已授权、空闲时，应用短暂打开所选麦克风约 0.7 秒，数收到的帧并算底噪；流已开则读电平计 | `frames_ok`→pass(probe)；`live_ok`→pass(status)；`all_zero`/`no_frames`/`open_failed`→fail（`open_route:settings/adv/devices`，复用 issue `mic_silent`）；`too_noisy`→need_you（底噪过高，多半选错麦克风或环境太吵；仍给 pass 以外的提示，不判失败）；`busy`/`perm_blocked`→na |
| `env.vmic_path` | env | **回环自测**：空闲、无会话、没有别的应用在用虚拟麦时，应用自己往虚拟麦写 0.6 秒自测音，再从同一虚拟设备输入端收回；否则读写端健康指标 | `loopback_ok`→pass(probe)；`writer_ok`→pass(status)；`silent_readback`/`writer_broken`→fail(`driver_repair`，复用 issue `loop_broken`)；`in_use`→na（别的应用正在用虚拟麦，**绝不往里写测试音**，改读指标）；`not_running`/`busy`→na |
| `env.models` | env | 必需模型文件齐备（清单 `delivery=required` 全项，含识别/合成/标点/说话人）+ 识别验证（TTS 合成→识别引擎加载并识别，见 15 号「阶段③识别验证」） | `loaded`→pass(probe)；`files_ok`→pass(status)；`downloading`→need_you（无动作：等下载）；`missing`→fail(`models_repair`)；`load_failed`→fail(`models_repair`)；`unknown`→na |
| `env.translate` | env | 有 Key 时发一句固定样例（Key 不入日志）；无 Key 不联网；两方向都是云端实时时不测本地往返（测不到云端腿） | `reachable`→pass(probe)；`no_key`→na（见 `setup.translate`）；`key_invalid`→fail；`quota_out`→fail；`net_down`→fail（`selftest_retry`）；`skipped_busy`→na；`cloud_untested`→na（双方向云端实时：`message` 明说「本次没测云端腿」；单方向云端时加在本地腿结论后，不改结论） |
| `auth.microphone` | auth | `PermissionManager::state`（已有 verify_signal 校正沿用） | `granted`→pass；`not_determined`→need_you（`open_settings:microphone`）；`denied`→fail（同） |
| `auth.system_audio` | auth | 同上；手动/向导触发且旁听没在跑时用 `verify` 真实探测（会短暂建一次采集 tap，最长约 2.5 秒），自动触发/旁听运行中只读状态；**授权对象是旧签名/授权未生效**由回环结果区分 | `granted`→pass；`not_determined`→need_you；`denied`→fail（`open_settings:screen_audio`）；`need_restart_app`→need_you（授权后需退出重开）；`not_effective`→need_you（授权显示已开但自测音收不到：退出重开，仍不行则移除再添加，**不判失败**） |
| `auth.input_monitoring` | auth | `PermissionManager::state(InputMonitoring)`；不弹系统窗口 | `granted`→pass；其他状态（macOS 统一报 `not_determined`）→na（`unused`，说明「不需要：快捷键不依赖输入监控权限」）；本项不影响 verdict |
| `setup.translate` | setup | 配置 + 上次翻译探测；两方向都是云端实时时本地翻译服务不是必设项 | `set`→pass；`unset`→need_you(`open_route:settings/translate`)；`not_needed`→na（发言方式“不翻译”）；`cloud_only`→na（双方向云端实时，不需要本地翻译服务，**不判**「还没设置」） |
| `setup.lang_pair` | setup | 配置 `lang.peer/mine` | `ok`→pass；`same_language`→need_you(`open_route:settings/translate`) |
| `setup.meeting_mic` | setup | **无法自动检测**：会议软件里麦克风要选 BlackHole 2ch | `confirm_manually`→need_you + `proof=hint`（一步说明；不改 verdict） |
| `setup.hotkeys` | setup | `meeting_ux::check_hotkey_config` | `ok`→pass；`conflict`→need_you(`open_route:settings/hotkeys`) |
| `setup.speak_mode` | setup | 配置 `speak.mode` + 向导完成 | `chosen`→pass；`not_chosen`→need_you(`open_route:settings/speak`) |

`env.models` 的 `missing` 覆盖清单 `delivery=required` 全项（不只 vad/asr：缺合成/标点/说话人同样算缺项）；具体缺哪一类由前端读 `models_status.role` 映射为识别/合成/标点/说话人。`load_failed` 来自识别验证，固定归识别组件。

辅助功能：v1 不列为检查项（产品不使用需要该权限的能力）。**输入监控保留为检查项（`auth.input_monitoring`）但不代表需要授权**：全局热键走 `global-hotkey` 的 Carbon `RegisterEventHotKey`，正常路径**不依赖**输入监控（`spec/packaging.md`）。因此只有 `granted` 时如实报 pass；其余状态（macOS 的 `IOHIDCheckAccess` 统一报 `not_determined`，无法区分“关掉/从未询问”）一律 `na` + 原因码 `unused`，消息写「不需要：快捷键不依赖输入监控权限」，**不出现 need_you/fail，也不写「快捷键用不了」**（N-1146）。`perms_check/perms_request(InputMonitoring)` 的 IPC 与后端能力保留，供「松开事件丢失」等应急流程使用；向导与设备状态页不再展示该权限（N-1147：若未来重新给出修复动作，必须先 `perms_request` 把 app 注册进系统列表，再打开系统设置）。

## 零用户动作的主动探测（`selftest/probes.rs`；平台访问只经 platform trait，业务 crate 无 `cfg(target_os)`）
- **闸门（全部满足才主动探测，否则 `na`+原因码，不打扰）**：非全停；无会话；`speak` 阶段 Idle；麦克风近 2 秒无声；自动触发（`startup/device/meeting/resume/wake/error`）活动中让路沿用 16 号 §活动中让路。**有声的探测（系统声音回环放测试音）只在手动/向导触发时做**，自动触发一律静默（不放测试音，`auto_silent`）；无声的探测（麦克风底噪、虚拟麦回环）在自动触发且空闲时也做。
- **系统声音回环**：自测音 1 kHz 正弦、280 ms、振幅 0.04（约 −28 dBFS）、两端 20 ms 淡入淡出（无爆音）；经 `headphone_opener`（默认输出写入端）播放，**不改系统音量/设备/任何系统设置**，播放前后无需恢复；默认输出是虚拟声卡（BlackHole）时不放（`output_is_bh`）。采集用 `exclude_self:false` 的独立采集（旁听没在跑才能开，因为采集一次只允许一路）。先收 250 ms 底噪做基线，再放音，共收约 1 秒；FFT（`rustfft`）求 1 kHz 附近 ±60 Hz 的能量占比与相对基线的抬升，占比 ≥ 0.35 或抬升 ≥ 15 dB（且频带电平 ≥ −55 dBFS）= 收到。
- **麦克风通路**：`MicCapture::start`（所选麦克风）→ 收约 0.7 秒 → `stop`；统计帧数与 100 ms 窗 RMS 的 20 分位（底噪）。全零 = `all_zero`；一帧都没有 = `no_frames`；`start` 失败 = `open_failed`（权限被拒另有 `auth.microphone`）；底噪 > −35 dBFS = `too_noisy`。全程 `SelfMicGuard`（会议检测不把自占用当会议）。
- **虚拟麦回环**：沿用向导已有 `ipc_wizard::run_loopback`（写 600 ms 自测音，从虚拟设备输入端收回）；**额外闸门**：`VirtualMicProvider::virtual_mic_in_use()` 为真（别的应用，如会议软件，正在读虚拟麦）→ 不写，`in_use`。
- **总时长目标 ≤ 15 秒**：三个主动探测合计约 3 秒；翻译往返沿用既有超时；整体 30 秒时限与可取消（`selftest_cancel`）不变，每个探测前检查取消标志。
- **隐私**：探测只算数值（电平/帧数/频谱占比），不产生、不记录任何识别/翻译文本；日志与诊断包只含枚举原因码与数值，不含 Key/设备名/路径。

## 与 D53/D59 的关系（用户 2026-11-06 决定）
D59（写端自检只读指标、不开第二路 BlackHole 输入读回）与 D53（近超声探测取消）的**初衷**是“不打扰、不依赖用户”。本次保留该初衷并改为：主动探测用**可闻的极短低音量自测音**（非近超声）、**仅在空闲且无他人占用虚拟麦时**进行，从而能**真证明通路**。读回仍可能被会议软件占用的场景由 `in_use` 闸门避免。需用户确认：自测音会在体检瞬间从扬声器/耳机里响约 0.3 秒。
