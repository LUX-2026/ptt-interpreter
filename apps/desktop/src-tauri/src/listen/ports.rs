//! 旁听 actor 的可注入端口与对外消息（无 Tauri 类型，可单测）。
//!
//! 实现 crate（asr/audio/translate/diar/platform）互不依赖，经这里的 trait 在 app 层汇合（spec/engineering.md §1）。
//! 所有携带识别/翻译文本的消息类型 `Debug` 只输出字符数（日志不写文本，见 docs/pitfalls.md 第 11 条）。

use std::sync::mpsc;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use ptt_asr::AsrError;
use ptt_audio::{VadEngine, VadError};
use ptt_core::backlog::BacklogLevel;
use ptt_core::{AppError, Event, Lang};
use ptt_platform::{BoxFuture, TapCaps};
use tokio_util::sync::CancellationToken;

/// 包装文本：`Debug` 只显示字符数。
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<{} chars>", self.0.chars().count())
    }
}

// ───────────── 对外事件消息（映射到 IPC 事件，见 spec/ipc.md「旁听字幕事件」） ─────────────

/// `subtitle_draft.stage`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftStage {
    /// 识别中占位 / 流式原文草稿。
    Draft,
    /// 稳定前缀已翻译的追加块（`translated` 只含新增部分）。
    Stable,
    /// 取消“识别中”占位（识别返回空文本/失败；P3-v1-01-4）：前端应移除该句未定稿行，不等超时。
    Cancel,
}

/// 草稿：识别中/翻译中占位。
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleDraft {
    pub utt_id: u64,
    pub speaker: String,
    /// 说话人归属不确定（灰区/太短沿用/满员强制/提取失败，界面标 `?`）。
    pub speaker_uncertain: bool,
    pub raw: Option<Secret>,
    pub translated: Option<Secret>,
    pub stage: DraftStage,
    /// 双同传方案字段（ADR-0020）：本地腿为 default（`scheme=None` 等），云端腿填充。
    pub ext: SubtitleExtras,
}

/// 定稿。`translated=None` = 管道明确判定这句翻译失败（重试耗尽），界面标「这句没翻成」；后续由 [`SubtitlePatch`] 补回。
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleFinal {
    pub utt_id: u64,
    pub speaker: String,
    /// 说话人归属不确定（界面标 `?`，点开可指定归属）。
    pub speaker_uncertain: bool,
    pub raw: Secret,
    pub translated: Option<Secret>,
    /// GC-3：这句识别语种与目标语种相同，没调翻译（`translated` 即原文）。界面只上原文并说明无需翻译。
    pub same_lang: bool,
    /// 翻译引擎标记：`Some("system_mt")` = 系统翻译兜底；LLM 译文为 `None`。已标出的句子不因后端恢复而改写。
    pub engine: Option<String>,
    /// 该句说完（VAD 句尾）距发出本事件已过去的毫秒数。前端用 `performance.now() - ended_ago_ms`
    /// 还原成自己的单调时钟，避免后端墙钟/单调时钟与前端 `performance.now` 不同源（backlog C 节）。
    pub ended_ago_ms: u32,
    /// 这一句在被打断时收尾（已识别部分照常定稿，不是整句丢弃；卡 20）。
    pub interrupted: bool,
    /// 落盘补识别后回填的句子（ORD-4）：`true` = 前端按 `utt_id` 原位插入并标「补录」，
    /// 不参与普通定稿「严格递增」的顺序规则。
    pub late: bool,
    /// 译文待补（01c:21 逃生口）：`translated=None` 且本字段为 `true` = 译文还在路上，
    /// 等待 `subtitle_patch` 原位补回；`translated=None` 且本字段缺省 = 管道已明确判定这句翻译失败。
    pub translation_pending: bool,
    /// 双同传方案字段（ADR-0020，见 [`SubtitleExtras`]）。
    pub ext: SubtitleExtras,
}

/// 补译回填的字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchField {
    Raw,
    Translated,
    /// 说话人标签晚到（AC-03）：`text` = 稳定 `spkN`，`speaker_uncertain` 带归属是否不确定。
    Speaker,
}

/// `subtitle_patch.status`：`done` = 回填成功；`failed` = 逃生口定稿的句子最终没有译文
/// （回填通道的失败终态，前端把「翻译中」落成「这句没翻成」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchStatus {
    Done,
    Failed,
}

impl PatchStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

/// `subtitle_patch`：补识别/补译回填。
///
/// `status` 恒为 `done`，唯一例外是 1.5s 逃生口先行定稿的句子最终翻译失败：这时发一条
/// `status=failed`、`text` 为空的 patch 收尾，不复用 `subtitle_final`。
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitlePatch {
    pub utt_id: u64,
    pub field: PatchField,
    pub text: Secret,
    /// `field=speaker` 时：归属不确定（界面在称呼后标 `?`）；其余字段恒 `None`。
    pub speaker_uncertain: Option<bool>,
    pub status: PatchStatus,
    /// 双同传方案字段（ADR-0020，见 [`SubtitleExtras`]）。
    pub ext: SubtitleExtras,
}

