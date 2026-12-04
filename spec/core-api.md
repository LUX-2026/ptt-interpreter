# core API 契约 v1（`core::ports`：业务 trait 与跨 crate 类型；开发直接照做）

> **现状 vs 目标（ADR-0012，2026-10-27）**：以下为**目标形状**。当前代码**没有** `crates/core/src/ports/`：ports 现位于各实现 crate——`Translator`/`SecretStore`（translate）、`AsrEngine/StreamingAsr/Punctuator`（asr）、`Store`（store，`i64` id、内存可变 API），平台 trait 在 `platform`；translate/store 可依赖 `ptt-core`，**实现 crate 之间互不依赖**；异步 trait 用手写 `BoxFuture`，不引入 `async-trait`（下文 `#[async_trait]` 仅表意）。流式翻译（`translate_stream`）、`CancellationToken`、`LlmTask/PromptMode`、`SessionMeta`、`apply_speaker_op`、`load_config/save_config` 等为**后续演进项**（T-0029 任务级路由及集成阶段），落地前以代码为准。重试/退避常量已与 core 统一（§4）。

> 位置：`crates/core/src/ports/`。实现 crate（asr/tts/diar/translate/store/models/capability）依赖 `core` 实现这些 trait，`core` 不依赖任何实现。平台 trait 在 `platform` crate（platform-abstraction.md）；其中 `AudioFrame` 定义在 `platform`，`core::ports` 重导出。状态机 `Event/Action` 草案见 state-machine.md 末节。
> 通用约定：异步方法接收 `CancellationToken`（或返回可 `drop` 取消的 Stream），取消后 **500ms 内**释放资源且不再产生输出；错误一律 `AppError{code,…}`（errors.md），映射不到的用 `E_INTERNAL`。

## 1. 公共类型
```rust
pub struct UtteranceId(pub u64);                 // 会话内单调递增
pub enum Chain { Speak, Listen }
pub struct Lang(pub Arc<str>);                  // 语言代码（"zh"/"en"/…），取值范围由 spec/languages.json 注册表决定；v1 仅 zh、en 启用。业务代码不得写死语言枚举，不得用 match 穷举语言
pub struct Pcm16k { pub samples: Arc<[f32]>, pub start_ts_ms: i64 }   // 16kHz mono f32，-1..1
pub struct AsrResult { pub text: String, pub lang: Lang, pub conf: Option<f32> }
pub struct DraftResult { pub text: String, pub is_endpoint: bool }
pub struct VoiceSel { pub kind: VoiceKind, pub pack_id: Option<String>, pub fixed_voice: Option<String>, pub speed: f32 }
pub enum VoiceKind { Cloned, Fixed, System }
pub struct TtsChunk { pub pcm: Arc<[f32]>, pub sample_rate: u32, pub is_last: bool }   // mono f32
// AudioFrame 见 platform-abstraction.md §5
```

### 1.1 语言注册表、功能开关与版本（T-0044，`core` 内，无 IO）
- `LangRegistry`（`crates/core/src/langs.rs`）：编译期内嵌 `spec/languages.json`（亦可 `from_json`）；`Lang` 保持字符串型；`get(code)` 未知 → `LangError::Unknown`，`require_enabled(code)` 未启用 → `LangError::Disabled`；版本/重复 code/空 code 加载即报错。业务代码不得穷举语言，语言能力一律查注册表。
- `FeatureFlags`（`crates/core/src/flags.rs`，`Config::feature_flags()`）：ADR-0011 §2 全部开关的强类型读取，默认值与 schema 一致；关闭时核心链路事件序列不变（测试 `feature_flags_*`）。
- `API_VERSION` / `check_api_version`（`crates/core/src/version.rs`）：见 ipc.md。

