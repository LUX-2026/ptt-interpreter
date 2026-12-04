# IPC 契约·窗口键盘焦点与字幕窗交互区（前端整体设计批 0）

> 主题：窗口键盘“按需取得、用完归还”、字幕窗动态交互矩形、键盘入口事件、相关配置键与热键｜条数：1｜最后整理：2026-11-26（票 08 speak-inline 退役说话条与打字）
> 设计依据：[14-window-focus-behavior-rules.md](14-window-focus-behavior-rules.md)（原《前端整体设计》04 册的 F1–F6 等规则已并入该分册）；实现：`window_key.rs`、`ipc_window.rs`、`overlay.rs`、`overlay_rt.rs`、`platform.rs::TauriKeyDriver`。**2026-11-25 起字幕窗不再有点击穿透**（整窗恒可点）：旧的穿透档位、动态交互区上报的命中逻辑、锁定态顶边热区都随之退役，相应命令/事件保留为空操作，等前端字幕窗下一次改动时删掉调用点。

## 窗口键盘焦点与字幕窗交互区（前端整体设计批 0）
| 命令 | 载荷 → 返回 | 语义 |
|---|---|---|
| `window_request_key` | `{label} -> WindowKeyDto{label, key, reason?}` | F2 取键：记录当前前台应用 → 窗口可成为 key → 激活应用并 `makeKeyAndOrderFront`。`label ∈ main/overlay/wizard`（球永不可取键；确认窗已随票 17、说话条随票 08 speak-inline 退役）。**幂等**：已持有直接 `key:true`（不重记前台应用）。失败**不抛错**：`key:false` + `reason ∈ no_activation_policy / window_missing / timeout`（前端 `HudDriver.requestKey` 的返回形状，据此出兜底；故没有新增 `E_WINDOW_KEY` 错误码）。成功且状态变化时广播 `window_key_changed` |
| `window_release_key` | `{label} -> WindowKeyDto` | F3 归还：窗口交还键盘；若此刻前台仍是本应用，则把键盘还给取键时记录的应用（用户已主动点了别的应用则不抢回）。未持有时空操作（`key:false`，不发事件）。字幕窗隐藏时登记自动作废 |
| `overlay_set_interactive_regions` | `{rects: RegionRect[]} -> ()` | **已退役（2026-11-25）**：字幕窗无点击穿透后，可点区域恒为整窗，上报不再影响命中；命令保留为空操作，避免尚未清理的前端调用报错 |

**字幕窗可点区域**：整窗恒可点（2026-11-25 起无点击穿透）。取键中、拖动中与运行时都无差别；旧的三档（`off` / `statusbar_only` / `full`）、手柄条基础区与顶边热区判定已删除。