/// 双同传方案在字幕事件上的可选字段（`spec/ipc/19-link-schemes.md`）。
///
/// 全部可选、缺省 = 本地腿旧行为；本地腿恒为 [`Default`]，云端腿按合约填充。
/// 类型直接复用 `ptt_core::interpreter` 的端口类型，避免两处漂移。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubtitleExtras {
    /// 这一句由哪条腿产出；缺省按 local。
    pub scheme: Option<ptt_core::interpreter::Scheme>,
    /// 方案内段序号（同一 `utt_id` 的草稿/定稿一致）。
    pub origin: Option<u32>,
    /// 当前已稳定的字符数（草稿拍卡拉 OK 高亮边界）。
    pub stable_len: Option<u32>,
    /// 词级时间（相对该句起点）；供应商不提供则缺省。
    pub heard: Option<Vec<ptt_core::interpreter::HeardWord>>,
    /// 该句说话人标识（云端 = 供应商原始标识）。
    pub person: Option<String>,
}

/// `backlog_level`：积压阶梯变化（升档持续 2s、降档持续 5s 后才发，防抖在 `BacklogTracker`）。
#[derive(Debug, Clone, PartialEq)]
pub struct BacklogEvent {
    pub level: BacklogLevel,
    pub prev: BacklogLevel,
    /// `q_s` / `q_t` / `lag_sub` / `lag_tts` / `recovered`：触发该档的主要条件。
    pub reason: &'static str,
    pub q_t: u32,
    pub q_s: u32,
    pub lag_sub_s: f32,
    pub lag_tts_s: f32,
}

/// 语种不符提示（只含语言代码；只提示，绝不自动切换，ADR-0009 §5）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LangHintEvent {
    pub expected: String,
    pub detected: String,
    /// 发言链路“已是对方语言、设置可能设反”（N-200）；旁听侧恒 false。
    pub swap: bool,
}

/// 旁听健康分类变化（`listen_health`，T-0050A；只在变化时发，载荷无文本）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenHealthEvent {
    pub kind: crate::quick::ListenHealth,
    /// 该状况已持续多久（毫秒）；`ok` 恒 0。
    pub since_ms: u32,
    /// 连续最终翻译失败句数（成功一句清零；计数在 listen actor）。
    pub tr_fail_streak: u32,
    /// `tr_fail_streak >= 2` 的派生事实：旁听侧降级到原声，字幕只显原文。
    pub translate_broken: bool,
}

/// 旁听未念快照（`subtitle_unread` 事件与 `listen_unread_count` 命令同源）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadEvent {
    /// N = 尚未播放成功的句子数。
    pub count: u32,
    pub first_utt_id: Option<u64>,
    pub first_seq: Option<u64>,
    /// 当前暂停朗读的原因代号（`unread` / `device_unavailable` / `output_volume_zero` / `yield`）。
    pub pause_reasons: Vec<&'static str>,
    /// 本次因播放成功而清掉行内「未念 ▶」的句子（没有则 `None`）。
    pub spoken_utt_id: Option<u64>,
}

