# IPC 契约·快捷操作体系：类型、命令、事件

> 主题：快捷操作体系：类型、命令、事件｜条数：2｜最后整理：2026-10-30

## 快捷操作体系（场景 / 增强原生菜单 / 字幕内联 / 菜单栏弹层；T-0048…T-0052 登记，契约先行；实现前一律 `not_ready`）

设计依据 `docs/design/DESIGN.md`。**v1 范围（2026-10-29 评审定案；2026-11-11 修订：菜单栏弹层提入 v1）**：场景数据与命令、统一执行器 `quick_run`、`tray_state` 聚合事件、**增强的原生菜单**（降级入口，永远可用）、**WebView 菜单栏弹层 `tray_popover`**（主入口；非激活 NSPanel，经 `platform::PanelHost` 抽象；原生菜单永不删除；**v1 不设全局热键，入口只有菜单栏图标左/右键**，设计定案 Q84/Q85）、字幕浮层内联控制、`listen_health` 分类提示、热键增强。
> 2026-11-11 用户裁定不做，已移除（原条目见 git 历史）。

配置键：`scenes`、`last_scene`、`scene_on_start`、`hotkeys.scene_next`、`hotkeys.cancel`（见 config.schema.json）；运行期数据 `state.json.quick_mru`（见 migrations.md）。**不改既有命令语义**：`apply_preset`、`set_config`、`session_start/end`、`listen_pause/resume`、`speak_phrase`、`replay_last`、`panic_stop` 沿用。

### 类型
- `Scene{id, name, builtin:bool, pinned?:bool, hotkey?:string|null, values:ConfigPatch}`：`builtin=true` 为只读内置场景（id `builtin.subtitle_only|listen_voice|careful|fast`，`values` 即预设表五个键）。`ConfigPatch` 形状=schema `scenes[].values`。
- `SceneState{current_id:string|null, dirty:bool}`：`current_id`=`last_scene`；`dirty`=其 `values` 与当前配置不一致。
- `QuickReceipt{op_id:u64, kind:"scene_apply"|"scene_delete"|"scene_save"|"lang_swap"|"toggle", label:string, expires_ms:10000}`：10 秒内可 `quick_undo`；`label` 为白话摘要（不含用户文本）。
- `Change{key,before,after}` 同 `apply_preset`；`Skipped{key, reason:"backend_missing"|"voice_pack_missing"|"blocked_by_privacy"|"needs_ack"|"lang_unsupported"}`（白话文案由前端按 reason 映射，附出路按钮：`backend_missing`→[去 AI 服务]，`voice_pack_missing`→[去声音]，`blocked_by_privacy`→[去隐私设置]，`needs_ack`→无按钮仅说明，`lang_unsupported`→[去语言设置]）。
- `WindowKind`：**v1 增 `tray_popover`**（WebView 菜单栏弹层；非激活 NSPanel，经 `platform::PanelHost` 抽象——`show_anchored(rect)`、`hide`、`on_resign_key`、`set_level`；Noop/非 macOS 回落为普通置顶窗口，业务 crate 不得出现平台 API）。
- `PanelKind`：v1 仅 `"tray_popover"`。用于 `panel_hide`/`panel_toggle`/`panel_visibility`。

