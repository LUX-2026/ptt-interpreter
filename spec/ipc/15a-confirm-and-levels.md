# IPC 契约·V2 界面改版新增（记录/自测/托盘/界面记忆）·确认窗、字幕窗事件与电平

> 主题：确认窗、字幕窗事件与电平｜条数：5｜最后整理：2026-11-28

### 确认窗落点与窗口属性（V2-5 补完，B-P2；**票 17 已退役确认窗**，本节省略的行为仅作历史记录，不再生效）
设计出处：`docs/design/DESIGN.md`。原实现：纯逻辑落点模块（无平台 API，逻辑像素、左上原点；可单测），窗口层建窗时定位与 macOS 原生样式——均随票 17 删除。
- **输入**：字幕窗矩形（仅当字幕窗**可见**时有，取 `outer_position/outer_size` 折算逻辑像素）、各屏**可用区**（`Monitor::work_area`，已扣菜单栏/Dock）、确认窗宽度 `W=480`、初始高度 `H=420`（自适应区间 360–480 的中值；建窗时用 `confirm_placement::plan`，实际落点按该 H 计算）、间距 `G=12`。
- **随内容自适应高度（N-270）**：前端在挂载后与内容变化（ResizeObserver + 每帧合并）时量出**自然高度**（根节点 padding + 各可见子块高度 + 行间距，不含滚动容器被窗口高度反向撑开的 `min-h-full`），夹到 360–480 后经 `confirm_set_height{height}` 交给后端：后端再夹一次（区间 + 所在屏可用高），保持宽度，`set_size`；**变高后重算是否仍放得下**——当前底边超出所在屏可用区、或与可见字幕窗矩形相交时，调用纯函数 `confirm_placement::reposition_for_height(overlay, work, rect, want_h)` 只做必要的**垂直**平移（优先往上挪到字幕窗上方；不动用户拖出的水平位置），否则不动。高度没变（同一整数）不调后端，避免抖动/死循环。第一次请求/用户拖动标题栏后，后端不再自动移动（除上述“放不下”例外）。i18n/字体变化导致的尺寸变化同样走这条路径。窗口层效果（真实测量、系统取整、DPI）只能真机验，待真机验收。
- **字幕窗所在屏** = 中心点落入的屏；字幕窗隐藏/不在任何屏（含拔屏）→ 主屏（无主屏取第一块）；**没有任何屏**（枚举失败）→ 不定位，交给系统默认位置。
- **候选顺序，取第一个满足者；排斥区 = 字幕窗整个矩形外扩 G**（它包含手柄条、输入坞、最新 2 句字幕，比单列这三块更保守）：① 字幕窗正上方，水平与字幕窗居中对齐（夹进可用区），底边距字幕窗顶 G，要求上方可用高度不小于 H；② 字幕窗**对侧**水平方向（字幕窗中心在屏中线左侧则放右侧，否则放左侧），上缘与字幕窗顶对齐（夹进可用区垂直范围），要求水平放得下；③ 可用区上 1/3 居中，并把窗高压到可用区内（最小 240，textarea 内部滚动）；若与排斥区重叠，则改取字幕窗上方或下方较大的空带（带高不小于 240 才可用）；④ 字幕窗隐藏或在屏外 → 所在屏（无则主屏）上 1/3 居中，不需要避让。任何候选都夹紧到可用区（顶/底/左/右），可用宽小于 520 时取可用宽减 24。**极端兜底**：①②③ 都无解（例如屏幕极小）→ 取 ④ 的位置并在返回值里标 `cramped=true`（可能压住字幕窗，只记 `tracing::warn`，不弹窗）。
- **关闭确认窗的语义（2026-11-06 真机 bug 定）**：点标题栏 ×/⌘W = **保留待确认**，不是丢弃——句子仍待发送（`PendingConfirm` 保留、状态机仍在 `await_confirm`），全局临时键 ⌃⌥Y/N/R 照常有效；字幕窗进度行 [去确认] **任何时候都能重新打开**：`window_request_key("confirm")` 在还有待确认句时先 `ipc_window::ensure_confirm_window`（窗口不存在 → 重建，已存在 → show），再取键；没有待确认句则不建空窗，返回 `key:false, reason:window_missing`，前端说“没能打开确认窗。这句可能已经处理过了”（不再借用“没能取消”）。只有窗内 [不说了]/Esc/⌃⌥N、发送、重录、一键全停、会话结束才结束这一句并清待确认。确认窗销毁（任何原因）时 `windows::on_confirm_destroyed` 作废它的键盘登记（否则重建后取键被当成“已持有”空转）。票 11 起窗内没有倒计时；重开后句子仍在等你。
- **只在建窗时定位**：窗口已存在时 `confirm_request`（重译/下一句）不移动窗口——用户拖动标题栏后本次不再自动移位，字幕窗被拖动时确认窗不跟随，输入坞 [去确认] 只取键不改落点。唯一例外是 N-270 的自适应高度：变高后若放不下（超屏或压住字幕窗），`confirm_set_height` 会做必要的垂直平移。
- **确认窗钉住与复用（2026-11-06 用户裁定）**：确认窗从“逐句弹出、结束即毁”改为**可钉住的常驻输入框**。
  - 状态存于 Rust `ipc_events::ConfirmPin`（原子布尔，**默认关**），命令 `confirm_set_pinned{bool}->bool`、`confirm_pinned()->bool`（见 01 册命令表）；**不写配置**，重启 app 不保留，`windows::on_confirm_destroyed` 与 `close_window("confirm")` 都复位为关（手动关窗 = 明确放弃钉住，重开默认不钉住）。
  - **未钉住**：行为与改造前完全一致——本句确认结束（发送/丢弃/重录）即前端 `close_window("confirm")` 销毁窗口。
  - **钉住**：发送/丢弃后窗口**不销毁**，前端切“空闲置”（内容清成等待提示＋上一句译文，底部操作区停用），并 `releaseKey('confirm')` 把键盘还给取键前的应用；下一次按住说话→识别/翻译照常，`confirm_request` 到达即**原地替换内容**（同一扇窗，不新建、不闪）。窗口存在时后端只 `show()`，**不重算落点**（§4.1 只在建窗时计算）。
  - **重开**：钉住窗被手动关闭（×/⌘W/空闲置 Esc）后，下一份新稿走 `ensure_confirm_window` 正常重建（重建时落点按 §4.1，钉住为关）。
  - **仍然只在“发言确认”里出现**：`speak.confirm=false` 且无强制原因时后端不建窗、不发 `confirm_request`，钉住也不例外；`speak.mode=off` / 未开确认的句子不弹窗。
  - **紧急动作不留面板**：一键全停（⌃⌥X，`output_lock{locked:true}`）、会话结束、退出 app → 即便钉住也关窗并丢弃。
  - **回车**：窗内持有键盘时普通 Enter 直接发送（Shift+Enter 在文本框里换行；焦点在按钮/下拉/链接等控件上时回车交给控件），钉住态同样有效；未取键时不劫持全局 Enter（会议软件保留），仍由全局键 ⌃⌥Y/N/R 兜底。
  - 设计出处：`docs/design/DESIGN.md`。