/// actor → 前端事件出口。实现方（`lib.rs`）负责 seq/gen 信封与 Tauri 广播。
pub trait ListenSink: Send + Sync {
    fn subtitle_draft(&self, e: SubtitleDraft);
    fn subtitle_final(&self, e: SubtitleFinal);
    fn subtitle_patch(&self, e: SubtitlePatch);
    fn backlog_level(&self, e: BacklogEvent);
    fn lang_hint(&self, e: LangHintEvent);
    fn listen_health(&self, e: ListenHealthEvent);
    /// `both` 听源下房间影子腿的运行时状态（N-1293）：就绪 `Some(active)`、失效 `Some(failed)`、
    /// 采集停止/切走 `None`。只在变化时调用；默认忽略。
    fn room_leg(&self, _snap: Option<crate::quick::RoomLegSnap>) {}
    /// 听状态快照（#153）：权限 / 来源腿 / 帧事实；变化时调用（≤2Hz，随 tick）。
    /// 生产 = 写 `QuickService`，经既有 `tray_state` 合并发布。`None` = 当前没在听（清空快照与权限横幅）。
    fn listen_status(&self, _snap: Option<crate::quick::ListenStatusSnap>) {}
    /// 未念 N / 最早未念句 / 暂停原因变化（`subtitle_unread`，≤2Hz 合并）。默认忽略。
    fn subtitle_unread(&self, _e: UnreadEvent) {}
    /// 会话保存暂停/恢复（`true` = 写库失败或磁盘满、本场暂停保存，字幕与翻译不受影响；`false` = 已恢复）。
    /// 只在变化时调用，不得阻塞。生产 = 挂/撤“本次不保存历史”横幅（`E_DISK_FULL`）。默认忽略。
    fn save_paused(&self, _paused: bool) {}
    /// 朗读被略过（`tts_skipped`；字幕仍在，可 `tts_replay`）。`reason`：`skip_latest` | `expired` | `paused` | `failed` | `crosstalk` | `synth_failed`。
    /// 默认忽略。
    fn tts_skipped(&self, _utt_id: u64, _reason: &'static str) {}
    /// 朗读队列因上限/只读最新被裁，或追赶倍速变化（`playback_backlog`；`depth` = 队列深度，`rate` = 当前朗读倍速，
    /// 1.0 = 原速；U4b/N-030）。默认忽略。
    fn playback_backlog(&self, _depth: usize, _rate: f32, _skipped_utt_ids: Vec<u64>) {}
    /// 说话人区分运行期降级（V2-07；`reason` = `extractor_unavailable` | `extract_failures`，同一原因只调一次）。
    /// 生产 = `perf_warning{kind:"diar_degraded", hint}`。默认忽略。
    fn diar_degraded(&self, _reason: &'static str) {}
    /// 房间麦 AEC 起不来（AC-02；只调一次）。生产 = `perf_warning{kind:"aec_degraded", hint}`。默认忽略。
    fn aec_degraded(&self) {}
    /// 系统声音 tap 的声道探测已完成（AC-01；每次打开 tap 后一次，成功与失败都调）。
    /// 生产 = `tap_caps` 事件，设置页据此刷新裁剪开关。默认忽略。
    fn tap_caps(&self, _caps: TapCaps) {}
    /// 识别进入落盘补识别（ORD-4）：`depth` = 当时的识别队列深度。同一积压期只调一次
    /// （`live` 空且无待补后复位）。生产 = `perf_warning{kind:"asr_backlog", hint}`；本票不做界面。默认忽略。
    fn asr_backlog(&self, _depth: u32) {}
}

/// 丢弃所有事件的出口（骨架/测试默认）。
#[derive(Debug, Default, Clone, Copy)]
pub struct NullSink;

impl ListenSink for NullSink {
    fn subtitle_draft(&self, _: SubtitleDraft) {}
    fn subtitle_final(&self, _: SubtitleFinal) {}
    fn subtitle_patch(&self, _: SubtitlePatch) {}
    fn backlog_level(&self, _: BacklogEvent) {}
    fn lang_hint(&self, _: LangHintEvent) {}
    fn listen_health(&self, _: ListenHealthEvent) {}
}

/// 后绑定的事件出口（同 [`FeedbackSlot`]：事件出口要用 `AppState` 分配信封，而它晚于 actor 创建）。
/// 未绑定时静默丢弃。
#[derive(Default)]
pub struct SinkSlot(RwLock<Option<Arc<dyn ListenSink>>>);

impl SinkSlot {
    pub fn bind(&self, s: Arc<dyn ListenSink>) {
        if let Ok(mut g) = self.0.write() {
            *g = Some(s);
        }
    }
    fn with(&self, f: impl FnOnce(&dyn ListenSink)) {
        let s = self.0.read().ok().and_then(|g| g.clone());
        if let Some(s) = s {
            f(&*s);
        }
    }
}

impl ListenSink for SinkSlot {
    fn subtitle_draft(&self, e: SubtitleDraft) {
        self.with(|s| s.subtitle_draft(e));
    }
    fn subtitle_final(&self, e: SubtitleFinal) {
        self.with(|s| s.subtitle_final(e));
    }
    fn subtitle_patch(&self, e: SubtitlePatch) {
        self.with(|s| s.subtitle_patch(e));
    }
    fn backlog_level(&self, e: BacklogEvent) {
        self.with(|s| s.backlog_level(e));
    }
    fn lang_hint(&self, e: LangHintEvent) {
        self.with(|s| s.lang_hint(e));
    }
    fn listen_health(&self, e: ListenHealthEvent) {
        self.with(|s| s.listen_health(e));
    }
    fn room_leg(&self, snap: Option<crate::quick::RoomLegSnap>) {
        self.with(|s| s.room_leg(snap));
    }
    fn listen_status(&self, snap: Option<crate::quick::ListenStatusSnap>) {
        self.with(|s| s.listen_status(snap));
    }
    fn save_paused(&self, paused: bool) {
        self.with(|s| s.save_paused(paused));
    }
    fn tts_skipped(&self, utt_id: u64, reason: &'static str) {
        self.with(|s| s.tts_skipped(utt_id, reason));
    }
    fn playback_backlog(&self, depth: usize, rate: f32, skipped_utt_ids: Vec<u64>) {
        self.with(|s| s.playback_backlog(depth, rate, skipped_utt_ids));
    }
    fn diar_degraded(&self, reason: &'static str) {
        self.with(|s| s.diar_degraded(reason));
    }
    fn aec_degraded(&self) {
        self.with(|s| s.aec_degraded());
    }
    fn tap_caps(&self, caps: TapCaps) {
        self.with(|s| s.tap_caps(caps));
    }
    fn asr_backlog(&self, depth: u32) {
        self.with(|s| s.asr_backlog(depth));
    }
}

// ───────────── 云腿音频上行（ADR-0020 卡 04b） ─────────────

/// 旁听 actor 在采音单点分流的云腿出口。`active()` 为真时 `on_frame` 只喂这里、跳过本地 VAD/ASR/MT。
///
/// 生产实现 = `composition/cloud.rs` 的 `CloudLeg`（经 [`CloudAudioSlot`] 后绑定）；
/// 未绑定时恒 `false`，本地路径零行为变化。
pub trait CloudAudioSink: Send + Sync {
    /// 当前是否由云端腿接管本方向（相位 connecting/live/reconnecting 且 scheme=cloud）。
    fn active(&self) -> bool;
    /// 云端降级且 `link.cloud.fallback_local=false`：采音挂起，**不得静默回本地**。
    /// 默认 `false`（未装配云腿/旧实现 = 本地照旧）。
    fn suspended(&self) -> bool {
        false
    }
    /// 喂 16kHz mono f32（-1..1）；实现方转 `pcm_s16le` 后交给云腿。
    fn feed_16k(&self, pcm_16k: &[f32]);
}

/// 后绑定槽：云腿晚于旁听 actor 装配（需要 `AppState` 才能发 IPC），actor 先持空槽。
#[derive(Default)]
pub struct CloudAudioSlot(RwLock<Option<Arc<dyn CloudAudioSink>>>);

impl CloudAudioSlot {
    pub fn bind(&self, s: Arc<dyn CloudAudioSink>) {
        *self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(s);
    }
}

impl CloudAudioSink for CloudAudioSlot {
    fn active(&self) -> bool {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|s| s.active())
    }

    fn suspended(&self) -> bool {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|s| s.suspended())
    }

