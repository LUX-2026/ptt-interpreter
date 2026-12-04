# IPC 契约·V2 界面改版新增（记录/自测/托盘/界面记忆）·托盘、输出设备与遗留包

> 主题：托盘、输出设备与遗留包｜条数：4｜最后整理：2026-11-28

### 菜单栏/托盘（V2-7；02 §1、06 §3；原生 NSStatusItem+NSMenu，Rust `tray/*`）
- **菜单头与胶囊同源**：`tray/pill.rs` 是 07 §A0 12 行表的 Rust 镜像（`derive(&PillInputsDto)`），与前端 `lib/pill/pill.ts` 读同一份夹具 `tests/fixtures/pill/cases.json`；菜单头=●彩色点字符+胶囊文案（译音/原声送出中，`speak_mode≠off` 且非全停追加「· 翻译开」），第二行=原因，问题行=修复项（`resume→cmd.stop.resume`、`unmute→cmd.speak.mute_toggle`、`open_mic_perm→cmd.window.permissions`、`install_driver→cmd.window.vmic`、`open_translate/pick_mic→cmd.window.settings`）。D56：只陈述同传箱自己送出了什么，不断言对方听到/听不到。
- **`TrayState` 填值（V2-7）**：`muted`←发言静音；`pill.*` 全部由 Rust 汇总（`mic_perm/mic_ready/driver/passthrough`←`passthrough_state`；`voiced_recent`←`levels`；`llm`←AI 配置问题/离线；`phase`←发言状态机；`undo_open`←撤回窗口；`speak_mode`←配置）；`undo_open`、`scene_active`、`quit_ask` 同步填值。`lang_pending/waking/preparing{done,total}` 仍无后端来源（前端 store 持有），菜单侧恒 false/None，见 backlog。
- **发言方式三态**：「我说话时」三个互斥勾选 `cmd.speak_mode.off|hold|auto`，勾选只读 `TrayState.speak_mode`（旧快照缺字段才按 `hold`；全新安装默认 `off`，**不得**显示成直说＋按键，N-256 原生菜单部分关闭）。翻译服务未设置：后两项带「（需先设置翻译服务）」并指向设置；全停：三项全灰「（已全停）」。
- **一键全停/恢复 与 静音我的麦克风 是两项**：全停=`cmd.panic`（⌃⌥X，全停后同一位置变「恢复」=`cmd.stop.resume`）；静音=`cmd.speak.mute_toggle`（`hotkeys.mute`，默认空不显示键位）。
- **记录**：`cmd.record.toggle`，勾选读 `record_on`。**退出**：仅 `meeting_active`（记录中/发言进行中，沿用 1C-a 语义）才确认；确认是行内形态（不用模态 NSAlert，D27）：首次点击置 `quit_ask`（5 秒有效），菜单重建为说明行+[退出/保存并退出][取消]；原生无法在点击后自动重弹菜单，降级为「点击后再打开菜单即见确认形态」（真机项）。
- **新增 quick id**：`cmd.undo.last`（=`speak_undo`，撤回窗口期间菜单首项，D60）、`cmd.scene.next`（=⌃⌥G `scene_next`）。`cmd.plan.apply` 不另立：常用方案切换沿用既有 `scene.<id>`（=`scene_apply`）。
- **图标（06 §3.3a 方案 B）**：运行时由 `tray/icon.rs` 绘制 36×36 单色模板图（`icon_as_template(true)`，无需新资源/新依赖）：形状=准备中虚线圈/全停双竖线/静音斜杠/翻译开实心/不翻译空心；角标全用模板内不透明形状（红点=记录中、三角=有事要处理、问号=等你确认、勾=刚送出），不靠颜色；tooltip=`menu.tooltip`。

### 输出设备读取（G46，保留）

| 名称 | 类型 | 载荷 | 语义 |
|---|---|---|---|
| `output_device_get`（G46） | 命令 | `-> {name,id,is_blackhole,prev_name?} \| null` | 只读系统默认输出设备；**无 set**（D43）；`prev_name` 本批恒空。 |