## 2. AsrProvider / Vad（实现：`asr` crate，sherpa-onnx）
```rust
#[async_trait]
pub trait AsrProvider: Send + Sync {
    /// 整句定稿识别（SenseVoice）。pcm ≤ 30s；>30s 由调用方按 audio-pipeline 的长句规则切分。
    async fn recognize(&self, pcm: Pcm16k, lang_hint: Option<Lang>, cancel: CancellationToken) -> Result<AsrResult, AppError>; // E_ASR_FAIL / E_MODEL_*
    /// 流式草稿通道；模型缺失返回 Err(E_MODEL_MISSING)，调用方关闭草稿通道。
    fn open_draft(&self, lang: Lang, hotwords: &[String]) -> Result<Box<dyn DraftStream>, AppError>;
    fn punctuate(&self, text: &str, lang: Lang) -> String;   // 标点/大小写还原；模型缺失时原样返回，不报错
}
pub trait DraftStream: Send { fn accept(&mut self, frame_16k: &[f32]) -> Option<DraftResult>; fn reset(&mut self); }
pub trait Vad: Send { fn accept(&mut self, frame_16k: &[f32]) -> Vec<VadEvent>; }   // SpeechStart / SpeechEnd{pcm}
```
调度：`core::AsrScheduler` 持有唯一 `Arc<dyn AsrProvider>`，listen/speak 共享，speak 优先（state-machine.md「并发与模型共享规则」）。

## 3. TtsProvider（实现：`tts` crate）
```rust
#[async_trait]
pub trait TtsProvider: Send + Sync {
    fn id(&self) -> TtsId;                                   // Melo | Vctk | Kokoro | System
    fn sample_rate(&self) -> u32;
    /// 流式合成；首块延迟目标见 testing.md 延迟表；取消即停止产出。
    fn synth_stream(&self, text: String, lang: Lang, voice: VoiceSel, cancel: CancellationToken)
        -> BoxStream<'static, Result<TtsChunk, AppError>>;   // E_TTS_FAIL
}
```
**2026-11-20 裁定（N-1126，取代 R7 的「只注册 Kokoro」）**：`TtsProvider` 注册四个实现——`Melo`（中文槽默认）、`Vctk`（英文槽默认）、`Kokoro`（可选下载）、`System`（兜底）。按译文目标语言选槽；某句合成选择为：当前槽来源 → `System` → 字幕-only（见 `spec/audio-pipeline/02-synthesis-tts.md` §7.8）。

