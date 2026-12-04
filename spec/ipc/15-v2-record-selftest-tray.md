# IPC 契约·V2 界面改版新增（记录/自测/托盘/界面记忆）

> 主题：V2 界面改版新增的命令/事件/状态载荷——界面记忆 `ui_state_*`、`TrayState` 新字段、发言三态、`llm_status.kind`、`confirm_request` 追加字段；记录/全停恢复/电平/自测等由后续批在此续写｜条数：8｜最后整理：2026-11-03（V2-1A）
> 设计依据：`spec/ipc.md` 与 `spec/config.schema.json`。本册**只登记已落地的契约**；未落地的内容落地时回来补一节，不预占。

## V2 新增契约（批 V2-1A 已落地部分）

### 发言三态（G01）
- `speak.mode` 取值 `off|hold|auto`；**全新安装默认 `off`**（只直通原声，不翻译）。`speak_mode_set(mode)` 放行 `"off"`；`speak_mode_state.mode` 与 `TrayState.speak_mode` 取三值（旧快照缺字段按 `hold`）。
- **有效模式**（`ptt_core::speak_mode::effective_mode`，C-2）：`speak.mode` 为 `off`/`auto` 时以它为准（**`off` 无视 `speak.trigger`，一律不翻译**，D37）；为 `hold` 时旧值 `speak.trigger=live` 读作 `auto`、`speak.trigger=off` 读作 `off`，否则 `hold`。`step_cfg.trigger`：`off`→`Trigger::Off`（按住/点一下发言键被忽略）、`auto`→`Live`、`hold`→按 `speak.trigger` 的 `hold|toggle`。
- `quick_run` 增 `cmd.speak_mode.off`；热键 `hotkeys.speak_mode`（默认 ⌃⌥M）**三态循环**：不翻译 → 按键翻译 → 自动翻译 → 不翻译。切到 `hold` 时旧值 `trigger=live|off` 同一次写入改回 `hold`（沿用）。
- **已有配置**：`schema_version` 2→3 的加载期迁移钩子（`migrate_v2_to_v3`，07 §C-21）：缺 `speak.mode` 按旧 `speak.trigger` 写显式值（`live`→`auto`、`off`→`off`、其余→`hold`，**有效模式迁移前后不变**）；已有显式值一律不动；迁移前备份 `config.json.bak.2`。见 `spec/migrations.md`。

### `hotkeys.mute`（G02）
发言静音开/关（`cmd.speak.mute_toggle`）。默认**空串=未设置**；**唯一允许空串的热键**：校验放行、热键注册表跳过、菜单不显示键位文字；其余热键空串仍 `E_HOTKEY_CONFLICT detail=hotkey:<键>:empty`。设了键位则参与冲突检测，并注册为全局键（固定 id 68）。

### 界面记忆 `ui_state_get` / `ui_state_set`（G05；唯一出处）
| 命令 | 载荷 → 返回 | 语义 |
|---|---|---|
| `ui_state_get` | `() -> UiState` | 读 `state.json.ui`（内存为准；文件缺失/损坏按默认） |
| `ui_state_set` | `{patch: object} -> UiState` | 合并补丁。**白名单键**：`close_hint_seen`(bool)、`wizard_close_hint_seen`(bool，**N-1186 新增**：引导窗首次关窗 / Esc 轻提示；与主窗口 `close_hint_seen` 独立，互不影响)、`last_seen_version`(string ≤64 或 null)、`hints_seen`(string[]，≤64 条、每条 ≤64 字符、去重保序)、`settings_tab`(`translate\|speak\|voice\|subtitle\|keys\|adv` 或 null)、`mic_hint_collapsed`(bool)。**未知键** → 错误 `E_INTERNAL detail=invalid_key:<键>`；取值/类型不对 → `detail=invalid_value:<键>`；**失败时整个补丁一个字都不生效** |

`UiState{close_hint_seen,wizard_close_hint_seen,last_seen_version,hints_seen,settings_tab,mic_hint_collapsed}`。写入落 `state.json` 的 `ui` 子对象（只动 `ui`，其余键 `benchmark/tier/quick_mru/selftest/recovery/record/…` 原样保留；与 `quick_mru` 写回共用锁）；**不进 `config.json`、不进导出、不升 `state_version`**。`state.json` 另预留 `selftest.last`、`recovery.last_abnormal{count,at}`、`record.last_receipt{count,duration_s,ended_at}`——由各批后端直接写，**不经 `ui_state_set`**。

**`close_hint_seen` 的唯一语义（票 37，WA-11）**：主窗口首次关窗的一次性轻提示键。写入是幂等的（已 `true` 再写仍为 `true`，不报错、不回退）。**写失败不打断关闭**：调用方吞掉本次错误并照常关窗，键保持未写入，下次关闭仍按未看过处理（再提示一次）。**N-1186**：引导窗首次关窗 / Esc 的同一句轻提示改用独立键 `wizard_close_hint_seen`（同一条幂等 / 写失败语义）；两键互不影响——主窗口看过只写 `close_hint_seen`，引导看过只写 `wizard_close_hint_seen`，任一边都不会让另一边跳过首次提示。