| 事件（原始 `emit`，不经 specta 信封，同 `quick://toast`） | 载荷 | 语义 |
|---|---|---|
| `window_key_changed` | `WindowKeyDto` | 某窗口键盘归属变化（取到/归还）；前端 `HudDriver.onKeyChanged` 监听 |
| `overlay_focus_handle` | 空 | `cmd.overlay.focus` 触发：前端把焦点移到手柄条首个控件（F6；Esc 归还键盘） |
| `ui_overlay_reset_pos`（**N-282**） | 空 | 让字幕窗回默认位置（字幕窗自己复位 `subtitle.pos`）。两处发出同名事件、字幕窗只订阅一处：后端 `cmd.overlay.reset_pos`（托盘「重置字幕窗位置」；先显示字幕窗再发）与前端首页 [重置字幕位置]（窗口间事件，不经后端） |
| `overlay_relocated` | `{reason:"screen_missing"}`（**G15**） | 字幕窗记忆的显示器不在，已回落主屏（`overlay_rt::spawn` 启动恢复时、同一块缺失的屏只发一次）。**不改 `subtitle.pos`**（回落不覆盖记忆，屏回来自动回去）。前端（V2-2b，`windows/overlay/quick.ts` → `OverlayWindow`）以它出 toast（i18n `overlay.moved_to_main`，10 秒内去重）；**后端已不再另发 `quick://toast`**（V2-2b 删除，保证只出一次） |
| `ui_speak_off_reopen`（票 11） | 空 | 关闭态「保持关闭」后按发言键得到带 `speak_off_reopen` 动作的 toast；用户点 [重新选择] 时由前端发出（窗口间事件，不经后端）。字幕窗收到后重新打开一次性三选一面板，选择仍走既有 `speak_off_choice`；`speak.mode` 保持 off |
| `overlay_mode_changed`（**specta 事件**，`chain:"global"`，走 `bindings.ts`）（**G14**） | `{mode:"overlay"\|"bar"\|"main_area"\|"notify", reason:"fullscreen"\|"user"}` | 字幕呈现形态的**运行期**降级/恢复（①字幕窗→②顶部条→③主窗口字幕区→④通知中心），**不写 `subtitle.mode`**。1A 只落事件类型与发送函数（`AppState::overlay_mode_changed_out`）；前端形态切换 ①②已在 V2-2b 落地（`OverlayWindow.onModeChanged`→`TopBar`+`OverlayFrame.topBar`；形态 D 按 `subtitle.bar.font`（默认 18）显示最新一句；`main_area`/`notify` 暂按 ① 处理）；后端降级判定未接；③归 9a、④归 7 |

| 命令 | 载荷 → 返回 | 语义 |
|---|---|---|
| `overlay_handle_state`（**G51**，已退役） | `{on: bool} -> ()` | **已退役（2026-11-25）**：锁定态手柄条不再存在，回报无意义；命令保留为空操作，避免尚未清理的前端调用报错 |

**首次关窗气泡（`close-hint`，票 41 / V6）**：一次性轻提示的独立 WebView 宿主。label `close-hint`、入口 `src/windows/close-hint/index.html`；固定 320×96（`window_layout::CLOSE_HINT`），无边框、透明、置顶、不可缩放、不常驻。只在主窗口 `WindowEvent::CloseRequested` 且 `state.json.ui.close_hint_seen` 未写入时由 `close_hint::on_main_close` 创建；锚在菜单栏图标正下方居中（水平夹进主屏可用区，取不到图标矩形时顶部居中），不抢焦点（`takes_focus=false`，不 `set_focus`）、首次点击直达内容。前端 5 秒自动收起，悬停 / 键盘聚焦暂停计时；点「知道了」或自然收起经既有 `ui_state_set{close_hint_seen:true}` 写标记（**仅主窗口**；引导窗用独立键 `wizard_close_hint_seen`，N-1186），再 `close_window{close_hint}` 销毁。其他退出路径（⌘Q / 应用菜单 / Dock / 面板退出）不经主窗口 `CloseRequested`，不触发本气泡。

**窗口层级**：主窗口 normal(0) < 快捷面板 floating(4) < 字幕窗 status(25)。首启引导是激活式模态窗（唯一模态，不与其它窗口并行操作），不参与浮层数值排序。说话条（原 26 层）与旧确认窗均已退役（票 08 speak-inline / 票 17），不再有更高浮层。

**快捷操作 id**（见 `quick_run` 清单）：`cmd.overlay.show|hide`（幂等）、`cmd.overlay.focus`。**热键**：`hotkeys.focus_overlay`（默认 `Ctrl+Alt+F`），默认键位待与会议软件新版本冲突核对（真机项）。