## 4. Translator（实现：`translate` crate；genai 原生多服务商 + 自写重试/熔断 ，见 ADR-0006）
```rust
#[async_trait]
pub trait Translator: Send + Sync {
    fn translate_stream(&self, req: TranslateReq, cancel: CancellationToken) -> BoxStream<'static, Result<TranslateDelta, AppError>>;
    async fn test(&self, backend: &str) -> TestResult;       // 用该后端真翻一句，不经熔断器
    fn breaker_state(&self, backend: &str) -> BreakerState;  // 按后端独立计数：Closed | Open{until} | HalfOpen
    fn reset_breaker(&self, backend: &str);  // 【未实现（P3-v2-11-5）】按后端单独复位尚无；现仅 Router::reset_breakers()（全部后端，配置变更/重试/切回主后端时用）
}
// 实现状况（2026-11-02 核对）：上面 test 的实现名为 Router::test_backend（crates/translate/src/router.rs）；按后端 reset_breaker 未实现，待办见 spec/ 对应条目。
pub struct TranslateReq { pub task: LlmTask /*Translate|Minutes|Background|Backtranslate*/, pub chain: Chain, pub src: String, pub src_lang: Lang, pub dst_lang: Lang, pub speaker: String,
                          pub context: Vec<Turn>, pub hotwords: Vec<(String,String)>, pub mode: PromptMode /*Full|Continue{prefix}*/ }
pub enum TranslateDelta { Token(String), Done { full: String, first_token_ms: u32 } }
```
语义约定：
1. **取消**：`cancel` 触发或 Stream 被 drop → 立即中止 HTTP 请求（关闭连接），不算失败、不重试、不计熔断；已产出 Token 作废。
0.1 **同语言不翻译（GC-3，2026-11-11 裁定）**：翻译前置判据——`src_lang == dst_lang`（同语言，含识别语种与目标语种相同）时**不调用翻译**，原文直接作为译文（`tr_ok` 原样返回，字幕原文=译文，语音合成仍可用），**不产生云请求、不计配额、不计入失败计数**。界面必须说明这一句为什么没有译文（同语言、无需翻译），不得显示「翻译中」空等。语种判不准时按配置的 `lang.*` 处理，不因本条改变既有方向判定（`lang.per_sentence` / `classify_sentence`）。
0. **任务级路由（ADR-0007）**：`LlmRouter` 按 `llm.tasks.<task>.{mode,primary,fallback}` 选后端，后端由 `llm.backends.<name>` 描述（kind/base_url/model/api_key）。任务间故障隔离：纪要/背景失败不影响翻译。路由顺序：cloud→primary；local→本地；primary_fallback→primary 失败/熔断后自动切 fallback（发 `BackendSwitched`/`llm_status`）。`llm.never_cloud_fallback=true` 时本地故障不得回落云。本地后端 base_url 只允许回环地址（`LlmRouter::new` 校验，`local::detect` 不探测非回环地址）。实现落在 `ptt_translate::{router,local,resilience}`；回切=备用期间 `probe_primary` 连续成功 N 次（默认 3）且满足最短驻留 60s。每次成功调用写 `usage`（task/backend/in/out tokens，无文本；token 为路由层粗估）并检查 `llm.budget`（`ptt_translate::budget::BudgetGuard`，金额整数微元；`with_budget`/`with_usage_sink` 接入）：≥`warn_ratio` 预警一次（`RouterEvent::BudgetWarn`），≥100% 发一次 `BudgetExceeded` 并降级——阶梯1 暂停纪要/背景（云后端返回 E_TR_QUOTA reason=budget_cap）、阶梯2(≥110%) 建议缩短上下文并关闭背景注入、阶梯3(≥120%) 优先本地/备用；`on_cap≠continue` 时云翻译同样拦截；有本地后端则改走本地（不改路由状态）。日/月按本地时区分界自动重置。
0. **服务商适配**：后端 `kind` 选协议，`base_url` 先经规范化（trim、折叠重复 `/` 与重复版本段、补尾斜杠；路径为空补 kind 默认前缀如 deepseek→`/v1/`；ollama 去掉 `/v1`；genai 以字符串拼接 `{base_url}chat/completions`，故须带尾斜杠，见 ADR-0012，实现 `providers::normalize_base_url`），由 genai（`=0.7.1`）负责请求/响应格式、SSE 与流式。HTTP 状态码/Retry-After 从 genai 错误取出映射 `E_TR_*`；丢弃 stream 即断开连接。以下 2 条中 SSE 细节对 openai_compat 同样适用。
2. **SSE**：`stream:true`，按 `data: {json}` 解析（`eventsource-stream`），`[DONE]` 结束；只取 `choices[0].delta.content`，空 delta 忽略；超时按 `llm.tasks.translate.timeout_s`（整次请求上限；旧键 `translate.timeout_s` 为别名，冲突时 llm 优先）。服务端忽略 stream 返回整体 JSON 时，按整体解析并作为单个 Token + Done 返回。
3. **重试**：`translate.max_retries`（默认 2）次，仅对 E_TR_TIMEOUT/E_TR_NET/E_TR_SERVER/E_TR_RATE，E_TR_BAD 仅 1 次；退避 400ms、1200ms（+≤20% 抖动；常量 `ptt_core::state::{RETRY_BACKOFF_MS,RETRY_JITTER_MAX,RETRY_AFTER_CAP_MS}` 为唯一来源，translate 与状态机共用）；E_TR_RATE 优先 `Retry-After`（上限 5s，超过则不重试、上抛/切备用）；E_TR_AUTH 不重试。重试只发生在**首个 Token 之前**；已输出 Token 后流中断不重试：listen 丢弃该句译文标"译文待补"，speak 整句重试一次。
4. **熔断器**：连续失败 5 次（以"重试耗尽后的最终失败"计 1 次），或最近 60s 内 ≥4 次请求且失败率 ≥50% → Open 30s，期间直接返回 `E_TR_BREAKER` 不发请求；到期 Half-Open 仅放行 1 个探测请求：成功→Closed 并清零，失败→再 Open 30s（固定 30s，不指数增长）。`reset_breaker()`、`test()` 成功、translate 配置变更均复位。主/备接口各有独立熔断器。取消不计入统计。
   - 实现说明（`translate/breaker.rs`）：“连续失败”与“60s 窗口内 ≥4 次请求且失败率 ≥50%”两个条件任一满足即 Open（窗口 Closed 期间记录，HalfOpen 成功闭合时清空；`BreakerConfig.rate_*` 可调）。半开探测只占一次名额：`probe_primary` 经 `breaker_allow` 占名额后直接发请求，不再二次 allow。严格本地（`never_cloud_fallback`）下本地主后端持续故障/熔断返回 `E_TR_LOCAL_DOWN`。
   - 有意设计：Auth/Quota 类错误计入“切备用”的连续失败计数（用户需要尽快用上备用后端），但不计入熔断器（`counts_for_breaker` 过滤；配置/额度问题不应让主后端被熔断而影响恢复判断）。