    fn feed_16k(&self, pcm_16k: &[f32]) {
        let sink = self
            .0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(s) = sink {
            s.feed_16k(pcm_16k);
        }
    }
}

// ───────────── 状态机回灌 ─────────────

/// actor 把识别/翻译/采集结果作为状态机事件回灌（`AppState::dispatch(Chain::Listen, ev)` 的薄封装）。
/// 状态机是旁听链路唯一的决策者（`ptt_core::step`），actor 只执行动作；本回调不得阻塞。
pub trait ListenFeedback: Send + Sync {
    /// 返回状态机是否受理了该事件（过期/非法状态下为 false，actor 据此不留痕迹）。
    fn dispatch(&self, ev: Event) -> bool;
}

/// 后绑定的回灌槽：`AppState` 要等 `Services`（含 actor）建好才存在，故 actor 先持空槽，装配完成后 `bind`。
#[derive(Default)]
pub struct FeedbackSlot(RwLock<Option<Arc<dyn ListenFeedback>>>);

impl FeedbackSlot {
    pub fn bind(&self, f: Arc<dyn ListenFeedback>) {
        if let Ok(mut g) = self.0.write() {
            *g = Some(f);
        }
    }

    /// 未绑定时视为未受理（装配期不应有事件）。
    pub fn dispatch(&self, ev: Event) -> bool {
        let f = self.0.read().ok().and_then(|g| g.clone());
        f.is_some_and(|f| f.dispatch(ev))
    }
}

// ───────────── 对 speak 侧的发送端 ─────────────

/// 旁听 → 发言侧的信号通道。发送端归旁听 actor；speak 侧（另一个 agent）在装配时 `bind` 接收回调：
/// - `peer_text`：对方刚识别出的整句文本（原文，只进内存 5s 窗口做外放串音比对，对应 `speak::Input::PeerText`）；
/// - `peer_speech`：对方一段语音的时长（ms，对应 `speak::Input::PeerSpeech`，驱动礼让）。
///
/// 未绑定时静默丢弃。文本只经内存回调，不落盘不写日志。
#[derive(Default)]
pub struct PeerBus {
    text: RwLock<Option<TextCb>>,
    speech: RwLock<Option<SpeechCb>>,
}

/// 对方文本回调。
pub type TextCb = Arc<dyn Fn(String) + Send + Sync>;
/// 对方语音时长（ms）回调。
pub type SpeechCb = Arc<dyn Fn(u32) + Send + Sync>;