**【N-801 裁定（2026-11-06，取代 N-807 先行稿中“新增 3 个键”的部分）】** `ui_state_set` 白名单与 `UiState` 字段集**不变**，**不新增** `landing_card_seen` / `try_hold_done` / `subtitle_notice_shown`：①“开会前最后一步”首页落点卡沿用既有 `mic_hint_collapsed`（语义并入，即 landing_card_seen）；②“字幕默认关”的一次性提示沿用既有 **config `ui.subtitle_hint_shown`**（唯一真值；不另设 `ui_state.subtitle_notice_shown`，不得并存两处）；③“试一试按键翻译”已迁到状态与诊断页，常驻可用，不需要 `try_hold_done`（若以后要“试过就不再提示”再按本节方式新增，N-858）。以下为 N-807 先行稿原文，保留作历史，**其中三个键均不实施**：

**路由（已实现）**：主窗口路由 `prep` 改名 `status`（「状态与诊断」），旧 `prep` 与 `prep?selftest=run` 保留为别名（`parseRoute` 解析为 `status`，规范写回 `#/status[?selftest=run]`）并自动开始体检；`cmd.window.prep`/`cmd.window.diag` 的 id 不变（出路改指 `status`）；设置路由 `settings`（简单）→ `settings/adv/...`（高级），既有 `settings/<tab>` 深链保留映射。

### `TrayState` 新字段（G10，**只声明不接线**）
全部 `#[serde(default)]`，取默认值时不序列化（旧快照/夹具往返不变）；填值批次：
| 字段 | 类型 | 填值批 |
|---|---|---|
| `record_on` | bool | V2-1C-a |
| `record_stopped` | `{reason:"idle"\|"locked"\|"sleep", text}?` | 票 29（GE-2 / GD-2）：人不在场自动停记录的菜单栏事实痕迹；只有 GD-2「都没有」落点才填，用户重新开始/显式停记录后消失 |
| `stopped` | bool | V2-1C-b |
| `muted` | bool | V2-7（现 `speak.muted` 内） |
| `prepare_progress` | `{done,total}?` | V2-7 |
| `quit_ask` | bool | V2-7 |
| `selftest` | `{last_at?,verdict?,issues[]}?` | V2-8c 已接线（`verdict`∈`ok\|problem\|unverified`，见 `16-v2-selftest-autofix-trigger.md`） |
| `pill` | `PillInputsDto` | V2-7 汇总（字段与 07 §A0 `PillInputs` **逐字段同名**，camelCase：`stopped,muted,micReady,micPerm,driver,llm,speakMode,phase,passthrough,voicedRecent,langPending,confirmPending,undoOpen,preparing,waking`；缺项=最保守默认） |
| `undo_open` | bool | V2-7 |
| `scene_active` | `{id,name}?` | V2-7 |

### `llm_status.kind`（G54，D61①）
`llm_status` 增可选 `kind: "timeout"|"rate_limit"|"server_5xx"|"bad_response"|"local_down"|"quota"|"key_invalid"|"network"`；缺字段 = 旧行为。`key_invalid` 仅 401/403；`quota` = 账号欠费/额度用完（**不当 Key 失效**）；`local_down` = 本地 AI 没运行。卡片与按钮见 07 §C-23（V2-6）；1A 只落 DTO，后端分类填值随 V2-6/10b。

### `confirm_request` 追加（G17）
`ConfirmRequestData` 追加可选 `est_seconds?: number`（预计朗读秒数）、`voice?: string`（音色名/来源标签，不含文本）、`rate?: number`（语速倍率）；`forced` 取值补 `lang_mismatch`（现为 `number|length_ratio|low_confidence|cross_talk|lang_mismatch`）。可选字段，旧前端忽略；“空识别”走 `error` 事件 `E_ASR_EMPTY`（已在 `errors.md`）。

### 确认窗后端填充与回译（V2-5 补完）
- **`est_seconds/voice/rate` 由发言 actor 在发出 `confirm_request` 时真实填充**（不再恒为空）：`rate` = 本句将用的有效语速（`voice.speed`，0.7–1.5）；`voice` = 将用的音色**来源标签**（不含文本）：`"固定音色"`；`speak.output` 不含声音（只出字幕）时三个字段都不填，前端不显示；`est_seconds` = 译文朗读时长估算（`ptt_core::speak_est::est_speak_seconds(text, rate)`：CJK 字符按 4.5 字/秒、拉丁词按 2.6 词/秒、数字按 3 字符/秒累加，÷`rate`，保留 0.1 秒；纯估算，不是合成实测）。模式 B 确认窗口（`live_hold`）发出的请求同样填充。
- **“更多”里的音色/语速是可选下拉，只影响本句**：音色候选 = [跟随设置（显示当前 `voice` 标签）、我的声音各声音包（来自既有 `voice_list`，只列已导入的包）、固定音色、系统朗读]；语速候选 = [跟随设置（`rate`）、0.8、0.9、1.0、1.1、1.2、1.3]。选择经 `confirm_send{voice?,rate?}` 随发送一起提交（语义见 01 册命令表），**不写配置**；预计时长随所选语速在前端按 `est_seconds × 原rate ÷ 新rate`（译文被改时再按字数比例）即时折算。重译（新的 `confirm_request`）后选择保留；窗关闭即丢。
- **回译核对**：见 01 册 `confirm_backtranslate` 命令与 `confirm_backtranslation` 事件。前端在 `speak.backtranslate` 打开时：窗口拿到请求后、译文被编辑停手 800ms 后、或在“更多”里打开开关时调用；没打开则一次也不调用（不烧额度）。展示在译文框下一行“回译：…（仅供核对，不会发出）”；失败/`text=null` 不显示。

