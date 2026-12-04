# 音频管线与背压规则 v1（开发直接照做；键名见 config.schema.json 的 `audio.*`、`pipeline.*`、`listen.*`）·实测补充与说话链路增补·发言两种工作模式

> 主题：发言两种工作模式｜条数：1｜最后整理：2026-11-28

## 15. 发言两种工作模式（用户 2026-11-02 明确；**U7b 实现**；代码 `ptt_core::speak_mode`、`speak/mod.rs` 的连续模式同语种旁路/确认窗口、`composition/pass_wiring.rs`）

两种翻译模式互相独立、可一键切换，外加 V2（G01，D3）的第三态「不翻译」；当前模式常驻显示（事件 `speak_mode_state`，前端接线见 backlog N-070）。

| 模式 | `speak.mode` | 行为 |
|---|---|---|
| 不翻译（**全新安装默认**，V2 G01） | `off` | 只直通原声（§14）；**无论 `speak.trigger` 取何值一律不翻译**（D37），按住/点一下发言键被忽略；已有配置由 schema_version 2→3 迁移显式写入原有效模式，不会被悄悄改成“不翻译” |
| A 直说＋按键翻译 | `hold` | 直说 → 原声直通（§14）；按住/轻点锁定/先录后停说中文 → 识别 → 翻译 → 确认面板 → 克隆声译音 |
| B 全自动翻译 | `auto` | 不按键，连续监听；说中文或英文都以克隆声英文发出；直通强制暂停。可选“发出前确认窗口”`speak.auto_confirm_s` |