> **2026-11-11 R1 删除自测卡，本命令随代码一并移除（见 T-0073/T-0069）。**

### 后端遗留包（N-280…N-284/N-286/N-290/N-301/N-304/N-305/N-351/N-352/H9/H11）
- **`minutes_count`（事件，specta，`chain:"global"`，H9/N-401）** `{session_id:i64, count:u32}`：本次会议纪要条数变化（纪要线程每轮写库后，条数变了才发；会议开始时发一次 `count=0`）。字幕窗手柄条纪要徽章 `+N` 的数据源；不含纪要文本。
- **`pipeline_stage` 终态值（N-352/H11）**：`outcome` 取值现为 `cancelled|undone|max_record`，向后兼容（旧前端忽略）。**`max_record` 自 2026-11-11 LA-2 起不再产生**（录音无时长上限，不再因 `speak.max_record_s` 自动结束）；保留枚举位兼容旧前端。
- **`TrayState` 新/已填字段**：`just_sent:bool`（N-281，发言“送出成功”边沿后约 2 秒为 true，缺省不序列化；托盘图标画 ✓ 角标 `Badge::Done`，优先级低于 ⚠/等待确认、高于记录点）；`prepare_progress:{done,total}`（N-280，模型备齐批计数，有排队/进行中的备齐任务时才有）；`pill.waking`（N-280，电源泵“唤醒后设备恢复中”）。`pill.lang_pending` 仍恒 false（发言侧无“暂扣等选择”行为，登记 N-752）。
- **自测②不通过同步胶囊（N-304）**：上次自测 `verdict=problem` 且 issues 含 `bh_missing|bh_restart|loop_broken` → `pill.driver=missing`（胶囊「同传箱未送出：无法送出」行）。**图标三角（N-305）**：`problem` 但 issues 全是 `muted|stopped|listen_paused`（用户一点就能解除）→ 不上三角。
- **系统暂停旁听来源（N-301）**：电源泵唤醒恢复超时（`E_DEVICE_LOST`，标签 `wake_recovery_timeout`）→ `AppState::listen_pause_by_system()`（只对正在跑的旁听；用户已暂停的不改标）；自测自动修复可 `listen_resume` 恢复它。
- **撤回窗口内 ⌃⌥N（N-351）**：`Notice::UndoWindow` 起到相位离开 `Synthesizing/Holding` 止，临时注册 `hotkeys.confirm_discard`（默认 ⌃⌥N）= 撤回（同 Esc / `speak_undo`）；与确认期整组键互斥；注册失败走 `hotkey_failed`。
- **`cmd.overlay.reset_pos`（N-282）**：见 `09-quick-ops-core.md` 与 `13-window-key-regions.md`（`ui_overlay_reset_pos`）。**`perms_open_settings{kind:"sound_output"}`（N-290）**：见 `01-rules-commands-events.md`。**`asr_retry`（N-286）**：见 `08-history-listen-events.md`。
- **设置键接线（N-381）**：`llm.tasks.translate.ctx_turns`（旁听翻译上下文轮数）、`llm.tasks.translate.use_background`（固定段 `background.fixed` 注入旁听/发言翻译提示词，自动段无落点）、`speak.cue_sound`（`speak/cue.rs`：开始/结束录音各一声，只走自己耳机、不进虚拟麦）已有后端读者；`speak.chunked_send` 已有后端读者；`speak.self_monitor` 已接线（N-1166：`GatedOutput` 写耳机监听口 + 设备守卫 + `set_config` 拒绝外放开启）。

### 待后续批续写（占位，不在本批落地）
`auto_terms_*`（G47，暂缓；`translate.auto_terms` 开关与配置键已于 2026-11-25 删除）。自测自动修复/自动触发/会议探针/`diagnostics_preview`（V2-8c）已落地，见 `16-v2-selftest-autofix-trigger.md`。
