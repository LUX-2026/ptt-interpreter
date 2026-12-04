# IPC 契约·UX 骨架（U8：会前自检 15b、会议检测 15c）

> 主题：会前自检与回环自测 15b、会议检测骨架 15c｜条数：2｜最后整理：2026-11-30

### 会议检测 15c（U8；实现 `meeting_detect.rs`，平台探针见 spec/platform-abstraction/05）
**默认关闭、只提示**。配置 `meeting_detect.{enabled:false, mode:"notify"}`（`mode` 目前只有 `notify`；自动开始/自动静音/屏幕共享避让不在 v1，须用户另行裁定）。检测只由两个只读信号合成：已知会议软件进程在运行 **且** 默认麦克风被占用 **且** 不是本应用自己占的（会话在跑、回环自测等持有 `SelfMicGuard` 时一律不判定）。不读窗口标题/内容、不读摄像头、不读静音状态。读不到任一信号不判定（蓝牙耳机麦克风读不到占用，必漏判，N-107）。`enabled=false` 时**不调用探针**。
检测到可能开会时**只发一条 `quick://toast`**（“检测到你可能正在开会…”），无专用 IPC 事件（原 `meeting_detected` 事件前端零订阅，2026-11-30 随 fix-findings/08 删除；自测自动触发由 `spawn_selftest_probe` 直接读探针，不经事件）。连续 2 次（约 10 秒）判定为在开会才提示一次；同一场会不重复（连续 3 次判定不在才重新武装）。**不自动开始旁听**：用户自己在菜单栏/面板里开始；开会后提示自动清除。
无新命令；**设置→字幕浮层“会议检测”开关**（U6b N-107，写 `meeting_detect.enabled`，后端每轮读配置、改完即时生效）：文案写明“默认关闭、只提示、不自动开始、不读窗口内容”与已知限制（蓝牙耳机必漏判、浏览器会议不支持、会议软件名单未在所有机型核对）。

### 会前自检 15b（U8；实现 `preflight.rs`、`ipc_preflight.rs`，前端 `lib/preflight/`，挂在主窗口“会议”页未开会时）
一屏红黄绿；能自动探测的全部自动，不能自动判定的（对方能否听到你）用**回环自测**。探测结果来自真实平台服务（权限管理、虚拟麦、音频设备清单、网络路径、模型清单、配置），绝不把“探测不到”当通过（`unknown` 单独一档，计入黄）。
| 命令 | 载荷 → 返回 | 语义 |
|---|---|---|
| `preflight_run` | `() -> PreflightReport` | 只读、不弹系统授权框、不出声。`PreflightReport{overall:"ok"\|"warn"\|"bad", items:PreflightItem[]}`；`PreflightItem{id, level:"ok"\|"warn"\|"bad"\|"unknown"\|"info", detail?:string, fix?:{kind, arg?}}`。`id` 固定顺序：`mic_perm`、`system_audio_perm`、`virtual_mic`、`input_device`、`output_device`、`ai`、`models`、`network`、`hotkeys`、`loopback`、`meeting_app`。`detail` 只放探测到的事实（设备名等），文案由前端按 `preflight.<id>.<level>` 取；`fix.kind`：`request_perm`（arg=权限种类）、`open_settings`（arg=权限种类）、`open_route`（arg=设置路由）、`open_wizard`、`run_loopback`、`copy`（arg=要复制的设备名）、`hint`（无动作，按 id/level 给白话说明）。`overall`：任一 bad→bad；任一 warn/unknown→warn；否则 ok（`info` 不计） |
| `preflight_loopback` | `{audible:bool} -> PreflightLoopback{result:"level"\|"silent"\|"no_device"\|"busy", peak_dbfs?:number}` | 回环自测：经虚拟麦写 600ms 440Hz 测试音并从该设备的输入端收，收到信号=链路通；`audible=true` 时同一段音同时放到默认输出（用户自己听得到，确认耳机/扬声器）。**会议进行中（有会话）返回 `busy` 不测**，避免打断采集；结果记在进程内供下次 `preflight_run` 的 `loopback` 项使用。真机验收见分册 27 |
自检项判定：`mic_perm`/`system_audio_perm`（granted→ok；notdetermined→warn+`request_perm`；denied/需系统设置→bad+`open_settings`；平台不支持预检→unknown）；`virtual_mic`（在→ok；缺→bad+`open_wizard`；安装中→warn）；`input_device`/`output_device`（无默认→bad；默认**输出**是虚拟声卡→bad+`hint`，会听不到会议；蓝牙→warn+`hint`）；`ai`（云后端缺 Key→bad+`open_route settings/ai`）；`models`（必需模型缺→bad+`open_route settings/models`）；`network`（离线→warn，只影响翻译）；`hotkeys`（冲突→bad+`open_route settings/hotkeys`）；`loopback`（未测→warn+`run_loopback`；通→ok；无信号→bad；设备不在→bad+`open_wizard`）；`meeting_app`（恒 `info`，通用指引“在会议软件的麦克风下拉里选虚拟麦”，`copy` 设备名；分软件页留 v1.1）。**已知漏判（蓝牙）**：回环只证明“应用→虚拟麦”这一段，不经过你的真实麦克风，也读不到会议软件里选了哪个设备；蓝牙耳机麦克风的切换/延迟/采样率问题探测不到，只能 `warn` 提示（backlog N-105）。
