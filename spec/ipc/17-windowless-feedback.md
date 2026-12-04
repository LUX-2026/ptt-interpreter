# IPC 契约·会中无窗口反馈面 / 预告语询问可见 / 字幕显隐一致性（流程审计修复）

> 主题：字幕窗默认关时，“需要用户知道”的一次性反馈怎么送到用户眼前；预告语询问的可见与“已问”语义；向导完成/稍后/保存失败；字幕显隐缓存｜条数：5｜最后整理：2026-11-06
> 来源：流程审计 P1-1…P3-1（用户口径：字幕默认关；显隐/习惯持久；不要启动即弹字幕）。实现 `notify_user.rs`、`overlay_auto.rs`、`ipc_settings.rs`、`windows/wizard/`。

## 无窗口反馈面（P1-3，`notify_user.rs`）
**调研结论（凭产品使用印象，未逐一联网核实，真机后再校准）**：Loom、Raycast、Rewind、MacWhisper/Superwhisper 一类“菜单栏/悬浮件 + 听写/录制”工具，窗口不在时普遍用两层：①图标/悬浮件自身的状态变化（颜色、点、悬停提示）承载“持续状态”；②系统通知（`UNUserNotificationCenter` 横幅）只承载“需要你知道、且你此刻可能没盯着它”的一次性事件（录制失败、权限/设备变化、更新），并做节流；权限在首次真要发时才请求。据此采用同一方案。
- **系统通知**（`tauri-plugin-notification` 2.8.0，官方插件，只用 Rust 侧 `NotificationExt`，未向前端暴露命令、未加 capability）：仅当①字幕窗不可见 ∧ 主窗口不在前台，且②会议进行中（或该条标 `always`）时发；同一节流键 45 秒内只发一次。权限克制：只在第一次真要发时走一次 `permission_state/request_permission`（桌面端恒为已授予，系统在首次通知时询问）。
- **接入的反馈**（`notify_user::feedback_of`）：`hotkey_busy`（`muted|processing|await_confirm|room_mic|room_mic_unset|cloud_consent|cloud_degraded`，文案同应用内 toast）；`device_changed`（只在 `removed` 非空时）；`selftest_fix`（只报 `done=true` 且有文案者；`can_revert=true` 时 `always`）；`error` 横幅里会让会议翻译/朗读停摆的码（`E_TR_TIMEOUT|AUTH|NET|QUOTA|BREAKER|LOCAL_DOWN|SERVER|UNCONFIGURED`、`E_DEVICE_LOST`、`E_DRIVER_NOT_LOADED`、`E_TTS_FAIL`；`E_ASR_EMPTY` 等即时类不打扰）。**向导没做完被关掉不再发系统通知**（2026-11-27 票 76：引导窗自己的关窗气泡已说明恢复入口，同会话一次性提示最多一条，不叠第二条）。
- **翻译没配（`E_TR_UNCONFIGURED`）**：向导 `done` 且 `ai_choice=later` 的用户开会，旁听字幕只有原文且字幕窗默认关，没有任何窗口能显示横幅，因此同样走系统通知（会议中、无应用内窗口、同键 `error.E_TR_UNCONFIGURED` 45 秒去重）；正文不用通用错误文案，改用指向「设置 → 翻译与语言」的白话（`notify.tr_unconfigured`）。
- **发送不阻塞**：系统通知在独立线程里发（mac-notification-sys 在 macOS 26 有已知卡死 issue #81，不得阻塞 emit/引擎线程）。
- **[改回]**：自动修复**从不**切设备（D43）。`selftest_fix{can_revert:true}`（原设备回来了）可调 `selftest_device_revert`；系统通知不放动作按钮（插件 macOS 支持动作但需注册动作类型，真机前不依赖）。

