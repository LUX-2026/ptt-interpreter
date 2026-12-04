# 状态机增补·双同传方案（云端相位与句边界切换）

> 主题：双同传方案（ADR-0020）：云端方案相位、与本地链路的关系、句边界切换、在听原因｜条数：6｜最后整理：2026-11-27

> 本册只增加**方案级**契约，不改变既有本地链路的两条状态机（`ptt_core::step` 与发言 actor 的相位）。实现见卡 02（本地适配）/ 04（云端接线）。契约先行：本批无代码，接线状态待实现。

## 云端方案相位

每个方向（`listen` / `speak`）各有一条方案级相位，与本地 `Phase` 并列、不混用：

| 相位 | 进入条件 | 允许动作 | 退出 |
|---|---|---|---|
| `idle` | 未选择云端、或已停止 | 等待开始 | 开始云端 → `connecting` |
| `connecting` | 用户显式选择云端并开始（含首次告知已确认） | 建连、认证、发 setup；**不产字幕** | 建连成功 → `live`；`E_LINK_AUTH`/`E_LINK_OFFLINE` → `degraded` |
| `live` | setup 完成（Gemini `setup_complete`；豆包握手成功） | 送音频、收双路转写与译音 | 服务端断开/网络抖动 → `reconnecting`；停止 → `stopped` |
| `reconnecting` | 非鉴权类断开、限流 | 按重连阶梯退避；**不开始新句**，在途句按句边界规则完成或取消 | 重连成功 → `live`；预算耗尽 → `degraded` |
| `degraded` | 鉴权失败、离线、重连预算耗尽、限流超 3 次（第 4 次 429） | 发 `degraded`；按 `link.cloud.fallback_local` 回本地或停 | 回本地 → 该方向改由本地链路承接；用户重新选择 → `connecting` |
| `stopped` | 用户停止、运行关；未常开旧路径下的会话结束 | 不采集、不发送 | 再次开始 → `connecting` |

约束：
- `connecting` / `reconnecting` 期间**不产新字幕**；已上屏的定稿保留，不撤回。
- `degraded` 不自动切回云端：恢复后保持本地，直到用户下一次开始或显式切换（`link.cloud.fallback_local=true` 时默认回本地并明确提示，不静默换源）。
- `reconnecting` → `live` 是**断线后的自动重建成功**：除 `link_state{cloud,live}` 外再发一条 `link_recovered`（形状见 `spec/ipc/19-link-schemes.md`），供界面给「已重启，本场继续」轻提示。会话轮换（预建接管）相位始终 `live`，不属于断线恢复，不发该事件；重建失败走既有 `degraded`，也不发。
- 豆包无重连：`reconnecting` 对其退化为「一次快速重试后直接 `degraded`」（卡 15 按协议写死，不改本相位表）。快速重试 = **立即**再建连一次（不进退避阶梯、不再等轮次），仅限可重试类失败（断线/超时/离线）；鉴权与配置错误不重试。一次运行内每轮失败只给一次快速重试，重连成功后再断线重新计数。
- ADC 的 OAuth token 端点返回 5xx 属可重试暂态（票 07）：按 `E_LINK_DROP.closed` 走重连阶梯，不算鉴权失败；400/401/403 才进 `degraded` 并报 `E_LINK_AUTH`。
- ADC 刷新失败按性质分流（失败注入矩阵 2026-11-28）：网络层失败（离线 / DNS / TLS / 超时）与代理 407 归 `E_LINK_OFFLINE`（reason 按分类），走重连阶梯；429 仍按 `E_LINK_RATE`。
- 终端降级码（失败注入矩阵 2026-11-28）：建连阶段（本场从未 `live`）的失败按 `E_LINK_OFFLINE` 上报，reason 取最后一次失败（offline / dns / tls / proxy / timeout；无法归因则空），不报 `E_LINK_DROP.exhausted`；Gemini 曾 `live` 过的断线在重连阶梯耗尽时仍报 `E_LINK_DROP.exhausted`。豆包无阶梯，快速重试后的降级码按最后一次失败的分类（`Offline` → `E_LINK_OFFLINE`，`Drop` → `E_LINK_DROP`）。
- 设备写失败（`E_LINK_AUDIO`）不改变本表相位：云腿保持 `live`，只发 `degraded` 提示（`to="cloud"`），详见 `spec/ipc/19-link-schemes.md`。