- **窗口层（只有真机能验；V2-5 确认窗待验收）**：创建时不聚焦（`focused(false)`，`WindowKind::takes_focus=false`）；macOS 上 `platform::style_confirm_window` 在主线程设：窗口层级高于字幕窗（`NSStatusWindowLevel+1`=26）、集合行为 `canJoinAllSpaces|fullScreenAuxiliary`（全屏会议 Space 上也出现，不触发 Space 切换）、`hidesOnDeactivate=false`（失焦不关）；**不**设 stationary/ignoresCycle（它有标题栏、要能被拖动与 Mission Control 找到）。取键只经 `window_request_key`（用户点 textarea 才发生）。非 macOS：只用 Tauri 通用属性（置顶、不聚焦），无原生样式。

### 确认队列与按句寻址（票 14 常用语现翻；票 06 起发言键不入队）
- **常用语**（`PhraseLive/QuickPhraseSend`）在识别/翻译/合成中允许开始新一句，前一句在后台跑完**按完成顺序**进确认队列；任何时刻只有队首是当前 `ready`（`confirm_request` 的 `utt_id` 即它）。队列深度经 `confirm_queue{utt_id?,depth}` 事件与 `SpeakSnap{confirm_depth,confirm_utt}` 暴露给字幕窗，N 封顶 3+，不做展开列表。
- **发言键**（`PressStart/Toggle`）在 `Recognizing/Translating/Synthesizing/Outputting` 中一律忽略，发 `hotkey_busy{reason:"processing"}`，不覆盖、不排队（字幕窗固定区提示「上一句还在处理」）。
- 确认窗/快捷键的所有动作都按 `utt_id` 寻址：`confirm_send{utt_id,…}`、`confirm_discard{utt_id}`、`confirm_rerecord{utt_id}`、`retranslate{utt_id,raw}`；id 与当前 `ready` 不符时**无副作用**（不误伤已晋升的下一句）。
- **待确认不倒计时（票 11）**：`confirm_request` 不再携带 `timeout_s`，所有确认（普通 / 强制 / 被发送前置门拦下 / 常用语）都保留到用户发送、放弃或说下一句；新句顶替走 `DiscardedForRerecord`（不落库、不发）。一直说（`live_active`）的失败句 `speak_retry` 恒按自动送出，不进确认窗。**关闭态按发言键**：发 `speak_off_prompt{show:true}` 弹一次性三选一，用户选择走 `speak_off_choice{choice}`；面板本身不采集、零翻译请求。
- **新句顶替（票 06）**：发言键在 `AwaitConfirm` 按下走重录；旧稿丢弃（不落库、`outcome:"rerecord"`），前端固定区提示「上一句已丢弃」，固定区只剩最新一句。
- 当前句发送/丢弃/重录结束后，若常用语现翻队列非空，队首**自动晋升**并发出新的 `confirm_request`。
- `speak.confirm=false` 且无强制原因时后台句**直接送出、不进队列**；`Cancel/PanicStop/SessionEnd/关闭运行` 清空队列，在途句一律丢弃（LC-1）。