## 预告语询问必须看得到、未答复不算已问（P1-2）
- 后端收到 `disclosure_ask` 要发出时（`ipc_events::UiOut::emit` → `overlay_auto::on_disclosure_ask`）：字幕窗不可见就**无焦点** `show()`，并置“临时显示”标志；**不写** `subtitle.enabled`（`note_visibility` 在临时显示期间跳过写回）。
- **显示失败降级**：`show_without_focus` 失败（窗口缺失/系统拒绝）时 `overlay_auto::on_disclosure_ask` 记 `warn` 日志并走 `notify_user::deliver(ask_unseen_feedback())`——系统通知（`always`，不限会议中；键 `disclosure_ask.unseen`，45 秒去重；文案 `notify.disclosure_ask_unseen`），不得让用户完全看不到询问；未答复本就不算已问，之后每 5 句仍会再问。
- 用户回答（`disclosure_answer`）或 90 秒超时：若窗口是临时显示的且 `subtitle.enabled` 仍为 false → 收起；期间用户在设置里把字幕开了（`enabled=true`）→ 保留。用户自己 ✕ 掉 → 清临时标志。
- **“已问”语义（`ptt_core::ptt_ux::disclosure::DisclosureState`）**：发出询问**不**把本场标为已处理；只有 `answer(Play|Skip)` 才是。没答复（超时/被忽略/没看见）时：不播预告语（任何句子都不带前缀）、不当作已问，之后每 `ASK_REPEAT_EVERY`=5 句克隆声发言再询问一次（询问卡本身是单实例，不叠）；`auto` 模式不变（自动播一次）；会话结束重置。

## 字幕显隐（P2-1/P2-2/P3-1）
- 设置里把“显示字幕”由关→开：`ipc_settings::after_change` 立即无焦点显示字幕窗（`subtitle_switch_turned_on`），与 ⌃⌥S 一致。
- `overlay_auto::on_subtitle` 不再每条草稿查窗口：可见性缓存 `overlay_auto::cached_visible()`，只在显隐统一入口 `overlay_visibility_changed` 刷新（所有显示/隐藏路径都经它）。

## 字幕默认关的一次性提示（N-806①，2026-11-06，取代首页“字幕默认关闭”卡）
- `overlay_auto::on_subtitle` 在**首次听到对方说话**且 `onboarding.done=true ∧ subtitle.enabled≠true ∧ ui.subtitle_hint_shown≠true ∧ 字幕窗不可见` 时（纯决策 `overlay_auto::should_hint`）：先写 `ui.subtitle_hint_shown=true`（写失败就不发，避免每句都弹），再经 `notify_user::deliver` 发 `subtitle_hint` 反馈（系统通知。文案 `notify.subtitle_hint`：“对方在说话，字幕默认关着。⌃⌥S 可以显示字幕。”，不含识别/译文）。
- 只提示一次：已读键沿用 N-801 裁定的 config `ui.subtitle_hint_shown`（无新键、无迁移、不升 `schema_version`、`ui_state` 白名单不变）。首页不再有 `sub-hint` 卡，[显示字幕] 走既有入口（⌃⌥S/设置·简单·显示字幕）。

## 向导（P1-1/P2-4/P2-5）
- `onboarding_set` 在 `done` 由 false→true 时：起旁听常开（`listen_boot`）、开主窗口。
- 第 1 步权限被拒：给“打开系统设置”（既有）、**“我已授权，重新检查”**（也在窗口重新获得焦点时自动重检）和**“先跳过权限，继续”**（记 `later_steps` 含 `perms`，进第 2 步）。
- 向导没做完被关（点“稍后”或直接关窗）：由引导窗关窗气泡就地提示恢复入口（**不再叠系统通知**，2026-11-27 票 76）；托盘“完成设置”项在 `onboarding.done=false` 时必有且可点（装配测试覆盖，做完消失）。
- `onboarding.done=true` 的意思 = “必需部分已就绪、旁听可以起”。末步“完成”：语音模型没备齐 → 不写（白话说明，可先“稍后”）；翻译没设置/自测没通过 → 第一次点只出明确二次确认（“仍然完成”），再点才写；`save(done=true)` 失败 → **不关窗**、不改本地进度、给提示。