5. **备用后端**：`mode=primary_fallback` 时主后端熔断 Open 或连续失败 3 次自动切到 fallback 并提示；恢复由探测请求触发，不抖动来回切（最短驻留 60s）。熔断器按后端独立计数。

## 5. SpeakerEmbedder 与聚类（`diar` crate）
```rust
pub trait SpeakerEmbedder: Send + Sync {
    fn embed(&self, pcm: &Pcm16k) -> Result<Embedding, AppError>;   // L2 归一；<0.8s 调用方先判，不得传入
    fn dim(&self) -> usize;
}
// 自写纯算法（无 IO）：IncrementalClusterer { assign(&Embedding)->Assign{speaker,uncertain}; recluster()->Vec<Remap>; rename/merge/split }
```

## 6. Store（`store` crate，rusqlite；同步 API，core 经 `spawn_blocking` 调用）
```rust
pub trait Store: Send + Sync {
    fn begin_session(&self, meta: SessionMeta) -> Result<SessionId, AppError>;
    fn end_session(&self, id: SessionId) -> Result<(), AppError>;
    fn upsert_utterance(&self, u: &UtteranceRow) -> Result<(), AppError>;          // 幂等
    fn edit_utterance(&self, id: UtteranceId, field: EditField, value: &str, ts: i64) -> Result<EditId, AppError>; // 追加 edits 留痕、置 edited、同事务更新 FTS；历史入口只用 Translated（只改译文，原文/音频/说话人不可改，ADR-0021）
    fn list_translation_edits(&self, session_id: SessionId) -> Result<Vec<Edit>, AppError>; // 一场的译文编辑留痕（按 id 升序）：首条 old_value=原译文，末条 ts=最近编辑时间；旧值兼作搜索别名
    fn apply_speaker_op(&self, op: SpeakerOp) -> Result<BackfillReceipt, AppError>; // 单事务
    fn undo_speaker_op(&self, op_id: u64) -> Result<BackfillReceipt, AppError>;
    fn list_sessions(&self, q: SessionQuery) -> Result<Vec<SessionSummary>, AppError>;
    fn get_session(&self, id: SessionId) -> Result<SessionDetail, AppError>;
    fn delete_session(&self, id: SessionId) -> Result<(), AppError>;
    fn purge_expired(&self, retention_days: Option<u32>) -> Result<u64, AppError>;
    fn load_config(&self) -> Result<Config, AppError>;     // 校验失败 → 备份并写默认，发 E_CONFIG_CORRUPT
    fn save_config(&self, cfg: &Config) -> Result<(), AppError>;   // 原子写：tmp + fsync + rename
    fn load_state(&self) -> Result<StateFile, AppError>;   // state.json：benchmark、档位、迁移记录；V2 起另有 ui / selftest / recovery / record（见下 StateFile 字段，migrations.md）
    fn save_state(&self, s: &StateFile) -> Result<(), AppError>;
}
```
写失败：`E_DB`（重试 1 次）、磁盘满 `E_DISK_FULL`；失败时会话内容保留内存，字幕不丢。