impl PeerBus {
    pub fn bind_text(&self, f: TextCb) {
        if let Ok(mut g) = self.text.write() {
            *g = Some(f);
        }
    }
    pub fn bind_speech(&self, f: SpeechCb) {
        if let Ok(mut g) = self.speech.write() {
            *g = Some(f);
        }
    }
    pub fn send_text(&self, text: &str) {
        let f = self.text.read().ok().and_then(|g| g.clone());
        if let Some(f) = f {
            f(text.to_string());
        }
    }
    pub fn send_speech(&self, dur_ms: u32) {
        let f = self.speech.read().ok().and_then(|g| g.clone());
        if let Some(f) = f {
            f(dur_ms);
        }
    }
}

// ───────────── 识别 / VAD / 说话人 / 朗读 ─────────────

/// 一次定稿识别结果。
#[derive(Clone, PartialEq, Eq)]
pub struct AsrOut {
    pub text: String,
    /// 引擎内置 LID 的原始标签（SenseVoice `language=auto` 时 `zh`/`en`/`zh/en`/`yue`…，带 `<|`/`|>` 外壳）；
    /// `None` = 引擎不报，或引擎创建时固定了语种（那是输入回显，不是检测）。解析与映射在 `ptt_langid`（09c）。
    pub lang: Option<String>,
}

impl std::fmt::Debug for AsrOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AsrOut")
            .field("text_chars", &self.text.chars().count())
            .field("lang", &self.lang)
            .finish()
    }
}

/// 定稿识别端口（16kHz 单声道 f32）。阻塞调用，actor 在 `spawn_blocking` 里跑，同一时刻只有一个调用。
pub trait ListenAsr: Send {
    fn transcribe(&mut self, pcm: &[f32], sample_rate: u32) -> Result<AsrOut, AsrError>;
}

/// 把任何 `ptt_asr::AsrEngine`（含 SenseVoice 真实后端、`FakeAsr`）适配成 [`ListenAsr`]。
///
/// 语种标签经 [`ptt_asr::AsrEngine::transcribe_labeled`] 透传：SenseVoice 在 `language=auto` 时给出内置 LID（09c）；
/// 其它后端/测试替身用默认实现（无标签），下游回退文字系/`ptt-langid`。
pub struct AsrAdapter<E>(pub E);

impl<E: ptt_asr::AsrEngine + Send> ListenAsr for AsrAdapter<E> {
    fn transcribe(&mut self, pcm: &[f32], sample_rate: u32) -> Result<AsrOut, AsrError> {
        let t = self.0.transcribe_labeled(pcm, sample_rate)?;
        Ok(AsrOut {
            text: t.text,
            lang: t.lang,
        })
    }
}

/// 标点模型预算：超时就按原文放行，绝不阻塞定稿/切句（Sokuji `sentenceCut.ts` 的
/// `PUNCTUATION_BUDGET_MS`，卡 14）。
pub const PUNCTUATION_BUDGET_MS: u64 = 3000;

type PunctJob = (String, mpsc::Sender<Result<String, AsrError>>);

/// 标点 worker：模型独占一条线程，调用方最多等 `budget`；超时不取消推理（与 Sokuji
/// 的 `setTimeout` 语义一致：只是不再等），结果没人接收就丢弃。worker 线程随进程退出。
struct PunctWorker {
    tx: mpsc::Sender<PunctJob>,
    budget: Duration,
}

impl PunctWorker {
    fn new(punct: Box<dyn ptt_asr::Punctuator + Send>, budget: Duration) -> Option<Self> {
        let (tx, rx) = mpsc::channel::<PunctJob>();
        let handle = std::thread::Builder::new()
            .name("ptt-punctuation".into())
            .spawn(move || {
                while let Ok((text, out)) = rx.recv() {
                    let r = punct.punctuate(&text);
                    // 允许丢弃：调用方可能已按预算超时离开，结果无人接收
                    let _ = out.send(r);
                }
            })
            .ok()?;
        // 允许丢弃：句柄只用于保活，worker 与进程同生命周期，不需要 join
        drop(handle);
        Some(Self { tx, budget })
    }

    /// 成功且在预算内 → 标点结果；超时/失败/worker 已退出 → `None`（调用方原样放行）。
    fn punctuate(&self, text: &str) -> Option<String> {
        let (out, rx) = mpsc::channel();
        self.tx.send((text.to_string(), out)).ok()?;
        match rx.recv_timeout(self.budget) {
            Ok(Ok(t)) => Some(t),
            _ => None,
        }
    }
}

/// 定稿标点恢复（`listen.punctuation`）：识别后、热词校正前接 ct-transformer。
/// 原文已带标点 → 跳过模型；模型失败/超过 [`PUNCTUATION_BUDGET_MS`] → 原文降级（不丢句、不阻塞）。
/// 非 CJK 文本把中文标点归一为 ASCII。
pub struct PunctuatedAsr {
    inner: Box<dyn ListenAsr>,
    punct: Option<PunctWorker>,
}