## 与本地链路的关系

- **互斥**：同一方向同一时刻只有一条腿在跑。云端相位处于 `connecting`/`live`/`reconnecting` 或采音挂起（`suspended`，含 `fallback_local=false` 降级或首次告知未确认）时，本地链路的采集/识别/翻译/合成不启动（`run.enabled` 与消费者开关判定不变，只在方案层分流）。
  - **`both` 听源房间腿互斥**：上述云端接管或挂起期间，不得启动或推进 `both` 房间影子腿，也不上报 `E_LISTEN_ROOM_UNSET`；房间腿 `Segmenter` 冻结停送，挂起待去重的影子句予以降级抑制，不得产生本地 `SubtitleFinal` 或落库。回本地后再按需起腿或 flush。
  - **模型延迟校验**：云端旁听接管时不要求本地 ASR/VAD 就绪；本地引擎延迟至真正回落本地腿时再加载校验，缺失即在回落时刻报 `E_MODEL_MISSING` 并停采集。
- **本地相位不被改写**：回本地后沿用既有 `Idle → Capturing → Recognizing → Translating → …` 表；云端相位不映射进 `Phase`，避免两个状态机互相覆盖。
- **运行总闸优先**：`run.enabled=false` 时两条腿都不启动，云端相位直接 `stopped`（不是先建连再丢弃）。首帧配置即 `run.enabled=false` 时也必须报告 `stopped`，不得停在 `idle`。
- **记录起止不启停方案腿**（「会话只管记录，不卡功能」，2026-11-02 用户裁定）：应用启动即旁听常开（`listen_boot`）后，会话开始/结束只建/结算记录行，不改变任一方向的云端相位、不停云腿；云端 `CloudLifecycle::session_started/session_ended` 有意为空实现。相位表 `stopped` 里的「会话结束」只适用于未常开的旧路径或显式 `SessionEnd` 事件。
- **失败语义分工**：本地腿失败沿用 `E_TR_*` / `E_ASR_*`；云端腿失败用 `E_LINK_*`（`spec/errors.md`）。云端失败不得伪装成本地错误码。
- **一键全停（2026-11-29 裁定）**：全停**不停云腿连接、不清会话**，但该方向采集/识别停止、在途句作废：全停期间服务端晚到的 `subtitle_draft/final/patch` 一律丢弃（不上屏、不落库），译音静音；恢复（`OutputUnlocked`）后新句照常。旁听侧没有自己的解锁入口：有发言运行时由它宣告解锁并经 `SessionCore` 补发给旁听；无发言运行时由 `AppState` 在全停动作批**之后**单独补发旁听 `OutputUnlocked`（同批会被 `CloseGate` 重新关闸）。

## 句边界切换

**回本地（或任何方案切换）只在句边界发生。** 句边界 = 当前句已 `subtitle_final`（含 `translated=null`）或明确的 `subtitle_draft{stage:"cancel"}`。