**`StateFile` 字段（`state.json`，V2-1A 起；全部可选、增键不升 `state_version`，`migrations.md` §1）**：`benchmark`、`tier`、`first_run_done`、`last_migrated_from`、`reminders_dismissed`、`quick_mru`（既有）；**V2 增** `ui:{close_hint_seen:bool,wizard_close_hint_seen:bool,last_seen_version?:string,hints_seen:string[],settings_tab?:"translate"|"speak"|"voice"|"subtitle"|"keys"|"adv",mic_hint_collapsed:bool}`（界面记忆，G05，经 `ui_state_get/ui_state_set` 白名单读写，纯数据与校验在 `ptt_core::ui_state`，不进 config/导出）、`selftest:{last}`（V2-8c）、`recovery:{last_abnormal:{count,at,session_id?,run_restored?}}`（异常中断摘要，WD-5：启动恢复发现被标记 `interrupted` 的场次时后端写，`count` = 该场已落库句数、`at` = 中断时刻毫秒、`run_restored` = 是否因「崩溃前在记录」把运行恢复为开（GC-2）；读取后由 `recovery_abnormal_dismiss` 清除；无中断不写）、`record:{last_receipt:{count,duration_s,ended_at}}`（G07 停止记录时后端写）。**写 `state.json` 一律“读-改-写、只动自己的键、其余键原样保留”，且共用同一把文件锁**（`composition::ui_state_svc::STATE_FILE_LOCK`，`quick_mru` 同用）。

## 7. ModelCatalog（`models` crate）
`status(id)->ModelState`、`verify(id)`、`repair(id)->Stream<DownloadProgress>`、`path(id)->Result<PathBuf,AppError>`（缺失/校验失败 → `E_MODEL_MISSING/E_MODEL_HASH`）。清单字段、`status` 与 null 处理见 models-manifest.json 的 `_note` 与 packaging.md。

## 8. 模型加载失败回退（运行期）
| 模型 | 失败时 | 用户可见 |
|---|---|---|
| SenseVoice / Silero VAD（必需） | 无法旁听/发言；横幅 E_MODEL_MISSING/HASH + [修复]；修复前 `session_start` 返回该错误 | 是 |
| 流式 zipformer（草稿） | 关闭草稿通道，回到"识别中…"占位 | 能力报告一行 |
| 标点模型 | `punctuate` 原样返回，prompt 容错兜底 | 否 |
| CAM++ | 说话人区分降为"我/对方"（low），不回填 | 能力报告一行 |
| melo / vctk / kokoro（当前槽来源） | 回退 System TTS；Kokoro 未下载时该槽直接用 System | 声音行「系统声音 · 去下载」/ 模型行修复 |
| 全部 TTS 失败 | 字幕-only，输出模式显示不可用 | 是 |

## 9. Interpreter（方案级端口，ADR-0020；实现：`crates/core/src/interpreter.rs` + app `composition/`）

把「旁听 / 发言各自走哪条腿（本地 / 云端）」收成一个端口，上层只读事件、不判断方案。契约见 `spec/ipc/19-link-schemes.md`、`spec/state-machine/05-link-phases.md`。