### 字幕窗事件与窗口记忆（G13–G16、G48、G51）
见 [13-window-key-regions.md](13-window-key-regions.md)：`overlay_mode_changed`、`overlay_relocated`、`overlay_handle_reveal`、命令 `overlay_handle_state`、`ui.window_frame.main` 读写与缺屏回落（`frame_memory.rs`）。

### 向导 `onboarding` 枚举（G06，只增不改）
配置层 `onboarding.done_steps/later_steps` 枚举（`config.schema.json`，`set_config`/`config_svc::set_onboarding` 可写）**新增** `perms|ai|mode|selftest`，**旧值 `models|vmic|voice|guide|rehearsal` 全部保留且仍有效**（往返有测试）；`onboarding_set` 的 IPC 载荷枚举 `OptionalStep` **V2-1A 暂不放宽**（前端 `lib/wizard/types.ts` 逐值镜像、V2-11 前不动，bindings 联合类型比前端手写镜像宽会让类型检查报错），随 V2-11 新向导一并放宽。V2-11 之前旧向导与 `quick_banner` 的 `vmic`（“用发言”）判定照常读写旧值，新值由 V2-11 的新向导写入；旧值→新值的读时映射与收敛、`onboarding.step` 迁移表（旧1→4、旧2→1、旧3→2、旧4→3）由 **V2-11** 完成。

### 电平与"检测到你的声音"（G09 `audio_levels`/`levels_watch`、G49 `mic_voiced`；V2-1C-c）
| 名称 | 类型 | 载荷 | 语义 |
|---|---|---|---|
| `levels_watch` | 命令 | `{on:bool} -> ()` | 订阅/退订 `audio_levels`。**按调用窗口 label 计数**（同窗口重复 on 只算一个）；窗口销毁时 `windows::open` 的钩子自动退订。 |
| `audio_levels` | 事件（specta，`chain:"speak"`） | `{mic_dbfs, sys_dbfs, out_dbfs, voiced_recent, sending}` | **只在至少一个窗口订阅时发，≤8Hz**（最小间隔 125ms；F-P1-01 定值）。`mic_dbfs`=麦克风帧 RMS、`out_dbfs`=实际写进虚拟麦的样本 RMS（直通原声与译音都计，`MeteredSink`），均 -120..0 dBFS，超过 400ms 无数据读作 -120；**F-P1-01 新增 `sys_dbfs`**=**系统正在播放的声音**（Core Audio tap 采集到的系统输出 RMS，-120..0 dBFS，超过 400ms 无数据读作 -120），与 `mic_dbfs` 分开，用于菜单栏图标短横随系统声起伏；**静音阈值**：RMS ≥ **-45 dBFS** 视为“有声”，连续 ≥3 秒低于该值视为“静音”（与 `voiced_recent` 同一门限常量，自拟初值待标定）；`voiced_recent`=最近 **2 秒**内有帧 RMS ≥ -45 dBFS（后端判定，前端不自算/不闩锁）；`sending`=`orig`（直通中）\|`tr`（译音中）\|`none`（暂停/关闭），取自直通状态。**取代 03 的 `mic_level` 与 01 胶囊 Popover 的"送出电平"。** |
| `mic_voiced` | 事件（specta，`chain:"speak"`） | `{voiced:bool, at_ms:int}` | `voiced_recent` 的**边沿**事件，与 `audio_levels.voiced_recent` 同一判定（同一个电平计）：上沿=检测到声音的那一帧立即发，下沿=静默满 2 秒后由 ≤130ms 的轮询发；**不依赖 `levels_watch` 订阅**；`at_ms`=边沿时刻 Unix 毫秒。供菜单头。 |

**S19（2026-11-11 裁定，电平源统一）**：直通原声、发言采集、话筒（连续监听）、克隆录音四处**共用同一个电平计实例**（`speak/passthrough/levels.rs` 的同一 `LevelMeter`），不得各起一套 RMS 计算；`audio_levels` 是这些源的唯一出口，`selftest_progress.mic.level_dbfs` 也读它。lane 2 的 `audio-pipeline` 措辞以本字段名为准（`mic_dbfs`/`sys_dbfs`/`out_dbfs`），实现侧不再出现 `mic_level`、`send_level` 等旧名。

事件载荷只含 dBFS/布尔/枚举，**不含音频或识别/翻译文本**。门限 -45 dBFS 与 2 秒保持为初值常量（`speak/passthrough/levels.rs`），待真机标定。前端暂无监听者（V2-2a/7/9 接），已登记 `scripts/contract-exemptions.txt`。装配：`composition/root.rs`（电平计包在唯一虚拟麦写入端外、`PassEngine::set_levels`、`mic_voiced` 回调、130ms 轮询任务）；断言 `apps/desktop/src-tauri/tests/e2e_wiring_levels.rs`。