- **键的关系（不造重复概念，`speak.mode` 是唯一模式开关）**：有效模式 `effective_mode(cfg)`（V2 G01 起三态）：`speak.mode` 为 `off`/`auto` 时以它为准（`off` 无视 `speak.trigger`）；为 `hold` 时旧值 `speak.trigger=="live"` → `auto`、`"off"` → `off`，否则 `hold`。`off` 时 `step_cfg.trigger=Trigger::Off`。`auto` 时触发方式恒为 live（状态机 `Trigger::Live`，由 `Config::step_cfg` 折算），`speak.trigger` 里存的 `hold|toggle|off` 保留但不生效，`speak.passthrough` 强制暂停（`Paused(live)`，§14.3）但不改配置值。`hold` 时触发取 `speak.trigger`（`hold|toggle`；`off`=不发言），直通取 `speak.passthrough`。
- **经 `speak_mode_set` 切换**：切到 `hold` 且 `speak.trigger` 为 `live`/`off` 时同一次写入改为 `hold`；切到 `auto`/`off` 不动 `speak.trigger`。热键 `hotkeys.speak_mode` 三态循环：不翻译 → 按键翻译 → 自动翻译 → 不翻译。
- **降级态的唯一真相（IA-1，2026-11-11）**：`MicFallback` 期间 `live_active=false`，直通的暂停原因 `Paused(live)` **同时失效**，直通回 `Passing`；`speak.mode` 保持 `auto`（配置值不改、用户意愿不被静默改写），但运行态以 `MicFallback` 为准，**不得再由 `auto` 反推 `Paused(live)`**。二者不可同时成立：`live_active=true` 时直通暂停；`MicFallback` 时连续翻译停、原声直通。若虚拟麦写入不可用，则不得进入 `MicFallback`，改走 `mic-failed`（「送不出去」）。
- **模式 B 连续监听**：会话开始（或会话中切入）即自动开始连续监听（等价于自动按 live 开关）；发言键/⌃⌥T 在 B 下变为“暂停/继续连续监听”。VAD 切句，每句**独立判语种** `ptt_core::speak_mode::classify_sentence`：只在“我的语言”与目标语言文字系不同（zh→en：CJK vs 拉丁）时判，按字母占比——目标文字系 ≥85% → `Target`（已是目标语言：**不调用翻译**，原文直接作译文走克隆声合成，不烧翻译配额，字幕原文=译文）；≤35% → `Mine`（照常翻译，中文夹英文术语仍是 `Mine`）；其间/字母 <3 → `Uncertain`（按“我的语言”翻译，并发一次非模态 `lang_hint{chain:"speak"}`，30s 冷却）。同文字系语对（如 fr→en）恒 `Mine`，不旁路。**语种设反告警（N-200）**：模式 B 的 `Target` 旁路也发一次 `lang_hint{swap:true}`（同 30s 冷却）；**模式 A 与键入发言**在译文返回处同样判一次，`Target` → `RiskReason::LangMismatch` 强制确认（`confirm_request.forced="lang_mismatch"`，受 `auto_send_guard` 约束），确认窗给 [互换我的/对方语言]（`set_config{lang:{mine,peer}}` 一次补丁，随后 `retranslate` 按新方向重译）与 [仍按当前设置]；提示与日志不含原文。历史记录里该句译文=原文（库暂无 `via` 列，`via=same_lang` 登记 backlog，不改库表）。
- **B 的发出前确认窗口 `speak.auto_confirm_s`**（number，0=关闭，默认 0；有效范围 0 或 0.5–5，(0,0.5) 按 0）：>0 时每句译文（含“已是目标语言”跳过翻译的句子）合成前先发既有 `confirm_request`（`forced` 空）并计时：到时以原译文自动发出；用户在面板确认/编辑 → 立即以（编辑后的）译文发出；取消 → 该句不发声（字幕/历史保留，`tts_skipped{reason:"discarded"}`）。多句排队时面板按先进先出处理最老一句。为 0 时 B 无窗口、直接发出（原 B 行为）。
- **切换的安全语义**（运行态，会话中随时可切，无需重启会话；2026-12-03 用户裁定「几个模式切换状态也要清理切换」）：
  - **先清上一模式的运行态**：模式变化时派发 `Event::LiveReset` 清 `mic_fallback`/`mic_failed`/`speak_fail_streak`，actor 清 `auto_live_pending`/`auto_live_resume_pending`/`once_recording`；离开 `auto` 时云端一直说一并停上行。残留的降级/失败事实不得带进新模式。
  - A→B：会话进行中且发言状态机空闲 → **显式 `LiveStart`**（用户切回「一直说」就是明确要开，即使上一轮降级/失败也要真正开始；`LiveStart` 清失败事实）。正在录音/确认中的单句先走完不抢占，回到 `Idle` 后再自动开始（一次性 pending）。被运行总闸/同室收音/云端挂起/模型缺失/静音/全停拦住时必须有可见提示与恢复入口，不得静默。
  - B→A：live 采集中 → `LiveStop`（**S7：当前尚未到 VAD 句尾的半句丢弃并发 `HalfDiscarded`，不 flush 进识别**；已进入 Recognizing/Translating/Synthesizing/Outputting 的在途句照常完成，在途译音不被打断；确认窗口中的句子按其计时/操作走完）；直通随配置回到 `speak.passthrough` 规则（恢复滞后 300ms，译音播放期间不抢，§14.4 互斥不变）。
  - **三态控件点已选中的「一直说」= 显式重开**：`speak_mode_set(auto)` 在模式未变时也投递 `Input::LiveResume`（只开始，不切换成关闭）；`mic_failed`/`mic_fallback` 不得让点击变成无反应。
  - 回声门控（EchoGate）与直通互斥沿用既有机制：live 强制门控麦克风路径，B 下直通 `Paused(live)`，因此**不自环**；模式切换不另开通路。
- **热键**：`hotkeys.speak_mode`，默认 `Ctrl+Alt+M`（单一来源 `meeting_ux::GLOBAL_HOTKEYS`；`quick_hotkeys::MEETING_KEYS` 稳定 id 64）：A⇄B 切换并给白话 toast。
- **事件/命令**：见 spec/ipc/02-addenda-platform.md「发言模式」。