```rust
pub enum Direction { Listen, Speak }
pub enum Scheme { Local, Cloud }
pub enum Provider { Gemini, Doubao }
pub enum LinkPhase { Idle, Connecting, Live, Reconnecting, Degraded, Stopped }
pub struct LinkState { pub direction: Direction, pub scheme: Scheme, pub provider: Option<Provider>,
                       pub mode: Option<LinkMode>, pub phase: LinkPhase, pub error: Option<LinkError> }

pub trait Interpreter: Send + Sync {
    fn direction(&self) -> Direction;
    fn scheme(&self) -> Scheme;               // 当前实际在跑的腿
    fn link_state(&self) -> LinkState;        // 快照；变化另经 LinkState 事件推送
    fn subscribe(&self) -> std::sync::mpsc::Receiver<InterpreterEvent>;

    // 控制面（卡 04a 加入；start/stop/feed_audio/tick 默认 no-op）
    fn start(&self) {}                        // 开始该方向的云端腿
    fn stop(&self) {}                         // 停止该方向的云端腿；本地腿覆写为既有相位迁移
    fn feed_audio(&self, _pcm_16k: &[i16]) {} // 喂 16kHz mono pcm_s16le；本地腿丢弃
    fn tick(&self, _now_ms: u64) {}           // 节拍，时间由调用方给出（假时钟可测）
}

pub struct LocalInterpreter { /* 本地腿：不新增任何行为，只把既有事件转发成统一事件 */ }
impl LocalInterpreter {
    pub fn new(direction: Direction) -> Arc<Self>;
    pub fn publish(&self, event: InterpreterEvent);        // 只由装配层调用
    pub fn set_phase(&self, phase: LinkPhase, error: Option<LinkError>);  // 发布 LinkState
}
```

**B0 范围（卡 02）**：端口只承载**事件**（`LinkState` / `SubtitleDraft` / `SubtitleFinal` / `SubtitlePatch` / `Degraded` / `VoiceFrame`），本地腿把 listen `ListenSink`、speak `Notice` 的既有事件原样映射进来（`scheme=local`，`origin/stable_len/heard/person=None`）。`start/stop/feed_audio/tick` 在卡 04a 以**默认 no-op** 加入端口；`LocalInterpreter` 覆写 `stop` 委托既有相位迁移（`stopped`），经 `dyn Interpreter` 调用同样生效（其余三个保持 no-op）。云端腿的运行时内核在 `crates/link/src/runtime.rs`（`CloudRuntime`，由卡 04b 在 `composition/` 装配成第二个 `Interpreter` 实现）。本地腿的 `Phase` 仍由既有状态机驱动，端口不映射、不改写。

B0 已知边界（不改变用户可见行为，卡 05 补）：
- speak 的取消/丢弃走 `UiEvent::Discarded → subtitle_draft{stage:"cancel"}`，不经过 `AppSpeakEvents`，B0 端口暂不承载；由卡 05 接入统一出口时补齐。
- `link_state` 目前只在端口内发布，未转成 IPC 事件；本地腿相位粗粒度（首个字幕 → `live`），精确 `stopped` 由卡 05 接运行状态。

事件类型一律在 `core` 内定义；文本字段用 `Text`（`Debug` 只输出字符数，日志不写识别/翻译文本）；`VoiceFrame.samples` 为 `Arc<[i16]>`（mono pcm_s16le），`Debug` 只输出样本数。端口订阅是进程内 `std::sync::mpsc` 扇出，不跨 IPC、不落盘。

约束：
- 上层不得出现 `if scheme == …`；方案分流只在装配层与后续云端腿内部。
- 事件顺序即契约：`draft → final` 与 `origin` 单调性由黄金样例断言（`apps/desktop/src-tauri/tests/e2e_wiring_link.rs`）。
- 同一方向同一时刻只有一条腿在跑；本项目本地腿零行为变化（既有 IPC 事件与顺序不变）。