1. `live` 中收到切换请求（配置变更、降级、用户停止）：先停送新音频；在途句**要么完成并定稿，要么明确取消**，二者必居其一，不允许半句混源。
2. 切换完成后才启动另一条腿；`link_state` 与 `degraded` 的先后见 `spec/ipc/19-link-schemes.md`。
3. 配置里的方案变更（`link.listen.scheme` / `link.speak.scheme`、`link.cloud.provider` 与各供应商的凭据/项目/区域/模型/模式等建腿键）**热切换，不要求重开应用**（用户裁定 2026-12-03；票 10）：
   - 运行中这些键变化 → **重建对应方向**的云腿：先停旧腿，再按新 scheme/provider/凭据 build 新腿，不重启进程；应用启动时未选择云端的方向，运行中切云端也按需建腿。另一方向不受影响。
   - 非会话：立即重建并开始连接，界面如实显示「连接中 → 已连接」。
   - 会话中：重建仍在配置保存时立即发起；旧腿 `stop` 按既有句边界语义收尾——在途句由运行时发明确的 `subtitle_draft{stage:"cancel"}`（可定稿的已定稿），**不静默丢句、不双写**；新腿从 `connecting` 起，字幕窗 `gen` 不因换腿 +1。切换期间采集只送当前一条腿：旧腿停送后即不再喂音频，新腿 `live` 前不产字幕；本地链路的采集/识别行为不变（不漏采、不重复上屏）。
   - 失败路径：新配置无效（缺凭据、项目缺失、地址/模式非法）→ **有旧腿时保持旧腿继续服务**（日志留原因，不静默换源）；没有旧腿时**如实停用**——该方向 `link_state{scheme:"cloud",phase:"idle",error:"E_LINK_AUTH"|"E_LINK_UNCONFIGURED"}`，采音挂起，界面给原因与「去设置」，不静默回落本地。
   - 启动时未装配、运行中按需建腿同样受上述失败路径约束。
   - 运行中的强制降级是例外，但同样受本句边界约束。
   - **场景套用/撤销**（`scene.<id>`、`cmd.scene.next`、`scene.restore`、`quick_undo`）写入这些键时同一口径：写入即按上述规则热重建，回执如实写「已切换」/失败原因，不得只说「已保存」而链路未变。
4. `origin` 在同一方案内单调递增；跨方案不连续，前端不得用它判断「同一句」——同一句的唯一键仍是 `(chain, utt_id)`。

### 句边界切换·端点裁决与打断（卡 20）

**云端腿的句边界只认服务端 final。** 客户端不因本地 VAD 静音提前定稿，也不补发 `subtitle_final`：

1. 云端腿处于 `live` 时，本地 VAD 不参与该方向的切句（采音单点只在方案层分流，见 `spec/audio-pipeline/01-capture-asr.md` §2g）。客户端唯一允许的本地收尾是**服务端转写停下后的空闲兜底**（`crates/link/src/assembler.rs` 的 `IDLE_FINALIZE_MS`=1.5s，按「服务端最后一条转写」计时，不是按本地音频静音计时）；它不得读本地 VAD 静音。
2. 服务端 `turnComplete` / `generationComplete` / 句末标点都是服务端侧句边界；在它们到达前，本句始终是未定稿草稿。
3. **打断（interrupt）**：服务端报 `interrupted` 时，在途句按「收尾」处理——已推送的原文/译文照常定稿并带 `interrupted=true`，**不整句丢弃**。`subtitle_final` 新增显式字段 `interrupted`（布尔，缺省 `false`）；记录/导出按它分辨被打断的句子，不靠前端猜。
4. **误打断恢复（恢复窗口 2.0s）**：服务端判打断后，若在 **2000ms** 内继续推送同一句的转写，客户端把后续内容接回**原 `(origin, utt_id)` 行**，不新起一行（不推进 `origin`）；接回后再定稿仍用同一 `origin`，行内原地更新。超过窗口、或服务端给新的回合边界（`turnComplete`/`generationComplete`）、或用户显式停止，才认作新句并推进 `origin`。窗口是常量、不是配置项（取自 LiveKit `false_interruption_timeout=2.0s`）。
5. 本地腿的打断按 `spec/audio-pipeline/01-capture-asr.md` §2g 第 4 条：新一句语音起点到达时，把仍在识别/翻译的上一句标 `interrupted` 并照常定稿。

## 云端发言与本地用户闸门（票 79，15b 修复）

云端发言腿在方案层，**不走本地 `PressStart`**，因此本地链路上的用户闸门必须在方案层逐条复刻，缺一即视为 bug：