impl PunctuatedAsr {
    pub fn new(
        inner: Box<dyn ListenAsr>,
        punct: Option<Box<dyn ptt_asr::Punctuator + Send>>,
    ) -> Self {
        Self::with_budget(inner, punct, Duration::from_millis(PUNCTUATION_BUDGET_MS))
    }

    /// 测试/评测用：显式给预算。
    pub fn with_budget(
        inner: Box<dyn ListenAsr>,
        punct: Option<Box<dyn ptt_asr::Punctuator + Send>>,
        budget: Duration,
    ) -> Self {
        Self {
            inner,
            punct: punct.and_then(|p| PunctWorker::new(p, budget)),
        }
    }
}

impl ListenAsr for PunctuatedAsr {
    fn transcribe(&mut self, pcm: &[f32], sample_rate: u32) -> Result<AsrOut, AsrError> {
        let mut out = self.inner.transcribe(pcm, sample_rate)?;
        let Some(p) = self.punct.as_ref() else {
            return Ok(out);
        };
        if out.text.is_empty() || ptt_asr::already_punctuated(&out.text) {
            return Ok(out);
        }
        if let Some(t) = p.punctuate(&out.text) {
            out.text = ptt_asr::postprocess_punctuation(&t);
        }
        Ok(out)
    }
}

/// 识别引擎工厂：会话里第一次开始采集时才加载模型（`perf.idle_unload_min` 之类的卸载策略留给后续）。
/// 失败（模型缺失/损坏）→ actor 回灌 `ModelLoadFailed{role:Asr}`，状态机给“语音模型不完整”横幅。
pub trait AsrFactory: Send + Sync {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError>;

    /// 按角色创建（线程数与固定语种随角色不同，spec/audio-pipeline/01 §2b/§2c）。默认等同 [`AsrFactory::create`]（测试替身不用关心）。
    fn create_for(&self, _role: AsrRole) -> Result<Box<dyn ListenAsr>, AsrError> {
        self.create()
    }

    /// 该角色此刻希望的固定语种（SenseVoice `language`；`None` = auto）。已加载的引擎语种与它不同 → 持有者应重建。
    fn wanted_lang(&self, _role: AsrRole) -> Option<&'static str> {
        None
    }

    /// 引擎创建签名（语种 + ITN + 标点开关等创建期配置）。与已加载签名不同 → 持有者应重建。默认 0（不需要）。
    fn wanted_sig(&self, _role: AsrRole) -> u64 {
        0
    }
}

/// 识别引擎的使用角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrRole {
    /// 旁听定稿：线程 A 档 4 其余 2；语种 = 对方语言（单语种设置时）。
    Listen,
    /// 发言整段识别：线程 `clamp(核数/2,2,4)`（C 档 2）；语种 = 我的语言（非按句判语种时）。
    Speak,
    /// 省内存共享（旁听+发言共用一个实例，§2d）：线程同旁听，语种恒 auto。
    Shared,
}

/// 草稿（流式）识别工厂（spec/audio-pipeline/01 §2a）。`enabled()` 在每次开始旁听时判一次（`listen.draft_asr` + 识别档位）；
/// `create` 失败（流式模型没装/加载失败）= 静默无草稿，不影响旁听与定稿。
pub trait DraftFactory: Send + Sync {
    fn enabled(&self) -> bool;
    fn create(&self) -> Result<Box<dyn ptt_asr::StreamingAsr + Send>, AsrError>;
}

/// 包装 `Box<dyn VadEngine + Send>`，使其满足 `Segmenter<E: VadEngine>`（孤儿规则要求本地包装类型）。
pub struct DynVad(pub Box<dyn VadEngine + Send>);

impl VadEngine for DynVad {
    fn frame_len(&self) -> usize {
        self.0.frame_len()
    }
    fn probability(&mut self, frame: &[f32]) -> Result<f32, VadError> {
        self.0.probability(frame)
    }
    fn reset(&mut self) {
        self.0.reset();
    }
}

/// VAD 引擎工厂（每次开始采集新建一个，保证状态干净）。
pub trait VadFactory: Send + Sync {
    fn create(&self) -> Result<Box<dyn VadEngine + Send>, VadError>;
}

/// 一句话由哪条腿产出（票 17）：落库时随句写入 `scheme/provider/mode`，历史逐句标注。
/// 只读当前方案的事实，不做任何推断；本地链路恒为 [`ptt_store::SourceTag::local`]。
pub trait SchemeSource: Send + Sync {
    fn current(&self) -> ptt_store::SourceTag;
}

/// 说话人标注（可选注入）。阻塞调用，与识别同一 `spawn_blocking` 任务内执行。
/// 返回显示标签（如 `spk1` / 已改名的 `小王`）；`None` = 不标注。
pub trait SpeakerTagger: Send + Sync {
    /// 标签恒为账本里的稳定 `label`（`spkN`）；显示名/“对方 A”由前端解析（X-20：不能把显示名当 label 写库）。
    fn tag(&self, utt_id: u64, pcm_16k: &[f32]) -> Option<String>;