**配置键**（`spec/config.schema.json`）：`subtitle.collapsed`（bool，默认 false，胶囊形态）、`subtitle.size`（`{w,h}` 逻辑像素，默认 720×240，最小 360×80；**N-187 已实现读写**：`windows::open` 建窗/重建时读回并夹紧——最小 360×80、宽不超过所在屏可用宽 90%、高不超过可用高；用户拖动 ◢ 缩放把手后前端对 `onResized` 去抖 400ms 调 `overlay_persist_size` 写回整数。**只记用户缩放**：胶囊 360×36、顶部条高 44、`OverlayFit` 临时撑高/恢复、「回到默认大小」等程序化尺寸都不写，否则重启后会在胶囊/撑高态里“展开回错误尺寸”）、`ui.window_frame.main`（`{monitor_id, rel_x, rel_y, w, h}` 或 null，主窗口位置/尺寸记忆；**V2 G16 已实现读写**：`frame_memory.rs` 纯逻辑 + `windows::open` 创建时恢复、用户移动/缩放后去抖 800ms 写回；缺屏回落主屏居中且**不覆盖**记忆；字幕窗 `overlay.rs` 与它共用 `frame_memory::MissingNotice`（同一块缺失的屏只提示一次）。`ui.window_frame.settings` 为 P2 预留键）。隐藏 = 关闭字幕并记住（写 `subtitle.enabled=false`，持久，D62 取代旧“会话级、不持久”）。

**字幕窗显隐与默认值（F1/F4，D62，2026-11-06）**：①字幕窗对象启动即建（`windows::open_at_startup`，`.visible(false)`），**默认隐藏**，启动/向导期间/开机自启都不显示；②显隐 = 用户习惯，持久记在 `subtitle.enabled`（bool，新装默认 false）：`overlay_visibility_changed` 在每次显示/隐藏后把可见状态写回该键并广播 `config://changed{paths:["subtitle.enabled"]}`（一致则不写）；设置页把它关掉时后端同步隐藏窗口；③`subtitle.enabled=true` 且向导已完成时，旁听出现第一条 `subtitle_draft/final`（`ipc_events::UiOut::emit` → `overlay_auto::on_subtitle`）自动 `show()`，不抢焦点；关闭时任何情况都不自动弹；④Overlay `focused(false)`+`focusable(false)`，`takes_focus()=false`；键盘入口（F6）由 `TauriKeyDriver::grab` 临时 `set_focusable(true)`，`give_back` 复位为不可聚焦；⑤点击穿透已整体移除（2026-11-25）：窗口恒整窗可点；窗口几何连续变化（拖动/缩放）期间运行时只暂停 WB-6 避让，不抢用户窗口（几何静止 3 次轮询后恢复）；⑥手柄条拖动用 `data-tauri-drag-region="deep"`（Tauri 2.12 裸属性只认点击目标自身）；⑦首启只开向导（`startup_windows(false)=[Overlay(隐藏), Wizard]`）；`onboarding.done=false` 时不起旁听常开与原声直通（`pass_wiring::gate_by_onboarding`），`onboarding_set` 把 done 置 true 时补起 `listen_boot`。`ui.subtitle_hint_shown`（bool，默认 false）= 用户已确认过一次“字幕默认关闭”提示；该提示是**主窗口首页的一次性提示卡**（`home.sub_hint.*`，条件：向导已完成 ∧ `subtitle.enabled≠true` ∧ 未确认；只有点 [知道了]/[显示字幕] 才写标记，主窗口刚好没开也不会丢），**不再走 toast**（toast 的承载窗是默认隐藏的字幕窗）。**纪要徽章清零（N-770，2026-11-18 修订）**：历史页为一页两栏、不再分「对话 / 纪要」标签（主窗口 §3），主窗口进入历史记录页（且窗口可见）时前端自发窗口间事件 `ui_minutes_seen`（无载荷；停留期间每收到 `minutes_count` 再发一次），字幕窗收到后把纪要“已看过”基线推到当前条数。

**capability**：`overlay-fit.json`（仅 overlay）授 `core:window:allow-start-dragging`（手柄条拖动，N-180）与 `allow-start-resize-dragging`（右下 grip 缩放）。

> 补充（流程审计，2026-11-06）：预告语询问会在字幕窗隐藏时**临时显示**它（不写 `subtitle.enabled`）、球菜单文案按实际可见、设置打开“显示字幕”即显示、`on_subtitle` 读可见缓存、向导完成补建球——见 [17-windowless-feedback.md](17-windowless-feedback.md)。