1. **发送前确认（`speak.confirm=true`）**：云端返回的译音先**暂存**，不出声；服务端定稿（`subtitle_final`）后按本地同一套确认面板出 `confirm_request{chain:"speak"}`，状态机进入 `AwaitConfirm`。用户 `confirm_send` 后才把暂存译音写入虚拟麦、并**按真实云端来源落库**（`utterances.source` 为 `scheme="cloud"` 及对应 `provider`/`mode`，不得误记为 `local`）；`confirm_discard`（含 Esc/取消/新句顶替）丢弃暂存，**该句一帧都不得写入虚拟麦，也不落库**。确认放行早于首帧译音到达时，放行态不得被播放循环的空闲轮询覆盖；按住期间若到达多句定稿，仅丢弃未保留那一句的暂存译音，**不得误伤第一句已暂存译音**。云端方案没有数字风险源，`forced` 恒为空。`speak.trigger=live` 时按既有口径**无确认窗口**（`speak.confirm` 对 live 不生效）。
2. **直通/译音互斥（`spec/audio-pipeline/03-measured-addenda.md:38`）**：云端按住开始采集即置「发言忙」，直到本句云端译音播放完（或确认态结束）才解除；按住期间、译音等待/播放期间原声直通一律 `Paused`，不得与原声同时写虚拟麦。
3. **静音与全停**：`speak_muted` / `output_locked` 为真时云端**不开始采集、已开始的立即停止上行**（`stop_cloud_capture`），在途确认句按丢弃处理；`panic_stop` 后不得自动恢复上传，只有用户显式再按发言键/恢复出口才继续。
4. **试讲（rehearsal）**：云端译音与本地译音走**同一个门控出口**（`GatedOutput`），试讲中只进自己耳机、不写虚拟麦。
5. **降级提示**：云端发言腿的 `degraded` / `link_state` 必须按 `direction:"speak"` 放行到字幕窗，提示与出口（重试 / 回本地）按方向落到发言腿；不得只用旁听方向。
6. **挂起态拦截（未同意告知 / `fallback_local=false` 降级）**：`link.speak.scheme=cloud` 且发言云腿处于采音挂起态（`mark_pending` 的 `cloud/idle + suspended`，或 `fallback_local=false` 降级后的 `cloud/degraded + suspended`）时，按下发言键或切换「一直说」**不得开麦、不得喂云腿音频、不得静默回落本地 TTS**，必须立即发 `hotkey_busy{reason:"cloud_consent"|"cloud_degraded"}` 告知原因与下一步；若采集中转入挂起态，同样立即停采集并放弃本轮。

7. **旁听朗读让路**：云端按住采集与确认面板等待期间，旁听朗读（本地 TTS 与云端译音）与本地链路同语义让路（`PauseListenTts` / `ResumeListenTts`）——云译音立即停声、让路期间到达的译音丢弃，松手（无确认）、发送或放弃后恢复；发言方向的译音不受影响。

上述闸门与本地链路的差异只有「出口是云端译音而非本地 TTS」；确认、静音、全停、试讲、降级、旁听朗读让路六类语义与本地完全一致。

## 在听原因（展示层）

字幕窗顶栏/快捷面板的「在听」原因仍按 `ptt_core::run::Consumers` 的固定顺序：**翻译字幕 → 听译文 → 记录 → 及时总结**；新增**云端方案**一项，固定排在这四项**之后**，写作「在听 · 云端」或与既有方案标识同一处文案（卡 05 定一处，不得两处口径不同）。

- 云端方案**不是消费者**：它不参与 `Consumers.any()` / `capture_allowed` 的判定，不新增配置真值，也不改变「运行开但消费者全关 = 待命」。
- 只在当前方向实际走云端且相位为 `connecting`/`live`/`reconnecting` 时显示；`degraded` 回本地后不再显示。
- 排序理由：前四项回答「为什么在采集」，云端方案回答「走哪条腿」，后者是方案标识而非采集原因，故置末。