    /// 标注是否**真的开着**（配置档位非 `off`）。生产恒构造 `Some(DiarTagger)`（off 档也构造成功），
    /// actor 只判 `is_some()` 会让关标注的用户也失去短段合并、并每句白等 200ms（AC-03）。
    /// 默认 `true`；必须无锁（actor 主循环每句都问）。
    fn enabled(&self) -> bool {
        true
    }

    /// 带“不确定”标志的标注（V2-04）。默认实现按“确定”处理；`DiarTagger` 覆盖它带出聚类器的 `uncertain`。
    fn tag_ex(&self, utt_id: u64, pcm_16k: &[f32]) -> Option<SpeakerTag> {
        self.tag(utt_id, pcm_16k).map(|label| SpeakerTag {
            label,
            uncertain: false,
            degraded: None,
        })
    }

    /// 本次运行账本里已确认的显示名（票 26）：字幕窗据此在后续句子/下一场继续用同一个名字。
    /// 默认没有账本 → 空；`DiarTagger` 覆盖。只读内存，不读库、不做跨会持久化。
    fn known_names(&self) -> Vec<KnownSpeaker> {
        Vec::new()
    }

    /// 用户在历史页改名后同步到内存账本（票 26）；`name=None` 表示恢复默认称呼。默认无账本 → 忽略。
    fn apply_user_rename(&self, _label: &str, _name: Option<&str>) {}
}

/// 已确认的说话人显示名（`speakers_known` 的来源）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownSpeaker {
    pub label: String,
    pub name: String,
    /// `user` | `profile`（目前只有 `user`）。
    pub source: &'static str,
}

/// 一次说话人标注的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakerTag {
    pub label: String,
    pub uncertain: bool,
    /// 运行期降级的原因标签（`extractor_unavailable` | `extract_failures`），**只在第一次**给出；之后为 `None`。
    pub degraded: Option<&'static str>,
}

/// 旁听朗读端口（固定音色 → 自己的耳机；会议音频不上云，合成/播放全在本机）。
/// 一次合成并播完一句；`cancel` 触发立即停（`PanicStop`/暂停/会话结束）。
/// 真实实现：`listen::voice::EngineListenVoice`（T-0056，由组合根注入）；未注入（测试/降级）时 `StartTts` 只记日志、仅字幕。
pub trait ListenVoice: Send + Sync {
    /// `lang` = 译文语言（`lang.mine`），决定系统朗读兜底选哪个语种的音色。
    /// `rate` = 追赶倍速（1.0 原速；>1 对合成出的 PCM 做不变调时间拉伸，U4b/N-030）。
    fn speak(
        &self,
        text: String,
        lang: Lang,
        rate: f32,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<(), AppError>>;
}

/// 旁听句补读/重播（`tts_replay` 的旁听侧，T-0056）：该句译文仍在旁听链路的内存补读缓存里 → 重新排队朗读并返回 true；
/// 不在（已被淘汰/会话已结束清空/从未进入朗读流程）→ false。立即返回，不等朗读完成。
pub trait ListenReplay: Send + Sync {
    fn replay(&self, utt_id: u64) -> bool;
    /// 朗读最新一句（`hotkeys.read_latest`，读屏用，W-01）：补读缓存里最近进入朗读流程的一句；缓存为空 → false。
    fn replay_latest(&self) -> bool;
    /// 最近入库句的库内 id（X-13 行内编辑译文用）；已淘汰/没入库（暂停保存期间）→ `None`。默认没有。
    fn store_id_of(&self, _utt_id: u64) -> Option<i64> {
        None
    }
    /// 最近定稿句的原文（无记录时行内改译文的定位依据）；已淘汰 → `None`。默认没有。
    fn raw_of(&self, _utt_id: u64) -> Option<String> {
        None
    }
    /// 用户编辑了某句译文：补读缓存与翻译上下文同步改成新译文（“写入历史并更新上下文”）。默认忽略。
    fn edit_translation(&self, _utt_id: u64, _raw: &str, _text: &str) {}
    /// 重新识别某句（G18 `asr_retry`）：用保留的落盘音频把该句重投识别队列。返回 `true` = 已重新排队；
    /// `false` = 这一句没有保留的音频（已识别完/已过保留期/从未落盘）。生产实现 = 旁听 actor 的 `AsrSpill` 落盘补识别（N-286）。默认没有。
    fn retry_asr(&self, _utt_id: u64) -> bool {
        false
    }
    /// 系统翻译不可用横幅「重试」（票 19 遗留②）：把失败句重新放进补译队列并立即尝试；
    /// `None` = 当前队列里的所有失败句。幂等。默认不支持。
    fn retry_system_mt(&self, _utt: Option<u64>) -> BoxFuture<super::RetrySystemMtReply> {
        Box::pin(async { super::RetrySystemMtReply::NoFailedSentence })
    }
    /// 未念快照（`listen_unread_count`；与 `subtitle_unread` 同源）。默认空。
    fn unread_snapshot(&self) -> super::UnreadSnapshot {
        super::UnreadSnapshot::default()
    }
    /// 从最早未念句开始回放到耳机（`listen_replay_unread`）。返回是否排上了队。
    fn replay_unread(&self) -> bool {
        false
    }
    /// LE-1 / BA-6 独立暂停原因（默认忽略）。
    fn set_pause_reason(&self, _reason: ptt_core::listen_unread::TtsPauseReason, _on: bool) {}
    /// 试听优先（N-1127 / Q98）：停当前朗读、暂存队列，结束后续播（默认忽略）。
    fn preview_paused(&self, _on: bool) {}
    /// 面板「继续听译文」：立即恢复（默认忽略）。
    fn manual_resume(&self) {}
    /// 字幕行内「听」已起播：把该句从未念缓冲清掉（只有真正起播才调用；默认忽略）。
    fn mark_spoken(&self, _utt_id: u64) {}
}

#[cfg(test)]
mod punct_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    struct Raw(&'static str);
    impl ListenAsr for Raw {
        fn transcribe(&mut self, _pcm: &[f32], _sr: u32) -> Result<AsrOut, AsrError> {
            Ok(AsrOut {
                text: self.0.into(),
                lang: None,
            })
        }
    }

    struct Punct {
        out: Result<&'static str, ()>,
        sleep: Duration,
        calls: AtomicUsize,
    }
    impl Punct {
        fn new(out: Result<&'static str, ()>, sleep_ms: u64) -> Self {
            Self {
                out,
                sleep: Duration::from_millis(sleep_ms),
                calls: AtomicUsize::new(0),
            }
        }
    }
    impl ptt_asr::Punctuator for Punct {
        fn punctuate(&self, _text: &str) -> Result<String, AsrError> {
            // 只有第一次慢：后续调用立刻返回，便于验证 worker 在超时后仍可用。
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                std::thread::sleep(self.sleep);
            }
            self.out
                .map(str::to_string)
                .map_err(|()| AsrError::Engine("标点失败".into()))
        }
    }

    fn asr(p: Punct, budget_ms: u64) -> PunctuatedAsr {
        PunctuatedAsr::with_budget(
            Box::new(Raw("hello world")),
            Some(Box::new(p)),
            Duration::from_millis(budget_ms),
        )
    }

    #[test]
    fn punctuation_is_applied_when_it_returns_in_budget() {
        let mut a = asr(Punct::new(Ok("hello, world."), 0), 500);
        let out = a.transcribe(&[0.0], 16_000).unwrap();
        assert_eq!(out.text, "hello, world.");
    }

    #[test]
    fn over_budget_punctuation_releases_the_raw_text() {
        let mut a = asr(Punct::new(Ok("hello, world."), 400), 40);
        let t = Instant::now();
        let out = a.transcribe(&[0.0], 16_000).unwrap();
        assert_eq!(out.text, "hello world", "超时按原文放行");
        assert!(t.elapsed() < Duration::from_millis(350), "不得等模型跑完");
    }

    #[test]
    fn punctuation_failure_releases_the_raw_text() {
        let mut a = asr(Punct::new(Err(()), 0), 500);
        let out = a.transcribe(&[0.0], 16_000).unwrap();
        assert_eq!(out.text, "hello world");
    }

    #[test]
    fn worker_is_idle_after_a_timed_out_call() {
        let mut a = asr(Punct::new(Ok("hello, world."), 120), 30);
        assert_eq!(a.transcribe(&[0.0], 16_000).unwrap().text, "hello world");
        // 需要等上一次推理真正跑完（120 ms 的模型调用 + 共享 runner 上的调度推迟）。
        // 死等某个固定时长在慢机器上会不够（CI 曾因此抖动）——按截止时间轮询：
        // worker 还能干活就一定等到它，真的卡死才在 3 s 后失败。
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let text = a.transcribe(&[0.0], 16_000).unwrap().text;
            if text == "hello, world." {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "worker 超时后一直没有恢复：最后返回 {text:?}"
            );
        }
    }

    #[test]
    fn already_punctuated_text_skips_the_model() {
        let mut a = PunctuatedAsr::with_budget(
            Box::new(Raw("你好。")),
            Some(Box::new(Punct::new(Ok("ignored"), 0))),
            Duration::from_millis(500),
        );
        let out = a.transcribe(&[0.0], 16_000).unwrap();
        assert_eq!(out.text, "你好。");
    }
}
