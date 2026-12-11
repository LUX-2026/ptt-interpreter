//! 旁听 actor 本体：单个 tokio 任务串行处理一个 mpsc 队列（控制消息、子任务结果）与采集帧。
//!
//! 决策全在 `ptt_core::step`（由 `AppState` 持有，经 [`ListenFeedback`] 回灌事件）；本任务只把状态机返回的
//! `Action` 落成 IO，并把识别/翻译/采集结果作为事件回灌。子任务带 `epoch`，与当前不符（暂停/会话结束/一键全停后
//! 的迟到结果）即丢弃——状态机侧同时因在途集合清空而不受理，两道保险（见 docs/pitfalls.md 第 6 条）。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_asr::{CratePinyin, HotwordConfig, HotwordCorrector};
use ptt_audio::{Segment, Segmenter, VadConfig};
use ptt_core::backlog::{BacklogInput, BacklogLevel, BacklogTracker};
use ptt_core::catchup::{AsrSpill, AsrStatus, Submit, TtsPlanner, ORDER_WAIT_MS};
use ptt_core::echo_guard::CaptureEchoGuard;
use ptt_core::listen_unread::{ListenTtsGate, TtsPauseReason, UnreadBuffer, UNREAD_MAX};
use ptt_core::ptt_ux::guards::{check_spoken_lang, LangHintGate};
use ptt_core::state::{ListenSource, ModelRole};
use ptt_core::types::PermKind;
use ptt_core::{Action, AppError, Config, ErrorCode, Event, Lang, PcmRef, UiEvent, UtteranceId};
use ptt_platform::{
    AudioFrame, CaptureEvent, CaptureHandle, CaptureOpts, DeviceId, FrameSource, MicOpts,
    PermKind as PlatformPermKind, PermState, PlatformError, TapProbe, TccPreflight,
};
use ptt_store::{ChainKind, NewUtterance, Stage};
use ptt_translate::prompt::{build_request, Hotword, PromptOptions};
use ptt_translate::{ContextTurn, TranslateError, TranslateRequest, TranslateResponse, Translator};
use tokio::sync::{broadcast, mpsc, Semaphore};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::draft::{DraftSink, DraftWorker, DRAFT_THROTTLE};
use super::echo_match;
use super::health::{HealthChange, HealthThresholds, ListenHealthTracker};
use super::lang::detect_by_script;
use super::noise_gate;
use super::ports::{
    AsrOut, BacklogEvent, CloudAudioSink, DraftStage, DynVad, LangHintEvent, ListenAsr,
    ListenHealthEvent, PatchField, PatchStatus, Secret, SpeakerTag, SubtitleDraft, SubtitleExtras,
    SubtitleFinal, SubtitlePatch,
};
use super::save_guard::{SaveChange, SaveGuard};
use super::spill::SpillStore;
use super::status::{derive_permission, permission_snap, resolve_source, StreamCounters};
use super::{ListenDeps, Shared};
use crate::quick::RoomLegSnap;
use crate::quick::{ListenSourceActual, ListenStatusSnap, SystemAudioPermission};
use crate::speak::audio::{downmix_mono, StreamResampler};
use crate::speak::gate::GatePath;

const ASR_RATE: u32 = 16_000;
/// 草稿通道：说话起点前补的前导音频（样本；0.4s），免得吞掉首字。
const DRAFT_PREROLL: usize = 6_400;
/// 草稿通道留存的“本段语音”音频上限（样本；45s），切句后重喂用。
const DRAFT_AUDIO_CAP: usize = 16_000 * 45;
/// 峰值低于此值视为静音（被回声门控置零的段）：不送 ASR。
const SILENCE_PEAK: f32 = 1e-4;
/// 上下文历史最多保留的轮数（再多也不会喂给翻译：`clamp_context_turns` 上限 20）。
const HISTORY_CAP: usize = 20;
/// VAD 推理失败后多久重建 `Segmenter`（X-05）：`tick` 的倍数（生产 500ms×2 = 1s；测试用小 tick 加速）。
const VAD_RETRY_TICKS: u32 = 2;
/// 连续失败达到此次数才升级为“语音模型不完整”横幅并停止自动重建（X-05；任一次重建后稳定跑过 `VAD_STABLE_PUSHES` 帧即清零）。
const VAD_FAIL_BANNER: u32 = 3;
/// 重建后连续成功推理多少次视为稳定（约 2 秒音频），失败计数清零。
const VAD_STABLE_PUSHES: u32 = 20;
/// 旁听侧连续 N 句最终翻译失败即降级到原声（R10；成功一句清零）。
const TRANSLATE_BROKEN_AFTER_FINAL_FAILS: u32 = 2;

/// 非流式翻译的应用层兜底上限：路由器内部每次尝试已有单次超时与重试，这里给**整次调用**封顶，
/// 避免任何翻译器（尤其系统翻译 helper）永久挂起把字幕链拖死。留出重试退避余量，不掐断内部重试。
fn tr_call_deadline(single: Duration, max_retries: u32) -> Duration {
    single
        .saturating_mul(max_retries.saturating_add(1))
        .saturating_add(Duration::from_secs(2))
}

/// 非流式翻译 + 应用层超时（spec/errors.md：`E_TR_TIMEOUT`）。
async fn translate_nonstream(
    tr: &dyn Translator,
    req: &TranslateRequest,
    deadline: Duration,
) -> Result<TranslateResponse, TranslateError> {
    match tokio::time::timeout(deadline, tr.translate(req)).await {
        Ok(r) => r,
        Err(_) => Err(TranslateError::new(ptt_translate::TrKind::Timeout)),
    }
}

/// L5 档的固定常量（spec/state-machine/03：不读 `voice.catchup.pause_after_s`，该键是历史键、不生效）。
/// L5 只决定“只读最新/倍速”，不再暂停朗读（暂停口径见 spec/ipc/08「唯一句数口径」，票 20）。
const L5_AFTER_S: u32 = 30;
/// 补译失败/排队后多久自动重试一次（X-08：熔断/LLM 故障恢复后无“联网边沿”触发，靠定时重试；熔断的半开探测也由这次调用承担）。
/// `tick` 的倍数（生产 500ms×30 = 15s）。
const BACKFILL_RETRY_TICKS: u32 = 30;
/// 说话人标注等待上限（AC-03）：超时按 `Failed` 丢弃结果，字幕定稿不等待；标注迟到也不改写文本。
const DIAR_TIMEOUT: Duration = Duration::from_secs(5);
/// 翻译发起前等标注的上限（AC-03 major b）：标注未到时最多等这么久；超时按无标签发起，
/// 之后标签到达只补 `subtitle_patch`，不回填提示词与译文。
const DIAR_PROMPT_WAIT: Duration = Duration::from_millis(200);

/// 短段合并兜底定时器在窗口剩余部分之外额外留的时间：正常由音频推进释放，
/// 只有采集停摆（不再来帧）时才靠它避免暂缓句永远不翻。
const MERGE_STALL_TIMEOUT: Duration = Duration::from_secs(1);

/// 一次说话人标注的结果（AC-03）。`Stale(epoch)` = 会话/代际已变，结果按过期丢弃。
pub(super) enum DiarResult {
    Ok(SpeakerTag),
    None,
    Failed,
    Stale(u64),
}

/// 一句已识别文本的标注等待槽：`tag` 晚到，`final_seen` = `subtitle_final` 已发出（之后的标注只能发 patch）。
#[derive(Default)]
struct DiarSlot {
    /// 本次标注尝试的序号：同一句可能因重识别重起标注，旧尝试晚到的结果必须丢弃，
    /// 不能改/摘新尝试的槽（否则会把旧标签贴到这一句上）。
    attempt: u64,
    tag: Option<SpeakerTag>,
    /// 标签**产生**的时刻（标注任务给出结果的瞬间）。只有不晚于窗口截止的标签能进提示词；
    /// 消息什么时候被 actor 处理不参与判断（慢机器上的调度顺序不能改变决定）。
    tag_at: Option<Instant>,
    finished: bool,
    final_seen: bool,
    /// 本句的翻译已为等标注让过一次路（只等一次，重试/补发起不再等）。
    prompt_waited: bool,
}

/// 该句的翻译是否该先让标注一步：标注开启、槽在、还没有标签、标注没结束，且本句没让过。
/// 标注未开启时第一个条件即返回，翻译路径不产生任何等待。
fn should_wait_for_diar(tagger_on: bool, slot: Option<&DiarSlot>) -> bool {
    tagger_on && slot.is_some_and(|d| !d.prompt_waited && d.tag.is_none() && !d.finished)
}

/// 一次等标注窗口（AC-03）：`started` 只用于超时日志；`attempt` 是开启窗口时的**识别尝试代际**，
/// 定时器消息带回它——旧尝试的定时器不得放行新尝试的翻译（#128、#129）。
struct DiarWait {
    started: Instant,
    attempt: u64,
}

/// 提示词里的说话人**决定**（AC-03）：定下后不再改变。
///
/// 窗口到期仍无标签就把 [`PromptSpeaker::NoLabel`] 写死；此后再到的标签只能上屏/补 patch。
/// 翻译请求只读这个快照，**绝不读 `Utt::speaker`**——后者是显示值，会随后到的标签变化，
/// 读它会让「超时后到的标签」从排队/重试路径漏进提示词。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum PromptSpeaker {
    /// 还没决定（本句尚未请求翻译）。
    #[default]
    Pending,
    /// 已封口：提示词不带说话人。
    NoLabel,
    /// 窗口内等到的标签。
    Label(String),
}

/// 定稿释放位的 1.5s 逃生口检查周期（01c:21）：≤200ms，保证前句译文在途时
/// 后句最多等 `ORDER_WAIT_MS` 再加一个周期；只在「有阻塞且后句已 ready」时才排队。
const FINAL_WAIT_CHECK: Duration = Duration::from_millis(200);

/// 发给 actor 的消息。
pub(super) enum Msg {
    Actions(Vec<Action>),
    Ui(Vec<(ptt_core::Chain, UiEvent)>),
    Config(Box<Config>),
    SessionStarted(u64),
    /// 应用启动后旁听常开（无记录）：旁听健康等从这里起算；此后 `SessionStarted/Ended` 只代表记录区间。
    LiveStarted,
    SessionEnded,
    Panic,
    /// 房间麦 AEC 起不来（AC-02）：最多上报一次 `aec_degraded`。
    AecDegraded,
    /// 采集已订阅（阻塞线程刚拿到帧/事件接收端，tap 可能还没开）：actor 立即开始收帧，避免广播缓冲吞掉开头。
    CaptureSubscribed {
        gen: u64,
        frames: broadcast::Receiver<AudioFrame>,
        events: broadcast::Receiver<CaptureEvent>,
    },
    /// tap 已打开（或启动失败）。`gen` 与 [`Self::CaptureSubscribed`] 同代；`src` 是开它的采集源
    /// （房间麦与系统 tap 是两个独立实例，迟到的句柄必须交回开它的那一个）。过期的结果要负责把句柄停掉。
    CaptureStarted {
        gen: u64,
        src: CapSrc,
        /// 本次启动因云端接管而延迟本地 ASR/VAD 加载（M7）。
        deferred: bool,
        /// 本次房间麦是否请求了 AEC（AC-02）：成功打开即表示回声由平台消除，播报不再暂停送帧。
        aec: bool,
        /// #153：系统腿权限证据（`src == System` 且有读）；`room` 腿为 `None`。
        perm_evidence: Option<(TccPreflight, Option<ptt_platform::PResult<TapProbe>>)>,
        result: Result<CaptureHandle, AppError>,
    },
    /// #163：平台报系统音频权限变了（`granted` 是事件方向，不是重读结论）。
    SystemAudioPermChanged {
        granted: bool,
    },
    /// #163：运行中权限变化后在阻塞线程重读的系统音频证据（读法与启动相同）。
    /// `gen` 过期或已停采集时丢弃，不覆盖新一轮采集的结论。
    PermEvidenceRefreshed {
        gen: u64,
        pre: TccPreflight,
        tap: Option<ptt_platform::PResult<TapProbe>>,
    },
    /// 识别/VAD/草稿引擎已装载（冷启动时 tap 已先开，期间的帧在 `startup_buf` 里等它）。
    EnginesReady(Box<EngineSet>),
    CaptureStopped,
    /// 草稿线程的新假设（`gen` 过滤迟到结果；文本是用户语音内容，不得进日志）。
    DraftText {
        gen: u64,
        text: String,
        terminator_s: Option<f32>,
    },
    AsrDone {
        epoch: u64,
        utt: u64,
        res: Result<AsrOut, AppError>,
        /// 识别失败时带回这一句的音频（落盘保留，供“重新识别”，N-286）；成功恒 `None`。
        pcm: Option<Vec<f32>>,
    },
    /// 说话人标注晚到（AC-03）：字幕定稿已先行，`Ok` 只补 `subtitle_patch{field:"speaker"}`。
    DiarDone {
        epoch: u64,
        utt: u64,
        /// 这次标注尝试的序号（见 [`DiarSlot::attempt`]）。
        attempt: u64,
        /// 标注**实际给出结果**的时刻：判断是否赶在 200ms 窗口内，只看它，不看消息到达顺序。
        at: Instant,
        res: DiarResult,
    },
    /// 用户要求重新识别某句（G18 `asr_retry`，N-286）。
    RetryAsr(u64),
    /// 系统翻译不可用横幅「重试」（票 19 遗留②）：失败句重回补译队列并立即尝试；
    /// `None` = 当前队列里的所有失败句。同步回执供命令层给出明确错误码。
    RetrySystemMt {
        utt: Option<u64>,
        reply: tokio::sync::oneshot::Sender<super::RetrySystemMtReply>,
    },
    TrDone {
        epoch: u64,
        utt: u64,
        res: Result<TranslateResponse, TranslateError>,
    },
    Retry {
        epoch: u64,
        utt: u64,
    },
    /// 短段合并窗口到期：释放暂缓的翻译（段尾无句末标点且下一段没来）。
    MergeDeadline {
        epoch: u64,
        utt: u64,
        gen: u64,
    },
    /// 定稿释放位到点检查（01c:21 的 1.5s 逃生口；约 200ms 一次，只在下一条消息里再排队）。
    FinalWait {
        epoch: u64,
    },
    /// 稳定前缀续译完成（`gen` = 草稿流代际，切句后丢弃迟到结果）。
    PrefixDone {
        epoch: u64,
        utt: u64,
        gen: u64,
        res: Result<TranslateResponse, TranslateError>,
    },
    /// 译文流式增量（`subtitle.trans_stream`；`reset=true` = 之前发的增量作废，前端清空译文行）。
    TrDelta {
        epoch: u64,
        utt: u64,
        text: String,
        reset: bool,
    },
    TtsDone {
        epoch: u64,
        res: Result<(), AppError>,
    },
    /// 补译完成；`epoch` = 补译代际（会话开始/结束 +1，迟到结果丢弃，V2-03）。
    BackfillDone {
        epoch: u64,
        utt: u64,
        res: Result<TranslateResponse, TranslateError>,
    },
    /// VAD 重建结果（X-05）：失败后在阻塞线程里新建引擎，回到 actor 重装 `Segmenter`。
    VadRebuilt(Result<Box<dyn ptt_audio::VadEngine + Send>, ptt_audio::VadError>),
    /// 同室双路（both）房间腿：订阅已建（帧/事件接收端交回 actor）。
    RoomSubscribed {
        gen: u64,
        frames: broadcast::Receiver<AudioFrame>,
        events: broadcast::Receiver<CaptureEvent>,
    },
    /// 同室双路（both）房间腿：设备已打开（或启动失败）。失败只停房间腿，系统声音腿继续。
    RoomStarted {
        gen: u64,
        /// 本次房间麦是否请求了 AEC（AC-02）。
        aec: bool,
        result: Result<CaptureHandle, AppError>,
    },
    /// 同室双路（both）房间腿的 VAD 引擎已创建。
    RoomVadReady {
        gen: u64,
        vad: Result<Box<dyn ptt_audio::VadEngine + Send>, ptt_audio::VadError>,
    },
    /// 同室双路去重：房间句等待系统句的时间窗到期，仍未被判回声 → 放行。
    RoomHoldDue {
        utt: u64,
        gen: u64,
    },
    /// 字幕窗是否因共享屏幕被隐藏（`listen_health.sharing_hidden` 的输入，T-0050A）。
    SharingHidden(bool),
    /// GA-3：外放退化时最后一句播完 + `audio.cooldown_ms` 到期，恢复旁听采集。
    PlaybackResumeDue(u64),
    /// `tts_replay`：把补读缓存里的译文重新排队朗读（T-0056）。
    Replay {
        utt: u64,
        text: String,
    },
    /// 字幕行内「听」已起播（`subtitle_listen`）：把该句从未念缓冲清掉，不再重复提示。
    MarkSpoken {
        utt: u64,
    },
    /// `listen_replay_unread`：从最早未念句开始回放到耳机（不写虚拟麦）。
    ReplayUnread,
    /// 独立暂停原因（LE-1 / BA-6）：与句数口径、发言让路互不覆盖。
    PauseReason {
        reason: TtsPauseReason,
        on: bool,
    },
    /// 试听优先（N-1127 / Q98）：停当前朗读并把队列暂存，试听结束按原顺序续播（不标 skipped）。
    PreviewYield(bool),
    /// 面板「继续听译文」：立即恢复（清发言让路与句数暂停闸），不补念积压旧句。
    ManualResume,
    /// 用户编辑了译文（X-13）：把翻译上下文里那一轮的译文换成新文本。
    EditContext {
        raw: String,
        text: String,
    },
    /// 翻译前等标注到期（AC-03 major b）：按无标签继续发起翻译。
    /// `attempt` = 开启这个窗口时的识别尝试代际；旧尝试的定时器一律作废（#128、#129）。
    DiarPromptWaitDone {
        epoch: u64,
        utt: u64,
        attempt: u64,
    },
    /// 测试专用：查询某句的标注槽是否还在（`#[cfg(test)]`，不进发布构建）。
    #[cfg(test)]
    QueryDiar {
        utt: u64,
        reply: tokio::sync::oneshot::Sender<bool>,
    },
    /// 测试专用：查询某句是否还有等标注窗口（`#[cfg(test)]`）。
    #[cfg(test)]
    QueryDiarWait {
        utt: u64,
        reply: tokio::sync::oneshot::Sender<bool>,
    },
    /// 测试专用：查询某句当前等标注窗口的代际（`#[cfg(test)]`）。
    #[cfg(test)]
    QueryDiarWaitAttempt {
        utt: u64,
        reply: tokio::sync::oneshot::Sender<Option<u64>>,
    },
    /// 测试专用：查询某句的标注槽是否已产出标签（`#[cfg(test)]`）。
    #[cfg(test)]
    QueryDiarTag {
        utt: u64,
        reply: tokio::sync::oneshot::Sender<bool>,
    },
    /// 测试专用：查询某句的翻译是否已在途（`#[cfg(test)]`）。
    #[cfg(test)]
    QueryTrInflight {
        utt: u64,
        reply: tokio::sync::oneshot::Sender<bool>,
    },
    /// 测试专用：查询某句是否在翻译暂缓队列里（`#[cfg(test)]`）。
    #[cfg(test)]
    QueryTrDeferred {
        utt: u64,
        reply: tokio::sync::oneshot::Sender<bool>,
    },
    /// 测试专用：按当前句状态摘除一句（模拟“取消/摘除”，`#[cfg(test)]`）。
    #[cfg(test)]
    CancelUtt {
        utt: u64,
    },
    /// 测试专用：为某句补一份“保留的落盘音频”并立即重新识别（模拟 N-286 重新识别，`#[cfg(test)]`）。
    #[cfg(test)]
    RetryForTest {
        utt: u64,
        pcm: Vec<f32>,
    },
    /// 测试专用：取消并立即重新识别（同一个 actor 消息内完成，避免定时器插到两条消息之间；`#[cfg(test)]`）。
    #[cfg(test)]
    CancelRetryForTest {
        utt: u64,
        pcm: Vec<f32>,
    },
    /// 测试专用：直接调用 `spawn_translate_now`（验证发起路径的不变量，`#[cfg(test)]`）。
    #[cfg(test)]
    TranslateNowForTest {
        utt: u64,
    },
    /// 测试专用：按指定代际投递一次等标注到期（`#[cfg(test)]`）。
    #[cfg(test)]
    FireDiarWait {
        utt: u64,
        attempt: u64,
    },
}

/// 引擎装载结果（在阻塞线程里加载模型；采集已在此之前打开，见 [`Actor::start_capture`]）。
pub(super) struct EngineSet {
    gen: u64,
    asr: Option<Result<Box<dyn ListenAsr>, ptt_asr::AsrError>>,
    draft: Option<Result<Box<dyn ptt_asr::StreamingAsr + Send>, ptt_asr::AsrError>>,
    vad: Result<Box<dyn ptt_audio::VadEngine + Send>, ptt_audio::VadError>,
}

enum CapState {
    Idle,
    /// 阻塞线程正在订阅/打开 tap、装载引擎。
    Starting,
    /// tap 已开、引擎还在装载：帧先进 `startup_buf`，就绪后按序补喂 VAD（N-1056 冷启动丢首句）。
    Warming(CaptureHandle),
    Running(CaptureHandle),
    Stopping,
}

/// 冷启动缓冲上限（帧数）：tap 先开、模型后装载，这段时间的声音先缓存。按 20 ms/帧算约 20 s，
/// 实测模型装载 1–3 s，余量足够。满了丢**最新**帧：优先保住最前面的首句（N-1056）。
const STARTUP_BUF_MAX: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum UttPhase {
    Asr,
    Translating,
}

struct Utt {
    phase: UttPhase,
    ended: Instant,
    /// 这一句来自哪条腿（票 A3）：`Shadow` 只可能是 both 的房间腿。
    leg: Leg,
    /// 句段在墙钟上的起止（毫秒；去重时间窗用，和字幕延迟的 `ended` 无关）。
    started_at_ms: u64,
    ended_ms: u64,
    speaker: String,
    speaker_uncertain: bool,
    raw: String,
    dst: Option<String>,
    attempts: u32,
    store_id: Option<i64>,
    /// 翻译发起时刻（延迟分段计时用；含等翻译并发许可的时间）。
    tr_t0: Option<Instant>,
    /// 本句「可以开始翻译」的时刻（识别完成）。等标注的 200ms 窗口从这里起算：
    /// 用请求翻译的时刻算，调度/名额造成的迟到会把窗口整体推后，迟到的标签就挤得进来。
    translatable_at: Instant,
    /// 是否已记过「首译上屏」（第一段译文草稿真的出现在屏幕；不是定稿到达）。
    tr_first_shown: bool,
    /// 逐句判方向（`lang.per_sentence`）判定这句已是我的语言：不调翻译，原文直接作译文。
    same_lang: bool,
    /// 该句实际使用的翻译引擎（`Some("system_mt")` = 系统翻译兜底）；一旦标出不被后续补译改写。
    engine: Option<String>,
    /// 该段音频的绝对起止样本（合并窗口按音频时间线算，不用墙钟）。
    seg_start_sample: u64,
    seg_end_sample: u64,
    /// 翻译被暂缓（段尾无句末标点，等待下一段合并或窗口到期）。
    held: bool,
    /// 暂缓期间状态机已发过 `StartTranslate`：释放时直接翻译，不再等一次 Action。
    start_requested: bool,
    /// 已合并进来的段数（含自身；≥2 停止继续合并，防长句无限增长）。
    merge_count: u8,
    /// 提前切句（`Segmenter::early_cut`）切出的 forced 段：不参与短段合并暂缓，识别完立即定稿。
    forced: bool,
    /// 这一句在被打断时收尾（卡 20）：新语音起点已到来、本句尚在识别；已识别部分照常定稿，不丢弃。
    interrupted: bool,
    /// 提示词里的说话人快照（AC-03）：发起翻译时定死，排队/重试/晚到的标签都改不了它。
    /// 超时封口 = [`PromptSpeaker::NoLabel`]；显示用的 `speaker` 照常随后到的标签更新。
    prompt_speaker: PromptSpeaker,
    /// 识别尝试代际（#128）：由 actor 级计数器 `diar_seq` 分配，全局唯一且单调（句被重建也拿不到
    /// 旧值）。每次进入 ASR 换新值；等标注窗口与提示词快照都属于一次尝试，旧代际的定时器消息一律作废。
    asr_attempt: u64,
    /// 落盘补识别后回填的句子（ORD-4）：以 `subtitle_final{late:true}` 发出，不参与“严格递增”规则。
    late: bool,
}

/// 已到、等待前面句子的普通定稿快照。
///
/// 释放可能晚于 `PersistUtterance`（该动作会把已定稿句从 `utts` 摘掉），所以到达时就把字段取下来，
/// 放行时不再读 `utts`。`ended` 保留，`ended_ago_ms` 按真正发出的时刻算。
struct PendingFinal {
    speaker: String,
    speaker_uncertain: bool,
    raw: String,
    translated: Option<String>,
    same_lang: bool,
    engine: Option<String>,
    interrupted: bool,
    ended: Instant,
}

/// 普通定稿的有序释放（T-ORD-1）。
///
/// 准入闸只保证「识别按序」，翻译并发 2 时靠后句可以先译完、先到 `TrOk`；`subtitle_final`
/// 立即发出就会乱序（同语言旁路与失败路径同理）。这里在每个识别受理的句子上登记一个释放位，
/// 定稿事件先排队，只有所有更小 `utt_id` 都已释放或进入终态（失败/空/抑制/并入合并）才发。
/// `late`（落盘补识别）不进这个序列：它按原 `utt_id` 原位补录，不参与严格递增。
///
/// **1.5s 逃生口（01c:21）**：前句译文迟迟不回时不能无限期压住后句。最小释放位未 ready、
/// 且后面已有 ready 句时开始计时，超过 `ORDER_WAIT_MS` 就把前句按「译文待补」（`translated=null` +
/// `translation_pending=true`）先行定稿并放行后句；前句译文随后到达时只走 `subtitle_patch` 原位补回，
/// 不再发第二条 final。
/// 这是全仓**唯一**的定稿释放实现（`ptt_core::catchup` 里旧的 `OrderedRelease` 已删除）。
#[derive(Default)]
struct FinalOrder {
    /// 已受理、尚未定稿也未进入终态的 id。
    owed: BTreeSet<u64>,
    /// 定稿已到、等待前面 id 的 id 及其快照。
    ready: BTreeMap<u64, PendingFinal>,
    /// 已走 1.5s 逃生口先行定稿（译文待补）的 id：后续译文只补 patch。
    escaped: BTreeSet<u64>,
    /// 当前被等待的最小 id 及开始等待时刻（仅在该 id 未 ready、后面已有 ready 句时计时）。
    waiting_since: Option<(u64, Instant)>,
}

impl FinalOrder {
    /// 识别受理（`Submit::Queued`）：登记释放位；同一 id 重复受理幂等。
    fn admit(&mut self, utt: u64) {
        self.owed.insert(utt);
    }

    /// 定稿事件已到：进入等待队列（`late` 不走这里）。
    fn ready(&mut self, utt: u64, p: PendingFinal) {
        self.owed.insert(utt);
        self.ready.insert(utt, p);
    }

    /// 终态但没有 final：推进释放位，避免后面的句子永远等。
    fn done(&mut self, utt: u64) {
        self.owed.remove(&utt);
        self.ready.remove(&utt);
        // `escaped` 不在这里清：逃生口定稿已经发过，之后哪怕再来一条终态，
        // 也不能让同句的迟到定稿走回普通路径再发第二条 final。
    }

    /// 取下一个可释放的 id：它是已到定稿的最小 id，且没有更小的未终态 id。
    ///
    /// `exists` = 该 id 仍在 actor 的句子表里；不在（终态路径漏登记）也推进——
    /// 卡住后面的定稿比漏一个终态更糟，宁可在这里兜底。
    fn next_releasable(&mut self, exists: impl Fn(u64) -> bool) -> Option<u64> {
        loop {
            let min = *self.owed.first()?;
            if self.ready.contains_key(&min) {
                self.owed.remove(&min);
                self.waiting_since = None;
                return Some(min);
            }
            if !exists(min) {
                self.owed.remove(&min);
                self.waiting_since = None;
                continue;
            }
            return None;
        }
    }

    /// 当前是否被「最小 owed 句译文未到、后面已有 ready 句」挡住。
    fn blocked(&self, exists: &impl Fn(u64) -> bool) -> Option<u64> {
        let min = *self.owed.first()?;
        if self.ready.contains_key(&min) || !exists(min) || self.ready.is_empty() {
            return None;
        }
        Some(min)
    }

    /// 1.5s 逃生口：被挡住的等待位到点后，把最小 id 按「译文待补」放行。
    ///
    /// 返回的 id 已从释放位摘除并记入 `escaped`；调用方发一条 `translated=null` 的定稿。
    fn escape_due(&mut self, now: Instant, exists: &impl Fn(u64) -> bool) -> Option<u64> {
        let Some(min) = self.blocked(exists) else {
            // 没有阻塞（前句已 ready / 已终态 / 后面没有等在后面的句子）：停止计时。
            self.waiting_since = None;
            return None;
        };
        let since = match self.waiting_since {
            Some((id, t)) if id == min => t,
            // 换了一个被等的 id：从这一刻起算。
            _ => {
                self.waiting_since = Some((min, now));
                return None;
            }
        };
        if now.saturating_duration_since(since) < Duration::from_millis(ORDER_WAIT_MS) {
            return None;
        }
        self.owed.remove(&min);
        self.escaped.insert(min);
        self.waiting_since = None;
        Some(min)
    }

    /// 该句是否已走逃生口；是则摘掉标记（该句迟到的定稿只补 patch）。
    fn take_escaped(&mut self, utt: u64) -> bool {
        self.escaped.remove(&utt)
    }

    /// 放行已取出的 id 的快照。
    fn take_ready(&mut self, utt: u64) -> Option<PendingFinal> {
        self.ready.remove(&utt)
    }

    /// epoch 清空（暂停/会话结束）时与准入闸一起重置。
    fn reset(&mut self) {
        self.owed.clear();
        self.ready.clear();
        self.escaped.clear();
        self.waiting_since = None;
    }
}

/// 草稿通道状态（只在草稿启用且流式模型加载成功时存在）。
struct DraftState {
    worker: DraftWorker,
    /// 非说话期的最近音频（前导环）。
    pre: Vec<f32>,
    /// 本段语音自喂入起的全部样本（切句后从切点重喂）。
    audio: Vec<f32>,
    /// `audio[0]` 的绝对样本序号（与 `Segmenter` 同一时间线）。
    stream_start_abs: u64,
    feeding: bool,
    /// 已为 `next_utt` 发过带原文的草稿事件（句尾沿用，取消时撤掉）。
    shown: bool,
    text: String,
    /// 上一次草稿假设里最新句末终止符的时间（相对 `stream_start_abs`，秒）。
    last_terminator_s: Option<f32>,
    /// 长草稿自切（卡 09，移植 Cicada）：边界首次出现时刻与切点状态。
    cut: ptt_audio::draft_cut::DraftCutter,
    /// 本段说话起点（延迟日志：说话中首个草稿字出现时间）。
    onset: Option<Instant>,
    /// 稳定前缀（LocalAgreement）与续译累计（N-1114）。
    stable: ptt_asr::HypothesisBuffer,
    /// 已提交给续译的稳定原文（完整前缀）。
    stable_src: String,
    /// 已上屏的稳定前缀译文（累计）。
    stable_dst: String,
    /// 稳定前缀续译在途（避免同一段并发多次）。
    prefix_busy: bool,
    /// 在途续译请求覆盖到的完整稳定原文（完成后据此推进 `stable_src`）。
    prefix_req_src: String,
    /// 首次稳定前缀译文上屏前需要清空已有译文行。
    prefix_cleared: bool,
    /// 上一次看到的稳定前缀（用于 `agree_n` 连续一致计数）。
    stable_seen: String,
    stable_hits: u8,
}

struct BackfillItem {
    utt: u64,
    raw: String,
    speaker: String,
    store_id: Option<i64>,
    /// 这一句补译已失败的次数（只数“句子自己的问题”和反复的基础设施失败，配置/额度类不计，R-B2）。
    fails: u32,
}

/// 补译队列上限：超过就丢最旧的（长时间断网/故障不让队列和内存无限增长，R-B2）。
const BACKFILL_MAX: usize = 200;
/// 已放行房间句的保留条数上限（晚到系统句判重用，N-1291）。只限内存、不设时间窗：
/// 系统句可能因识别积压/落盘补识别晚于保持窗口任意久，判重本身只看 ±`WINDOW_MS` 的音频时间。
const RELEASED_ROOM_MAX: usize = BACKFILL_MAX;
/// 乱码/被拒（`TrKind::Bad`）的句子最多补译这么多次，之后放弃（继续重试只会反复调付费 API）。
const BACKFILL_BAD_MAX: u32 = 2;
/// 其它可重试失败（超时/断网/5xx/限流）单句连续失败这么多次后移到队尾，让别的句子先补。
const BACKFILL_ROTATE_AFTER: u32 = 3;

#[derive(Clone)]
struct TtsItem {
    /// 句 id：`tts_skipped` 据此归因（P3-v2-03-a）。
    utt: u64,
    text: String,
    /// 译文语言（入队时的 `lang.mine`；之后改设置不影响已排队的句子）。
    lang: Lang,
    enq: Instant,
}
/// 旁听译文流的增量接收端：只入队（不阻塞、不记文本），由 actor 统一发字幕草稿事件。
struct ListenDeltaSink {
    tx: mpsc::UnboundedSender<Msg>,
    epoch: u64,
    utt: u64,
}

impl ptt_translate::StreamSink for ListenDeltaSink {
    fn delta(&self, text: &str) {
        let _ = self.tx.send(Msg::TrDelta {
            epoch: self.epoch,
            utt: self.utt,
            text: text.to_string(),
            reset: false,
        });
    }
    fn reset(&self) {
        let _ = self.tx.send(Msg::TrDelta {
            epoch: self.epoch,
            utt: self.utt,
            text: String::new(),
            reset: true,
        });
    }
}

/// 来自配置的运行参数（`Msg::Config` 刷新）。
#[derive(Clone)]
struct Cfg {
    peer: Lang,
    mine: Lang,
    context_turns: usize,
    /// `llm.tasks.translate.ctx_max_chars`：上下文总字符第二道闸（P2-G）。
    context_max_chars: usize,
    /// 会议背景固定段（`llm.tasks.translate.use_background` 开时；N-381）。
    background: Option<String>,
    max_retries: u32,
    vad: VadConfig,
    translate_concurrency: usize,
    /// `pipeline.translate_queue_max`：同时在途（执行 + 等并发许可）的句数上限，超出的句先按原文上屏、FIFO 等发起。
    translate_queue_max: usize,
    /// `listen.voice`（听译文）：决定“被闸住的句子”是否要标“未朗读”。
    listen_voice: bool,
    /// `pipeline.tts_queue_max`：旁听朗读队列硬上限（X-04）。
    tts_queue_max: usize,
    /// `voice.catchup.enabled/tts_expire_s/skip_to_latest`（X-04：过期作废、L2 只读最新）。
    catchup: bool,
    tts_expire_s: u32,
    skip_to_latest: bool,
    /// `voice.catchup.max_rate`：追赶倍速上限（U4b/N-030，默认 1.3）。
    max_rate: f32,
    /// 对方热词（`hotwords.peer`，B93/V2-10）：`hotwords.enabled` 关则为空。
    hotwords: Vec<HotwordEntry>,
    hotwords_pinyin: bool,
    /// `listen.early_split`：草稿出现句末终止符时提前切句（草稿关闭时不生效）。
    early_split: bool,
    /// `listen.merge_gap_ms`：段尾无句末标点且下一段在窗口内 → 合并为一个翻译单元（0=关闭）。
    merge_gap_ms: u64,
    /// `listen.stable_prefix.enabled/min_chars/agree_n`：草稿稳定前缀续译（P2，N-1114）。
    stable_prefix: bool,
    stable_min_chars: usize,
    stable_agree_n: u8,
    /// `pipeline.asr_queue_max`：识别队列深度，超出落盘后台补识别（N-286，ADR-0008）。
    asr_queue_max: usize,
    /// `privacy.audio_retention_hours`：落盘待补/失败音频的保留期。
    audio_retention_hours: u64,
    /// `lang.per_sentence` / `lang.uncertain`：逐句判语种（V2-15）。旁听只用它决定“这句已是我的语言就不翻译”；
    /// `drop` 对旁听不生效（丢掉对方说的话风险太大，按 `ask` 处理）。
    per_sentence: bool,
    uncertain: crate::speak::lang_dir::Uncertain,
    /// `subtitle.trans_stream`：旁听译文边翻译边显示（N-741）。
    trans_stream: bool,
    /// 翻译单次超时（`llm.tasks.translate.timeout_s`）：流式的首 token/停滞上限沿用它（不把慢网用户的长超时收紧）。
    tr_timeout: Duration,
    /// `audio.cooldown_ms`：GA-3 外放退化时，最后一句播完到恢复采集的冷却。
    audio_cooldown_ms: u64,
    /// `link.listen.source`（ADR-0023）：`system` = 系统声音 tap；`room`/`both` = 房间麦。
    listen_source: ListenSource,
    /// `link.listen.room_mic`：房间麦输入设备 UID（空/缺省 = 未选；**不回落**系统默认输入，票 80）。
    room_mic: Option<String>,
    /// `link.listen.apps`（票 A6）：只采这些应用（bundle id）；空 = 全部应用（自身始终排除）。
    apps: Vec<String>,
    /// `link.listen.trim_output_mic_channels`（AC-01）：tap 输出混进麦克风声道时裁掉。
    trim_output_mic_channels: bool,
    /// `link.listen.aec`（AC-02）：房间麦回声消除；实际是否启用还要看输出是不是耳机类。
    aec: bool,
}

/// 一条对方热词：`term` 用于识别后校正与翻译提示词命中，`target` 为期望译法（可空）。
#[derive(Clone, PartialEq, Eq)]
struct HotwordEntry {
    term: String,
    target: String,
}

/// `link.listen.apps`：去空白、去空项、保序去重（bundle id 大小写敏感）。
fn parse_listen_apps(c: &Config) -> Vec<String> {
    let Some(arr) = c.get("link.listen.apps").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for a in arr {
        let Some(id) = a.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if !out.iter().any(|x| x == id) {
            out.push(id.to_string());
        }
    }
    out
}

fn parse_hotwords(c: &Config) -> Vec<HotwordEntry> {
    if !c.get_bool("hotwords.enabled").unwrap_or(true) {
        return Vec::new();
    }
    let Some(arr) = c.get("hotwords.peer").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter(|h| {
            h.get("on")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true)
        })
        .filter_map(|h| {
            let term = h.get("term")?.as_str()?.trim().to_string();
            (!term.is_empty()).then(|| HotwordEntry {
                term,
                target: h
                    .get("target")
                    .and_then(|t| t.as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            })
        })
        .collect()
}

/// 自 `t0` 起的毫秒数（延迟计时用，饱和到 u32）。
fn ms_since(t0: Instant) -> u32 {
    u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX)
}

/// 短段合并后的翻译单元原文上限（防止把长段无限拼成超大请求）。
const MERGE_MAX_CHARS: usize = 60;

fn is_terminal_punct(c: char) -> bool {
    matches!(c, '。' | '！' | '？' | '.' | '!' | '?' | '…')
}

/// 段尾是否**没有**句末标点（标点恢复后的文本）。
fn is_unpunctuated(s: &str) -> bool {
    !s.trim_end()
        .chars()
        .next_back()
        .is_some_and(is_terminal_punct)
}

/// 旁听定稿的数字一致性校验：`Some((缺失条数, 多余条数))` = 译文与原文数值不一致。
/// 与发言链路同一套 `ptt_translate::numcheck`；结果只用于标记/记录，**不改写译文正文**（旁听没有确认窗）。
fn listen_numcheck(src: &str, dst: &str) -> Option<(usize, usize)> {
    let c = ptt_translate::numcheck::check_numbers(src, dst);
    (!c.is_consistent()).then_some((c.missing.len(), c.extra.len()))
}

/// 清空一段草稿的稳定前缀/续译累计（切句/新段/取消）。
fn reset_stable(d: &mut DraftState) {
    d.stable.restart_with("");
    d.stable_src.clear();
    d.stable_dst.clear();
    d.prefix_busy = false;
    d.prefix_req_src.clear();
    d.prefix_cleared = false;
    d.stable_seen.clear();
    d.stable_hits = 0;
}

/// 合并两段原文：两侧都是 CJK/标点时直接连接，否则补一个空格（英文词之间）。
fn join_src(a: &str, b: &str) -> String {
    let a = a.trim_end();
    let b = b.trim_start();
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    let cjk = |c: char| {
        matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF)
            || matches!(c, '，' | '。' | '！' | '？' | '、' | '；' | '：')
    };
    let (la, fb) = (a.chars().next_back(), b.chars().next());
    if la.is_some_and(cjk) || fb.is_some_and(cjk) {
        format!("{a}{b}")
    } else {
        format!("{a} {b}")
    }
}

/// 旁听实际采集源（ADR-0023 / 票 A2）：两种源只有采集句柄与帧来源不同，进同一条 VAD/识别/翻译通路。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CapSrc {
    /// 系统声音 tap（`FrameSource::SystemMix`）。
    System,
    /// 房间麦克风（`FrameSource::Mic`，平台内已是 16k 单声道）。
    Room,
}

/// 听源三态落到实际采集腿（票 A3：`both` = 系统 + 房间两条腿）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum LegTarget {
    System,
    Room(Option<String>),
    Both(Option<String>),
}

/// 一句话来自哪条腿：`Main` = 主采集腿（system，或单路 room），`Shadow` = both 下的房间腿。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leg {
    Main,
    Shadow,
}

/// `both` 的影子房间腿：独立采集/重采样/自适应门/分段器，识别仍走同一个 ASR 引擎与队列。
///
/// 两条腿的音频是两路独立时钟，**不能**把样本交叉喂进同一个 `Segmenter`（时间线会翻倍、端点全乱）；
/// “同一 VAD/端点”落成：两腿用同一份 `listen.vad.*` 配置与同一套端点规则，句子在识别后按时间窗 + 文本归并。
struct RoomLeg {
    cap: CapState,
    seg: Option<Segmenter<DynVad>>,
    /// 推入房间 `Segmenter` 的累计样本数（它自己的时间线；只用于日志/丢帧补位）。
    pushed: u64,
    rs: Option<StreamResampler>,
    rs_buf: Vec<f32>,
    /// 同一采样率建不出重采样器：只记一次、不逐帧重试（房间腿是辅路，失败只丢弃该格式帧）。
    rs_failed_rate: Option<u32>,
    /// 设备已开、VAD 未就绪期间的帧（与主腿同样的冷启动缓冲）。
    startup_buf: VecDeque<AudioFrame>,
    startup_dropped: u64,
    gate: noise_gate::AdaptiveGate,
    vad_fail_streak: u32,
    /// 最近一帧折算到 16k 的样本数（丢帧补静音用）。
    frame_16k: usize,
}

/// 等待系统腿回话的房间句（`HOLD` 内被系统句覆盖 → 抑制；到期仍无 → 放行）。
struct HeldRoom {
    utt: u64,
    gen: u64,
    heard: echo_match::Heard,
    lang: Lang,
}

/// 已放行（不再等系统句）的房间句：晚到的系统句据此判断是否同句重复（N-1291）。
struct ReleasedRoom {
    utt: u64,
    heard: echo_match::Heard,
}

impl Cfg {
    fn from_config(c: &Config) -> Self {
        let lang = |p: &str, d: &str| Lang::new(c.get_str(p).unwrap_or(d));
        let n = |p: &str, d: i64| usize::try_from(c.get_i64(p).unwrap_or(d).max(0)).unwrap_or(0);
        let mut vad = VadConfig::default();
        let f = |p: &str, d: f32| c.get_f64(p).map_or(d, |v| v as f32);
        vad.threshold = f("listen.vad.threshold", vad.threshold);
        vad.min_silence_s = f("listen.vad.min_silence_s", vad.min_silence_s);
        vad.end_grace_ms = u32::try_from(n("listen.vad.end_grace_ms", i64::from(vad.end_grace_ms)))
            .unwrap_or(vad.end_grace_ms);
        vad.max_speech_s = f("listen.vad.max_speech_s", vad.max_speech_s);
        vad.speech_pad_s = f("listen.vad.speech_pad_s", vad.speech_pad_s);
        Self {
            peer: lang("lang.peer", "en"),
            mine: lang("lang.mine", "zh"),
            // 权威键 `llm.tasks.translate.ctx_turns`（ADR-0012；`listen.context_turns` 是别名，加载时已迁移）。
            context_turns: n(
                "llm.tasks.translate.ctx_turns",
                ptt_translate::prompt::CONTEXT_TURNS_DEFAULT as i64,
            ),
            context_max_chars: ptt_translate::prompt::clamp_context_chars(
                c.get_i64("llm.tasks.translate.ctx_max_chars")
                    .and_then(|v| usize::try_from(v.max(0)).ok()),
            ),
            background: ptt_translate::prompt::background_of(c),
            max_retries: u32::try_from(n("translate.max_retries", 2)).unwrap_or(2),
            vad,
            translate_concurrency: n("pipeline.translate_concurrency", 2).max(1),
            translate_queue_max: n("pipeline.translate_queue_max", 6).clamp(2, 20),
            listen_voice: c.get_bool("listen.voice").unwrap_or(false),
            tts_queue_max: n("pipeline.tts_queue_max", 3).max(1),
            catchup: c.get_bool("voice.catchup.enabled").unwrap_or(true),
            tts_expire_s: u32::try_from(n("voice.catchup.tts_expire_s", 12)).unwrap_or(12),
            skip_to_latest: c.get_bool("voice.catchup.skip_to_latest").unwrap_or(true),
            max_rate: c
                .get_f64("voice.catchup.max_rate")
                .map_or(1.3, |v| v as f32),
            hotwords: parse_hotwords(c),
            hotwords_pinyin: c.get_bool("hotwords.pinyin").unwrap_or(true),
            early_split: c.get_bool("listen.early_split").unwrap_or(true),
            merge_gap_ms: u64::try_from(c.get_i64("listen.merge_gap_ms").unwrap_or(1000).max(0))
                .unwrap_or(1000),
            stable_prefix: c.get_bool("listen.stable_prefix.enabled").unwrap_or(true),
            stable_min_chars: n("listen.stable_prefix.min_chars", 20).clamp(8, 60),
            stable_agree_n: u8::try_from(n("listen.stable_prefix.agree_n", 2))
                .unwrap_or(2)
                .clamp(2, 4),
            asr_queue_max: n("pipeline.asr_queue_max", 3).max(1),
            audio_retention_hours: u64::try_from(
                c.get_i64("privacy.audio_retention_hours")
                    .unwrap_or(24)
                    .max(0),
            )
            .unwrap_or(24),
            per_sentence: c.get_bool("lang.per_sentence").unwrap_or(false),
            uncertain: crate::speak::lang_dir::Uncertain::parse(
                c.get_str("lang.uncertain").unwrap_or("ask"),
            ),
            trans_stream: c.get_bool("subtitle.trans_stream").unwrap_or(true),
            tr_timeout: ptt_translate::tuning::translate_timeout(c),
            audio_cooldown_ms: u64::try_from(c.get_i64("audio.cooldown_ms").unwrap_or(400).max(0))
                .unwrap_or(400),
            listen_source: ListenSource::parse(c.get_str("link.listen.source")),
            // 空串按未选：房间麦只认 UID，绝不把空值当“用默认输入”（票 80）。
            room_mic: c
                .get_str("link.listen.room_mic")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            apps: parse_listen_apps(c),
            trim_output_mic_channels: c
                .get_bool("link.listen.trim_output_mic_channels")
                .unwrap_or(false),
            aec: c.get_bool("link.listen.aec").unwrap_or(false),
        }
    }
}

/// 字幕轴滞后：**没定稿**的句子里，最早那句“说完到现在”过了多久（秒）。
///
/// 只看还没出译文的句子：已定稿（`dst` 已有）的句子字幕早已上屏，不再是“字幕后追”的候选。
/// 这条口径让没在记录（无会话、`persist` 不落库）时的旁听也不会被算成积压——`utts` 里可能
/// 短暂残留已定稿句（等落库/朗读），它们既不推进 L3 自愈，也不把 q_t 撑大。
fn sub_lag_s<'a>(now: Instant, utts: impl Iterator<Item = &'a Utt>) -> f32 {
    let mut lag = 0.0_f32;
    for u in utts {
        if u.dst.is_some() {
            continue;
        }
        lag = lag.max(now.saturating_duration_since(u.ended).as_secs_f32());
    }
    lag
}

/// 丢帧补静音的样本数（16k）：每条丢失的帧按最近一帧的真实长度折算（P3-v1-01-1）。
fn lag_gap_samples(lost_frames: u64, frame_16k: usize) -> usize {
    usize::try_from(lost_frames)
        .unwrap_or(usize::MAX)
        .saturating_mul(frame_16k)
}

fn wall_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn platform_err(e: &PlatformError) -> AppError {
    let code = match e {
        PlatformError::PermissionDenied(_) => ErrorCode::PermSysaudio,
        PlatformError::DeviceNotFound(_) | PlatformError::DeviceLost => ErrorCode::DeviceLost,
        PlatformError::DriverMissing => ErrorCode::DriverAbsent,
        PlatformError::Unsupported
        | PlatformError::DeviceNotReady
        | PlatformError::AecUnavailable
        | PlatformError::Os(_)
        | PlatformError::SystemMtPack
        | PlatformError::SystemMtUnsupported
        | PlatformError::SystemMtUnavailable(_) => ErrorCode::Internal,
    };
    AppError::with_detail(code, "capture")
}

/// 房间麦启动失败 → 票 A1 三码（`spec/errors.md`）：权限被拒 `E_LISTEN_ROOM_PERM`；
/// UID 失效 / 设备拔出 / 打开失败（含被其他进程占用，不单立错误码）统一 `E_LISTEN_ROOM_LOST`，
/// `detail` 标明是 `room` 还是 `both` 的腿（errors.md 的 `detail.reason`）。
pub(super) fn room_err(e: &PlatformError, source: ListenSource) -> AppError {
    let code = match e {
        PlatformError::PermissionDenied(_) => ErrorCode::ListenRoomPerm,
        _ => ErrorCode::ListenRoomLost,
    };
    let leg = if matches!(source, ListenSource::Both) {
        "both"
    } else {
        "room"
    };
    AppError::with_detail(code, leg)
}

/// 触发该档的主要条件（`backlog_level.reason`）。
pub(super) fn backlog_reason(
    i: &BacklogInput,
    level: BacklogLevel,
    prev: BacklogLevel,
) -> &'static str {
    if level < prev {
        return "recovered";
    }
    match level {
        BacklogLevel::L0 => "recovered",
        BacklogLevel::L1 => "q_s",
        BacklogLevel::L2 => {
            if i.lag_tts_s > 8.0 {
                "lag_tts"
            } else {
                "q_s"
            }
        }
        BacklogLevel::L3 | BacklogLevel::L4 => {
            if i.lag_sub_s >= 6.0 && i.q_t < 3 {
                "lag_sub"
            } else {
                "q_t"
            }
        }
        BacklogLevel::L5 => "lag_sub",
    }
}

pub(super) struct Actor {
    d: ListenDeps,
    shared: Arc<Shared>,
    tx: mpsc::UnboundedSender<Msg>,
    cfg: Cfg,
    session: Option<u64>,
    /// 当前会话标题 / 会中实时纪要摘要（票 10 文档级上下文；每句定稿翻译前刷新）。
    session_title: Option<String>,
    session_summary: Option<String>,
    /// 纪要术语（票 18）：按 [`terms::TERMS_REFRESH_MS`] 节流重读；仅本场、仅内存。
    session_terms: Vec<String>,
    /// 上次重读术语的时刻（unix ms）；`None` = 本场还没读过。
    terms_at_ms: Option<i64>,
    /// 旁听已常开（`LiveStarted`）：记录起止不重置字幕上下文、不打断在途句。
    live: bool,
    epoch: u64,
    job: CancellationToken,
    next_utt: u64,
    // 采集
    want_capture: bool,
    cap: CapState,
    /// 采集启动代际：每次 `start_capture`/`stop_capture` 自增，过期代际的订阅/启动/引擎结果一律丢弃。
    cap_gen: u64,
    frames: Option<broadcast::Receiver<AudioFrame>>,
    cap_events: Option<broadcast::Receiver<CaptureEvent>>,
    /// 当前采集源（`start_capture` 落定；`stop_capture` 据它把句柄交回正确的平台实例）。
    cap_src: CapSrc,
    /// #153：系统腿本次启动的权限证据（preflight + tap 结果）；`room` 听源或未启动为 `None`。
    /// tick 时只重读 `live_signal_seen()` 重算，绝不把瞬时 `verify_signal()` 当权限。
    cap_perm_evidence: Option<(TccPreflight, Option<ptt_platform::PResult<TapProbe>>)>,
    /// #163：采集运行中收到过系统腿失权信号。置位期间不再拿历史 `live_signal_seen()` 当授权证据
    /// （它要到停采集才清）；新一次启动或重新探测明确回读 `granted` 时清除。
    cap_perm_lost: bool,
    /// 主采集腿（系统 / `room` 听源下的房间麦）最近一秒的帧事实。
    main_stream: StreamCounters,
    /// `both` 影子房间腿的帧事实（不进主腿 health）。
    room_stream: StreamCounters,
    /// 当前房间麦启动时用的设备 UID（与配置比较判定“设备换了要重建”）。
    cap_room_uid: Option<String>,
    /// 配置里的听源/房间麦改过、还没在句边界生效（`on_config` 置位）。
    src_dirty: bool,
    /// 房间麦权限失联已上报（一次运行只报一次，避免同一次撤销刷屏）。
    room_perm_reported: bool,
    /// AEC 起不来已上报（AC-02：一次运行只报一次，不刷屏）。
    aec_degraded_sent: bool,
    /// `both` 的影子房间腿（票 A3）；`None` = 未运行（system/room 单路行为不变）。
    room: Option<RoomLeg>,
    /// 房间腿代际：每次起/停自增，过期订阅/启动/VAD 结果丢弃。
    room_gen: u64,
    room_frames: Option<broadcast::Receiver<AudioFrame>>,
    room_events: Option<broadcast::Receiver<CaptureEvent>>,
    /// 当前生效的采集目标（配置变化在句边界比较它决定是否重建）。
    active_target: Option<LegTarget>,
    /// 当前生效的按应用过滤（系统腿；统一排序后比较，避免同一集合不同顺序误触发重建）。
    active_apps: Vec<String>,
    /// 系统腿最近 30s 的识别句（去重比对；只存文本与时间，不落盘、不进日志）。
    recent_system: VecDeque<echo_match::Heard>,
    /// 等系统句的房间句（`HOLD` 内到期放行）。
    held_room: Vec<HeldRoom>,
    /// 进行中的说话人标注（AC-03）：`subtitle_final` 不等它；晚到的标签只发 patch。
    diar: HashMap<u64, DiarSlot>,
    /// 标注尝试序号发号器（每起一次标注 +1）。
    diar_seq: u64,
    /// 正在为等标注而推迟翻译的句（AC-03 major b）：`utt` → 窗口起点与所属识别尝试。
    ///
    /// 等标注的句子在等待期间**占着一个翻译名额**（见 [`Self::translate_in_use`]）：
    /// 名额不够的句子不会等，而是在排队那一刻就把提示词说话人定死。
    diar_wait: HashMap<u64, DiarWait>,
    /// 最近放行的房间句（`KEEP_MS` 内；晚到的系统句据此判重，N-1291）。
    released_room: VecDeque<ReleasedRoom>,
    room_hold_gen: u64,
    /// 系统腿最近一次“在说话”的毫秒时刻（判房间句要不要等系统句）。
    last_system_voice_at_ms: Option<u64>,
    /// 房间腿的播报回声暂停（系统 tap 能排除本进程时，房间麦仍会听到朗读；只暂停房间腿）。
    room_echo: CaptureEchoGuard,
    /// 房间腿曾在云端接管/挂起期间暂停送帧；回到本地时 flush 半句边界避免跨段拼接（M6）。
    room_cloud_paused: bool,
    /// 云端启动跳过了本地 ASR/VAD 预加载，待真正回落本地时按需加载（M7）。
    engines_deferred: bool,
    /// 正在后台线程加载本地 ASR/VAD/草稿引擎（防重复派发）。
    engines_loading: bool,
    /// 本次运行被去重静默抑制的房间句数（只计数，不含文本；诊断用）。
    shadow_suppressed: u64,
    /// 引擎装载期间的原始帧（tap 已开）；就绪后按到达顺序补喂（N-1056）。
    startup_buf: VecDeque<AudioFrame>,
    /// 冷启动缓冲满后丢弃的帧数（只用于一次告警）。
    startup_dropped: u64,
    rs: Option<StreamResampler>,
    rs_buf: Vec<f32>,
    /// 云腿专用重采样器与缓冲（ADR-0020 卡 04b）：与本地 `rs` 分离，云腿不依赖本地 VAD 就绪。
    cloud_rs: Option<StreamResampler>,
    cloud_buf: Vec<f32>,
    /// 上次创建重采样器失败的输入采样率（同一采样率不再每帧重试；换设备/换采样率后复位）。
    rs_failed_rate: Option<u32>,
    /// 该次“格式不支持”是否已上报（只报一次，避免每帧刷屏）。
    rs_fail_reported: bool,
    seg: Option<Segmenter<DynVad>>,
    /// 推入 `Segmenter` 的累计样本数（与其绝对样本时间线对齐；`Segmenter` 重建时归零）。
    pushed: u64,
    /// 上一帧是否在语音中（卡 20）：用于识别「新语声起点」上升沿。
    prev_in_speech: bool,
    /// 上一帧是否处于「候选停」（静音达标但未到有效端点）；只用于一次日志，不参与裁决。
    prev_candidate: bool,
    draft: Option<DraftState>,
    asr: Option<Arc<Mutex<Box<dyn ListenAsr>>>>,
    /// 识别队列背压 + 落盘补识别（N-286）：`asr_queue_max` 句在途，超出的段音频落盘、空闲时按序补识别。
    spill: AsrSpill,
    spill_store: SpillStore,
    /// 正在补识别的句（串行，一次一句）。
    catching: Option<u64>,
    /// 本轮积压已发过 `perf_warning{asr_backlog}`；`live` 空且无待补后复位（ORD-4）。
    backlog_warned: bool,
    // 句子
    utts: HashMap<u64, Utt>,
    /// 普通定稿的有序释放（T-ORD-1）：与准入闸同寿命，epoch 清空时一起重置。
    final_order: FinalOrder,
    /// 1.5s 逃生口的定时消息已排队（避免同一次阻塞叠多个定时器）。
    final_wait_armed: bool,
    /// 正在等待下一段合并的句（段尾无句末标点）。
    pending_merge: Option<u64>,
    /// 已在合并窗口内开始、正在识别中的下一句：它返回前不得按音频窗口释放暂缓句。
    merge_candidate: Option<u64>,
    /// 合并窗口计时器代际：新暂缓/释放都会 +1，迟到计时消息丢弃。
    merge_gen: u64,
    /// 待识别语音段（送 ASR 时取走；作废时清空，不长期持有音频）。
    pcm_for: HashMap<u64, Vec<f32>>,
    history: VecDeque<ContextTurn>,
    backfill: VecDeque<BackfillItem>,
    backfilling: bool,
    /// 补译代际与取消键（会话开始/结束时一并作废在途补译，V2-03）。
    bf_epoch: u64,
    bf_tok: CancellationToken,
    /// 下次定时补译时刻（X-08）；`None` = 无待补或已在补。
    bf_retry_at: Option<Instant>,
    tr_sem: Arc<Semaphore>,
    /// 已发起、尚未返回的翻译句（受 `pipeline.translate_queue_max` 约束）。
    tr_inflight: HashSet<u64>,
    /// 队列已满时暂缓发起的句（FIFO；每完成一句补发起一句，绝不丢句）。
    tr_deferred: VecDeque<u64>,
    /// 当前是否为 L4 快速模型降级（`translate.backlog.fast_model`）。
    fast_mode: bool,
    /// 热词后校正器与翻译提示词热词（B93；随配置重建）。
    corrector: Option<Arc<HotwordCorrector<CratePinyin>>>,
    prompt_hotwords: Vec<Hotword>,
    // 朗读
    tts: VecDeque<TtsItem>,
    tts_busy: bool,
    /// 正在合成/播放的句（失败时据此发 `tts_skipped{failed}`）。
    tts_cur: Option<u64>,
    /// 正在合成/播放的整条队列项：试听打断时放回队首续播（N-1127）。
    tts_playing: Option<TtsItem>,
    /// 试听让路（N-1127 / Q98）：暂停朗读但不略过；试听期间到句也排队，结束后续播。
    preview_hold: bool,
    /// 当前朗读因试听被取消：其 `TtsDone` 不算“已念”也不标 skipped（句已放回队列）。
    tts_yield_cancel: bool,
    /// 一键全停闸门（与句数暂停、设备/音量暂停相互独立）。
    gate_closed: bool,
    /// 未念缓冲（唯一持有者；前端不累计、不裁剪）与暂停门（唯一一套句数口径）。
    unread: UnreadBuffer,
    unread_seq: u64,
    tts_gate: ListenTtsGate,
    /// 共享期间产生的新句先暂存（不显示、不累计 N），共享结束一次补齐。
    sharing_hidden: bool,
    pending_unread: Vec<(u64, String)>,
    /// `subtitle_unread` ≤2Hz 合并：有变化先置脏，tick 或超过 500ms 时发。
    unread_dirty: bool,
    unread_last_emit: Instant,
    unread_last_reasons: Vec<&'static str>,
    unread_spoken: Option<u64>,
    /// 上一次对外报告的追赶倍速（变化才发 `playback_backlog`，U4b）。
    reported_rate: f32,
    voice_warned: bool,
    // 积压 / 语种
    backlog: BacklogTracker,
    reported_level: BacklogLevel,
    last_in: BacklogInput,
    hint_gate: LangHintGate,
    /// 已就 VAD 连续失败发过横幅（X-05）。
    vad_banner_sent: bool,
    vad_fail_streak: u32,
    vad_ok_pushes: u32,
    vad_retry_at: Option<Instant>,
    vad_rebuilding: bool,
    /// 最近一帧原始音频折算到 16k 的样本数（丢帧补静音按它估，P3-v1-01-1）。
    frame_16k: usize,
    /// 旁听健康分类（T-0050A）：`idle` / `perm_lost` / `silent_frames` / `too_quiet` / `asr_down` / `capture_failed` / `playback_paused` / `sharing_hidden`。
    health: ListenHealthTracker,
    /// 最近一次对外报出的健康分类已持续时长（翻译健康变化时随事件带上，避免把 `since_ms` 归零）。
    health_since_ms: u32,
    /// 旁听侧连续最终翻译失败句数（成功一句清零；R10 计数口径在本 actor）。
    tr_fail_streak: u32,
    /// `tr_fail_streak >= TRANSLATE_BROKEN_AFTER_FINAL_FAILS`：已降级到原声。
    translate_broken: bool,
    /// GA-3 采集侧回声防护：平台未进程级排除时，朗读播报期间暂停送帧（spec/audio-pipeline §5.1）。
    echo: CaptureEchoGuard,
    /// 播报暂停恢复的冷却令牌：只有最近一次排程到期才恢复（连续多句/重复排程不误恢复）。
    echo_resume_token: u64,
    /// 写库失败保护（磁盘满 → 暂停保存、内存保留；见 `save_guard`）。
    save: SaveGuard,
}

impl Actor {
    pub(super) fn new(d: ListenDeps, shared: Arc<Shared>, tx: mpsc::UnboundedSender<Msg>) -> Self {
        let cfg = Cfg::from_config(&Config::default());
        let spill_store = SpillStore::open(d.spill_dir.clone());
        Self {
            spill: AsrSpill::new(cfg.asr_queue_max, cfg.audio_retention_hours),
            spill_store,
            tr_sem: Arc::new(Semaphore::new(cfg.translate_concurrency)),
            tr_inflight: HashSet::new(),
            tr_deferred: VecDeque::new(),
            fast_mode: false,
            backlog: BacklogTracker::new(L5_AFTER_S),
            cfg,
            d,
            shared,
            tx,
            session: None,
            session_title: None,
            session_summary: None,
            session_terms: Vec::new(),
            terms_at_ms: None,
            live: false,
            epoch: 0,
            job: CancellationToken::new(),
            next_utt: 1,
            want_capture: false,
            cap: CapState::Idle,
            cap_gen: 0,
            frames: None,
            cap_events: None,
            cap_src: CapSrc::System,
            cap_perm_evidence: None,
            cap_perm_lost: false,
            main_stream: StreamCounters::default(),
            room_stream: StreamCounters::default(),
            cap_room_uid: None,
            src_dirty: false,
            room_perm_reported: false,
            room: None,
            room_gen: 0,
            room_frames: None,
            room_events: None,
            active_target: None,
            active_apps: Vec::new(),
            recent_system: VecDeque::new(),
            held_room: Vec::new(),
            released_room: VecDeque::new(),
            room_hold_gen: 0,
            last_system_voice_at_ms: None,
            room_echo: CaptureEchoGuard::new(),
            room_cloud_paused: false,
            engines_deferred: false,
            engines_loading: false,
            shadow_suppressed: 0,
            startup_buf: VecDeque::new(),
            startup_dropped: 0,
            rs: None,
            rs_buf: Vec::new(),
            cloud_rs: None,
            cloud_buf: Vec::new(),
            rs_failed_rate: None,
            rs_fail_reported: false,
            seg: None,
            pushed: 0,
            prev_in_speech: false,
            prev_candidate: false,
            draft: None,
            asr: None,
            catching: None,
            backlog_warned: false,
            utts: HashMap::new(),
            final_order: FinalOrder::default(),
            final_wait_armed: false,
            pending_merge: None,
            merge_candidate: None,
            merge_gen: 0,
            pcm_for: HashMap::new(),
            history: VecDeque::new(),
            backfill: VecDeque::new(),
            backfilling: false,
            bf_epoch: 0,
            bf_tok: CancellationToken::new(),
            bf_retry_at: None,
            corrector: None,
            prompt_hotwords: Vec::new(),
            tts: VecDeque::new(),
            tts_busy: false,
            tts_cur: None,
            tts_playing: None,
            preview_hold: false,
            tts_yield_cancel: false,
            gate_closed: false,
            unread: UnreadBuffer::new(),
            unread_seq: 0,
            tts_gate: ListenTtsGate::new(),
            sharing_hidden: false,
            pending_unread: Vec::new(),
            unread_dirty: false,
            unread_last_emit: Instant::now(),
            unread_last_reasons: Vec::new(),
            unread_spoken: None,
            reported_rate: 1.0,
            voice_warned: false,
            reported_level: BacklogLevel::L0,
            last_in: BacklogInput::default(),
            hint_gate: LangHintGate::new(),
            vad_banner_sent: false,
            aec_degraded_sent: false,
            diar: HashMap::new(),
            diar_seq: 0,
            diar_wait: HashMap::new(),
            vad_fail_streak: 0,
            vad_ok_pushes: 0,
            vad_retry_at: None,
            vad_rebuilding: false,
            frame_16k: 1_600,
            health: ListenHealthTracker::new(HealthThresholds::default()),
            health_since_ms: 0,
            tr_fail_streak: 0,
            translate_broken: false,
            echo: CaptureEchoGuard::new(),
            echo_resume_token: 0,
            save: SaveGuard::default(),
        }
    }

    pub(super) async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Msg>) {
        let mut tick = tokio::time::interval(self.d.tick);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                m = rx.recv() => match m {
                    Some(m) => self.on_msg(m),
                    None => break,
                },
                f = recv_opt(&mut self.frames), if self.frames.is_some() => match f {
                    Ok(f) => {
                        self.shared.frames_in.fetch_add(1, Ordering::Relaxed);
                        self.on_frame(&f);
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => self.on_lagged(n),
                    Err(broadcast::error::RecvError::Closed) => self.frames = None,
                },
                e = recv_opt(&mut self.cap_events), if self.cap_events.is_some() => match e {
                    Ok(e) => self.on_capture_event(&e),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => self.cap_events = None,
                },
                f = recv_opt(&mut self.room_frames), if self.room_frames.is_some() => match f {
                    Ok(f) => {
                        self.shared.frames_in.fetch_add(1, Ordering::Relaxed);
                        self.on_room_frame(&f);
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => self.on_room_lagged(n),
                    Err(broadcast::error::RecvError::Closed) => self.room_frames = None,
                },
                e = recv_opt(&mut self.room_events), if self.room_events.is_some() => match e {
                    Ok(e) => self.on_shadow_capture_event(&e),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => self.room_events = None,
                },
                _ = tick.tick() => self.on_tick(),
            }
        }
    }

    fn fb(&self, ev: Event) -> bool {
        self.d.feedback.dispatch(ev)
    }

    // ───────────── 消息 ─────────────

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Actions(a) => self.on_actions(&a),
            Msg::Ui(u) => {
                for (_, ev) in u {
                    self.on_ui(&ev);
                }
            }
            Msg::Config(c) => self.on_config(&c),
            Msg::LiveStarted => {
                self.live = true;
                self.reset_translate_health();
                let c = self.health.session_started(self.d.clock.now_ms());
                self.emit_health(c);
            }
            Msg::SessionStarted(id) if self.live => {
                // 记录开始：只开始落库，字幕/上下文/在途句保持。术语额度留给第一句定稿翻译再读。
                self.session = Some(id);
                self.reset_listen_stats();
                self.refresh_title_summary();
                if self.save.reset() == SaveChange::Resumed {
                    self.d.sink.save_paused(false);
                }
            }
            Msg::SessionEnded if self.live => {
                self.session = None;
                self.clear_doc_context();
                if self.save.reset() == SaveChange::Resumed {
                    self.d.sink.save_paused(false);
                }
            }
            Msg::SessionStarted(id) => {
                self.session = Some(id);
                self.reset_listen_stats();
                // 会话开始只刷新标题/摘要；术语留到第一句定稿翻译（纪要轮次产出后再按 45s 节流读）。
                self.refresh_title_summary();
                self.history.clear();
                self.clear_replay();
                self.clear_unread();
                self.clear_backfill();
                self.hint_gate = LangHintGate::new();
                // 新会话重新判断写库是否可用（上一场的“暂停保存”横幅随之撤下；库仍坏会很快再次暂停）。
                if self.save.reset() == SaveChange::Resumed {
                    self.d.sink.save_paused(false);
                }
                self.cancel_inflight();
                self.reset_translate_health();
                let c = self.health.session_started(self.d.clock.now_ms());
                self.emit_health(c);
            }
            Msg::SessionEnded => {
                self.session = None;
                self.clear_doc_context();
                // 会议结束后没有新写入，暂停保存的横幅不再有意义：撤下，别一直挂到下次开会
                //（下次会议若库仍不可写会再次暂停并重新提示）。
                if self.save.reset() == SaveChange::Resumed {
                    self.d.sink.save_paused(false);
                }
                self.cancel_inflight();
                self.clear_backfill();
                self.clear_replay();
                self.clear_unread();
                self.reset_translate_health();
                let c = self.health.session_ended(self.d.clock.now_ms());
                self.emit_health(c);
            }
            Msg::SharingHidden(hidden) => {
                let was = self.sharing_hidden;
                self.sharing_hidden = hidden;
                if was && !hidden {
                    // 共享结束：把共享期间暂存的句子一次补齐（不自动回放）。
                    let pending = std::mem::take(&mut self.pending_unread);
                    for (utt, text) in pending {
                        self.unread_seq = self.unread_seq.wrapping_add(1);
                        self.unread.note(utt, &text, self.unread_seq);
                    }
                    if !self.unread.is_empty() {
                        self.unread_dirty = true;
                        self.apply_unread_pause();
                        if !self.tts_gate.has(TtsPauseReason::Unread) {
                            self.unread.trim_to(UNREAD_MAX);
                        }
                    }
                }
                let c = self
                    .health
                    .set_sharing_hidden(self.d.clock.now_ms(), hidden);
                self.emit_health(c);
            }
            Msg::PlaybackResumeDue(token) => {
                if token == self.echo_resume_token {
                    self.resume_listen_capture();
                }
            }
            Msg::Replay { utt, text } => self.enqueue_tts(utt, &text),
            Msg::MarkSpoken { utt } => {
                // 字幕行内「听」把这一句念给自己听过了：清未念标记，N 随之回落。
                if self.unread.played(utt) {
                    self.unread_spoken = Some(utt);
                    self.unread_dirty = true;
                    self.apply_unread_pause();
                }
            }
            Msg::ReplayUnread => self.replay_unread(),
            Msg::PauseReason { reason, on } => self.set_pause_reason(reason, on),
            Msg::PreviewYield(on) => self.set_preview_yield(on),
            Msg::ManualResume => {
                self.tts_gate.set(TtsPauseReason::Yield, false);
                self.tts_gate.set(TtsPauseReason::Unread, false);
                self.unread_dirty = true;
                self.pump_tts();
            }
            Msg::EditContext { raw, text } => {
                if let Some(t) = self.history.iter_mut().rev().find(|t| t.src == raw) {
                    t.dst = text;
                }
            }
            Msg::VadRebuilt(r) => self.on_vad_rebuilt(r),
            #[cfg(test)]
            Msg::QueryDiar { utt, reply } => {
                // 允许丢弃：测试查询通道，接收方（用例）可能已退出；查询结果本身不影响 actor。
                let _ = reply.send(self.diar.contains_key(&utt));
            }
            #[cfg(test)]
            Msg::QueryDiarWait { utt, reply } => {
                // 允许丢弃：同 `QueryDiar`（测试查询通道）。
                let _ = reply.send(self.diar_wait.contains_key(&utt));
            }
            #[cfg(test)]
            Msg::QueryDiarWaitAttempt { utt, reply } => {
                // 允许丢弃：同 `QueryDiar`（测试查询通道）。
                let _ = reply.send(self.diar_wait.get(&utt).map(|w| w.attempt));
            }
            #[cfg(test)]
            Msg::FireDiarWait { utt, attempt } => {
                // 测试专用：按指定代际投递一次到期，走与真实定时器相同的恢复路径。
                self.resume_diar_prompt_wait(utt, Some(attempt), true);
            }
            #[cfg(test)]
            Msg::QueryDiarTag { utt, reply } => {
                // 允许丢弃：同 `QueryDiar`（测试查询通道）。
                let _ = reply.send(self.diar.get(&utt).is_some_and(|d| d.tag.is_some()));
            }
            #[cfg(test)]
            Msg::QueryTrInflight { utt, reply } => {
                // 允许丢弃：同 `QueryDiar`（测试查询通道）。
                let _ = reply.send(self.tr_inflight.contains(&utt));
            }
            #[cfg(test)]
            Msg::QueryTrDeferred { utt, reply } => {
                // 允许丢弃：同 `QueryDiar`（测试查询通道）。
                let _ = reply.send(self.tr_deferred.contains(&utt));
            }
            #[cfg(test)]
            Msg::CancelUtt { utt } => self.cancel_utt_for_test(utt),
            #[cfg(test)]
            Msg::RetryForTest { utt, pcm } => {
                self.seed_retry_for_test(utt, pcm);
                self.on_retry_asr(utt);
            }
            #[cfg(test)]
            Msg::CancelRetryForTest { utt, pcm } => {
                self.cancel_utt_for_test(utt);
                self.seed_retry_for_test(utt, pcm);
                self.on_retry_asr(utt);
            }
            #[cfg(test)]
            Msg::TranslateNowForTest { utt } => self.spawn_translate_now(utt),
            Msg::RoomSubscribed {
                gen,
                frames,
                events,
            } => {
                if gen == self.room_gen {
                    self.room_frames = Some(frames);
                    self.room_events = Some(events);
                }
            }
            Msg::RoomStarted { gen, aec, result } => self.on_room_started(gen, aec, result),
            Msg::AecDegraded => {
                if !self.aec_degraded_sent {
                    self.aec_degraded_sent = true;
                    self.d.sink.aec_degraded();
                }
            }
            Msg::RoomVadReady { gen, vad } => self.on_room_vad_ready(gen, vad),
            Msg::RoomHoldDue { utt, gen } => self.on_room_hold_due(utt, gen),
            Msg::Panic => self.stop_voice(true),
            Msg::CaptureSubscribed {
                gen,
                frames,
                events,
            } => self.on_capture_subscribed(gen, frames, events),
            Msg::CaptureStarted {
                gen,
                src,
                deferred,
                aec,
                perm_evidence,
                result,
            } => self.on_capture_started(gen, src, deferred, aec, perm_evidence, result),
            Msg::SystemAudioPermChanged { granted } => self.on_system_audio_perm_changed(granted),
            Msg::PermEvidenceRefreshed { gen, pre, tap } => {
                self.on_perm_evidence_refreshed(gen, pre, tap)
            }
            Msg::EnginesReady(e) => self.on_engines_ready(*e),
            Msg::DraftText {
                gen,
                text,
                terminator_s,
            } => self.on_draft_text(gen, text, terminator_s),
            Msg::CaptureStopped => {
                self.cap = CapState::Idle;
                // #153：采集停了，旧来源腿的帧事实与权限证据都不再适用。
                self.cap_perm_evidence = None;
                self.cap_perm_lost = false;
                self.main_stream.clear();
                self.room_stream.clear();
                if self.want_capture {
                    self.start_capture();
                } else {
                    self.refresh_listen_status();
                }
            }
            Msg::AsrDone {
                epoch,
                utt,
                res,
                pcm,
            } if epoch == self.epoch => self.on_asr_done(utt, res, pcm),
            Msg::DiarDone {
                epoch,
                utt,
                attempt,
                at,
                res,
            } => {
                // 同一句可能因重识别重起标注：只认当前槽的这次尝试；旧尝试的结果（哪怕 epoch 未变）一律丢弃，
                // 否则会把旧标签贴到这一句、甚至摘掉新尝试的槽让它真正的标签无处可落。
                if self.diar.get(&utt).is_none_or(|d| d.attempt != attempt) {
                    tracing::debug!(target: "ptt::listen", utt, "superseded diarization result dropped");
                    return;
                }
                let res = if epoch == self.epoch {
                    res
                } else {
                    DiarResult::Stale(epoch)
                };
                self.on_diar_done(utt, at, res);
                // 标注先到：正在为它让路的翻译立刻发起，不等满 200ms。
                // 是否算「窗口内到达」由标签产生时刻与截止时刻比较，消息处理顺序不参与判断。
                self.resume_diar_prompt_wait(utt, None, false);
            }
            Msg::DiarPromptWaitDone {
                epoch,
                utt,
                attempt,
            } => {
                if epoch == self.epoch {
                    // 定时器属于开启窗口的那次识别尝试；旧尝试的消息不得放行新尝试的翻译。
                    self.resume_diar_prompt_wait(utt, Some(attempt), true);
                }
            }
            Msg::RetryAsr(utt) => self.on_retry_asr(utt),
            Msg::RetrySystemMt { utt, reply } => {
                let _ = reply.send(self.on_retry_system_mt(utt));
            }
            Msg::TrDone { epoch, utt, res } if epoch == self.epoch => self.on_tr_done(utt, res),
            Msg::Retry { epoch, utt } if epoch == self.epoch => self.spawn_translate(utt),
            Msg::MergeDeadline { epoch, utt, gen } if epoch == self.epoch => {
                self.on_merge_deadline(utt, gen);
            }
            Msg::FinalWait { epoch } if epoch == self.epoch => {
                self.final_wait_armed = false;
                self.escape_due_finals();
                self.drain_finals();
            }
            Msg::TrDelta {
                epoch,
                utt,
                text,
                reset,
            } if epoch == self.epoch => self.on_tr_delta(utt, text, reset),
            Msg::PrefixDone {
                epoch,
                utt,
                gen,
                res,
            } if epoch == self.epoch => self.on_prefix_done(utt, gen, res),
            Msg::TtsDone { epoch, res } if epoch == self.epoch => self.on_tts_done(res),
            Msg::BackfillDone { epoch, utt, res } if epoch == self.bf_epoch => {
                self.on_backfill_done(utt, res);
            }
            // 过期补译代际的迟到结果（会话已结束/重开）
            Msg::BackfillDone { .. } => {}
            // 过期代际的迟到结果
            Msg::AsrDone { .. }
            | Msg::TrDone { .. }
            | Msg::TrDelta { .. }
            | Msg::Retry { .. }
            | Msg::MergeDeadline { .. }
            | Msg::FinalWait { .. }
            | Msg::PrefixDone { .. }
            | Msg::TtsDone { .. } => {}
        }
    }

    fn on_config(&mut self, c: &Config) {
        let new = Cfg::from_config(c);
        let vad_changed = new.vad != self.cfg.vad;
        if new.translate_concurrency != self.cfg.translate_concurrency {
            self.tr_sem = Arc::new(Semaphore::new(new.translate_concurrency));
        }
        if new.hotwords != self.cfg.hotwords || new.hotwords_pinyin != self.cfg.hotwords_pinyin {
            self.rebuild_hotwords(&new);
        }
        // 语言对变了（场景套用/语言互换/设置里改）：上文属于另一个方向，清空翻译上下文（T-0048，快捷操作体系 §3.3）。
        if new.peer != self.cfg.peer || new.mine != self.cfg.mine {
            self.history.clear();
        }
        if new.asr_queue_max != self.cfg.asr_queue_max
            || new.audio_retention_hours != self.cfg.audio_retention_hours
        {
            self.spill
                .set_limits(new.asr_queue_max, new.audio_retention_hours);
        }
        self.cfg = new;
        // 听源/房间麦改了：不在配置消息里直接重建（可能在句中说），记脏后在句边界生效（ADR-0023 切换语义）。
        self.src_dirty = true;
        self.maybe_apply_src_change();
        // 队列上限可能调大：按新名额补发起暂缓的句子。
        self.pump_translate_queue();
        // 补译因整体状态（鉴权/额度/未配置/熔断）暂停后，配置变化是恢复点之一：用户可能刚改好
        // 后端或 Key。仅当队列在、无定时器、无在途补译时才立即恢复（正常排队由 `bf_retry_at` 管）。
        if self.session.is_some()
            && !self.backfilling
            && !self.backfill.is_empty()
            && self.bf_retry_at.is_none()
        {
            self.start_backfill();
        }
        // N-1076：VAD 参数在 `Segmenter` 构造时固化，运行中改设置必须重建才生效（发言侧早就这么做，旁听侧漏了）。
        if vad_changed {
            self.rebuild_segmenter_for_vad();
        }
    }

    /// N-1076：运行中改 VAD 设置（阈值/最短静音/前后留白）立即生效。先把在说的一段按旧配置收尾（照常出字幕，不丢话），
    /// 再用新配置重建；重建期间到的帧先缓冲、装好后补喂（`on_frame` 的缓冲条件含 `vad_rebuilding`）。
    fn rebuild_segmenter_for_vad(&mut self) {
        if self.seg.is_none() || !matches!(self.cap, CapState::Running(_)) || self.vad_rebuilding {
            // 没在采集：下次启动/就绪时直接按新配置构造。正在重建：在途任务完成时读的是最新 `self.cfg.vad`，无需重排。
            return;
        }
        if let Some(mut old) = self.seg.take() {
            for s in old.flush() {
                self.on_segment(s, Leg::Main);
            }
        }
        self.vad_rebuilding = true;
        let (factory, tx) = (Arc::clone(&self.d.vad), self.tx.clone());
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(Msg::VadRebuilt(factory.create()));
        });
    }

    /// 热词变了（含开关/拼音开关）：重建识别后校正器与翻译提示词热词（B93、V2-10）。
    fn rebuild_hotwords(&mut self, c: &Cfg) {
        let terms: Vec<String> = c.hotwords.iter().map(|h| h.term.clone()).collect();
        self.corrector = (!terms.is_empty()).then(|| {
            Arc::new(HotwordCorrector::new(
                CratePinyin,
                &terms,
                HotwordConfig {
                    pinyin: c.hotwords_pinyin,
                    ..HotwordConfig::default()
                },
            ))
        });
        self.prompt_hotwords = c
            .hotwords
            .iter()
            .map(|h| Hotword {
                term: h.term.clone(),
                target: h.target.clone(),
            })
            .collect();
    }

    fn on_actions(&mut self, acts: &[Action]) {
        // 一键全停批（含 CloseGate）：状态机已 `clear_inflight + gen+1`，在途句作废、不再出字幕
        // （2026-11-29 裁定），迟到结果按旧代际丢弃；这里不额外取消识别任务，只处理朗读/闸门。
        // 暂停/会话结束批的 `CancelInflight` 才由 actor 作废在途识别与翻译（状态机已同时清空在途集合）。
        let panic_batch = acts.contains(&Action::CloseGate);
        for a in acts {
            match a {
                Action::StartCapture => {
                    self.want_capture = true;
                    self.start_capture();
                }
                Action::StopCapture => {
                    self.want_capture = false;
                    self.stop_capture();
                }
                Action::RebuildDevices => self.stop_capture(),
                Action::StartAsr(id) => self.start_asr(id.0),
                Action::StartTranslate { utt_id, .. } => self.request_translate(utt_id.0),
                Action::ScheduleRetry { utt_id, after_ms } => {
                    self.schedule_retry(utt_id.0, *after_ms)
                }
                Action::PersistUtterance(id) => self.persist(id.0),
                Action::QueueBackfill { utt_id } => self.queue_backfill(utt_id.0),
                Action::BackfillTranslations => self.start_backfill(),
                // 旁听朗读恒为固定音色（状态机只产出 `VoiceKind::Fixed`）。
                Action::StartTts { utt_id, text, .. } => {
                    self.remember_for_replay(utt_id.0, text);
                    self.enqueue_tts(utt_id.0, text);
                }
                Action::StopPlayback => self.stop_voice(false),
                Action::ClearTtsQueue => self.skip_all_queued("paused"),
                Action::CancelInflight => {
                    if !panic_batch {
                        self.cancel_inflight();
                    }
                }
                Action::CloseGate => self.gate_closed = true,
                Action::PauseListenTts => self.set_pause_reason(TtsPauseReason::Yield, true),
                Action::ResumeListenTts => self.set_pause_reason(TtsPauseReason::Yield, false),
                Action::ApplyBacklog(level) => {
                    self.emit_backlog(*level);
                    // L2+ 只读最新（X-04/B124）：档位一变就裁队列，不等下一句到来。
                    self.trim_tts_queue();
                }
                // 其余动作对旁听链路无 IO 效果（降级台阶、游标保存、环境探测等由别处处理）。
                _ => {}
            }
        }
    }

    fn on_ui(&mut self, ev: &UiEvent) {
        match ev {
            UiEvent::SubtitleFinal { utt_id } => self.final_ready(utt_id.0),
            UiEvent::TranslationPending { utt_id } => self.final_ready(utt_id.0),
            UiEvent::OutputUnlocked => {
                self.gate_closed = false;
                self.pump_tts();
            }
            _ => {}
        }
    }

    /// 朗读被闸住（一键全停/自动暂停）或语音未装配时到句：状态机不会/不能为它发 `StartTts`，
    /// 朗读悄悄没了。这里补三件事：把译文记进补读缓存（解锁后 `tts_replay` 能读）、
    /// 计入未念缓冲（N 照实，**没装声音也要计**）、标“未朗读”（`tts_skipped{paused}`）。
    fn note_unspoken(&mut self, utt: u64) {
        let dst = self.utts.get(&utt).and_then(|u| u.dst.clone());
        self.note_unspoken_text(utt, dst.as_deref());
    }

    /// 同上，译文由调用方给出（有序释放时 `utts` 可能已被落库摘除）。
    fn note_unspoken_text(&mut self, utt: u64, dst: Option<&str>) {
        if !self.cfg.listen_voice {
            // 听译文关着时到达的句子不计入未念（字幕窗 §2.1）。
            return;
        }
        if !(self.tts_blocked() || self.d.voice.is_none()) {
            return;
        }
        // 试听期间到句：由 `enqueue_tts` 排队续播，不在这里标 skipped（N-1127）。
        if self.d.voice.is_some() && self.hold_for_preview() {
            return;
        }
        let Some(dst) = dst else {
            return;
        };
        self.remember_for_replay(utt, dst);
        self.note_unread(utt, dst);
        self.d.sink.tts_skipped(utt, "paused");
    }

    // ───────────── 未念缓冲与暂停门（唯一持有者） ─────────────

    fn tts_blocked(&self) -> bool {
        self.gate_closed || self.tts_gate.paused()
    }

    /// 入队或被略过 +1（同一句幂等）；共享期间先暂存，不累计 N。
    fn note_unread(&mut self, utt: u64, text: &str) {
        if self.sharing_hidden {
            if !self.pending_unread.iter().any(|(u, _)| *u == utt) {
                self.pending_unread.push((utt, text.to_string()));
            }
            return;
        }
        self.unread_seq = self.unread_seq.wrapping_add(1);
        self.unread.note(utt, text, self.unread_seq);
        self.unread_dirty = true;
        self.apply_unread_pause();
        // 未暂停时遵守补读缓存同值上限；暂停期间不裁（不丢句，N 可超过 20）。
        if !self.tts_gate.has(TtsPauseReason::Unread) {
            let dropped = self.unread.trim_to(UNREAD_MAX);
            if !dropped.is_empty() {
                self.unread_dirty = true;
            }
        }
    }

    /// 唯一句数口径：未念 >20 句暂停、回落 ≤1 句恢复。命中阈值变化时才动队列。
    fn apply_unread_pause(&mut self) {
        let was = self.tts_gate.paused();
        if self.tts_gate.apply_unread(self.unread.count()) {
            let now = self.tts_gate.paused();
            if !was && now {
                // 暂停期间不丢句：队列里的句子全部标“未朗读”并留在补读/未念缓冲里。
                self.skip_all_queued("paused");
                self.report_rate(1.0);
            } else if was && !now {
                // 恢复从最新一句开始念，不补念积压的旧句（旧句仍可逐句点播）。
                self.pump_tts();
            }
            self.unread_dirty = true;
        }
    }

    /// 设置某个独立暂停原因（LE-1 / BA-6 / 发言让路）。各原因互不覆盖。
    fn set_pause_reason(&mut self, reason: TtsPauseReason, on: bool) {
        let was = self.tts_gate.paused();
        if !self.tts_gate.set(reason, on) {
            return;
        }
        let now = self.tts_gate.paused();
        if !was && now {
            self.skip_all_queued("paused");
            self.report_rate(1.0);
        } else if was && !now {
            self.pump_tts();
        }
        self.unread_dirty = true;
    }

    /// 试听优先（N-1127 / Q98）：停掉当前朗读、保留队列（不标 skipped），试听结束按原顺序续播。
    /// 与 `set_pause_reason(Yield, _)` 分开：后者是发言让路/GA-1，仍按“暂停期间到句标 paused、恢复不自动补读”。
    fn set_preview_yield(&mut self, on: bool) {
        if on {
            let changed = self.tts_gate.set(TtsPauseReason::Yield, true);
            self.preview_hold = true;
            self.interrupt_tts_for_preview();
            if changed {
                self.report_rate(1.0);
            }
        } else {
            self.preview_hold = false;
            let was = self.tts_gate.paused();
            self.tts_gate.set(TtsPauseReason::Yield, false);
            if was && !self.tts_gate.paused() {
                self.pump_tts();
            }
        }
        self.unread_dirty = true;
    }

    /// 当前朗读被试听打断：句放回队首（不丢、不重复计数），取消在途合成/播放。
    fn interrupt_tts_for_preview(&mut self) {
        if !self.tts_busy || self.tts_yield_cancel {
            return;
        }
        if let Some(item) = self.tts_playing.take() {
            self.tts.push_front(item);
        }
        self.tts_yield_cancel = true;
        self.shared
            .tts_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancel();
    }

    /// 试听期间是否只被 yield 闸住：新句/补读改为排队续播，而不是标 `tts_skipped{paused}`。
    fn hold_for_preview(&self) -> bool {
        self.preview_hold
            && !self.gate_closed
            && self.tts_gate.reasons() == vec![TtsPauseReason::Yield.as_str()]
    }

    /// `listen_replay_unread`：从最早未显示缓冲开始回放到耳机；行内标记只由播放成功清除。
    fn replay_unread(&mut self) {
        if !self.cfg.listen_voice || self.d.voice.is_none() {
            return;
        }
        let Some(item) = self.unread.replay_earliest() else {
            return;
        };
        self.enqueue_tts(item.utt, &item.text);
        self.unread_dirty = true;
    }

    /// `subtitle_unread`（≤2Hz）：N / 最早未念句 / 暂停原因 / 本次播放成功句。
    fn flush_unread(&mut self, force: bool) {
        let reasons = self.tts_gate.reasons();
        let changed = self.unread_dirty
            || self.unread_spoken.is_some()
            || reasons != self.unread_last_reasons;
        if !changed {
            return;
        }
        let first = self.unread.earliest().map(|i| (i.utt, i.seq));
        // 命令快照与事件同源：每次变化都先更新，命令不必等 2Hz 节流。
        *self
            .shared
            .unread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = super::UnreadSnapshot {
            count: self.unread.count(),
            first_utt_id: first.map(|(u, _)| u),
            first_seq: first.map(|(_, s)| s),
            pause_reasons: reasons.clone(),
        };
        let due = self.unread_last_emit.elapsed() >= Duration::from_millis(500);
        if !force && !due && self.unread_spoken.is_none() {
            return; // 先攒着，下一次 tick 再发（≤2Hz 合并）
        }
        self.unread_last_emit = Instant::now();
        self.unread_last_reasons = reasons.clone();
        self.unread_dirty = false;
        let spoken = self.unread_spoken.take();
        self.d.sink.subtitle_unread(super::ports::UnreadEvent {
            count: self.unread.count(),
            first_utt_id: first.map(|(u, _)| u),
            first_seq: first.map(|(_, s)| s),
            pause_reasons: reasons,
            spoken_utt_id: spoken,
        });
    }

    // ───────────── 采集 ─────────────

    /// 配置期望的采集腿（`both` = 系统主腿 + 房间影子腿）。
    fn target_legs(&self) -> LegTarget {
        match self.cfg.listen_source {
            ListenSource::System => LegTarget::System,
            ListenSource::Room => LegTarget::Room(self.cfg.room_mic.clone()),
            ListenSource::Both => LegTarget::Both(self.cfg.room_mic.clone()),
        }
    }

    /// 主采集腿（`both` 的主腿是系统声音；房间腿由 [`Self::start_room_leg`] 另起）。
    fn target_src(&self) -> (CapSrc, Option<String>) {
        match self.cfg.listen_source {
            ListenSource::System | ListenSource::Both => (CapSrc::System, None),
            ListenSource::Room => (CapSrc::Room, self.cfg.room_mic.clone()),
        }
    }

    /// 系统腿当前的按应用过滤（空 = 全部应用）。排序后比较，顺序变化不触发重建。
    fn system_apps(&self) -> Vec<String> {
        let mut a = match self.cfg.listen_source {
            ListenSource::System | ListenSource::Both => self.cfg.apps.clone(),
            ListenSource::Room => Vec::new(),
        };
        a.sort();
        a.dedup();
        a
    }

    /// #153 快照：`intent` 由 `tray_state.listen` 承载，这里只算权限 / 来源腿 / 流。
    /// `room` 听源固定 `not_applicable`，绝不进系统音频权限映射表。
    fn listen_status_snapshot(&self) -> ListenStatusSnap {
        let listening_room = matches!(self.cfg.listen_source, ListenSource::Room);
        let permission = if listening_room {
            SystemAudioPermission::NotApplicable
        } else {
            match &self.cap_perm_evidence {
                Some((pre, tap)) => {
                    let derived = derive_permission(
                        *pre,
                        tap.as_ref(),
                        // #163：失权后历史非零信号不再算授权证据（它要到停采集才清）——
                        // 由下面的覆盖位统一按住，这里不再重复判断 `cap_perm_lost`。
                        self.d.system_audio_perm.live_signal_seen(),
                    );
                    // #163「已失权」覆盖位：新证据回来之前，旧证据（可能是启动时的 granted）
                    // 不得把快照报成 granted；重新探测明确读出授权时由刷新路径解除覆盖。
                    if self.cap_perm_lost && derived == SystemAudioPermission::Granted {
                        SystemAudioPermission::Unknown
                    } else {
                        derived
                    }
                }
                None => SystemAudioPermission::Unknown,
            }
        };
        let room_leg_collecting = self
            .room
            .as_ref()
            .is_some_and(|r| matches!(r.cap, CapState::Running(_)));
        let room_mode_collecting = self.cap_src == CapSrc::Room
            && matches!(self.cap, CapState::Running(_) | CapState::Warming(_));
        let source = resolve_source(
            listening_room,
            permission,
            room_leg_collecting,
            room_mode_collecting,
        );
        // 流事实只取解析出来的来源腿：`both` 的系统腿由 `on_frame` 计数，房间腿由 `on_room_frame` 计数。
        let counters = match source {
            ListenSourceActual::Microphone if !listening_room => &self.room_stream,
            _ => &self.main_stream,
        };
        let stream =
            counters.snapshot(self.d.clock.now_ms(), super::health::SILENT_FRAMES_AFTER_MS);
        ListenStatusSnap {
            permission: permission_snap(permission),
            source,
            stream,
        }
    }

    /// 把当前听状态快照交给 sink（`AppSink` 写入 `QuickService`，经 `tray_state` 发布）。
    /// 没在听（`want_capture == false`）时上报 `None`：清空快照与权限横幅，前端回落旧行为。
    fn refresh_listen_status(&self) {
        let snap = self.want_capture.then(|| self.listen_status_snapshot());
        self.d.sink.listen_status(snap);
    }

    /// #163：运行中收到权限变化后，在阻塞线程重读一次系统音频证据（读法与启动路径相同：
    /// preflight 为主，`Unavailable` 才回退建 tap）。不阻塞 actor 循环，也不动任何采集腿。
    fn spawn_perm_evidence_refresh(&self) {
        if !self.want_capture || !matches!(self.cap, CapState::Running(_) | CapState::Warming(_)) {
            return;
        }
        let probe = Arc::clone(&self.d.system_audio_perm);
        let tx = self.tx.clone();
        let gen = self.cap_gen;
        tokio::task::spawn_blocking(move || {
            let pre = probe.preflight();
            let tap = (pre == TccPreflight::Unavailable).then(|| probe.try_create_tap());
            let _ = tx.send(Msg::PermEvidenceRefreshed { gen, pre, tap });
        });
    }

    /// #163：平台报系统音频权限变了。方向是「收回」时先按住旧证据（快照立即不再报 granted），
    /// 两个方向都在后台重读一次证据再定论；不重建 tap、不动任何采集腿。听源 `room` 不读这条权限。
    fn on_system_audio_perm_changed(&mut self, granted: bool) {
        if matches!(self.cfg.listen_source, ListenSource::Room) {
            return;
        }
        if !self.want_capture || !matches!(self.cap, CapState::Running(_) | CapState::Warming(_)) {
            return;
        }
        if !granted && !self.cap_perm_lost {
            self.cap_perm_lost = true;
            self.refresh_listen_status();
        }
        self.spawn_perm_evidence_refresh();
    }

    /// 应用一次重新探测到的权限证据（#163）：代际过期/已停采集时丢弃，避免覆盖新一轮结论。
    fn on_perm_evidence_refreshed(
        &mut self,
        gen: u64,
        pre: TccPreflight,
        tap: Option<ptt_platform::PResult<TapProbe>>,
    ) {
        if gen != self.cap_gen
            || !self.want_capture
            || !matches!(self.cap, CapState::Running(_) | CapState::Warming(_))
        {
            return;
        }
        // 新探测明确给出授权（不借历史信号）就解除失权覆盖；否则继续保持，
        // 免得重新探测前的旧证据借 `live_signal_seen()` 把快照翻回 granted。
        let granted = derive_permission(pre, tap.as_ref(), false) == SystemAudioPermission::Granted;
        self.cap_perm_lost = !granted;
        self.cap_perm_evidence = Some((pre, tap));
        self.refresh_listen_status();
    }

    /// 停采集句柄并把 `CaptureStopped` 交回 actor（句柄必须交回**开它的那个**平台实例）。
    /// `notify=false` 用于过期代际的迟到句柄：只回收，不影响当前采集状态。
    fn spawn_stop(&self, src: CapSrc, h: CaptureHandle, notify: bool) {
        let tx = self.tx.clone();
        match src {
            CapSrc::System => {
                let capture = Arc::clone(&self.d.capture);
                tokio::task::spawn_blocking(move || {
                    let _ = capture.stop(h);
                    if notify {
                        let _ = tx.send(Msg::CaptureStopped);
                    }
                });
            }
            CapSrc::Room => {
                let room_mic = Arc::clone(&self.d.room_mic);
                tokio::task::spawn_blocking(move || {
                    let _ = room_mic.stop(h);
                    if notify {
                        let _ = tx.send(Msg::CaptureStopped);
                    }
                });
            }
        }
    }

    /// 运行中改听源/房间麦：只在**句边界**（两条腿的 VAD 都已收句、不在语音中）停旧源，由 `CaptureStopped` 按新配置重建。
    /// `Starting`/`Warming`/`Stopping` 不动（前者没有可靠句柄，后者重建会打断冷启动缓冲）；下个 tick/帧再试。
    fn maybe_apply_src_change(&mut self) {
        if !self.src_dirty || !self.want_capture || !matches!(self.cap, CapState::Running(_)) {
            return;
        }
        let Some(seg) = self.seg.as_ref() else {
            return;
        };
        // `in_speech()` 在句尾静音宽限内仍为 true，直到真正 emit 句段——这就是“下一个句边界”。
        if seg.in_speech() {
            return;
        }
        if self
            .room
            .as_ref()
            .and_then(|r| r.seg.as_ref())
            .is_some_and(Segmenter::in_speech)
        {
            return;
        }
        let target = self.target_legs();
        let apps = self.system_apps();
        if self.active_target.as_ref() == Some(&target) && self.active_apps == apps {
            self.src_dirty = false; // 改了又改回 / 与当前一致：无需重建
            return;
        }
        self.src_dirty = false;
        tracing::info!(
            target: "ptt::listen",
            source = ?self.target_src().0,
            kind = if matches!(target, LegTarget::Both(_)) { "both" } else { "single" },
            per_app = !apps.is_empty(),
            "listen source change applies at sentence boundary"
        );
        self.stop_capture();
    }

    /// 云端正在接管（`connecting`/`live`/`reconnecting`）或采音挂起（`suspended`）：
    /// 不得启动/继续 `both` 房间腿本地识别（M6），也不预先装载本地 ASR/VAD（M7）。
    fn cloud_engaged(&self) -> bool {
        self.d.cloud.active() || self.d.cloud.suspended()
    }

    /// 阻塞线程加载本地 ASR / VAD / 草稿引擎（正常启动或云端回本地按需延迟加载共用）。
    fn spawn_engine_load(&mut self, gen: u64) {
        self.engines_loading = true;
        let asr_factory = self.asr.is_none().then(|| Arc::clone(&self.d.asr));
        let vad_factory = Arc::clone(&self.d.vad);
        let want_draft = self
            .d
            .draft
            .as_ref()
            .filter(|f| f.enabled())
            .map(Arc::clone);
        if want_draft.is_none() {
            self.draft = None;
        }
        let draft_factory = if self.draft.is_none() {
            want_draft
        } else {
            None
        };
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let t_load = Instant::now();
            let asr = asr_factory.map(|f| f.create());
            let vad = vad_factory.create();
            let draft = draft_factory.map(|f| f.create());
            let load_ms = u32::try_from(t_load.elapsed().as_millis()).unwrap_or(u32::MAX);
            tracing::info!(target: "ptt::listen", stage = "latency_engine_load", ms = load_ms, "latency");
            let _ = tx.send(Msg::EnginesReady(Box::new(EngineSet {
                gen,
                asr,
                draft,
                vad,
            })));
        });
    }

    /// 云端退回本地（M7）：保持既有采集句柄，切入 `Warming` 后按需加载本地引擎。
    fn begin_lazy_warm(&mut self) {
        if !self.engines_deferred
            || self.engines_loading
            || self.vad_rebuilding
            || self.cloud_engaged()
            || !self.want_capture
        {
            return;
        }
        let old = std::mem::replace(&mut self.cap, CapState::Idle);
        let CapState::Running(handle) = old else {
            self.cap = old;
            return;
        };
        self.engines_deferred = false;
        self.cap = CapState::Warming(handle);
        let gen = self.cap_gen;
        self.spawn_engine_load(gen);
    }

    fn start_capture(&mut self) {
        if !matches!(self.cap, CapState::Idle) {
            return;
        }
        let target = self.target_legs();
        // N-1293：新一轮启动先清房间腿事实；`both` 未选/运行中失效在下面如实写回。
        self.d.sink.room_leg(None);
        // 票 80 / A1：房间麦只认配置 UID。单路 `room` 未选 → 如实上报、不回落默认输入、不打开设备；
        // `both` 未选 → 系统腿照常开，房间腿缺失只报一次（A1：both 房间腿失效时系统腿继续）。
        // M6：云端接管/挂起期间不启动房间腿，也不弹 `E_LISTEN_ROOM_UNSET`。
        if let LegTarget::Room(None) = target {
            self.want_capture = false;
            self.fb(Event::CaptureFailed(AppError::new(
                ErrorCode::ListenRoomUnset,
            )));
            return;
        }
        self.room_perm_reported = false;
        if let LegTarget::Both(None) = target {
            if !self.cloud_engaged() {
                self.report_room_leg_failure(AppError::new(ErrorCode::ListenRoomUnset));
            }
        }
        let (src, room_uid) = self.target_src();
        let system_apps = self.system_apps();
        let trim_mic_channels = self.cfg.trim_output_mic_channels;
        let aec_cfg = self.cfg.aec;
        let aec_eligible = Arc::clone(&self.d.aec_eligible);
        self.active_target = Some(target);
        self.active_apps = system_apps.clone();
        self.room = None;
        self.room_frames = None;
        self.room_events = None;
        self.room_gen = self.room_gen.wrapping_add(1);
        self.recent_system.clear();
        self.held_room.clear();
        self.released_room.clear();
        self.last_system_voice_at_ms = None;
        self.room_cloud_paused = false;
        self.cap = CapState::Starting;
        self.cap_gen = self.cap_gen.wrapping_add(1);
        let gen = self.cap_gen;
        self.cap_src = src;
        self.cap_room_uid = room_uid.clone();
        // 本次启动读的就是最新配置：挂起的听源变更不再需要额外重建。
        self.src_dirty = false;
        self.startup_buf.clear();
        self.startup_dropped = 0;
        let defer_engines = self.cloud_engaged();
        self.engines_deferred = defer_engines;
        self.engines_loading = !defer_engines;
        let capture = Arc::clone(&self.d.capture);
        let room_mic = Arc::clone(&self.d.room_mic);
        let perm_probe = Arc::clone(&self.d.system_audio_perm);
        let source_cfg = self.cfg.listen_source;
        let asr_factory = (!defer_engines && self.asr.is_none()).then(|| Arc::clone(&self.d.asr));
        let vad_factory = (!defer_engines).then(|| Arc::clone(&self.d.vad));
        // 草稿通道：每次开始旁听判一次是否启用（`listen.draft_asr` + 识别档位）；关了就丢掉旧线程，开了且还没有才创建。
        let want_draft = if defer_engines {
            None
        } else {
            self.d
                .draft
                .as_ref()
                .filter(|f| f.enabled())
                .map(Arc::clone)
        };
        if !defer_engines && want_draft.is_none() {
            self.draft = None;
        }
        let draft_factory = if !defer_engines && self.draft.is_none() {
            want_draft
        } else {
            None
        };
        let tx = self.tx.clone();
        self.vad_banner_sent = false;
        self.vad_fail_streak = 0;
        self.vad_ok_pushes = 0;
        self.vad_retry_at = None;
        tokio::task::spawn_blocking(move || {
            // AEC 是否真的启用：配置开着，且实际输出不是耳机类（AC-02）。
            let aec = aec_cfg && aec_eligible();
            // 订阅先于启动：不丢首帧。接收端立刻交回 actor，设备打开期间就开始收帧。
            let (frames, events) = match src {
                CapSrc::System => (capture.frames(), capture.events()),
                CapSrc::Room => (room_mic.frames(), room_mic.events()),
            };
            if tx
                .send(Msg::CaptureSubscribed {
                    gen,
                    frames,
                    events,
                })
                .is_err()
            {
                return;
            }
            // #153：系统腿启动时读一次权限证据。`try_create_tap` 只在 preflight 不可用时回退；
            // 瞬时 `verify_signal()` 不参与权限（安静启动 ≠ 没权限）。
            let perm_evidence = if matches!(src, CapSrc::System) {
                let pre = perm_probe.preflight();
                let tap = (pre == TccPreflight::Unavailable).then(|| perm_probe.try_create_tap());
                Some((pre, tap))
            } else {
                None
            };
            // 两段式启动（N-1056）：先开设备，再装载引擎。装载期间的声音由 actor 缓冲，
            // 不再像旧实现那样“模型就绪后才开 tap”把开头 1–2 秒整段丢掉。
            let t_open = Instant::now();
            let opened: Result<CaptureHandle, AppError> = match src {
                CapSrc::System => capture
                    .start(CaptureOpts {
                        exclude_self: true,
                        apps: system_apps,
                        trim_output_mic_channels: trim_mic_channels,
                    })
                    .map_err(|e| platform_err(&e)),
                CapSrc::Room => match room_uid.clone() {
                    Some(uid) => room_mic
                        .start(MicOpts {
                            device: Some(DeviceId(uid)),
                            aec,
                        })
                        .map_err(|e| {
                            if matches!(e, PlatformError::AecUnavailable) {
                                let _ = tx.send(Msg::AecDegraded);
                            }
                            room_err(&e, source_cfg)
                        }),
                    // 不可达（外层已拦截未选）；保守兜底也绝不把 None 交给平台（那是系统默认输入）。
                    None => Err(AppError::new(ErrorCode::ListenRoomUnset)),
                },
            };
            let open_ms = u32::try_from(t_open.elapsed().as_millis()).unwrap_or(u32::MAX);
            tracing::info!(target: "ptt::listen", stage = "latency_capture_open", ms = open_ms, "latency");
            let ok = opened.is_ok();
            if tx
                .send(Msg::CaptureStarted {
                    gen,
                    src,
                    deferred: defer_engines,
                    aec,
                    perm_evidence,
                    result: opened,
                })
                .is_err()
                || !ok
                || defer_engines
            {
                return;
            }
            let Some(vad_factory) = vad_factory else {
                return;
            };
            let t_load = Instant::now();
            let asr = asr_factory.map(|f| f.create());
            let vad = vad_factory.create();
            let draft = draft_factory.map(|f| f.create());
            let load_ms = u32::try_from(t_load.elapsed().as_millis()).unwrap_or(u32::MAX);
            tracing::info!(target: "ptt::listen", stage = "latency_engine_load", ms = load_ms, "latency");
            let _ = tx.send(Msg::EnginesReady(Box::new(EngineSet {
                gen,
                asr,
                draft,
                vad,
            })));
        });
    }

    /// 一次停掉主腿与（both 的）房间腿，两个句柄都归还后只发一条 `CaptureStopped`。
    fn spawn_stop_pair(
        &self,
        main_src: CapSrc,
        main: Option<CaptureHandle>,
        room: Option<CaptureHandle>,
        notify: bool,
    ) {
        if main.is_none() && room.is_none() {
            return;
        }
        let (capture, room_mic, tx) = (
            Arc::clone(&self.d.capture),
            Arc::clone(&self.d.room_mic),
            self.tx.clone(),
        );
        tokio::task::spawn_blocking(move || {
            if let Some(h) = main {
                match main_src {
                    CapSrc::System => {
                        let _ = capture.stop(h);
                    }
                    CapSrc::Room => {
                        let _ = room_mic.stop(h);
                    }
                }
            }
            if let Some(h) = room {
                let _ = room_mic.stop(h);
            }
            if notify {
                let _ = tx.send(Msg::CaptureStopped);
            }
        });
    }

    fn stop_capture(&mut self) {
        // 让在途的订阅/启动/引擎结果过期：迟到的 `CaptureStarted` 会自行停掉句柄，`EnginesReady` 直接丢弃。
        self.cap_gen = self.cap_gen.wrapping_add(1);
        self.room_gen = self.room_gen.wrapping_add(1);
        self.engines_deferred = false;
        self.engines_loading = false;
        self.room_cloud_paused = false;
        // N-1293：采集全停，房间腿事实一并清空（听源行不再显示降级）。
        self.d.sink.room_leg(None);
        self.frames = None;
        self.cap_events = None;
        self.room_frames = None;
        self.room_events = None;
        self.active_target = None;
        self.recent_system.clear();
        self.held_room.clear();
        self.released_room.clear();
        self.last_system_voice_at_ms = None;
        let room_handle = self.room.take().and_then(|mut r| {
            match std::mem::replace(&mut r.cap, CapState::Idle) {
                CapState::Running(h) | CapState::Warming(h) => Some(h),
                _ => None,
            }
        });
        self.seg = None;
        self.startup_buf.clear();
        self.draft_stop();
        self.rs = None;
        self.vad_retry_at = None;
        // B365：识别判了 `asr_down`（连续失败）时，“重新检测”（暂停再继续）必须真的重建识别引擎，
        // 否则 `start_capture` 会沿用同一个坏引擎（它只在 `asr` 为空时才新建）。在途识别任务持有旧引擎的 Arc，照常收尾。
        if self.health.is_asr_down() {
            self.asr = None;
        }
        // 暂停/停止/设备重建：`idle`/`silent_frames`/`perm_lost`/`too_quiet`/`asr_down` 复位（恢复时重新给宽限）。
        let c = self.health.capture_stopped(self.d.clock.now_ms());
        super::signal::reset();
        self.emit_health(c);
        let main_handle = match std::mem::replace(&mut self.cap, CapState::Idle) {
            CapState::Running(h) | CapState::Warming(h) => {
                self.cap = CapState::Stopping;
                Some(h)
            }
            _ => None,
        };
        self.spawn_stop_pair(self.cap_src, main_handle, room_handle, true);
        // Starting：启动完成时按代际过期自行停掉；若这是设备重建（`want_capture` 仍为 true），
        // 过期分支会补发起一轮采集（N-1314，见 on_capture_started）。
    }

    /// 只停房间腿（both 房间腿失效/重建）：系统主腿不动，不发 `CaptureStopped`。
    fn stop_room_leg(&mut self) {
        self.room_gen = self.room_gen.wrapping_add(1);
        self.room_frames = None;
        self.room_events = None;
        if let Some(mut r) = self.room.take() {
            if let CapState::Running(h) | CapState::Warming(h) =
                std::mem::replace(&mut r.cap, CapState::Idle)
            {
                self.spawn_stop(CapSrc::Room, h, false);
            }
        }
        self.room_stream.clear();
        self.refresh_listen_status();
    }

    /// both 的房间腿失效：只报一次（一次运行内），系统腿继续。
    fn report_room_leg_failure(&mut self, e: AppError) {
        // N-1293：把持续事实写进 `tray_state.room_leg`（去重只作用于一次性横幅）。
        let reason = match e.code {
            ErrorCode::ListenRoomUnset => "unset",
            ErrorCode::ListenRoomPerm => "perm",
            ErrorCode::ListenRoomLost => "lost",
            ErrorCode::ModelMissing => "model",
            _ => "lost",
        };
        self.d.sink.room_leg(Some(RoomLegSnap::failed(reason)));
        if self.room_perm_reported {
            return;
        }
        self.room_perm_reported = true;
        self.fb(Event::ListenRoomLegFailed(e));
    }

    /// 主腿引擎就绪后（或在 both 下房间腿缺失时）尝试起房间腿。
    fn maybe_start_room_leg(&mut self) {
        if self.cloud_engaged() || self.engines_deferred || self.seg.is_none() {
            return;
        }
        if self.room.is_some() || !matches!(self.cap, CapState::Running(_)) {
            return;
        }
        let target = self.target_legs();
        if self.active_target.as_ref() != Some(&target) {
            return;
        }
        match target {
            LegTarget::Both(Some(_)) => self.start_room_leg(),
            LegTarget::Both(None) if !self.room_perm_reported => {
                self.report_room_leg_failure(AppError::new(ErrorCode::ListenRoomUnset));
            }
            _ => {}
        }
    }

    /// 起 both 的房间影子腿：独立采集实例 + 独立 VAD + 自适应门；识别/翻译仍走同一链路。
    fn start_room_leg(&mut self) {
        if self.cloud_engaged() || self.room.is_some() {
            return;
        }
        let LegTarget::Both(Some(uid)) = self.target_legs() else {
            return;
        };
        self.room_gen = self.room_gen.wrapping_add(1);
        let gen = self.room_gen;
        self.room = Some(RoomLeg {
            cap: CapState::Starting,
            seg: None,
            pushed: 0,
            rs: None,
            rs_buf: Vec::new(),
            rs_failed_rate: None,
            startup_buf: VecDeque::new(),
            startup_dropped: 0,
            gate: noise_gate::AdaptiveGate::new(),
            vad_fail_streak: 0,
            frame_16k: 320,
        });
        // 房间麦天然排除不了本进程输出（朗读会被它听到）：播报期间暂停**房间腿**，系统腿按自己的结论走。
        self.room_echo.set_exclude_self_effective(false);
        let (room_mic, vad_factory, tx) = (
            Arc::clone(&self.d.room_mic),
            Arc::clone(&self.d.vad),
            self.tx.clone(),
        );
        let aec_cfg = self.cfg.aec;
        let aec_eligible = Arc::clone(&self.d.aec_eligible);
        tokio::task::spawn_blocking(move || {
            let aec = aec_cfg && aec_eligible();
            // 订阅先于启动：不丢首帧（与主腿同序）。
            let (frames, events) = (room_mic.frames(), room_mic.events());
            if tx
                .send(Msg::RoomSubscribed {
                    gen,
                    frames,
                    events,
                })
                .is_err()
            {
                return;
            }
            let opened = room_mic
                .start(MicOpts {
                    device: Some(DeviceId(uid)),
                    aec,
                })
                .map_err(|e| {
                    if matches!(e, PlatformError::AecUnavailable) {
                        let _ = tx.send(Msg::AecDegraded);
                    }
                    room_err(&e, ListenSource::Both)
                });
            let ok = opened.is_ok();
            if tx
                .send(Msg::RoomStarted {
                    gen,
                    aec,
                    result: opened,
                })
                .is_err()
                || !ok
            {
                return;
            }
            let vad = vad_factory.create();
            let _ = tx.send(Msg::RoomVadReady { gen, vad });
        });
    }

    fn on_room_started(&mut self, gen: u64, aec: bool, result: Result<CaptureHandle, AppError>) {
        if gen != self.room_gen || self.room.is_none() || self.cloud_engaged() {
            // 已停/已重建或云端已接管/挂起：迟到的句柄交回房间麦采集实例。
            if let Ok(h) = result {
                self.spawn_stop(CapSrc::Room, h, false);
            }
            if self.cloud_engaged() {
                self.room = None;
                self.room_frames = None;
                self.room_events = None;
            }
            return;
        }
        match result {
            Ok(h) => {
                // AEC 已启用：房间腿播报期间照常送帧（回声由平台消除），见 AC-02。
                self.room_echo.set_aec_active(aec);
                if let Some(r) = self.room.as_mut() {
                    r.cap = CapState::Warming(h);
                }
            }
            Err(e) => {
                // 打开失败（未选已在外层拦；此处是丢失/被占用/无权限）：只停房间腿，系统腿继续。
                self.room_echo.set_aec_active(false);
                self.room = None;
                self.room_frames = None;
                self.room_events = None;
                self.report_room_leg_failure(e);
            }
        }
    }

    fn on_room_vad_ready(
        &mut self,
        gen: u64,
        vad: Result<Box<dyn ptt_audio::VadEngine + Send>, ptt_audio::VadError>,
    ) {
        if gen != self.room_gen {
            return;
        }
        let Some(r) = self.room.as_mut() else {
            return;
        };
        let handle = match std::mem::replace(&mut r.cap, CapState::Idle) {
            CapState::Warming(h) => h,
            other => {
                r.cap = other;
                return;
            }
        };
        if self.cloud_engaged() {
            self.spawn_stop(CapSrc::Room, handle, false);
            self.room = None;
            self.room_frames = None;
            self.room_events = None;
            return;
        }
        let built = vad.and_then(|v| Segmenter::new(DynVad(v), self.cfg.vad.clone()));
        match built {
            Ok(seg) => {
                if let Some(r) = self.room.as_mut() {
                    r.seg = Some(seg);
                    r.pushed = 0;
                    r.rs = None;
                    r.vad_fail_streak = 0;
                    r.cap = CapState::Running(handle);
                }
                tracing::info!(target: "ptt::listen", stage = "both_room_leg_ready", "room leg ready");
                // N-1293：房间腿真正在工作了（听源行撤销「只听电脑声音」）。
                self.d.sink.room_leg(Some(RoomLegSnap::active()));
                self.flush_room_startup();
                // #153：来源腿可能从 `none` 变成 `microphone`（both 兜底），立即公布，不等 tick。
                self.refresh_listen_status();
            }
            Err(e) => {
                tracing::warn!(target: "ptt::listen", err = %e, "room vad create failed");
                self.spawn_stop(CapSrc::Room, handle, false);
                self.room = None;
                self.room_frames = None;
                self.room_events = None;
                self.report_room_leg_failure(AppError::with_detail(ErrorCode::ModelMissing, "vad"));
            }
        }
    }

    /// 房间腿的采集事件：只处理权限失联（回读事实、报一次、停房间腿）；
    /// 其它事件不碰系统腿健康（both 下健康跟随主腿，房间腿的「只听电脑声音」状态归票 A4）。
    fn on_shadow_capture_event(&mut self, e: &CaptureEvent) {
        match e {
            CaptureEvent::PermissionLost => {
                let denied = matches!(
                    self.d.perms.state(PlatformPermKind::Microphone),
                    PermState::Denied | PermState::NeedsSystemSettings
                );
                if denied {
                    self.stop_room_leg();
                    self.report_room_leg_failure(AppError::new(ErrorCode::ListenRoomPerm));
                }
            }
            CaptureEvent::DeviceChanged
            | CaptureEvent::Idle
            | CaptureEvent::Silence
            | CaptureEvent::Snapshot
            | CaptureEvent::Recovered
            | CaptureEvent::TapCaps(_) => {}
        }
    }

    /// 房间腿冷启动缓冲：就绪后按到达顺序补喂（走同一条 `on_room_frame`）。
    fn flush_room_startup(&mut self) {
        let frames: Vec<AudioFrame> = match self.room.as_mut() {
            Some(r) => r.startup_buf.drain(..).collect(),
            None => return,
        };
        for f in &frames {
            self.on_room_frame(f);
        }
    }

    /// 云端退出接管/挂起回到本地时，把房间腿冻结在云前边界的半句按 VAD 边界 flush（M6）。
    fn flush_room_on_cloud_resume(&mut self) {
        let segs = self
            .room
            .as_mut()
            .and_then(|r| r.seg.as_mut())
            .map(Segmenter::flush)
            .unwrap_or_default();
        for s in segs {
            self.on_segment(s, Leg::Shadow);
        }
    }

    /// both 的房间腿一帧：源过滤 → 重采样 → 自适应噪声门 → 独立 Segmenter → 影子句。
    /// 不进主腿草稿、不推主腿时间线、不碰主腿健康。
    fn on_room_frame(&mut self, f: &AudioFrame) {
        if f.source != FrameSource::Mic {
            return;
        }
        // #153：影子房间腿的帧事实（主腿 health 不碰它；麦克风作为来源腿时只靠这份 `silent_ms`）。
        self.room_stream.on_frame(self.d.clock.now_ms(), &f.samples);
        if !self.room_echo.accepts_frames() {
            return;
        }
        if self.cloud_engaged() {
            self.room_cloud_paused = true;
            return;
        }
        if self.room_cloud_paused {
            self.room_cloud_paused = false;
            self.flush_room_on_cloud_resume();
        }
        let Some(r) = self.room.as_ref() else {
            return;
        };
        if r.seg.is_none() {
            let buffering = matches!(r.cap, CapState::Starting | CapState::Warming(_));
            if buffering {
                if let Some(r) = self.room.as_mut() {
                    if r.startup_buf.len() >= STARTUP_BUF_MAX {
                        r.startup_dropped = r.startup_dropped.saturating_add(1);
                    } else {
                        r.startup_buf.push_back(f.clone());
                    }
                }
            }
            return;
        }
        let frames_in = f.samples.len() / usize::from(f.channels.max(1));
        let out = {
            let Some(r) = self.room.as_mut() else {
                return;
            };
            if f.sample_rate > 0 && frames_in > 0 {
                r.frame_16k = (frames_in * ASR_RATE as usize / f.sample_rate as usize).max(1);
            }
            r.rs_buf.clear();
            let rate = f.sample_rate;
            if rate == ASR_RATE && f.channels == 1 {
                r.rs_buf.extend_from_slice(&f.samples);
            } else {
                if r.rs_failed_rate == Some(rate) {
                    return;
                }
                if r.rs.as_ref().map(StreamResampler::in_rate) != Some(rate) {
                    if let Some(old) = r.rs.as_mut() {
                        old.finish(&mut r.rs_buf);
                    }
                    match StreamResampler::new(rate, ASR_RATE, 20) {
                        Ok(rs) => {
                            r.rs = Some(rs);
                            r.rs_failed_rate = None;
                        }
                        Err(e) => {
                            r.rs = None;
                            r.rs_failed_rate = Some(rate);
                            tracing::warn!(target: "ptt::listen", err = %e, rate, "room mic sample rate cannot be resampled");
                            return;
                        }
                    }
                }
                let mono = downmix_mono(&f.samples, f.channels);
                let Some(rs) = r.rs.as_mut() else {
                    return;
                };
                rs.process(&mono, &mut r.rs_buf);
            }
            // 自适应噪声门（票 A3）：低于门限的帧置零，时间轴保持连续；Cicada `VoiceGate` 同做法。
            r.gate.process(&mut r.rs_buf, ASR_RATE);
            let before = r.pushed;
            let res = match r.seg.as_mut() {
                Some(seg) => seg.push(&r.rs_buf),
                None => return,
            };
            r.pushed += r.rs_buf.len() as u64;
            (before, res)
        };
        let (_before, res) = out;
        match res {
            Ok(segs) => {
                if let Some(r) = self.room.as_mut() {
                    r.vad_fail_streak = 0;
                }
                for s in segs {
                    self.on_segment(s, Leg::Shadow);
                }
            }
            Err(e) => {
                tracing::warn!(target: "ptt::listen", err = %e, "room vad inference failed");
                // 房间腿是辅路：一次失败就停腿并报一次（系统腿继续），不做主腿那套自动重建。
                self.stop_room_leg();
                self.report_room_leg_failure(AppError::with_detail(ErrorCode::ModelMissing, "vad"));
            }
        }
        self.maybe_apply_src_change();
    }

    fn on_room_lagged(&mut self, n: u64) {
        if self.cloud_engaged() {
            self.room_cloud_paused = true;
            return;
        }
        if self.room_cloud_paused {
            self.room_cloud_paused = false;
            self.flush_room_on_cloud_resume();
        }
        let segs = {
            let Some(r) = self.room.as_mut() else {
                return;
            };
            let samples = lag_gap_samples(n, r.frame_16k).min(ASR_RATE as usize * 5);
            r.pushed = r.pushed.saturating_add(samples as u64);
            match r.seg.as_mut() {
                Some(seg) => seg.push_gap(samples).unwrap_or_default(),
                None => Vec::new(),
            }
        };
        for s in segs {
            self.on_segment(s, Leg::Shadow);
        }
    }

    fn on_capture_subscribed(
        &mut self,
        gen: u64,
        frames: broadcast::Receiver<AudioFrame>,
        events: broadcast::Receiver<CaptureEvent>,
    ) {
        if gen != self.cap_gen {
            return; // 已停止/重启：接收端随消息丢弃。
        }
        self.frames = Some(frames);
        self.cap_events = Some(events);
    }

    fn on_capture_started(
        &mut self,
        gen: u64,
        src: CapSrc,
        deferred: bool,
        aec: bool,
        perm_evidence: Option<(TccPreflight, Option<ptt_platform::PResult<TapProbe>>)>,
        result: Result<CaptureHandle, AppError>,
    ) {
        if gen != self.cap_gen {
            // 启动期间已被停止/重启：把迟到的句柄停掉，避免采集线程泄漏；交回开它的那个平台实例。
            if let Ok(h) = result {
                self.spawn_stop(src, h, false);
            }
            // N-1314：若这次过期来自设备重建（`want_capture` 仍为 true）且停下时还在 `Starting`，
            // `stop_capture` 当时没有句柄可信、不会发 `CaptureStopped`（见其末行注释），也就没有
            // 任何人再发起采集；迟到的 `EnginesReady` 同样因代际过期被丢弃。这里补一轮，
            // 否则链路永久停在 `Idle`：`listen_ready` 永不到来、日志停在 `latency_engine_load`。
            if self.want_capture && matches!(self.cap, CapState::Idle) {
                self.start_capture();
            }
            return;
        }
        // #153：只接受当前代际的权限证据；新一轮采集从空的帧计数开始。
        self.cap_perm_evidence = perm_evidence;
        // 新一轮启动重新读过权限，旧的失权信号不再代表当前采集。
        self.cap_perm_lost = false;
        self.main_stream.clear();
        self.room_stream.clear();
        match result {
            Err(e) => {
                self.engines_deferred = false;
                self.engines_loading = false;
                self.cap = CapState::Idle;
                self.want_capture = false;
                // 本次没开起来：不留下“AEC 已启用”的旧结论，重试时按新实例重判。
                self.echo.set_aec_active(false);
                self.fb(Event::CaptureFailed(e));
            }
            Ok(handle) => {
                if !self.want_capture {
                    // 启动期间已被要求停止。
                    self.engines_deferred = false;
                    self.engines_loading = false;
                    self.cap = CapState::Running(handle);
                    self.stop_capture();
                    return;
                }
                if src == CapSrc::System {
                    // 不能排除本进程声音 = 自环风险：旁听朗读出声期间系统声音路径进门控（X-06，见 `voice.rs`）。
                    self.d
                        .gate
                        .set_listen_self_loop(!handle.effective_exclude_self);
                }
                // GA-3：平台做不到进程级排除时，播报期间暂停送帧（spec/audio-pipeline §5.1 退化路径）。
                // 房间麦天然排除不了本进程输出（listen 朗读会被它听到），同样走这条暂停路径；
                // 但 AEC 已启用时回声由平台消除，**不再整帧暂停**，否则对方的话也被一起丢掉（AC-02）。
                self.echo
                    .set_exclude_self_effective(handle.effective_exclude_self);
                self.echo.set_aec_active(src == CapSrc::Room && aec);
                // 能否排除本进程声音决定是否进入自环保护（耳机模式）。
                self.fb(Event::SelfCheckDone {
                    excluded: handle.effective_exclude_self,
                });
                if deferred {
                    if self.cloud_engaged() {
                        // M7：云端旁听直接进入 Running，不等待/不校验本地 ASR/VAD。
                        self.engines_deferred = true;
                        self.engines_loading = false;
                        self.cap = CapState::Running(handle);
                        self.rs = None;
                        self.rs_failed_rate = None;
                        self.rs_fail_reported = false;
                        let c = self.health.capture_started(self.d.clock.now_ms());
                        super::signal::reset();
                        self.emit_health(c);
                        // spec/ipc/18：云端方案下本地引擎被推迟（asr/draft=false），
                        // `listen_ready` 仍表示采集已开。房间影子腿走 `RoomStarted`，不会到这里。
                        crate::e2e_hooks::notify_listen_ready(false, false);
                    } else {
                        // 采音打开期间云端已回本地：立即补跑一次本地引擎加载。
                        self.engines_deferred = false;
                        self.cap = CapState::Warming(handle);
                        self.spawn_engine_load(gen);
                    }
                } else {
                    self.cap = CapState::Warming(handle);
                }
            }
        }
        // #153：权限 / 来源腿 / 帧事实随时可读（不依赖第一个 tick）。
        self.refresh_listen_status();
    }

    fn on_engines_ready(&mut self, r: EngineSet) {
        if r.gen != self.cap_gen {
            // 过期代际：重建后的新一轮才拥有结果（补启见 `on_capture_started` 的过期分支，N-1314）。
            // 不复位 `engines_loading`：若新代际正在装载，标志归它所有，清掉会让 `begin_lazy_warm` 重发装载。
            return;
        }
        self.engines_loading = false;
        self.engines_deferred = false;
        let old = std::mem::replace(&mut self.cap, CapState::Idle);
        let CapState::Warming(handle) = old else {
            self.cap = old;
            return;
        };
        match r.asr {
            Some(Ok(engine)) => self.asr = Some(Arc::new(Mutex::new(engine))),
            Some(Err(e)) => {
                tracing::warn!(target: "ptt::listen", err = %e, "asr model load failed");
                return self.fail_warm(
                    handle,
                    AppError::with_detail(ErrorCode::ModelMissing, "asr"),
                );
            }
            None => {}
        }
        match r.draft {
            Some(Ok(engine)) => self.install_draft(engine),
            // 流式模型没装/加载失败：静默无草稿（不影响旁听与定稿）。
            Some(Err(e)) => {
                tracing::info!(target: "ptt::listen", err = %e, "draft model unavailable; running without draft");
            }
            None => {}
        }
        let vad = match r.vad {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(target: "ptt::listen", err = %e, "vad create failed");
                return self.fail_warm(
                    handle,
                    AppError::with_detail(ErrorCode::ModelMissing, "vad"),
                );
            }
        };
        match Segmenter::new(DynVad(vad), self.cfg.vad.clone()) {
            Ok(s) => {
                self.seg = Some(s);
                self.pushed = 0;
                self.prev_in_speech = false;
                self.prev_candidate = false;
                self.draft_stop();
            }
            Err(e) => {
                tracing::warn!(target: "ptt::listen", err = %e, "segmenter config invalid");
                return self.fail_warm(
                    handle,
                    AppError::with_detail(ErrorCode::ModelMissing, "vad"),
                );
            }
        }
        self.cap = CapState::Running(handle);
        self.rs = None;
        // 采集重启（重新检测/设备重建）后重新尝试；上一轮的“格式不支持”上报可再出现一次。
        self.rs_failed_rate = None;
        self.rs_fail_reported = false;
        let c = self.health.capture_started(self.d.clock.now_ms());
        super::signal::reset();
        self.emit_health(c);
        // 引擎就绪前收到的帧按序补喂（N-1056）：它们本来就是“对方说的话”，只是模型还没装好。
        self.flush_startup();
        // 冷启动期间改过的听源/设备：此刻已在 Running、缓冲已补喂，句边界一到就切换。
        self.maybe_apply_src_change();
        // both：主腿引擎就绪后起房间影子腿（未选/失败只报一次，系统腿照常）。
        self.maybe_start_room_leg();
        crate::e2e_hooks::notify_listen_ready(self.asr.is_some(), self.draft.is_some());
    }

    /// 引擎装载失败：先停掉已经打开的 tap，再报采集失败（与旧行为一致：用户看到“采集失败”，可重新检测）。
    fn fail_warm(&mut self, handle: CaptureHandle, e: AppError) {
        self.cap = CapState::Running(handle);
        self.want_capture = false;
        self.stop_capture();
        self.fb(Event::CaptureFailed(e));
    }

    /// 冷启动缓冲：tap 已开、引擎未就绪时的帧先存起来；满了丢最新（保住最前面的首句）。
    fn buffer_startup(&mut self, f: &AudioFrame) {
        if self.startup_buf.len() >= STARTUP_BUF_MAX {
            self.startup_dropped = self.startup_dropped.saturating_add(1);
            if self.startup_dropped == 1 {
                tracing::warn!(
                    target: "ptt::listen",
                    stage = "startup_buffer_full",
                    count = self.startup_buf.len(),
                    "listen startup buffer full; dropping newest frames"
                );
            }
            return;
        }
        self.startup_buf.push_back(f.clone());
    }

    /// 引擎就绪后把缓冲帧按到达顺序补喂（经正常 `on_frame`：重采样、门控、VAD、草稿都走同一条路）。
    fn flush_startup(&mut self) {
        if self.startup_buf.is_empty() {
            return;
        }
        let frames: Vec<AudioFrame> = self.startup_buf.drain(..).collect();
        let n = frames.len();
        let t = Instant::now();
        for f in &frames {
            self.on_frame(f);
        }
        let ms = u32::try_from(t.elapsed().as_millis()).unwrap_or(u32::MAX);
        tracing::info!(target: "ptt::listen", stage = "latency_startup_flush", count = n, ms, "latency");
    }

    fn on_capture_event(&mut self, e: &CaptureEvent) {
        if self.cap_src == CapSrc::Room {
            self.on_room_capture_event(e);
            return;
        }
        match e {
            CaptureEvent::DeviceChanged => {
                self.fb(Event::DeviceChanged);
            }
            CaptureEvent::PermissionLost => {
                // #163：快照读的是启动时的证据，失权后必须重读，否则 both 下会一直显示 granted。
                self.cap_perm_lost = true;
                self.fb(Event::PermChanged {
                    kind: PermKind::SysAudio,
                    granted: false,
                });
                let c = self.health.on_perm_lost(self.d.clock.now_ms());
                self.emit_health(c);
                // 先按“已失权”口径发布一次（不再借历史信号），再在阻塞线程重读真实权限。
                self.refresh_listen_status();
                self.spawn_perm_evidence_refresh();
            }
            // 没有输出流时 tap 本来就不来帧（真机探针 A3）：正常空闲，保持 tap、不重建、不退避。
            CaptureEvent::Idle => {
                tracing::debug!(target: "ptt::listen", "capture idle: no system audio stream");
            }
            // 曾有声后全零 = 输出被静音（不是故障）：VAD 自然无语音，仍由 `silent_frames` 兜底长期全零。
            CaptureEvent::Silence => {}
            // 重建/打开失败且退避用尽：**不是终态**（T-04）——平台转慢轮询自动重试，采集继续跑。
            // 只更新健康为“暂时失败、正在自动重试”（UI 据此提示），不停采集、不清 `want_capture`、不弹终态错误；
            // 恢复由平台发 `Recovered` 自动清除，无需用户操作。
            CaptureEvent::Snapshot => {
                let c = self.health.on_capture_failed(self.d.clock.now_ms());
                self.emit_health(c);
            }
            // 降级慢轮询重新打开成功：清除“正在自动重试”提示，采集本来就没停。
            CaptureEvent::Recovered => {
                let c = self.health.on_capture_recovered(self.d.clock.now_ms());
                self.emit_health(c);
                // #163：恢复也可能来自授权恢复，重读权限证据后再发布快照（不停腿、不重建）。
                self.spawn_perm_evidence_refresh();
            }
            // 一次声道探测完成（成功或失败）：转给前端刷新裁剪开关，不必再看 `device_changed`
            // 时那次可能落在重建中途的读取（AC-01）。
            CaptureEvent::TapCaps(caps) => self.d.sink.tap_caps(caps.clone()),
        }
    }

    /// 房间麦（`MicCapture`）的采集事件：与系统 tap 共用健康语义，错误码换成票 A1 的房间麦三码。
    fn on_room_capture_event(&mut self, e: &CaptureEvent) {
        match e {
            // 房间麦后端不监听默认输入变化（设备由配置 UID 固定，ADR-0023）；拔出由 5s 无数据 + 重建兜底。
            // TapCaps 只由系统声音 tap 的探测发出，房间麦没有这条事件。
            CaptureEvent::DeviceChanged | CaptureEvent::Idle | CaptureEvent::TapCaps(_) => {}
            // 看着像全零且从未有过声音：**疑似**失权，回读权限事实二次确认后才报（T-0035：无声≠未授权）。
            CaptureEvent::PermissionLost => {
                let denied = matches!(
                    self.d.perms.state(PlatformPermKind::Microphone),
                    PermState::Denied | PermState::NeedsSystemSettings
                );
                if denied && !self.room_perm_reported {
                    self.room_perm_reported = true;
                    self.fb(Event::CaptureFailed(AppError::new(
                        ErrorCode::ListenRoomPerm,
                    )));
                    let c = self.health.on_perm_lost(self.d.clock.now_ms());
                    self.emit_health(c);
                }
            }
            // 曾有声后全零 = 房间安静/输出被静音：不是故障。
            CaptureEvent::Silence => {}
            // 重建失败退避用尽：与系统 tap 同为**非终态**（平台慢轮询自动重试），只报健康“暂时失败”。
            CaptureEvent::Snapshot => {
                let c = self.health.on_capture_failed(self.d.clock.now_ms());
                self.emit_health(c);
            }
            CaptureEvent::Recovered => {
                let c = self.health.on_capture_recovered(self.d.clock.now_ms());
                self.emit_health(c);
            }
        }
    }

    fn on_lagged(&mut self, n: u64) {
        // 上游丢帧：以静音补位，保持 VAD 时间线连续。每条丢失的帧按最近一帧的真实时长折算（P3-v1-01-1；
        // 还没收到过帧时才退回 100ms 的假定）。
        let samples = lag_gap_samples(n, self.frame_16k).min(ASR_RATE as usize * 5);
        // N-1075：`self.pushed` 是 actor 侧的时间线（`try_early_split` 用它算句长）。丢帧补位时
        // 只推进 Segmenter 内部 pos 会让两边永久错位，`dur_s` 卡在 0、提前切句从此失效。
        self.pushed = self.pushed.saturating_add(samples as u64);
        let before = self.pushed.saturating_sub(samples as u64);
        let gap = self.seg.as_mut().map(|seg| {
            let r = seg.push_gap(samples);
            (r, seg.in_speech(), seg.seg_start_sample())
        });
        if let Some((r, in_speech, seg_start)) = gap {
            match r {
                Ok(segs) => {
                    // 补位可能把在说的句子收尾：草稿通道必须同步收流/重置，否则 `stream_start_abs` 停在旧段，
                    // 提前切句的切点会落到新段之外（N-1075 同一条链路：丢帧后提前切句失效）。
                    let had_segs = !segs.is_empty();
                    self.draft_feed(before, had_segs, in_speech);
                    for s in segs {
                        self.on_segment(s, Leg::Main);
                    }
                    if !had_segs {
                        self.release_pending_if_window_passed(in_speech, seg_start);
                    }
                }
                Err(e) => tracing::warn!(target: "ptt::listen", err = %e, "vad gap push failed"),
            }
        }
    }

    /// 云腿上行（卡 04b）：downmix → 16k 重采样 → `CloudAudioSlot`。不碰本地 `seg`/草稿/ASR 状态。
    fn feed_cloud(&mut self, f: &AudioFrame) {
        let mono = downmix_mono(&f.samples, f.channels);
        let rate = f.sample_rate;
        if rate == 0 {
            return;
        }
        if self.cloud_rs.as_ref().map(StreamResampler::in_rate) != Some(rate) {
            match StreamResampler::new(rate, ASR_RATE, 20) {
                Ok(rs) => self.cloud_rs = Some(rs),
                Err(_) => {
                    self.cloud_rs = None;
                    return;
                }
            }
        }
        let Some(rs) = self.cloud_rs.as_mut() else {
            return;
        };
        self.cloud_buf.clear();
        rs.process(&mono, &mut self.cloud_buf);
        // 与本地路径同一道回声门控（spec/audio-pipeline §5）：云译音播放期间把采音置零，
        // 防止本机译音被系统 tap 回采再送回云端（自环）。门控只在自环风险下生效，能排除本进程时不动。
        let now = self.d.clock.now_ms();
        self.d
            .gate
            .gate_samples(GatePath::System, &mut self.cloud_buf, now);
        self.d.cloud.feed_16k(&self.cloud_buf);
    }

    fn on_frame(&mut self, f: &AudioFrame) {
        // 声源过滤：系统 tap 只认 `SystemMix`；房间麦只认 `Mic`（两个采集实例是各自独立的广播通道）。
        let want = match self.cap_src {
            CapSrc::System => FrameSource::SystemMix,
            CapSrc::Room => FrameSource::Mic,
        };
        if f.source != want {
            return;
        }
        // GA-3 退化路径：平台不能进程级排除本进程输出时，朗读播报期间暂停送帧（tap 保留、不重建）。
        // 这期间不产生识别/翻译/云请求，也不喂电平（不显示“在听”的假波形）。
        if !self.echo.accepts_frames() {
            return;
        }
        // 健康观测用原始帧峰值（门控置零之前）；VAD 不可用时帧仍然在到，不能因此误报 `idle`。
        let peak = f.samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        let now_ms = self.d.clock.now_ms();
        // #153：来源腿的帧事实（全零帧也是“在到”，`silent_ms` 区分“有帧但一直零”）。
        self.main_stream.on_frame(now_ms, &f.samples);
        let c = self.health.on_frame(now_ms, peak);
        super::signal::on_frame(peak);
        self.emit_health(c);
        let frames_in = f.samples.len() / usize::from(f.channels.max(1));
        if f.sample_rate > 0 && frames_in > 0 {
            self.frame_16k = (frames_in * ASR_RATE as usize / f.sample_rate as usize).max(1);
        }
        // 方案分流（ADR-0020 卡 04b，唯一一处）：云腿接管时吃同一份 16k 音频，跳过本地 VAD/ASR/MT。
        // 放在本地 VAD/引擎就绪判定之前，云端不依赖本地模型；本地分支未命中时原路不动。
        if self.d.cloud.active() {
            self.feed_cloud(f);
            return;
        }
        // 云端降级且 `fallback_local=false`：停在句边界后挂起，**不静默回本地识别/上屏/落库**（票 06 P1-1）。
        if self.d.cloud.suspended() {
            return;
        }
        if self.seg.is_none() {
            // M7：云端启动跳过本地引擎后第一次真正回到本地时，按需触发延迟加载（缺失即报 ModelMissing）。
            if self.engines_deferred && matches!(self.cap, CapState::Running(_)) {
                self.begin_lazy_warm();
            }
            // 冷启动：tap 已开、引擎未就绪（Starting / Warming）时先缓冲，就绪后按序补喂（N-1056）；
            // VAD 重建期间同理（N-1076）。
            if matches!(self.cap, CapState::Starting | CapState::Warming(_)) || self.vad_rebuilding
            {
                self.buffer_startup(f);
            }
            return;
        }
        self.rs_buf.clear();
        let rate = f.sample_rate;
        if rate == ASR_RATE && f.channels == 1 {
            // 已是下游格式（房间麦由平台内降混/重采样为 16k 单声道；测试与云腿的 16k 帧同理）：
            // 直接拷贝，不再过一次 16k→16k 的重采样器。
            self.rs_buf.extend_from_slice(&f.samples);
        } else {
            let mono = downmix_mono(&f.samples, f.channels);
            // 同一采样率上次就建不出重采样器：不再每帧重试，也不静默丢帧（上报一次后保持）。
            if self.rs_failed_rate == Some(rate) {
                self.report_unsupported_input_format(rate);
                return;
            }
            if self.rs.as_ref().map(StreamResampler::in_rate) != Some(rate) {
                // 运行中采样率变化（设备切换）：旧重采样器的尾巴先冲刷进 VAD，再换新的，避免波形在切换点断裂（P3-v1-01-6）。
                if let Some(old) = self.rs.as_mut() {
                    old.finish(&mut self.rs_buf);
                }
                match StreamResampler::new(rate, ASR_RATE, 20) {
                    Ok(rs) => {
                        self.rs = Some(rs);
                        self.rs_failed_rate = None;
                        // 换到能处理的采样率：允许下一次失败重新上报。
                        self.rs_fail_reported = false;
                    }
                    Err(e) => {
                        self.rs = None;
                        self.rs_failed_rate = Some(rate);
                        tracing::warn!(
                            target: "ptt::listen", err = %e, rate,
                            "system audio sample rate cannot be resampled"
                        );
                        self.report_unsupported_input_format(rate);
                        return;
                    }
                }
            }
            let Some(rs) = self.rs.as_mut() else {
                // 理论不可达（失败已在上面 return）；保守起见也不静默丢帧。
                self.report_unsupported_input_format(rate);
                return;
            };
            rs.process(&mono, &mut self.rs_buf);
        }
        // 先门控、再进 VAD：系统声音路径把译音播放期间（及冷却内）的样本置零，防止自己的声音被旁听回灌
        // （spec/audio-pipeline §5）。房间麦不走样本级门控：朗读期间由 `CaptureEchoGuard` 整帧暂停（见本函数开头），
        // 且说话链路的麦克风路径门控与听源无关。
        if self.cap_src == CapSrc::System {
            let now = self.d.clock.now_ms();
            self.d
                .gate
                .gate_samples(GatePath::System, &mut self.rs_buf, now);
        }
        // 卡 20：段将到硬上限仍无静音——先在词/从句边界强制切（有草稿文本时），
        // 避免 `Segmenter::force_cut` 用最小概率帧把词切两半；无草稿文本按 §2 兜底。
        let at_limit = self.seg.as_ref().is_some_and(|s| s.at_force_limit());
        if at_limit {
            self.maybe_draft_cut(None, true);
        }
        let Some(seg) = self.seg.as_mut() else {
            return;
        };
        let pushed_before = self.pushed;
        let pushed_res = seg.push(&self.rs_buf);
        let (now_in, seg_start, candidate) = (
            seg.in_speech(),
            seg.seg_start_sample(),
            seg.endpoint_candidate(),
        );
        self.pushed += self.rs_buf.len() as u64;
        // 卡 20：候选停（静音达 min_silence 但未到有效端点）只记一笔，不切段、不改行、不发字幕。
        if candidate && !self.prev_candidate {
            tracing::info!(target: "ptt::listen", stage = "vad_candidate_stop", "candidate stop");
        }
        self.prev_candidate = candidate;
        // 卡 20：新语声起点（上升沿）→ 上一句若仍在识别，按「打断收尾」标记；新句另起一行。
        if now_in && !self.prev_in_speech {
            self.mark_overtaken();
        }
        self.prev_in_speech = now_in;
        // 去重（票 A3）：记下系统腿最近一次有声，房间句到达时据此决定要不要等系统句。
        if now_in && self.cap_src == CapSrc::System {
            self.last_system_voice_at_ms = Some(self.d.clock.now_ms());
        }
        match pushed_res {
            Ok(segs) => {
                // 草稿通道先喂（同一份样本、非阻塞）；句尾/切句的善后在段处理之后。
                self.draft_feed(pushed_before, !segs.is_empty(), now_in);
                let had_segs = !segs.is_empty();
                // 重建后稳定跑过一阵 = 上次的瞬时故障已过去，连续失败计数清零（X-05）。
                if self.vad_fail_streak > 0 {
                    self.vad_ok_pushes += 1;
                    if self.vad_ok_pushes >= VAD_STABLE_PUSHES {
                        self.vad_fail_streak = 0;
                        self.vad_ok_pushes = 0;
                    }
                }
                for s in segs {
                    self.on_segment(s, Leg::Main);
                }
                // 刚切出一段时先不按窗口释放：等它的识别结果来 `try_merge_with_pending` 判定
                // （合并，或不合条件时在那条路径释放），否则会在 ASR 返回前误放暂缓句。
                if !had_segs {
                    self.release_pending_if_window_passed(now_in, seg_start);
                }
                // 说话没停但切了句（强切/提前切）：草稿流从新段起点重新开始。
                if had_segs && now_in {
                    self.draft_restart(seg_start);
                }
            }
            Err(e) => {
                tracing::warn!(target: "ptt::listen", err = %e, "vad inference failed");
                // R-B4：丢弃前先冲出缓冲中的半句（flush 不做推理，失败时也安全），瞬时故障不吞掉说到一半的话。
                if let Some(mut old) = self.seg.take() {
                    for s in old.flush() {
                        self.on_segment(s, Leg::Main);
                    }
                }
                self.draft_stop();
                self.vad_ok_pushes = 0;
                self.vad_fail_streak += 1;
                if self.vad_fail_streak >= VAD_FAIL_BANNER {
                    // 连续失败：不再自动重建，升级为横幅（重启采集/重新检测会清零重来）。
                    if !self.vad_banner_sent {
                        self.vad_banner_sent = true;
                        self.fb(Event::ModelLoadFailed {
                            model_id: "vad".into(),
                            role: ModelRole::Asr,
                        });
                    }
                } else {
                    // 瞬时失败（X-05）：稍后在阻塞线程里重建引擎与 `Segmenter`，字幕随之恢复，不打扰用户。
                    self.vad_retry_at = Some(Instant::now() + self.d.tick * VAD_RETRY_TICKS);
                }
            }
        }
        // 帧推进可能正好落在句边界（VAD 刚 emit 完一句）：挂起的听源/设备变更在这里生效。
        self.maybe_apply_src_change();
    }

    /// 系统声音的采样率建不出重采样器（格式不支持）：让用户看见，而不是静默丢帧。
    /// 只上报一次（同一段故障不每帧刷屏）；state 机收到 `CaptureFailed` 会停采集并弹对应横幅。
    fn report_unsupported_input_format(&mut self, rate: u32) {
        if self.rs_fail_reported {
            return;
        }
        self.rs_fail_reported = true;
        self.fb(Event::CaptureFailed(AppError::with_detail(
            ErrorCode::DeviceFormatUnsupported,
            format!("sr={rate}"),
        )));
    }

    /// 到点了就起一次 VAD 重建（`on_tick` 调用；一次只跑一个）。
    fn maybe_rebuild_vad(&mut self) {
        let due = self.vad_retry_at.is_some_and(|t| Instant::now() >= t);
        if !due
            || self.vad_rebuilding
            || self.seg.is_some()
            || !matches!(self.cap, CapState::Running(_))
        {
            return;
        }
        self.vad_retry_at = None;
        self.vad_rebuilding = true;
        let (factory, tx) = (Arc::clone(&self.d.vad), self.tx.clone());
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(Msg::VadRebuilt(factory.create()));
        });
    }

    fn on_vad_rebuilt(
        &mut self,
        r: Result<Box<dyn ptt_audio::VadEngine + Send>, ptt_audio::VadError>,
    ) {
        self.vad_rebuilding = false;
        // 期间采集已停/重启（重启会自建 `seg`）：结果作废。
        if self.seg.is_some() || !matches!(self.cap, CapState::Running(_)) {
            return;
        }
        let built = r.and_then(|v| Segmenter::new(DynVad(v), self.cfg.vad.clone()));
        match built {
            Ok(s) => {
                tracing::info!(target: "ptt::listen", count = self.vad_fail_streak, "vad segmenter rebuilt");
                self.seg = Some(s);
                // 新 Segmenter 的时间线从 0 起：actor 侧 `pushed` 必须同起，否则提前切句/草稿偏移全错（与 N-1075 同源）。
                self.pushed = 0;
                self.prev_in_speech = false;
                self.prev_candidate = false;
                self.flush_startup();
            }
            Err(e) => {
                tracing::warn!(target: "ptt::listen", err = %e, "vad rebuild failed");
                self.vad_fail_streak += 1;
                if self.vad_fail_streak >= VAD_FAIL_BANNER {
                    if !self.vad_banner_sent {
                        self.vad_banner_sent = true;
                        self.fb(Event::ModelLoadFailed {
                            model_id: "vad".into(),
                            role: ModelRole::Asr,
                        });
                    }
                } else {
                    self.vad_retry_at = Some(Instant::now() + self.d.tick * VAD_RETRY_TICKS);
                }
            }
        }
    }

    /// 打断收尾（卡 20）：新语声起点出现时，最近一条**仍在识别中**的句子标记 `interrupted`。
    /// 它不取消、不丢已识别部分——照常走完识别/翻译并在 `subtitle_final.interrupted=true` 收尾。
    /// 普通静音端点后的新句不算打断（上一句已拿到识别结果，只是显示晚到），因此只在 `Asr` 相位标。
    fn mark_overtaken(&mut self) {
        let Some(last) = self.next_utt.checked_sub(1) else {
            return;
        };
        if let Some(u) = self.utts.get_mut(&last) {
            if u.leg == Leg::Main && u.phase == UttPhase::Asr {
                u.interrupted = true;
                tracing::info!(target: "ptt::listen", utt = last, "utterance overtaken by new speech");
            }
        }
    }

    fn on_segment(&mut self, s: Segment, leg: Leg) {
        let utt = self.next_utt;
        self.next_utt += 1;
        let dur_ms = u32::try_from(s.samples.len() * 1000 / ASR_RATE as usize).unwrap_or(u32::MAX);
        let handled = self.fb(Event::VadSentenceEnd {
            utt_id: UtteranceId(utt),
            pcm_ref: PcmRef(utt),
        });
        if !handled {
            // 状态机不受理（已暂停/不在采集）：不留任何痕迹。
            return;
        }
        // 被回声门控置零的段（峰值≈0，自己的朗读/译音回采）不算“对方在说话”，不喂礼让（P3-v1-01-3）；
        // 该段照常走下面的流程，`start_asr` 会因静音直接判空并取消占位。
        // 房间影子句不算礼让：它多半是系统句的回声，双份会平白拉长 TTS 让路。
        if leg == Leg::Main && s.samples.iter().fold(0.0_f32, |m, x| m.max(x.abs())) >= SILENCE_PEAK
        {
            self.d.peer.send_speech(dur_ms);
        }
        let now_ms = self.d.clock.now_ms();
        self.utts.insert(
            utt,
            Utt {
                phase: UttPhase::Asr,
                ended: Instant::now(),
                leg,
                started_at_ms: now_ms.saturating_sub(u64::from(dur_ms)),
                ended_ms: now_ms,
                speaker: String::new(),
                speaker_uncertain: false,
                raw: String::new(),
                dst: None,
                attempts: 0,
                store_id: None,
                tr_t0: None,
                translatable_at: Instant::now(),
                tr_first_shown: false,
                same_lang: false,
                engine: None,
                seg_start_sample: s.start_sample,
                seg_end_sample: s.start_sample + s.samples.len() as u64,
                held: false,
                start_requested: false,
                merge_count: 1,
                forced: s.forced,
                interrupted: false,
                prompt_speaker: PromptSpeaker::Pending,
                asr_attempt: 0,
                late: false,
            },
        );
        // 延迟分段计时（只有时间戳/时长，不含文本）：`ms` = 这一句的语音时长；“说完”= VAD 判句尾（已含句尾静音阈值）。
        tracing::info!(target: "ptt::listen", stage = "latency_vad_sentence_end", utt, ms = dur_ms, kind = if leg == Leg::Shadow { "shadow" } else { "main" }, "latency");
        if leg == Leg::Main {
            // 下一段的起点落在暂缓句的合并窗口内 → 记候选，ASR 返回前不释放暂缓句。
            // 影子腿有自己的音频时间线，不参与主腿短段合并。
            if let Some(p) = self.pending_merge {
                if let Some(pu) = self.utts.get(&p) {
                    let gap = self.cfg.merge_gap_ms.saturating_mul(ASR_RATE as u64 / 1000);
                    if s.start_sample <= pu.seg_end_sample.saturating_add(gap) {
                        self.merge_candidate = Some(utt);
                    }
                }
            }
        }
        self.pcm_for.insert(utt, s.samples);
        if leg == Leg::Shadow {
            // 影子句在判定回声前不占一行：抑制时用户什么都看不到；放行后才由识别结果补上字幕。
            return;
        }
        // 识别中占位：先出一行空草稿（行高预留），说话人/原文随识别结果补上。
        // 草稿通道已为这一句出过原文：沿用草稿原文（同一 utt_id 同行替换，不清成空行）。
        let kept = self.draft.as_mut().filter(|d| d.shown).map(|d| {
            d.shown = false;
            Secret(std::mem::take(&mut d.text))
        });
        self.d.sink.subtitle_draft(SubtitleDraft {
            utt_id: utt,
            speaker: String::new(),
            speaker_uncertain: false,
            raw: kept,
            translated: None,
            stage: DraftStage::Draft,
            ext: SubtitleExtras::default(),
        });
    }

    // ───────────── 草稿（流式）通道 ─────────────

    fn install_draft(&mut self, engine: Box<dyn ptt_asr::StreamingAsr + Send>) {
        let tx = self.tx.clone();
        let sink: DraftSink = Arc::new(move |o| {
            let _ = tx.send(Msg::DraftText {
                gen: o.gen,
                text: o.text,
                terminator_s: o.terminator_s,
            });
        });
        self.draft = Some(DraftState {
            worker: DraftWorker::spawn(
                engine,
                sink,
                DRAFT_THROTTLE,
                Arc::clone(&self.shared.draft_drop_total),
            ),
            pre: Vec::new(),
            audio: Vec::new(),
            stream_start_abs: 0,
            feeding: false,
            shown: false,
            text: String::new(),
            last_terminator_s: None,
            cut: ptt_audio::draft_cut::DraftCutter::new(),
            onset: None,
            stable: ptt_asr::HypothesisBuffer::new(),
            stable_src: String::new(),
            stable_dst: String::new(),
            prefix_busy: false,
            prefix_req_src: String::new(),
            prefix_cleared: false,
            stable_seen: String::new(),
            stable_hits: 0,
        });
    }

    /// 这一帧的草稿喂入（非阻塞）：只在 VAD 判“正在说话”期间喂（起点前补前导环）；句尾（`now_in=false`）收流，
    /// VAD 把这段丢掉（没产出段）时撤掉已显示的草稿行。
    fn draft_feed(&mut self, before: u64, had_segs: bool, now_in: bool) {
        let Some(d) = self.draft.as_mut() else {
            return;
        };
        let speech = now_in || had_segs;
        if !(d.feeding || speech) {
            d.pre.extend_from_slice(&self.rs_buf);
            if d.pre.len() > DRAFT_PREROLL {
                let cut = d.pre.len() - DRAFT_PREROLL;
                d.pre.drain(..cut);
            }
            return;
        }
        if d.feeding {
            d.audio.extend_from_slice(&self.rs_buf);
            d.worker.feed(&self.rs_buf);
        } else {
            // 说话起点：前导环 + 本帧一起喂。
            d.feeding = true;
            d.onset = Some(Instant::now());
            d.stream_start_abs = before.saturating_sub(d.pre.len() as u64);
            d.audio.clear();
            d.audio.append(&mut d.pre);
            d.audio.extend_from_slice(&self.rs_buf);
            d.last_terminator_s = None;
            ptt_audio::draft_cut::restart(&mut d.cut, d.stream_start_abs as f64 / ASR_RATE as f64);
            d.worker.feed(&d.audio);
        }
        if d.audio.len() > DRAFT_AUDIO_CAP {
            let cut = d.audio.len() - DRAFT_AUDIO_CAP;
            d.audio.drain(..cut);
            d.stream_start_abs += cut as u64;
        }
        if now_in {
            return;
        }
        // 说话结束：收流。
        d.feeding = false;
        d.worker.reset();
        reset_stable(d);
        d.audio.clear();
        d.onset = None;
        let cancel = !had_segs && d.shown;
        if cancel {
            d.shown = false;
            d.text.clear();
            reset_stable(d);
            let utt = self.next_utt;
            self.cancel_draft(utt);
        }
    }

    /// 草稿线程交回的新假设：发 `subtitle_draft(raw=草稿)`（下一句将分配的 `utt_id`，句尾同行替换）；顺带判提前切句。
    fn on_draft_text(&mut self, gen: u64, text: String, terminator_s: Option<f32>) {
        let utt = self.next_utt;
        let Some(d) = self.draft.as_mut() else {
            return;
        };
        if gen != d.worker.gen() || !d.feeding || text.is_empty() || (d.shown && d.text == text) {
            return;
        }
        if !d.shown {
            if let Some(t0) = d.onset {
                tracing::info!(target: "ptt::listen", stage = "latency_draft_first", utt, ms = ms_since(t0), "latency");
            }
        }
        d.shown = true;
        d.text.clone_from(&text);
        d.last_terminator_s = terminator_s;
        self.d.sink.subtitle_draft(SubtitleDraft {
            utt_id: utt,
            speaker: String::new(),
            speaker_uncertain: false,
            raw: Some(Secret(text.clone())),
            translated: None,
            stage: DraftStage::Draft,
            ext: SubtitleExtras::default(),
        });
        // 稳定前缀续译（N-1114）：先喂假设、再判提前切句（切句会重置稳定前缀状态）。
        self.on_stable_prefix(&text);
        self.maybe_draft_cut(terminator_s, false);
    }

    /// 草稿文本更新 → LocalAgreement 稳定前缀；新增部分够长（且连续 `agree_n` 次一致）时发一次续译。
    fn on_stable_prefix(&mut self, text: &str) {
        if !self.cfg.stable_prefix {
            return;
        }
        let new_part = {
            let Some(d) = self.draft.as_mut() else {
                return;
            };
            d.stable.insert(text);
            d.stable.flush();
            let full = d.stable.committed_text();
            if full == d.stable_seen {
                d.stable_hits = d.stable_hits.saturating_add(1);
            } else {
                d.stable_seen.clone_from(&full);
                d.stable_hits = 1;
            }
            if d.stable_hits < self.cfg.stable_agree_n || d.prefix_busy {
                return;
            }
            let have = d.stable_src.chars().count();
            if full.chars().count() <= have {
                return;
            }
            let new: String = full.chars().skip(have).collect();
            if new.chars().filter(|c| !c.is_whitespace()).count() < self.cfg.stable_min_chars {
                return;
            }
            d.prefix_busy = true;
            d.prefix_req_src = full;
            new
        };
        let utt = self.next_utt;
        let gen = self.draft.as_ref().map_or(0, |d| d.worker.gen());
        let history: Vec<ContextTurn> = self.history.iter().cloned().collect();
        let confirmed = match self.draft.as_ref() {
            Some(d) => (d.stable_src.clone(), d.stable_dst.clone()),
            None => return,
        };
        let opts = PromptOptions {
            context_turns: Some(self.cfg.context_turns),
            context_max_chars: Some(self.cfg.context_max_chars),
            hotwords: &self.prompt_hotwords,
            background: self.cfg.background.as_deref(),
            ..PromptOptions::default()
        };
        let req = ptt_translate::prompt::build_continuation_request(
            ptt_core::UtteranceId(utt),
            ptt_core::Chain::Listen,
            self.cfg.peer.clone(),
            self.cfg.mine.clone(),
            &confirmed.0,
            &confirmed.1,
            &new_part,
            None,
            &history,
            &opts,
        );
        let (tr, tx, epoch) = (Arc::clone(&self.d.translator), self.tx.clone(), self.epoch);
        let (sem, tok) = (Arc::clone(&self.tr_sem), self.job.clone());
        let deadline = tr_call_deadline(self.cfg.tr_timeout, self.cfg.max_retries);
        tokio::spawn(async move {
            let _permit = tokio::select! {
                p = sem.acquire_owned() => p,
                () = tok.cancelled() => return,
            };
            let res = tokio::select! {
                r = translate_nonstream(&*tr, &req, deadline) => r,
                () = tok.cancelled() => return,
            };
            let _ = tx.send(Msg::PrefixDone {
                epoch,
                utt,
                gen,
                res,
            });
        });
    }

    fn on_prefix_done(
        &mut self,
        utt: u64,
        gen: u64,
        res: Result<TranslateResponse, TranslateError>,
    ) {
        let Some(d) = self.draft.as_mut() else {
            return;
        };
        if gen != d.worker.gen() {
            return; // 切句/新段：迟到的前缀结果作废（最终整句翻译会覆盖）
        }
        d.prefix_busy = false;
        let Ok(r) = res else {
            return; // 续译失败静默忽略，定稿兜底
        };
        // 只保留模型返回里不属于已确认译文的新增部分（前缀剥离）。
        let delta = ptt_translate::prompt::strip_confirmed_prefix(&d.stable_dst, &r.text);
        let req_src = std::mem::take(&mut d.prefix_req_src);
        if req_src.chars().count() > d.stable_src.chars().count() {
            d.stable_src = req_src;
        }
        if delta.trim().is_empty() {
            return;
        }
        let cleared = d.prefix_cleared;
        d.prefix_cleared = true;
        d.stable_dst = join_src(&d.stable_dst, &delta);
        if !cleared {
            // 首次稳定前缀译文：先清空已有译文行（前端 Stable 是追加语义）。
            self.d.sink.subtitle_draft(SubtitleDraft {
                utt_id: utt,
                speaker: String::new(),
                speaker_uncertain: false,
                raw: None,
                translated: Some(Secret(String::new())),
                stage: DraftStage::Draft,
                ext: SubtitleExtras::default(),
            });
        }
        self.d.sink.subtitle_draft(SubtitleDraft {
            utt_id: utt,
            speaker: String::new(),
            speaker_uncertain: false,
            raw: None,
            translated: Some(Secret(delta)),
            stage: DraftStage::Stable,
            ext: SubtitleExtras::default(),
        });
    }

    /// 长草稿自切（`listen.early_split`，卡 09）：按 Cicada 的判断顺序（句末标点 → 静音 → 停顿中点 →
    /// 从句/词间 → 停滞）在长句进行中切走一段。移植见 `ptt_audio::draft_cut`，这里只做时间线换算与执行。
    /// 提前切句裁决。`force=true` 表示段已到硬上限（`max_speech_s`）仍无静音：
    /// 此时不要求「长」，由卡 09 规则在词/从句边界强制切（卡 20）。
    fn maybe_draft_cut(&mut self, terminator_s: Option<f32>, force: bool) {
        if !self.cfg.early_split {
            return;
        }
        let Some(seg) = self.seg.as_ref() else {
            return;
        };
        if !seg.in_speech() {
            return;
        }
        let sr = ASR_RATE as f64;
        let fed_s = self.pushed as f64 / sr;
        let start_s = seg.seg_start_sample() as f64 / sr;
        let silence_s = f64::from(seg.trailing_silence_s());
        let pause = seg
            .last_pause()
            .map(|p| (f64::from(p.len_s), f64::from(p.end_s), f64::from(p.mid_s)));
        let Some(d) = self.draft.as_mut() else {
            return;
        };
        if !d.feeding || d.text.is_empty() {
            return;
        }
        let stream_s = d.stream_start_abs as f64 / sr;
        let term_abs = terminator_s
            .or(d.last_terminator_s)
            .map(|t| stream_s + f64::from(t));
        let decision = {
            let DraftState { text, cut, .. } = d;
            cut.decide(ptt_audio::draft_cut::CutInput {
                text,
                fed_s,
                volatile_start_s: start_s,
                last_cut_through_s: cut.last_cut_s(),
                silence_s,
                pause,
                terminator_s: term_abs,
                changed_at_s: fed_s,
                now_s: fed_s,
                force,
            })
        };
        let Some(decision) = decision else {
            return;
        };
        let chars = d.text.chars().count();
        let held_ms = (fed_s - start_s).max(0.0) * 1000.0;
        let abs = (decision.at_s * sr).round().max(0.0) as u64;
        let abs = abs.min(self.pushed.saturating_sub(1));
        let Some(seg) = self.seg.as_mut() else {
            return;
        };
        let segs = seg.early_cut(abs);
        if segs.is_empty() {
            return;
        }
        let new_start = seg.seg_start_sample();
        for s in segs {
            self.on_segment(s, Leg::Main);
        }
        self.draft_restart(new_start);
        tracing::info!(
            target: "ptt::listen",
            stage = "draft_cut",
            reason = decision.reason,
            chars,
            held_ms = held_ms.round() as u64,
            at_ms = (decision.at_s * 1000.0).round() as u64,
            "draft cut"
        );
    }

    /// 切句后说话仍在继续：流从新段起点重新开始（重喂切点之后已听到的音频）。
    fn draft_restart(&mut self, seg_start: u64) {
        let Some(d) = self.draft.as_mut() else {
            return;
        };
        if !d.feeding {
            return;
        }
        d.worker.reset();
        d.shown = false;
        d.text.clear();
        reset_stable(d);
        let off = usize::try_from(seg_start.saturating_sub(d.stream_start_abs))
            .unwrap_or(usize::MAX)
            .min(d.audio.len());
        d.audio.drain(..off);
        d.stream_start_abs += off as u64;
        d.last_terminator_s = None;
        ptt_audio::draft_cut::restart(&mut d.cut, d.stream_start_abs as f64 / ASR_RATE as f64);
        d.worker.feed(&d.audio);
    }

    /// 停止/暂停/分段器重建：收流并撤掉未定稿的草稿行。
    fn draft_stop(&mut self) {
        let Some(d) = self.draft.as_mut() else {
            return;
        };
        d.worker.reset();
        d.feeding = false;
        d.audio.clear();
        d.pre.clear();
        d.onset = None;
        let was = std::mem::take(&mut d.shown);
        d.text.clear();
        if was {
            let utt = self.next_utt;
            self.cancel_draft(utt);
        }
    }

    // ───────────── 识别 ─────────────

    /// 这一句是否 both 的房间影子句（去重对象）。
    fn is_shadow(&self, utt: u64) -> bool {
        self.utts.get(&utt).is_some_and(|u| u.leg == Leg::Shadow)
    }

    fn start_asr(&mut self, utt: u64) {
        let Some(pcm) = self.pcm_for.remove(&utt) else {
            // 句子已作废（暂停/会话结束）：状态机侧已清在途，无需回灌。
            return;
        };
        let shadow = self.is_shadow(utt);
        let peak = pcm.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        if peak < SILENCE_PEAK {
            self.utts.remove(&utt);
            // 终态（无 final）：推进定稿释放位。
            self.final_done(utt);
            if shadow {
                // 房间腿被噪声门/回声门静音：静默摘除，不弹「没听清」横幅。
                self.fb(Event::AsrSuppressed {
                    utt_id: UtteranceId(utt),
                });
            } else {
                self.cancel_draft(utt);
                self.fb(Event::AsrEmpty {
                    utt_id: UtteranceId(utt),
                });
            }
            return;
        }
        let Some(asr) = self.asr.clone() else {
            self.utts.remove(&utt);
            // 终态（无 final）：推进定稿释放位。
            self.final_done(utt);
            if shadow {
                self.fb(Event::AsrSuppressed {
                    utt_id: UtteranceId(utt),
                });
                return;
            }
            self.cancel_draft(utt);
            let c = self.health.on_asr(self.d.clock.now_ms(), false);
            self.emit_health(c);
            self.fb(Event::AsrErrFor {
                utt_id: UtteranceId(utt),
                err: AppError::new(ErrorCode::AsrFail),
            });
            return;
        };
        // 识别队列背压（N-286）：队列没满直接识别；满了不丢音频——落盘，空闲时按序补识别（字幕行保持“识别中”占位）。
        match self.spill.submit(utt, self.d.clock.now_ms()) {
            Submit::Queued => {
                // 顺序闸门（ORD-3）：值只取 `live` 的最小 seq，不许有第二份计数。
                self.shared.gate.set_head(self.spill.live_min());
                // 定稿有序释放（T-ORD-1）：一次受理登记一个释放位，翻译完成先后不再决定 final 顺序。
                self.final_order.admit(utt);
                self.refresh_asr_depth();
                self.run_asr(utt, pcm, asr, true);
            }
            Submit::Duplicate => {
                // 同一句重复提交（重试/恢复路径）：这个 seq 不在 `live` 里，闸门永远不会轮到它，
                // 等下去就是永久挂起——闸门只约束「一次受理」，不约束重复提交，因此不设闸门。
                self.run_asr(utt, pcm, asr, false);
            }
            Submit::Spill | Submit::Full => {
                tracing::info!(target: "ptt::listen", utt, "asr queue full, audio spilled for catch-up");
                self.spill_store.put(utt, pcm);
                self.mark_retryable(utt, true);
                // 进入落盘补识别：同一积压期只提示一次（ORD-4）。`value` = 当时的队列深度。
                if !self.backlog_warned {
                    self.backlog_warned = true;
                    self.d
                        .sink
                        .asr_backlog(u32::try_from(self.spill.live_len()).unwrap_or(u32::MAX));
                }
                self.refresh_asr_depth();
            }
        }
    }

    /// 标注是否**真的**开着（`perf.diarization != off`）。生产总会构造 `Some(DiarTagger)`（off 档也构造成功），
    /// 只判 `is_some()` 会让关标注的用户丢掉短段合并、并在每句翻译前白等 200ms。
    fn diar_on(&self) -> bool {
        self.d.tagger.as_ref().is_some_and(|t| t.enabled())
    }

    /// 进入一次新的识别尝试（#128）：提示词快照、可翻译状态与等标注窗口都属于**这次**尝试。
    ///
    /// 同一句的重新识别沿用同一段音频：标注槽里**已经产出的标签**保留（它产生于新尝试的截止
    /// 之前，按封口规则仍有效，`should_wait_for_diar` 见到标签就不再让路）；只把「让过路 /
    /// 标注已结束 / 已定稿」的标记复位，让新尝试按自己的窗口重新判断。
    ///
    /// `tr_done_inner` 不校验识别尝试代际：重新识别只对**尚未完成识别**的落盘段放行
    /// （`AsrSpill::retry`，crates/core/src/catchup.rs:214），上一尝试不会有在途翻译，
    /// 也就不会有它的 `TrDone` 在新尝试开始后才回到 actor。
    fn begin_asr_attempt(&mut self, utt: u64) {
        // 代际取自 actor 级计数器：句被取消后重新登记（`on_retry_asr` 重建 Utt）也拿不到旧值，
        // 旧窗口的定时器不可能与新窗口「同代」而被误放行。
        self.diar_seq = self.diar_seq.wrapping_add(1);
        let attempt = self.diar_seq;
        if let Some(u) = self.utts.get_mut(&utt) {
            u.asr_attempt = attempt;
            u.phase = UttPhase::Asr;
            // 新尝试的原文尚未产出：清掉上一尝试的，任何翻译路径都不能读到它。
            u.raw.clear();
            u.dst = None;
            u.attempts = 0;
            u.tr_t0 = None;
            u.tr_first_shown = false;
            u.same_lang = false;
            u.start_requested = false;
            u.prompt_speaker = PromptSpeaker::Pending;
        }
        // 上一尝试的定时器即使已经入队，也会因代际不符被丢弃（见 `resume_diar_prompt_wait`）。
        self.diar_wait.remove(&utt);
        if let Some(slot) = self.diar.get_mut(&utt) {
            slot.prompt_waited = false;
            slot.finished = false;
            slot.final_seen = false;
        }
    }

    /// 起一次识别任务（识别与说话人嵌入并行）。失败时把音频带回，供落盘保留。
    ///
    /// `gated` = 这句在 `AsrSpill.live` 里，进入识别前必须等顺序闸门轮到它；落盘补识别
    /// （`next_catchup` 已要求 `live` 为空）不走闸门。
    fn run_asr(
        &mut self,
        utt: u64,
        pcm: Vec<f32>,
        asr: Arc<Mutex<Box<dyn ListenAsr>>>,
        gated: bool,
    ) {
        // 每次进入 ASR 都是一次新的识别尝试（#128）：重置提示词快照与等标注窗口，
        // 上一尝试的标注槽只在**本句已有标签**时保留——同段音频的标签对新尝试仍然有效。
        self.begin_asr_attempt(utt);
        // 关标注时既不建槽也不起标注任务（`tag_ex` 本来就直接返回 None）。
        let tagger = self.d.tagger.clone().filter(|_| self.diar_on());
        // 已有标签就不必重跑标注（新尝试的窗口会直接用它）；否则重跑一次，
        // 让新尝试也有机会在自己的窗口内拿到标签。
        // 重跑 = 新一次标注任务：换发槽代际，让上一尝试还在飞的任务回来时按 superseded 丢弃，
        // 否则它返回 None/Failed 会把新尝试的槽标记为已完成、提前封口新窗口。
        let rerun = tagger.is_some() && self.diar.get(&utt).is_none_or(|slot| slot.tag.is_none());
        let attempt = if rerun {
            self.diar_seq = self.diar_seq.wrapping_add(1);
            match self.diar.get_mut(&utt) {
                Some(slot) => slot.attempt = self.diar_seq,
                None => {
                    self.diar.insert(
                        utt,
                        DiarSlot {
                            attempt: self.diar_seq,
                            ..DiarSlot::default()
                        },
                    );
                }
            }
            self.diar_seq
        } else {
            self.diar.get(&utt).map_or(0, |slot| slot.attempt)
        };
        let tagger = tagger.filter(|_| rerun);
        let (tx, epoch) = (self.tx.clone(), self.epoch);
        let gate = Arc::clone(&self.shared.gate);
        // 切句完成 → 识别任务发起：状态机处理 + 调度的间隔（`ms` 距“说完”）。
        let since_end = self.utts.get(&utt).map_or(0, |u| {
            u32::try_from(u.ended.elapsed().as_millis()).unwrap_or(u32::MAX)
        });
        tracing::info!(target: "ptt::listen", stage = "latency_asr_start", utt, ms = since_end, "latency");
        let pcm = Arc::new(pcm);
        // 标注独立成任务：最多等 `DIAR_TIMEOUT`，超时按失败丢弃；结果按 epoch 过期丢弃。
        if let Some(tagger) = tagger {
            let (dtx, depoch, dpcm) = (tx.clone(), epoch, Arc::clone(&pcm));
            tokio::spawn(async move {
                let r = tokio::time::timeout(
                    DIAR_TIMEOUT,
                    tokio::task::spawn_blocking(move || tagger.tag_ex(utt, &dpcm)),
                )
                .await;
                // 结果**产生**的时刻（不是消息被 actor 处理的时刻）：窗口内/外只看这个。
                let at = Instant::now();
                let res = match r {
                    Ok(Ok(Some(tag))) => DiarResult::Ok(tag),
                    Ok(Ok(None)) => DiarResult::None,
                    Ok(Err(_)) | Err(_) => DiarResult::Failed,
                };
                let _ = dtx.send(Msg::DiarDone {
                    epoch: depoch,
                    utt,
                    attempt,
                    at,
                    res,
                });
            });
        }
        tokio::spawn(async move {
            let asr_pcm = Arc::clone(&pcm);
            // 测试钩子：模拟「识别任务已起跑但还没开始识别」（ORD-3）。
            #[cfg(test)]
            admission::pass(utt).await;
            if gated && !gate.wait_turn(utt, epoch).await {
                // epoch 失效（暂停/会话结束/一键全停）：`clear_spill` 已重建队列表，
                // 直接退出即可；PCM 随任务结束释放，闸门也已回到空。
                return;
            }
            let res = tokio::task::spawn_blocking(move || {
                let queued = Instant::now();
                let out = {
                    let mut g = asr
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    tracing::info!(target: "ptt::listen", stage = "latency_asr_lock_wait", utt, ms = ms_since(queued), "latency");
                    let t0 = Instant::now();
                    let r = g.transcribe(&asr_pcm, ASR_RATE);
                    tracing::info!(target: "ptt::listen", stage = "latency_asr_infer", utt, ms = ms_since(t0), "latency");
                    r
                };
                (out, asr_pcm)
            })
            .await;
            let (res, pcm) = match res {
                Ok((Ok(v), _)) => (Ok(v), None),
                // 错误只带固定标签，不带引擎文本。
                Ok((Err(_), pcm)) => (
                    Err(AppError::with_detail(ErrorCode::AsrFail, "asr")),
                    Some(Arc::try_unwrap(pcm).unwrap_or_else(|a| a.to_vec())),
                ),
                Err(_) => (Err(AppError::with_detail(ErrorCode::AsrFail, "asr")), None),
            };
            let _ = tx.send(Msg::AsrDone {
                epoch,
                utt,
                res,
                pcm,
            });
        });
    }

    /// 标记/取消标记“这一句的音频仍保留，可重新识别”（`asr_retry` 同步判定用）。
    fn mark_retryable(&self, utt: u64, on: bool) {
        let mut g = self
            .shared
            .retryable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if on {
            g.insert(utt);
        } else {
            g.remove(&utt);
        }
    }

    /// 空闲时补识别下一句落盘的音频（串行；直播队列清空后才轮到）。
    fn pump_catchup(&mut self) {
        if self.catching.is_some() {
            return;
        }
        let Some(asr) = self.asr.clone() else {
            return;
        };
        let Some(utt) = self.spill.next_catchup() else {
            return;
        };
        if let Some(pcm) = self.spill_store.get(utt) {
            self.catching = Some(utt);
            // 补识别要求 `live` 为空，所以不走顺序闸门（也不会插到直播句前面）。
            self.run_asr(utt, pcm, asr, false);
        } else {
            // 音频文件没了（被外部清掉）：这一句按识别失败收尾，不静默。
            self.spill.catchup_done(utt);
            self.mark_retryable(utt, false);
            self.finish_asr(
                utt,
                Err(AppError::with_detail(ErrorCode::AsrFail, "asr")),
                false,
            );
            self.pump_catchup();
        }
    }

    /// 系统翻译「重试」（票 19 遗留②）：会话内把失败句放回补译队列并立即触发补译（幂等）。
    /// 句级错误（PACK/UNSUPPORTED）已被 P2-8 摘出队列，这里按用户显式重试重新入队一次。
    fn on_retry_system_mt(&mut self, utt: Option<u64>) -> super::RetrySystemMtReply {
        use super::RetrySystemMtReply as Reply;
        if self.session.is_none() {
            return Reply::NotInSession;
        }
        let Some(id) = utt else {
            if self.backfill.is_empty() {
                return Reply::NoFailedSentence;
            }
            self.start_backfill();
            return Reply::Accepted;
        };
        if self.backfill.iter().any(|b| b.utt == id) {
            self.start_backfill();
            return Reply::Accepted;
        }
        // 失败句仍留在 `utts`（`dst` 为空）；已摘出队列的句级错误在此重新入队。
        if self.utts.get(&id).is_some_and(|u| u.dst.is_none()) {
            self.queue_backfill(id);
            self.start_backfill();
            Reply::Accepted
        } else {
            Reply::NoFailedSentence
        }
    }

    /// 用户“重新识别”（G18）：落盘/失败的句子回到补识别队列；识别失败时状态机已摘除这一句，须重新登记在途。
    fn on_retry_asr(&mut self, utt: u64) {
        if !self.spill.retry(utt) {
            self.mark_retryable(utt, false);
            return;
        }
        if !self.utts.contains_key(&utt) {
            let handled = self.fb(Event::VadSentenceEnd {
                utt_id: UtteranceId(utt),
                pcm_ref: PcmRef(utt),
            });
            if !handled {
                // 旁听已暂停/不在采集：不受理，音频继续保留到过期。
                self.spill.park_failed(utt, self.d.clock.now_ms());
                return;
            }
            self.utts.insert(
                utt,
                Utt {
                    phase: UttPhase::Asr,
                    ended: Instant::now(),
                    leg: Leg::Main,
                    started_at_ms: self.d.clock.now_ms(),
                    ended_ms: self.d.clock.now_ms(),
                    speaker: String::new(),
                    speaker_uncertain: false,
                    raw: String::new(),
                    dst: None,
                    attempts: 0,
                    store_id: None,
                    tr_t0: None,
                    translatable_at: Instant::now(),
                    tr_first_shown: false,
                    same_lang: false,
                    engine: None,
                    seg_start_sample: 0,
                    seg_end_sample: self.pushed,
                    held: false,
                    start_requested: false,
                    merge_count: 1,
                    forced: false,
                    interrupted: false,
                    prompt_speaker: PromptSpeaker::Pending,
                    asr_attempt: 0,
                    late: false,
                },
            );
            self.d.sink.subtitle_draft(SubtitleDraft {
                utt_id: utt,
                speaker: String::new(),
                speaker_uncertain: false,
                raw: None,
                translated: None,
                stage: DraftStage::Draft,
                ext: SubtitleExtras::default(),
            });
        }
        self.pump_catchup();
    }

    /// 清空落盘待补/失败的音频与登记（会话结束/暂停作废，隐私：不留会议音频）。
    fn clear_spill(&mut self) {
        self.spill = AsrSpill::new(self.cfg.asr_queue_max, self.cfg.audio_retention_hours);
        self.spill_store.clear();
        self.catching = None;
        // 顺序闸门回到空并换代：等闸门的任务看到 epoch 变化后退出（不 notify 就永远醒不来）。
        self.shared.gate.reset(self.epoch);
        // 定稿释放位与准入闸同寿命：清空后迟到的 final 不再与旧序列比较。
        self.final_order.reset();
        self.final_wait_armed = false;
        self.backlog_warned = false;
        self.refresh_asr_depth();
        self.shared
            .retryable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// `live`/落盘集合变化后同步：识别队列深度；积压清空（`live` 空且无待补）时允许再次提示。
    fn refresh_asr_depth(&mut self) {
        self.shared.asr_live_depth.store(
            u32::try_from(self.spill.live_len()).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        if self.spill.live_len() == 0 && self.spill.pending_count() == 0 {
            self.backlog_warned = false;
        }
    }

    /// 会话开始重置 `sys_stats` 的三个旁听计数（只在 `PTT_E2E=1` 下外发）。
    fn reset_listen_stats(&mut self) {
        self.shared.asr_drop_total.store(0, Ordering::Relaxed);
        self.shared.draft_drop_total.store(0, Ordering::Relaxed);
        self.refresh_asr_depth();
    }

    fn on_asr_done(&mut self, utt: u64, res: Result<AsrOut, AppError>, pcm: Option<Vec<f32>>) {
        let was_catchup = self.catching == Some(utt);
        // 这次失败会不会被重新识别：音频落盘保留（非补识别、pcm 在手）且不是静默摘除的房间句。
        let keep_labeled_diar =
            !was_catchup && !self.is_shadow(utt) && res.is_err() && pcm.is_some();
        if was_catchup {
            self.catching = None;
        }
        self.spill.live_done(utt);
        // 顺序闸门前进到新的最小 `live` seq（唯一取值来源）。
        self.shared.gate.set_head(self.spill.live_min());
        if was_catchup && res.is_ok() {
            // 补识别成功：这一句以 `late:true` 定稿（原位插入，不参与严格递增规则）。
            if let Some(u) = self.utts.get_mut(&utt) {
                u.late = true;
            }
        }
        let mut again = false;
        match &res {
            Ok(_) if was_catchup => {
                self.spill.catchup_done(utt);
                self.spill_store.remove(utt);
                self.mark_retryable(utt, false);
            }
            Ok(_) => {}
            Err(_) if was_catchup => {
                // 补识别失败：未超次数自动再试；超次数标失败（音频保留，等用户“重新识别”）。
                again = self.spill.catchup_failed(utt) == Some(AsrStatus::Pending);
            }
            Err(_) => {
                if let Some(pcm) = pcm {
                    self.spill_store.put(utt, pcm);
                    self.spill.park_failed(utt, self.d.clock.now_ms());
                    self.mark_retryable(utt, true);
                }
            }
        }
        if !again {
            self.finish_asr(utt, res, keep_labeled_diar);
        }
        self.refresh_asr_depth();
        self.pump_catchup();
    }

    fn finish_asr(&mut self, utt: u64, res: Result<AsrOut, AppError>, keep_labeled_diar: bool) {
        let shadow = self.is_shadow(utt);
        let out = match res {
            Ok(v) => v,
            Err(e) => {
                self.utts.remove(&utt);
                if keep_labeled_diar && self.diar.get(&utt).is_some_and(|s| s.tag.is_some()) {
                    // 音频已落盘、等待重识别：已产出的标签属于同一段音频，留给重识别直接复用
                    // （08b「已产生的标签直接使用，不再额外等待」），重识别因此不重跑标注。
                    // 只摘等标注窗口；槽里的 tag/tag_at 保留，其余标记由下一次 `begin_asr_attempt` 复位。
                    // 残留上界：每句至多一个；用户不重试时随会话结束（`stop_voice`/`cancel_inflight`
                    // 清空 `diar`）回收，会话内不会无限增长。
                    self.diar_wait.remove(&utt);
                } else {
                    self.drop_utt_diar_state(utt);
                }
                // 终态（无 final）：推进定稿释放位。
                self.final_done(utt);
                if shadow {
                    // 房间辅路识别失败：静默摘除。主腿若也失败会由主腿报错，不重复打扰用户。
                    tracing::warn!(target: "ptt::listen", utt, "shadow asr failed; line dropped");
                    self.fb(Event::AsrSuppressed {
                        utt_id: UtteranceId(utt),
                    });
                    return;
                }
                self.cancel_draft(utt);
                let c = self.health.on_asr(self.d.clock.now_ms(), false);
                self.emit_health(c);
                // 带 utt_id：状态机精确摘除失败的这一句，不再误摘最老在途句（V2-02）。
                self.fb(Event::AsrErrFor {
                    utt_id: UtteranceId(utt),
                    err: e,
                });
                return;
            }
        };
        // 引擎正常返回（哪怕是空文本）= 识别引擎没坏：清连续失败计数（影子句不参与健康口径）。
        if !shadow {
            let c = self.health.on_asr(self.d.clock.now_ms(), true);
            self.emit_health(c);
        }
        let text = out.text.trim().to_string();
        if text.is_empty() {
            self.utts.remove(&utt);
            self.drop_utt_diar_state(utt);
            // 终态（无 final）：推进定稿释放位。
            self.final_done(utt);
            if shadow {
                // 环境声/回声被识别成空：静默摘除，不弹「没听清」。
                self.fb(Event::AsrSuppressed {
                    utt_id: UtteranceId(utt),
                });
            } else {
                self.cancel_draft(utt);
                self.fb(Event::AsrEmpty {
                    utt_id: UtteranceId(utt),
                });
            }
            return;
        }
        // 对方热词后校正（B93）：同音/近音字替换成热词写法；之后的字幕、翻译、串音比对都用校正后的文本。
        let text = match &self.corrector {
            Some(c) => {
                let fixed = c.correct(&text);
                if !fixed.replacements.is_empty() {
                    tracing::debug!(target: "ptt::listen", count = fixed.replacements.len(), "hotword corrections applied");
                }
                fixed.text
            }
            None => text,
        };
        // 逐句判语种（V2-15）：开启时引擎内置标签优先（09c：SenseVoice auto 的 `lang`），没有标签/标签是占位 →
        // 语种统计模型（zh/en）→ 文字系兜底。没开逐句判语种时，引擎若也是 auto（`lang.peer` 不是固定语种），
        // 标签同样可当这一句的语种（引擎固定语种时不报标签，见 `SherpaSenseVoice`）。
        let sentence_lang = self
            .cfg
            .per_sentence
            .then(|| super::lang::detect_sentence_labeled(&text, out.lang.as_deref()))
            .flatten();
        let lang = sentence_lang
            .or_else(|| super::lang::lang_from_label(out.lang.as_deref()))
            .or_else(|| detect_by_script(&text, &self.cfg.peer))
            .unwrap_or_else(|| self.cfg.peer.clone());
        // 这句已经是我的语言（对方夹带了中文）→ 不调翻译（`keep_source` 的判不准句同样原样显示；`drop` 对旁听按 `ask`）。
        let same_lang = self.cfg.per_sentence
            && super::lang::skip_translation_labeled(
                &text,
                out.lang.as_deref(),
                &self.cfg.peer,
                &self.cfg.mine,
                self.cfg.uncertain,
            );
        if let Some(u) = self.utts.get_mut(&utt) {
            u.phase = UttPhase::Translating;
            // 等标注窗口从「这句可以翻译了」起算（识别完成），不从请求翻译/拿到名额起算。
            u.translatable_at = Instant::now();
            u.raw.clone_from(&text);
            u.same_lang = same_lang;
        }
        // 同室双路去重（票 A3）：影子句先与系统腿比对；判定回声 → 静默摘除（不落库、不翻译、无字幕）；
        // 系统腿刚刚/正在说话 → 最多等 `HOLD` 让系统句先到；否则作为房间原声放行。
        if shadow {
            let Some(heard) = self.heard_of(utt) else {
                return;
            };
            if echo_match::is_echo(
                &heard,
                &self.recent_system.iter().cloned().collect::<Vec<_>>(),
            ) {
                self.suppress_shadow(utt, "echo");
                return;
            }
            if self.system_heard_near(&heard) {
                self.hold_shadow(utt, heard, lang);
                return;
            }
        } else if self.dedupe_late_system_line(utt) {
            // both（N-1291）：晚到的系统句与已放行的房间句同句 → 该句已被去重抑制。
            return;
        }
        self.accept_asr(utt, lang);
    }

    /// 一句识别文本进入翻译链：提示语种、喂串音比对、主腿短段合并/字幕草稿、系统句登记（both）。
    fn accept_asr(&mut self, utt: u64, lang: Lang) {
        let Some((text, chars, shadow, spk, uncertain)) = self.utts.get(&utt).map(|u| {
            (
                u.raw.clone(),
                u.raw.chars().count(),
                u.leg == Leg::Shadow,
                u.speaker.clone(),
                u.speaker_uncertain,
            )
        }) else {
            return;
        };
        // 对方说的语种与 `lang.peer` 不符：只提示（30s 冷却），绝不自动切换。
        if check_spoken_lang(&self.cfg.peer, &lang, chars).is_some()
            && self.hint_gate.should_show(self.d.clock.now_ms())
        {
            self.d.sink.lang_hint(LangHintEvent {
                expected: self.cfg.peer.0.to_string(),
                detected: lang.0.to_string(),
                swap: false,
            });
        }
        // 识别定稿即喂 speak 侧（串音比对要尽早，不等翻译）；被抑制的房间句不会走到这里。
        self.d.peer.send_text(&text);
        if let Some(u) = self.utts.get(&utt) {
            tracing::info!(target: "ptt::listen", stage = "latency_draft_shown", utt, ms = ms_since(u.ended), "latency");
        }
        if shadow {
            // 房间句放行：记下供晚到的系统句判重（N-1291）。
            if let Some(heard) = self.heard_of(utt) {
                self.remember_released_room(utt, heard);
            }
            // 房间句不占草稿行、不参与主腿短段合并；放行后直接进入翻译链（状态机已收 VadSentenceEnd）。
            self.fb(Event::AsrOk {
                utt_id: UtteranceId(utt),
                text,
                lang,
            });
            return;
        }
        // 短段合并：段尾无句末标点先不翻译，等下一段（窗口内、同说话人）合起来只翻一次。
        // 说话人区分开启时**不合并**（AC-03）：每段独立成行，标注晚到也不会改写已定稿文本。
        // 必须在 `fb(Event::AsrOk)` 之前设置 `held`，否则状态机的 `StartTranslate` 会先到。
        let diar_on = self.diar_on();
        // 补录（`late`）是旧句的迟到结果，不参与合并/暂缓：按原 id 直接定稿。
        let late = self.utts.get(&utt).is_some_and(|u| u.late);
        let merged = !late && !diar_on && self.try_merge_with_pending(utt);
        if !merged {
            // 提前切句切出的 forced 段已经是用户要的一行：不再等下一段合并（切出来就应立刻定稿）。
            if !late && !diar_on && !self.utts.get(&utt).is_some_and(|u| u.forced) {
                self.hold_if_unpunctuated(utt);
            }
            self.d.sink.subtitle_draft(SubtitleDraft {
                utt_id: utt,
                speaker: spk,
                speaker_uncertain: uncertain,
                raw: Some(Secret(text.clone())),
                translated: None,
                stage: DraftStage::Draft,
                ext: SubtitleExtras::default(),
            });
        }
        // both：登记系统句供后续房间句去重，并立刻抑制已挂起且与之匹配的房间句。
        if matches!(self.cfg.listen_source, ListenSource::Both) {
            self.remember_system_line(utt);
        }
        self.fb(Event::AsrOk {
            utt_id: UtteranceId(utt),
            text,
            lang,
        });
    }

    /// 这一句在墙钟上的起止与文本（去重比对用；文本只在内存，不进日志）。
    fn heard_of(&self, utt: u64) -> Option<echo_match::Heard> {
        let u = self.utts.get(&utt)?;
        Some(echo_match::Heard::new(
            u.raw.clone(),
            u.started_at_ms,
            u.ended_ms,
        ))
    }

    /// 系统腿最近是否在房间句附近说过话（决定房间句要不要等 `HOLD`）。
    fn system_heard_near(&self, room: &echo_match::Heard) -> bool {
        if !matches!(self.cfg.listen_source, ListenSource::Both) {
            return false;
        }
        self.last_system_voice_at_ms
            .is_some_and(|t| t.saturating_add(echo_match::WINDOW_MS) >= room.start_ms)
    }

    /// 记住一条已识别系统句（保留 `KEEP_MS`），并抑制已挂起、与之匹配的房间句。
    fn remember_system_line(&mut self, utt: u64) {
        let Some(heard) = self.heard_of(utt) else {
            return;
        };
        // 跳过与上一条完全相同的重复登记（同一个系统句不会两次 AsrOk）。
        if self
            .recent_system
            .back()
            .is_some_and(|h| h.start_ms == heard.start_ms && h.text == heard.text)
        {
            return;
        }
        self.recent_system.push_back(heard);
        let now = self.d.clock.now_ms();
        while self
            .recent_system
            .front()
            .is_some_and(|h| h.end_ms.saturating_add(echo_match::KEEP_MS) < now)
        {
            self.recent_system.pop_front();
        }
        let hits: Vec<u64> = {
            let recent: Vec<echo_match::Heard> = self.recent_system.iter().cloned().collect();
            self.held_room
                .iter()
                .filter(|h| echo_match::is_echo(&h.heard, &recent))
                .map(|h| h.utt)
                .collect()
        };
        for utt in hits {
            self.suppress_shadow(utt, "held_echo");
        }
    }

    /// 房间句挂起等系统句（最长 `HOLD`）；到期仍未被抑制 → 作为房间原声放行。
    fn hold_shadow(&mut self, utt: u64, heard: echo_match::Heard, lang: Lang) {
        self.room_hold_gen = self.room_hold_gen.wrapping_add(1);
        let gen = self.room_hold_gen;
        self.held_room.push(HeldRoom {
            utt,
            gen,
            heard,
            lang,
        });
        tracing::info!(target: "ptt::listen", stage = "both_dedup_hold", utt, "shadow line waits for system line");
        let tx = self.tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(echo_match::HOLD).await;
            let _ = tx.send(Msg::RoomHoldDue { utt, gen });
        });
    }

    fn on_room_hold_due(&mut self, utt: u64, gen: u64) {
        let Some(pos) = self
            .held_room
            .iter()
            .position(|h| h.utt == utt && h.gen == gen)
        else {
            return;
        };
        let h = self.held_room.remove(pos);
        if !self.utts.contains_key(&utt) {
            return;
        }
        if self.cloud_engaged() {
            self.suppress_shadow(utt, "cloud_engaged");
            return;
        }
        // 到期仍未被系统句覆盖：房间腿放行（房间里有、系统没听到的话不能丢）。
        self.accept_asr(utt, h.lang);
    }

    /// 静默摘除一条房间句：无横幅、无字幕、不落库、不翻译（state 机的 `AsrSuppressed` 只摘在途）。
    fn suppress_shadow(&mut self, utt: u64, reason: &'static str) {
        self.held_room.retain(|h| h.utt != utt);
        self.drop_utt_diar_state(utt);
        if self.utts.remove(&utt).is_some() {
            // 终态（无 final）：推进定稿释放位。
            self.final_done(utt);
            self.shadow_suppressed = self.shadow_suppressed.saturating_add(1);
            tracing::info!(
                target: "ptt::listen",
                stage = "both_dedup",
                utt,
                reason,
                count = self.shadow_suppressed,
                "shadow line suppressed"
            );
            self.fb(Event::AsrSuppressed {
                utt_id: UtteranceId(utt),
            });
        }
    }

    /// 记下一条已放行的房间句（供晚到的系统句判重）；条数封顶，超了丢最旧的。
    fn remember_released_room(&mut self, utt: u64, heard: echo_match::Heard) {
        if self.released_room.len() >= RELEASED_ROOM_MAX {
            self.released_room.pop_front();
        }
        self.released_room.push_back(ReleasedRoom { utt, heard });
    }

    /// both：晚到的系统句与已放行的房间句同句时去重（N-1291）。
    ///
    /// 房间句尚未上屏 → 补抑制房间句，让系统句成为唯一一行；
    /// 房间句已上屏 → 抑制系统句，已显示的字幕不撤回（主会话裁定 2026-11-28）。
    /// 返回 true = 这条系统句已被抑制。
    fn dedupe_late_system_line(&mut self, utt: u64) -> bool {
        if !matches!(self.cfg.listen_source, ListenSource::Both) {
            return false;
        }
        let Some(heard) = self.heard_of(utt) else {
            return false;
        };
        let hits: Vec<u64> = self
            .released_room
            .iter()
            .filter(|r| echo_match::is_echo(&r.heard, std::slice::from_ref(&heard)))
            .map(|r| r.utt)
            .collect();
        if hits.is_empty() {
            return false;
        }
        // 已上屏（首段译文已显示）或已定稿（`utts` 已摘除）的房间句不撤回。
        let shown = hits
            .iter()
            .any(|id| self.utts.get(id).is_none_or(|u| u.tr_first_shown));
        for id in &hits {
            // 先行句里还没上屏的补抑制（同一句不放行两次）；已上屏的保持不动。
            if self.utts.get(id).is_some_and(|u| !u.tr_first_shown) {
                self.suppress_shadow(*id, "late_system");
            }
        }
        if !shown {
            // 房间句都还没上屏：系统句照常进入翻译链（唯一一行）。
            return false;
        }
        // 系统句登记供后续房间句去重，再静默摘除（不翻译、不落库、无第二行）。
        self.remember_system_line(utt);
        self.cancel_draft(utt);
        // 标注槽与句一起摘：这句不会定稿，晚到的标签没有行可补；漏摘会一直留到会话结束（同 `suppress_shadow`）。
        self.drop_utt_diar_state(utt);
        self.utts.remove(&utt);
        // 终态（无 final）：推进定稿释放位。
        self.final_done(utt);
        tracing::info!(
            target: "ptt::listen",
            stage = "both_dedup",
            utt,
            reason = "late_system",
            "system line suppressed (duplicate of a shown room line)"
        );
        self.fb(Event::AsrSuppressed {
            utt_id: UtteranceId(utt),
        });
        true
    }

    // ───────────── 短段合并（`listen.merge_gap_ms`） ─────────────

    /// 状态机请求翻译：暂缓中的句子只记下请求，等释放时再发。
    fn request_translate(&mut self, utt: u64) {
        if let Some(u) = self.utts.get_mut(&utt) {
            if u.held {
                u.start_requested = true;
                return;
            }
        }
        self.spawn_translate(utt);
    }

    /// 段尾无句末标点 → 暂缓翻译，等音频时间线窗口内是否还有下一段；有标点/同语种/已合并满/太长 → 立即翻译。
    fn hold_if_unpunctuated(&mut self, utt: u64) {
        let gap = self.cfg.merge_gap_ms;
        if gap == 0 {
            return;
        }
        let gap_samples = gap.saturating_mul(u64::from(ASR_RATE) / 1000);
        let Some(u) = self.utts.get_mut(&utt) else {
            return;
        };
        if u.same_lang || u.merge_count >= 2 || !is_unpunctuated(&u.raw) {
            return;
        }
        if u.raw.chars().filter(|c| !c.is_whitespace()).count() >= MERGE_MAX_CHARS {
            return;
        }
        u.held = true;
        let seg_end = u.seg_end_sample;
        let in_speech = self.seg.as_ref().is_some_and(|s| s.in_speech());
        // 窗口按**音频时间线**判（`pending_window_passed`）：下一个语音段的起点落在
        // `本段终点 + merge_gap` 内才等它说完合并；越界/没有下一段就立即释放。
        // 识别返回时，音频时间线可能已经越过窗口（例如句后静音已经播完、采集也停了）：
        // 这时不可能再有窗口内的下一段，立刻释放，别让兜底定时器再白等一个 gap。
        let deadline = seg_end.saturating_add(gap_samples);
        if !in_speech && self.merge_candidate.is_none() && self.pushed >= deadline {
            u.held = false;
            return;
        }
        self.pending_merge = Some(utt);
        // 兜底定时器（采集暂停、不再来帧时防止这句永远不翻）：窗口按音频时间线算，识别返回时
        // 已经走过的那段静音不再重复等待，只等窗口剩余部分 + `MERGE_STALL_TIMEOUT`。
        // 正常路径由音频推进释放，这个定时器一般用不到。
        let remaining = deadline.saturating_sub(self.pushed);
        let wait = Duration::from_millis(remaining.saturating_mul(1000) / u64::from(ASR_RATE))
            .saturating_add(MERGE_STALL_TIMEOUT);
        self.arm_merge_timer(utt, wait);
    }

    fn arm_merge_timer(&mut self, utt: u64, wait: Duration) {
        self.merge_gen += 1;
        let gen = self.merge_gen;
        let (tx, epoch, tok) = (self.tx.clone(), self.epoch, self.job.clone());
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(wait) => {
                    let _ = tx.send(Msg::MergeDeadline { epoch, utt, gen });
                }
                () = tok.cancelled() => {}
            }
        });
    }

    /// 音频时间线越过合并窗口了吗？是 → 暂缓句该释放（立即翻译）。
    /// 下一段已开始：起点在窗口内 = 合并候选，继续等它说完；起点在窗口外 = 不可能再合并。
    fn pending_window_passed(&mut self, in_speech: bool, seg_start: u64) -> bool {
        let Some(p) = self.pending_merge else {
            return false;
        };
        let Some(pu) = self.utts.get(&p) else {
            self.pending_merge = None;
            self.merge_candidate = None;
            self.merge_gen += 1;
            return false;
        };
        let gap = self.cfg.merge_gap_ms.saturating_mul(ASR_RATE as u64 / 1000);
        let deadline = pu.seg_end_sample.saturating_add(gap);
        if in_speech {
            return seg_start > deadline;
        }
        if self
            .merge_candidate
            .is_some_and(|c| self.utts.contains_key(&c))
        {
            // 窗口内的下一段已切出、识别还没回来：等 `try_merge_with_pending` 判定。
            return false;
        }
        self.pushed > deadline
    }

    fn on_merge_deadline(&mut self, utt: u64, gen: u64) {
        if self.merge_gen != gen || self.pending_merge != Some(utt) {
            return;
        }
        let (in_speech, seg_start) = match self.seg.as_ref() {
            Some(s) => (s.in_speech(), s.seg_start_sample()),
            None => (false, 0),
        };
        if self.pending_window_passed(in_speech, seg_start) {
            self.release_merge(utt);
        } else if in_speech {
            // 合并候选还在说：再等一段（说话长度不可预知，不能按固定窗口掐断）。
            self.arm_merge_timer(utt, Duration::from_secs(2));
        } else {
            // 音频停滞（采集暂停/设备消失）：兜底释放，避免这句永远不翻。
            self.release_merge(utt);
        }
    }

    /// 释放暂缓的句子（窗口到期/下一段不符合合并条件）：必要时立即发起翻译。
    /// 每来一段音频就检查一次：窗口过去还没等到下一段 → 立即释放暂缓句。
    fn release_pending_if_window_passed(&mut self, in_speech: bool, seg_start: u64) {
        if self.pending_window_passed(in_speech, seg_start) {
            if let Some(p) = self.pending_merge {
                self.release_merge(p);
            }
        }
    }

    fn release_merge(&mut self, utt: u64) {
        if self.pending_merge == Some(utt) {
            self.pending_merge = None;
        }
        self.merge_candidate = None;
        self.merge_gen += 1;
        let due = match self.utts.get_mut(&utt) {
            Some(u) => {
                u.held = false;
                u.start_requested
            }
            None => false,
        };
        if due {
            self.spawn_translate(utt);
        }
    }

    /// 若存在暂缓句且当前段符合合并条件 → 合并到暂缓句并返回 `true`（当前段不再单独翻译/显示）。
    fn try_merge_with_pending(&mut self, utt: u64) -> bool {
        let Some(p) = self.pending_merge else {
            return false;
        };
        if p == utt {
            return false;
        }
        let gap_samples = self.cfg.merge_gap_ms.saturating_mul(ASR_RATE as u64 / 1000);
        let decision = match (self.utts.get(&p), self.utts.get(&utt)) {
            // 补录是旧句的迟到结果（落盘补识别/重新识别），不得并入更新的句子：
            // 否则旧句连同 `late` 一起被摘掉，原 `utt_id` 上就没有补录了（CodeRabbit Major 2）。
            (Some(pu), Some(nu))
                if p < utt && !nu.late && pu.held && pu.merge_count < 2 && pu.leg == nu.leg =>
            {
                // 只接受「后段起点在本段终点之后（含相接）且落在窗口内」；反向/重叠不是合并窗口。
                let gap_ok = nu
                    .seg_start_sample
                    .checked_sub(pu.seg_end_sample)
                    .is_some_and(|g| g <= gap_samples);
                let spk_ok =
                    pu.speaker.is_empty() || nu.speaker.is_empty() || pu.speaker == nu.speaker;
                let chars = pu.raw.chars().filter(|c| !c.is_whitespace()).count()
                    + nu.raw.chars().filter(|c| !c.is_whitespace()).count();
                (gap_ok && spk_ok && chars <= MERGE_MAX_CHARS).then(|| {
                    let combined = join_src(&pu.raw, &nu.raw);
                    let spk = if pu.speaker.is_empty() {
                        nu.speaker.clone()
                    } else {
                        pu.speaker.clone()
                    };
                    let unc = pu.speaker_uncertain || nu.speaker_uncertain;
                    let same_lang = pu.same_lang && nu.same_lang;
                    (combined, spk, unc, same_lang)
                })
            }
            _ => None,
        };
        let Some((combined, spk, unc, same_lang)) = decision else {
            // 当前段不符合合并条件：先释放暂缓句，按句尾定稿逻辑继续。
            if self.utts.contains_key(&p) {
                self.release_merge(p);
            } else {
                self.pending_merge = None;
                self.merge_candidate = None;
                self.merge_gen += 1;
            }
            return false;
        };
        if let Some(pu) = self.utts.get_mut(&p) {
            pu.raw = combined.clone();
            pu.speaker = spk.clone();
            pu.speaker_uncertain = unc;
            pu.same_lang = same_lang;
            pu.merge_count += 1;
        }
        // 当前段并入前一段：撤销它自己的占位行，翻译只落在一行上。
        self.drop_utt_diar_state(utt);
        self.utts.remove(&utt);
        self.pcm_for.remove(&utt);
        self.cancel_draft(utt);
        // 终态（无 final，文本已并入前一段）：推进定稿释放位。
        self.final_done(utt);
        self.d.sink.subtitle_draft(SubtitleDraft {
            utt_id: p,
            speaker: spk,
            speaker_uncertain: unc,
            raw: Some(Secret(combined)),
            translated: None,
            stage: DraftStage::Draft,
            ext: SubtitleExtras::default(),
        });
        self.release_merge(p);
        true
    }

    // ───────────── 翻译 ─────────────

    /// 取消该句“识别中”占位（识别为空/失败；P3-v1-01-4）：前端移除未定稿行，不靠超时。
    fn cancel_draft(&self, utt: u64) {
        self.d.sink.subtitle_draft(SubtitleDraft {
            utt_id: utt,
            speaker: String::new(),
            speaker_uncertain: false,
            raw: None,
            translated: None,
            stage: DraftStage::Cancel,
            ext: SubtitleExtras::default(),
        });
    }

    /// 摘掉一句的标注槽与等标注窗口（句被取消/摘除时与句一起清）：迟到的标注结果没有行可补，
    /// 遗留的窗口也不能再替这句话放行翻译（#129）。
    fn drop_utt_diar_state(&mut self, utt: u64) {
        self.diar.remove(&utt);
        self.diar_wait.remove(&utt);
    }

    /// 测试专用：按“句被取消/摘除”的终态路径摘掉一句（不落库、不出 final）。
    #[cfg(test)]
    fn cancel_utt_for_test(&mut self, utt: u64) {
        self.drop_utt_diar_state(utt);
        self.tr_deferred.retain(|x| *x != utt);
        self.pcm_for.remove(&utt);
        if self.utts.remove(&utt).is_some() {
            self.final_done(utt);
        }
    }

    /// 测试专用：给一句补一份保留音频并登记为可重识别（模拟 N-286 的落盘保留）。
    #[cfg(test)]
    fn seed_retry_for_test(&mut self, utt: u64, pcm: Vec<f32>) {
        self.spill.park_failed(utt, self.d.clock.now_ms());
        self.spill_store.put(utt, pcm);
        self.mark_retryable(utt, true);
    }

    /// 拉取当前会话的标题与**会中实时纪要**（票 10 文档级上下文）。
    /// 摘要来自 `store.minutes_for_session` 的条目（纪要管线会中持续写入），不读会后总结；
    /// 每句定稿翻译前刷新一次；读库失败只当没有（翻译照常）。
    fn refresh_doc_context(&mut self) {
        self.refresh_title_summary();
        self.refresh_terms();
    }

    /// 标题 + 会中纪要摘要（票 10）；会话开始时单独调用，不占用术语的 45s 重读额度。
    fn refresh_title_summary(&mut self) {
        let Some(sid) = self.session.and_then(|s| i64::try_from(s).ok()) else {
            self.clear_doc_context();
            return;
        };
        let (title, summary) = {
            let store = self
                .d
                .store
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let title = store.get_session(sid).ok().and_then(|s| s.title);
            let summary = store.minutes_for_session(sid).map(|m| {
                // 源侧只取最近内容：从最新条目往前累计到预算，再按写入序拼接，最后取尾部
                // `DOC_SUMMARY_MAX_CHARS` 字。若先拼接再头部截断，会永远只看到会议最早的一段，
                // 会中新增的纪要进不了提示词。
                let mut recent: Vec<String> = Vec::new();
                let mut used = 0usize;
                for item in store.list_items(m.id).into_iter().rev() {
                    let text = item.text.trim();
                    if text.is_empty() {
                        continue;
                    }
                    used += text.chars().count() + 1;
                    recent.push(text.to_string());
                    if used >= ptt_translate::prompt::DOC_SUMMARY_MAX_CHARS {
                        break;
                    }
                }
                recent.reverse();
                let joined = recent.join("；");
                let total = joined.chars().count();
                joined
                    .chars()
                    .skip(total.saturating_sub(ptt_translate::prompt::DOC_SUMMARY_MAX_CHARS))
                    .collect::<String>()
            });
            (title, summary)
        };
        self.session_title = title.filter(|t| !t.trim().is_empty());
        self.session_summary = summary.filter(|t| !t.trim().is_empty());
    }

    /// 纪要术语（票 18）：最多每 45s 重读一次；额度内复用上一版，避免逐句抖动。
    fn refresh_terms(&mut self) {
        let Some(sid) = self.session.and_then(|s| i64::try_from(s).ok()) else {
            self.session_terms.clear();
            self.terms_at_ms = None;
            return;
        };
        let now = wall_ms();
        if super::terms::refresh_due(self.terms_at_ms, now) {
            self.session_terms = self.d.terms.terms_for(sid);
            self.terms_at_ms = Some(now);
        }
    }

    fn clear_doc_context(&mut self) {
        self.session_title = None;
        self.session_summary = None;
        self.session_terms.clear();
        self.terms_at_ms = None;
    }

    fn build_req(&self, raw: &str, speaker: &str, utt: u64) -> TranslateRequest {
        let history: Vec<ContextTurn> = self.history.iter().cloned().collect();
        let spk = (!speaker.is_empty()).then_some(speaker);
        build_request(
            UtteranceId(utt),
            ptt_core::Chain::Listen,
            self.cfg.peer.clone(),
            self.cfg.mine.clone(),
            raw,
            spk,
            &history,
            &PromptOptions {
                context_turns: Some(self.cfg.context_turns),
                context_max_chars: Some(self.cfg.context_max_chars),
                speaker_labels: spk.is_some(),
                // 对方热词（B93）：命中的词按“词 → 期望译法”注入提示词。
                hotwords: &self.prompt_hotwords,
                background: self.cfg.background.as_deref(),
                // 文档级上下文（票 10/18）：标题 + 会中实时纪要（最近内容）+ 纪要术语；后文由复检路径供给。
                topic: self.session_title.as_deref(),
                summary: self.session_summary.as_deref(),
                terms: &self.session_terms,
                following: &[],
                // 定稿句启用译中纠错：同一次调用返回 {translation, fixes}，本地裁决。
                fixes: true,
                ..PromptOptions::default()
            },
        )
    }

    /// 发起翻译的准入条件（#129）：本次识别尝试已完成（`phase = Translating`）且原文非空。
    /// 重新识别一开始就把 `raw` 清空、`phase` 置回 `Asr`，所以上一尝试遗留的定时器/队列触发
    /// 都过不了这道门；拦下时不占 `tr_inflight`，真正的翻译照常发起。
    fn translatable_now(&self, utt: u64) -> bool {
        self.utts
            .get(&utt)
            .is_some_and(|u| u.phase == UttPhase::Translating && !u.raw.trim().is_empty())
    }

    fn spawn_translate(&mut self, utt: u64) {
        if !self.translatable_now(utt) {
            return;
        }
        let Some(u) = self.utts.get(&utt) else {
            return;
        };
        if u.same_lang {
            // 已是我的语言：原文就是“译文”，走与翻译完成同一入口（定稿/落库/朗读队列照旧），不占翻译并发许可。
            let res = Ok(TranslateResponse {
                text: u.raw.clone(),
                backend: "same_lang".into(),
                model: String::new(),
                engine: None,
                fixes: Vec::new(),
            });
            let _ = self.tx.send(Msg::TrDone {
                epoch: self.epoch,
                utt,
                res,
            });
            return;
        }
        // 同一句已在途（重试消息与合并释放重复投递）：不重复发起，也不重复计数。
        if self.tr_inflight.contains(&utt) {
            return;
        }
        // 已在等标注的句子已占住名额（见 [`Self::translate_in_use`]），不重复排队。
        if self.diar_wait.contains_key(&utt) {
            return;
        }
        // `pipeline.translate_queue_max`：名额满时不丢句，先按原文上屏并 FIFO 等发起；
        // 采集与识别不受影响，每完成一句由 [`Self::pump_translate_queue`] 补发起下一句。
        //
        // 口径含「等标注」的句子：它马上就要翻译，先占住名额。否则所有待翻句会同时等满 200ms
        // 再一起冲进队列，`translate_queue_max` 形同虚设，排队顺序也随之变成调度噪声。
        if self.translate_in_use() >= self.cfg.translate_queue_max {
            // 排队期间不延长等标注窗口：**此刻封口**（有窗口内标签用标签，否则无标签）。
            // 之后标签再到只上屏/补 patch——提示词在出队时只读这个快照（spec 08b「不回头补」）。
            self.decide_prompt_speaker(utt);
            if !self.tr_deferred.contains(&utt) {
                self.tr_deferred.push_back(utt);
            }
            tracing::debug!(
                target: "ptt::listen",
                stage = "tr_deferred",
                utt,
                queued = self.tr_deferred.len(),
                "translate queue full; sentence deferred"
            );
            return;
        }
        // AC-03：让路最多 200ms；到期/标签到达由 `resume_diar_prompt_wait` 重新发起。
        if self.begin_diar_prompt_wait(utt) {
            return;
        }
        self.spawn_translate_now(utt);
    }

    /// 占用的翻译名额：在途翻译 + 正在等标注的句子（后者已预留名额，稍后直接发起）。
    fn translate_in_use(&self) -> usize {
        self.tr_inflight.len()
            + self
                .diar_wait
                .keys()
                .filter(|utt| self.utts.contains_key(utt))
                .count()
    }

    /// 开启本句的等标注窗口（只开一次）：返回 true = 现在还不能发起翻译。
    ///
    /// 窗口**从识别完成**（`translatable_at`）起算，与名额、调度无关：请求翻译或拿到名额时
    /// 窗口若已过期就直接封口，不把迟到的窗口补回来。到期/标签到达由
    /// [`Self::resume_diar_prompt_wait`] 重新发起；标注未开启或不需要让路时返回 false。
    fn begin_diar_prompt_wait(&mut self, utt: u64) -> bool {
        if self.diar_wait.contains_key(&utt) {
            return true;
        }
        if !should_wait_for_diar(self.diar_on(), self.diar.get(&utt)) {
            return false;
        }
        let now = Instant::now();
        let started = self.utts.get(&utt).map_or(now, |u| u.translatable_at);
        let deadline = started + DIAR_PROMPT_WAIT;
        if now >= deadline {
            // 识别完成到现在已经超过 200ms（调度/名额迟到）：窗口不延长，直接按「无标签」封口。
            self.decide_prompt_speaker(utt);
            return false;
        }
        if let Some(slot) = self.diar.get_mut(&utt) {
            slot.prompt_waited = true;
        }
        // 窗口属于当前识别尝试：定时器带回代际，重识别后旧定时器自然失效。
        let attempt = self.utts.get(&utt).map_or(0, |u| u.asr_attempt);
        self.diar_wait.insert(utt, DiarWait { started, attempt });
        let (tx, epoch) = (self.tx.clone(), self.epoch);
        let wait = deadline.saturating_duration_since(now);
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let _ = tx.send(Msg::DiarPromptWaitDone {
                epoch,
                utt,
                attempt,
            });
        });
        true
    }

    /// 名额已确认后的真正发起（调用方保证 `utt` 在 `utts` 且不在暂缓队列）。
    fn spawn_translate_now(&mut self, utt: u64) {
        // 不变量（#129）：只为**本次尝试已完成识别、原文非空**的句子发起。定时器、队列补发起
        // 与任何直接调用都走这里；被拦下时不碰 `tr_inflight`，真正的翻译不会因此被挡。
        if !self.translatable_now(utt) {
            return;
        }
        // 提示词只读发起前定死的快照：排队/重试/晚到的标签都改不了它。
        self.decide_prompt_speaker(utt);
        let Some((raw, speaker)) = self.utts.get(&utt).map(|u| {
            let speaker = match &u.prompt_speaker {
                PromptSpeaker::Label(label) => label.clone(),
                // `Pending` 不该出现在这里（发起前必已决定）；真出现也按无标签，绝不回读显示值。
                PromptSpeaker::NoLabel | PromptSpeaker::Pending => String::new(),
            };
            (u.raw.clone(), speaker)
        }) else {
            return;
        };
        // 每句定稿翻译前刷新标题/会中纪要（票 10）：纪要条目会中持续增长。
        self.refresh_doc_context();
        let req = self.build_req(&raw, &speaker, utt);
        if let Some(u) = self.utts.get_mut(&utt) {
            u.tr_t0 = Some(Instant::now());
        }
        self.tr_inflight.insert(utt);
        let (tr, tx, epoch) = (Arc::clone(&self.d.translator), self.tx.clone(), self.epoch);
        let (sem, tok) = (Arc::clone(&self.tr_sem), self.job.clone());
        let stream = self.cfg.trans_stream;
        let policy = ptt_translate::SpeakStreamPolicy::from_timeout(self.cfg.tr_timeout);
        let deadline = tr_call_deadline(self.cfg.tr_timeout, self.cfg.max_retries);
        tokio::spawn(async move {
            let _permit = tokio::select! {
                p = sem.acquire_owned() => p,
                () = tok.cancelled() => return,
            };
            let res = if stream {
                // 流式（N-741）：增量经 `Msg::TrDelta` 回 actor 上屏；首 token/停滞超时自动降级非流式重试一次（同发言链路）。
                let sink = ListenDeltaSink {
                    tx: tx.clone(),
                    epoch,
                    utt,
                };
                tokio::select! {
                    r = ptt_translate::stream::translate_speak(&*tr, &req, &sink, policy) => r,
                    () = tok.cancelled() => return,
                }
            } else {
                tokio::select! {
                    r = translate_nonstream(&*tr, &req, deadline) => r,
                    () = tok.cancelled() => return,
                }
            };
            let _ = tx.send(Msg::TrDone { epoch, utt, res });
        });
    }

    /// 等标注窗口结束（到期或标注已出结果）：把提示词的说话人**定死**，再直接发起翻译
    /// （等待期间本句一直占着名额，见 [`Self::translate_in_use`]，不会再被别的句抢走）。
    ///
    /// 是否算「窗口内到达」在 [`Self::prompt_tag_in_window`] 里按**标签产生时刻**判定，
    /// 不看到期/标签哪条消息先被处理：慢机器上到期消息可能排在标签消息之后，按到达顺序
    /// 会把超时后才产生的标签当成窗口内结果塞进提示词（CI 48193051812 的回归）。
    ///
    /// `attempt = Some(a)`：定时器消息，只有它属于当前窗口的识别尝试才生效（#128、#129）；
    /// `None`：标注结果驱动的提前放行（结果已按槽的代际校验过）。
    fn resume_diar_prompt_wait(&mut self, utt: u64, attempt: Option<u64>, timed_out: bool) {
        if let Some(a) = attempt {
            match self.diar_wait.get(&utt) {
                Some(w) if w.attempt == a => {}
                // 旧尝试的定时器：什么都不做——不放行翻译，也不动新尝试的窗口。
                _ => return,
            }
        }
        let Some(w) = self.diar_wait.remove(&utt) else {
            return;
        };
        if !self.utts.contains_key(&utt) {
            // 等的过程里这句被取消/摘除：不再发起翻译。
            return;
        }
        // 按截止时刻统一判定（标签产生时刻 ≤ 截止才算窗口内）：不看到期/标签哪条消息先被处理。
        self.decide_prompt_speaker(utt);
        let tag_in_window = self
            .utts
            .get(&utt)
            .is_some_and(|u| matches!(u.prompt_speaker, PromptSpeaker::Label(_)));
        if timed_out {
            let waited_ms = u32::try_from(w.started.elapsed().as_millis()).unwrap_or(u32::MAX);
            tracing::info!(
                target: "ptt::listen",
                kind = "diar_prompt_wait_timeout",
                utt,
                waited_ms,
                tag_in_window,
                "diar prompt wait timed out"
            );
        }
        // 本句已预留名额（等标注期间占着，见 `translate_in_use`）：直接发起，不再排队。
        self.spawn_translate_now(utt);
    }

    /// 发起翻译前把提示词的说话人定死（只写一次，之后的标签改不了它）：
    /// **只有产生时刻不晚于窗口截止的标签**才进提示词（`translatable_at + DIAR_PROMPT_WAIT`）；
    /// 其余一律封口为无标签。绝不回读显示用的 `Utt::speaker`。
    fn decide_prompt_speaker(&mut self, utt: u64) {
        let Some(u) = self.utts.get(&utt) else {
            return;
        };
        if u.prompt_speaker != PromptSpeaker::Pending {
            return;
        }
        let deadline = u.translatable_at + DIAR_PROMPT_WAIT;
        let label = self.prompt_tag_in_window(utt, deadline);
        if let Some(u) = self.utts.get_mut(&utt) {
            u.prompt_speaker = label.map_or(PromptSpeaker::NoLabel, PromptSpeaker::Label);
        }
    }

    /// 窗口内产生的标签（标签任务的产出时刻 ≤ `deadline`）；没有/迟到 = `None`。
    fn prompt_tag_in_window(&self, utt: u64, deadline: Instant) -> Option<String> {
        let slot = self.diar.get(&utt)?;
        let tag = slot.tag.as_ref()?;
        if slot.tag_at.is_none_or(|at| at > deadline) || tag.label.is_empty() {
            return None;
        }
        Some(tag.label.clone())
    }

    /// 完成/取消一句后按 FIFO 补发起，直到名额用完；已取消的句直接跳过。
    fn pump_translate_queue(&mut self) {
        while self.translate_in_use() < self.cfg.translate_queue_max {
            let Some(utt) = self.tr_deferred.pop_front() else {
                break;
            };
            if self.utts.contains_key(&utt) {
                // 被 `translatable_now` 拦下（这句已重新进入 ASR）的条目就此出队：
                // 新尝试识别完成时会重新 `request_translate` 回队，不丢句。
                self.spawn_translate_now(utt);
            }
        }
    }

    /// 译文增量上屏：只对还在翻译中的句子发（`Stable` = 追加；`reset` 发空串清行）。不含原文、不进日志。
    fn on_tr_delta(&mut self, utt: u64, text: String, reset: bool) {
        let Some(u) = self.utts.get_mut(&utt) else {
            return;
        };
        if u.phase != UttPhase::Translating {
            return;
        }
        // 首译 = 第一段译文「草稿」上屏（不是定稿到达）；每句只记第一次真正出现在屏幕上的译文。
        if !u.tr_first_shown && !text.trim().is_empty() {
            u.tr_first_shown = true;
            tracing::info!(target: "ptt::listen", stage = "latency_translated_draft_first", utt, ms = ms_since(u.ended), "latency");
        }
        self.d.sink.subtitle_draft(SubtitleDraft {
            utt_id: utt,
            speaker: u.speaker.clone(),
            speaker_uncertain: u.speaker_uncertain,
            raw: None,
            translated: Some(Secret(text)),
            stage: if reset {
                DraftStage::Draft
            } else {
                DraftStage::Stable
            },
            ext: SubtitleExtras::default(),
        });
    }

    fn schedule_retry(&self, utt: u64, after_ms: u64) {
        let (tx, epoch, tok) = (self.tx.clone(), self.epoch, self.job.clone());
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(after_ms)) => {
                    let _ = tx.send(Msg::Retry { epoch, utt });
                }
                () = tok.cancelled() => {}
            }
        });
    }

    fn on_tr_done(&mut self, utt: u64, res: Result<TranslateResponse, TranslateError>) {
        self.tr_inflight.remove(&utt);
        self.tr_done_inner(utt, res);
        // 名额释放：按 FIFO 补发起暂缓的句子（成功/失败都释放）。
        self.pump_translate_queue();
    }

    fn tr_done_inner(&mut self, utt: u64, res: Result<TranslateResponse, TranslateError>) {
        let Some(u) = self.utts.get_mut(&utt) else {
            return;
        };
        if let Some(t0) = u.tr_t0 {
            tracing::info!(target: "ptt::listen", stage = "latency_translate", utt, ms = ms_since(t0), "latency");
        }
        match res {
            Ok(r) => {
                u.dst = Some(r.text.clone());
                // 旁听定稿同样做数字一致性校验：只记录条数（不写原文/译文），不改写译文正文。
                if let Some((missing, extra)) = listen_numcheck(&u.raw, &r.text) {
                    tracing::warn!(
                        target: "ptt::listen",
                        stage = "numcheck",
                        utt,
                        missing,
                        extra,
                        "listen translation number mismatch"
                    );
                }
                // 系统翻译兜底标记：只在这一句首次成功时记录，后续补译不覆盖（spec §5）。
                if u.engine.is_none() {
                    u.engine = r.engine.clone();
                }
                let same_lang = u.same_lang;
                let (src, spk) = (u.raw.clone(), u.speaker.clone());
                {
                    let mut q = self
                        .shared
                        .raws
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if q.len() >= super::STORE_IDS_KEEP {
                        q.pop_front();
                    }
                    q.push_back((utt, src.clone()));
                }
                // “原样显示”的句子（逐句判语种：已是我的语言）不进翻译上下文（src==dst 的轮次只会误导模型）。
                if !same_lang {
                    if self.history.len() >= HISTORY_CAP {
                        self.history.pop_front();
                    }
                    self.history.push_back(ContextTurn {
                        speaker: (!spk.is_empty()).then_some(spk),
                        src,
                        dst: r.text.clone(),
                    });
                }
                self.fb(Event::TrOk {
                    utt_id: UtteranceId(utt),
                    text: r.text,
                    risk: None,
                });
                self.note_translate_result(true);
            }
            Err(e) => {
                u.attempts += 1;
                // 重试只留一层：流式路径 `translate_speak` 已把「重试后仍失败」标成终局（budget），
                // 不再叠加；Bad/系统翻译不可用按各自独立上限（全链 1 次），其余仍受 max_retries。
                let cap = e.kind_retry_cap().unwrap_or(self.cfg.max_retries);
                let will_retry = e.is_retryable()
                    && !ptt_translate::stream::is_final_speak_error(&e)
                    && u.attempts <= cap;
                // 流式失败：这一轮已上屏的半截译文作废（重试从头来，否则会接在半截后面）。
                if self.cfg.trans_stream {
                    self.d.sink.subtitle_draft(SubtitleDraft {
                        utt_id: utt,
                        speaker: u.speaker.clone(),
                        speaker_uncertain: u.speaker_uncertain,
                        raw: None,
                        translated: Some(Secret(String::new())),
                        stage: DraftStage::Draft,
                        ext: SubtitleExtras::default(),
                    });
                }
                self.fb(Event::TrErr {
                    utt_id: UtteranceId(utt),
                    err: AppError::from(e),
                    will_retry,
                });
                if !will_retry {
                    self.note_translate_result(false);
                }
            }
        }
    }

    // ───────────── 字幕定稿 / 落库 / 补译 ─────────────

    /// 标注若已先到，定稿直接带上；未到就不等，之后由 `DiarDone` 补 `subtitle_patch{field:"speaker"}`（AC-03）。
    fn apply_diar_tag(&mut self, utt: u64) {
        if let Some(tag) = self.diar.get(&utt).and_then(|d| d.tag.clone()) {
            if let Some(u) = self.utts.get_mut(&utt) {
                if u.speaker.is_empty() {
                    u.speaker = tag.label;
                    u.speaker_uncertain = tag.uncertain;
                }
            }
        }
    }

    /// 定稿事件到达：`late` 原位即发；普通 final 进入有序释放队列。
    fn final_ready(&mut self, utt: u64) {
        // 已走 1.5s 逃生口（前句译文待补先定稿）：这次迟到的定稿只补译文，不再发第二条 final。
        // `UiEvent::SubtitleFinal` 先于 `PersistUtterance` 到达，`utts` 里仍有 `dst`。
        if self.final_order.take_escaped(utt) {
            let dst = self.utts.get(&utt).and_then(|u| u.dst.clone());
            match dst.filter(|t| !t.trim().is_empty()) {
                Some(text) => {
                    self.emit_patch(utt, text.as_str());
                    self.note_unspoken_text(utt, Some(text.as_str()));
                }
                // 逃生口句最终没有译文（终局失败）：回填通道发 failed 收尾，
                // 前端把「翻译中」落成「这句没翻成」，不留待补。
                None => self.emit_patch_failed(utt),
            }
            return;
        }
        self.apply_diar_tag(utt);
        let Some(u) = self.utts.get(&utt) else {
            // 句子已被摘除（终态路径）：推进释放位，别让后面的句子永远等。
            self.final_order.done(utt);
            self.drain_finals();
            return;
        };
        if u.late {
            // 补录不参与严格递增：按原 `utt_id` 原位插入，到达即发。
            self.emit_final(utt);
            self.note_unspoken(utt);
            return;
        }
        let p = PendingFinal {
            speaker: u.speaker.clone(),
            speaker_uncertain: u.speaker_uncertain,
            raw: u.raw.clone(),
            translated: u.dst.clone(),
            same_lang: u.same_lang,
            engine: u.engine.clone(),
            interrupted: u.interrupted,
            ended: u.ended,
        };
        self.final_order.ready(utt, p);
        self.drain_finals();
    }

    /// 终态但没有 `subtitle_final`：推进释放位。
    fn final_done(&mut self, utt: u64) {
        self.final_order.done(utt);
        self.drain_finals();
    }

    /// 按 `utt_id` 顺序放行已到定稿的句子（所有更小 id 都已释放或进入终态才发）。
    fn drain_finals(&mut self) {
        while let Some(utt) = self
            .final_order
            .next_releasable(|id| self.utts.contains_key(&id))
        {
            let Some(p) = self.final_order.take_ready(utt) else {
                continue;
            };
            self.emit_pending_final(utt, &p, false, false);
            self.note_unspoken_text(utt, p.translated.as_deref());
        }
        self.arm_final_wait();
    }

    /// 1.5s 逃生口：到点仍未等到前句译文的释放位按「译文待补」先行定稿。
    fn escape_due_finals(&mut self) {
        let now = Instant::now();
        while let Some(utt) = self
            .final_order
            .escape_due(now, &|id| self.utts.contains_key(&id))
        {
            let Some(u) = self.utts.get(&utt) else {
                continue;
            };
            let p = PendingFinal {
                speaker: u.speaker.clone(),
                speaker_uncertain: u.speaker_uncertain,
                raw: u.raw.clone(),
                translated: None,
                same_lang: u.same_lang,
                engine: u.engine.clone(),
                interrupted: u.interrupted,
                ended: u.ended,
            };
            // 逃生口定稿：译文还在路上（不是失败），前端据此显示「翻译中」等 patch。
            self.emit_pending_final(utt, &p, false, true);
            self.note_unspoken_text(utt, None);
        }
    }

    /// 有「最小释放位未 ready、后面已有 ready 句」的阻塞时，排一个 ≤200ms 的检查消息。
    fn arm_final_wait(&mut self) {
        if self.final_wait_armed {
            return;
        }
        if self
            .final_order
            .blocked(&|id| self.utts.contains_key(&id))
            .is_none()
        {
            return;
        }
        self.final_wait_armed = true;
        let (tx, epoch) = (self.tx.clone(), self.epoch);
        tokio::spawn(async move {
            tokio::time::sleep(FINAL_WAIT_CHECK).await;
            let _ = tx.send(Msg::FinalWait { epoch });
        });
    }

    /// 译文后到的原位补回（逃生口定稿 / 补译共用）。
    fn emit_patch(&self, utt: u64, text: &str) {
        self.d.sink.subtitle_patch(SubtitlePatch {
            utt_id: utt,
            field: PatchField::Translated,
            text: Secret(text.to_string()),
            status: PatchStatus::Done,
            speaker_uncertain: None,
            ext: SubtitleExtras::default(),
        });
    }

    /// 逃生口句最终没有译文（终局失败）：回填通道的失败终态，不写正文。
    ///
    /// 只在 `take_escaped` 且 `dst` 为空时调用；非逃逸失败仍由 `subtitle_final{translated=null}`
    /// 承载，不走 patch。
    fn emit_patch_failed(&self, utt: u64) {
        self.d.sink.subtitle_patch(SubtitlePatch {
            utt_id: utt,
            field: PatchField::Translated,
            text: Secret(String::new()),
            status: PatchStatus::Failed,
            speaker_uncertain: None,
            ext: SubtitleExtras::default(),
        });
    }

    fn emit_final(&mut self, utt: u64) {
        let Some(u) = self.utts.get(&utt) else {
            return;
        };
        let p = PendingFinal {
            speaker: u.speaker.clone(),
            speaker_uncertain: u.speaker_uncertain,
            raw: u.raw.clone(),
            translated: u.dst.clone(),
            same_lang: u.same_lang,
            engine: u.engine.clone(),
            interrupted: u.interrupted,
            ended: u.ended,
        };
        self.emit_pending_final(utt, &p, u.late, false);
    }

    /// 发一条 `subtitle_final`。`late` = 补录（落盘补识别后回填），不参与严格递增；
    /// `translation_pending` = 1.5s 逃生口先定稿（译文还在路上），仅这条路径为 `true`。
    fn emit_pending_final(
        &mut self,
        utt: u64,
        p: &PendingFinal,
        late: bool,
        translation_pending: bool,
    ) {
        let ago = u32::try_from(p.ended.elapsed().as_millis()).unwrap_or(u32::MAX);
        tracing::info!(target: "ptt::listen", stage = "latency_final_shown", utt, ms = ago, "latency");
        self.d.sink.subtitle_final(SubtitleFinal {
            utt_id: utt,
            speaker: p.speaker.clone(),
            speaker_uncertain: p.speaker_uncertain,
            raw: Secret(p.raw.clone()),
            translated: p.translated.clone().map(Secret),
            same_lang: p.same_lang,
            engine: p.engine.clone(),
            ended_ago_ms: ago,
            interrupted: p.interrupted,
            late,
            translation_pending,
            ext: SubtitleExtras::default(),
        });
        // 定稿后槽只等晚到的标签（用来发 patch）；标签已到或标注已结束即可清掉。
        if let Some(slot) = self.diar.get_mut(&utt) {
            slot.final_seen = true;
            if slot.finished || slot.tag.is_some() {
                self.diar.remove(&utt);
            }
        }
    }

    /// 说话人标注晚到（AC-03）：`subtitle_final` 已经发出，只补一条 `subtitle_patch{field:"speaker"}`；
    /// 不改写原文/译文、不重新翻译、不碰已生成的纪要。空标签不发 patch。
    fn on_diar_done(&mut self, utt: u64, at: Instant, res: DiarResult) {
        match res {
            DiarResult::Stale(epoch) => {
                // 会话/代际已变：迟到的标注不落到新会话的任何一行上。
                tracing::debug!(target: "ptt::listen", utt, epoch, "stale speaker label dropped");
                self.diar.remove(&utt);
            }
            DiarResult::None | DiarResult::Failed => {
                if let Some(slot) = self.diar.get_mut(&utt) {
                    slot.finished = true;
                    if slot.final_seen {
                        self.diar.remove(&utt);
                    }
                }
            }
            DiarResult::Ok(tag) => {
                // 定稿前这一句已被回声/去重摘除：没有行可补，槽一并清掉（否则迟到标签会留到会话结束）。
                // 已定稿的句子不再依赖 `utts`（定稿后会移出），仍要按 `final_seen` 补 patch。
                let final_seen = self.diar.get(&utt).is_some_and(|d| d.final_seen);
                if !final_seen && !self.utts.contains_key(&utt) {
                    self.diar.remove(&utt);
                    return;
                }
                let Some(slot) = self.diar.get_mut(&utt) else {
                    return;
                };
                if let Some(reason) = tag.degraded {
                    self.d.sink.diar_degraded(reason);
                }
                let label = tag.label.trim().to_string();
                if label.is_empty() {
                    slot.finished = true;
                    if slot.final_seen {
                        self.diar.remove(&utt);
                    }
                    return;
                }
                slot.tag = Some(SpeakerTag {
                    label: label.clone(),
                    uncertain: tag.uncertain,
                    degraded: None,
                });
                slot.tag_at = Some(at);
                let patch = slot.final_seen;
                if patch {
                    self.diar.remove(&utt);
                } else if let Some(u) = self.utts.get_mut(&utt) {
                    // 定稿还没发出：直接写进这一句，定稿事件自带标签，不必再发 patch。
                    u.speaker = label.clone();
                    u.speaker_uncertain = tag.uncertain;
                }
                if patch {
                    self.d.sink.subtitle_patch(SubtitlePatch {
                        utt_id: utt,
                        field: PatchField::Speaker,
                        text: Secret(label),
                        status: PatchStatus::Done,
                        speaker_uncertain: Some(tag.uncertain),
                        ext: SubtitleExtras::default(),
                    });
                }
            }
        }
    }

    /// 写库结果入账：状态迁移时上报“保存暂停/恢复”（横幅由出口负责）；暂停后只有探测写才会走到这里。
    fn note_save_result(&mut self, res: &Result<(), ptt_store::StoreError>, now: u64) {
        match self.save.record(res, now) {
            SaveChange::Paused => {
                tracing::warn!(target: "ptt::listen", code = "E_DISK_FULL", "session save paused (store write failing); subtitles continue in memory");
                self.d.sink.save_paused(true);
            }
            SaveChange::Resumed => {
                tracing::info!(target: "ptt::listen", "session save resumed");
                self.d.sink.save_paused(false);
            }
            SaveChange::None => {}
        }
    }

    fn persist(&mut self, utt: u64) {
        let Some(sid) = self.session else {
            // 没在记录（会话只管记录，字幕/朗读不依赖会话，C16）：不落库，但**已定稿的句子必须照样摘掉**。
            // 否则 `utts` 只增不减（每句的原文/译文/PCM 元数据都留着），且 `on_tick` 会按“最早那句”把
            // 字幕轴滞后算得越来越大，把正常旁听误推进 L3/L4/L5 自愈档（2026-11-21 诊断：M2-b lag_sub≈8s）。
            // 失败句（`dst` 为空）留给随后的 `QueueBackfill` 摘除并补译。
            if self.utts.get(&utt).is_some_and(|u| u.dst.is_some()) {
                self.utts.remove(&utt);
            }
            return;
        };
        let Some(u) = self.utts.get_mut(&utt) else {
            return;
        };
        let now = self.d.clock.now_ms();
        // 暂停保存期间不逐句重试（失败风暴）：本句只留内存（`store_id = None`），每隔一段放行一次探测写。
        let attempt = self.save.should_attempt(now);
        let source = self.d.scheme.current();
        let res = attempt.then(|| {
            let sid = i64::try_from(sid).unwrap_or(0);
            // SQLite 写可能被磁盘/锁拖慢：让出 worker，取消键与热键 tick 不被拖住（见 `crate::blocking`）。
            crate::blocking::run_blocking(|| {
                let mut store = self
                    .d
                    .store
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let speaker_id = if u.speaker.is_empty() {
                    None
                } else {
                    store.upsert_speaker(sid, &u.speaker).ok()
                };
                let mut row = NewUtterance::new(sid, ChainKind::Listen, &u.raw, wall_ms());
                row.speaker_id = speaker_id;
                row.source = source.clone();
                row.translated.clone_from(&u.dst);
                row.tr_status = if u.dst.is_some() {
                    Stage::Done
                } else {
                    Stage::Pending
                };
                store.add_utterance(row)
            })
        });
        let keep = u.dst.is_none();
        match res {
            Some(Ok(id)) => {
                u.store_id = Some(id);
                {
                    let mut q = self
                        .shared
                        .store_ids
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if q.len() >= super::STORE_IDS_KEEP {
                        q.pop_front();
                    }
                    q.push_back((utt, id));
                }
                self.note_save_result(&Ok(()), now);
            }
            Some(Err(e)) => {
                if !self.save.is_paused() {
                    tracing::warn!(target: "ptt::listen", err = %e, "persist utterance failed");
                }
                self.note_save_result(&Err(e), now);
            }
            None => {}
        }
        if !keep {
            // 已定稿且有译文：不再需要保留。
            self.utts.remove(&utt);
        }
    }

    fn queue_backfill(&mut self, utt: u64) {
        // 该句不再由实时调度负责：从翻译队列里摘掉（在途任务由 epoch 作废，暂缓的句直接跳过）。
        self.tr_inflight.remove(&utt);
        self.tr_deferred.retain(|x| *x != utt);
        if let Some(u) = self.utts.remove(&utt) {
            if self.backfill.len() >= BACKFILL_MAX {
                self.backfill.pop_front();
                tracing::warn!(target: "ptt::listen", count = BACKFILL_MAX, "backfill queue full, oldest dropped");
            }
            // 补译沿用发起时定死的提示词快照（08b「不回头补」），不读显示用的 `Utt::speaker`。
            let speaker = match &u.prompt_speaker {
                PromptSpeaker::Label(label) => label.clone(),
                PromptSpeaker::NoLabel | PromptSpeaker::Pending => String::new(),
            };
            self.backfill.push_back(BackfillItem {
                utt,
                raw: u.raw,
                speaker,
                store_id: u.store_id,
                fails: 0,
            });
            // X-08：网络在线但 LLM 故障/熔断时没有“联网边沿”，靠定时重试补译（不堵在翻译并发上，见 `backfill_next`）。
            self.bf_retry_at
                .get_or_insert_with(|| Instant::now() + self.d.tick * BACKFILL_RETRY_TICKS);
        }
    }

    /// 会话开始/结束：作废补译队列与在途补译（取消键 + 代际，V2-03）。
    fn clear_backfill(&mut self) {
        self.bf_epoch += 1;
        self.bf_tok.cancel();
        self.bf_tok = CancellationToken::new();
        self.backfill.clear();
        self.backfilling = false;
        self.bf_retry_at = None;
    }

    fn start_backfill(&mut self) {
        self.bf_retry_at = None;
        if self.backfilling || self.backfill.is_empty() {
            return;
        }
        self.backfilling = true;
        self.backfill_next();
    }

    fn backfill_next(&mut self) {
        let Some((raw, speaker, utt)) = self
            .backfill
            .front()
            .map(|i| (i.raw.clone(), i.speaker.clone(), i.utt))
        else {
            self.backfilling = false;
            return;
        };
        self.refresh_doc_context();
        let req = self.build_req(&raw, &speaker, utt);
        let (tr, tx) = (Arc::clone(&self.d.translator), self.tx.clone());
        let (sem, tok, epoch) = (Arc::clone(&self.tr_sem), self.bf_tok.clone(), self.bf_epoch);
        let deadline = tr_call_deadline(self.cfg.tr_timeout, self.cfg.max_retries);
        tokio::spawn(async move {
            // 与实时翻译共用并发上限（P3-v1-01-2），补译不抢占实时句的名额：拿不到就排队等；会话作废即退出（V2-03）。
            let _permit = tokio::select! {
                p = sem.acquire_owned() => p,
                () = tok.cancelled() => return,
            };
            let res = tokio::select! {
                r = translate_nonstream(&*tr, &req, deadline) => r,
                () = tok.cancelled() => return,
            };
            let _ = tx.send(Msg::BackfillDone { epoch, utt, res });
        });
    }

    fn on_backfill_done(&mut self, utt: u64, res: Result<TranslateResponse, TranslateError>) {
        match res {
            Ok(r) => {
                let item = self
                    .backfill
                    .iter()
                    .position(|b| b.utt == utt)
                    .and_then(|i| self.backfill.remove(i));
                if let Some(item) = item {
                    // 补译也是旁听定稿：同样做数字校验，只记录条数、不改写译文正文。
                    if let Some((missing, extra)) = listen_numcheck(&item.raw, &r.text) {
                        tracing::warn!(
                            target: "ptt::listen",
                            stage = "numcheck",
                            utt,
                            missing,
                            extra,
                            "listen translation number mismatch"
                        );
                    }
                    // `store_id = None`（暂停保存/写库失败期间没入库的句子）：库里没有这一行，只更新字幕，明确不崩。
                    if let Some(id) = item.store_id {
                        let now = self.d.clock.now_ms();
                        if self.save.should_attempt(now) {
                            let res = crate::blocking::run_blocking(|| {
                                let mut store = self
                                    .d
                                    .store
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                store.set_translation(id, &r.text, &r.backend, &r.model, None)
                            });
                            if let Err(e) = &res {
                                if !self.save.is_paused() {
                                    tracing::warn!(target: "ptt::listen", err = %e, "backfill persist failed");
                                }
                            }
                            self.note_save_result(&res, now);
                        }
                    }
                    self.emit_patch(utt, r.text.as_str());
                }
                self.note_translate_result(true);
                self.backfill_next();
            }
            // 仍失败：保留队列，等下次联网事件或定时重试再补（不循环紧追）。
            // R-B2：句子自己的问题（乱码/被拒）限次后放弃，其它可重试失败连续多次后移到队尾，不让队头一句堵死整条队列、
            // 也不无限调付费 API；Auth/额度/未配置/熔断是“等用户处理”的整体状态，保持队列不计次。
            Err(e) => {
                use ptt_translate::TrKind;
                match e.kind {
                    // 句级错误：这一句本身翻不了（语言包缺失/语言对不支持），摘出队列并保留失败标记
                    // （实时失败时已发 TranslationPending + 落库），立即继续后面的句子，不占队头。
                    TrKind::SystemMtPack | TrKind::SystemMtUnsupported => {
                        if let Some(i) = self.backfill.iter().position(|b| b.utt == utt) {
                            self.backfill.remove(i);
                        }
                        tracing::warn!(
                            target: "ptt::listen",
                            kind = ?e.kind,
                            "backfill dropped a sentence-level failure (no retry)"
                        );
                        self.backfill_next();
                    }
                    // 整体状态类：换时间也不会好，停下自动补译（`bf_retry_at = None`），等联网边沿、
                    // 配置变化或用户手动重试再恢复；不按定时器每 15s 反复打。
                    TrKind::Auth | TrKind::Quota | TrKind::Unconfigured | TrKind::BreakerOpen => {
                        tracing::info!(
                            target: "ptt::listen",
                            kind = ?e.kind,
                            queued = self.backfill.len(),
                            "backfill paused until state changes"
                        );
                        self.backfilling = false;
                        self.bf_retry_at = None;
                    }
                    _ => {
                        if e.is_retryable() {
                            self.note_backfill_failure(utt, e.kind);
                        }
                        self.backfilling = false;
                        if !self.backfill.is_empty() {
                            self.bf_retry_at =
                                Some(Instant::now() + self.d.tick * BACKFILL_RETRY_TICKS);
                        }
                    }
                }
            }
        }
    }

    /// 补译失败记账（见 `on_backfill_done`）。
    fn note_backfill_failure(&mut self, utt: u64, kind: ptt_translate::TrKind) {
        let Some(i) = self.backfill.iter().position(|b| b.utt == utt) else {
            return;
        };
        self.backfill[i].fails += 1;
        let fails = self.backfill[i].fails;
        if kind == ptt_translate::TrKind::Bad && fails >= BACKFILL_BAD_MAX {
            self.backfill.remove(i);
            tracing::warn!(target: "ptt::listen", "backfill gave up on an unparsable/rejected sentence");
        } else if fails >= BACKFILL_ROTATE_AFTER && i + 1 < self.backfill.len() {
            if let Some(mut it) = self.backfill.remove(i) {
                it.fails = 0;
                self.backfill.push_back(it);
            }
        }
    }

    // ───────────── 朗读 ─────────────

    /// 记下进入朗读流程的译文供 `tts_replay` 补读（含之后被“只读最新”略过的句子）；同一句重复只保留最新文本。
    fn remember_for_replay(&self, utt: u64, text: &str) {
        let mut q = self
            .shared
            .replay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        q.retain(|(id, _)| *id != utt);
        if q.len() >= super::REPLAY_KEEP {
            q.pop_front();
        }
        q.push_back((utt, text.to_string()));
    }

    fn clear_replay(&self) {
        self.shared
            .replay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.shared
            .store_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.shared
            .raws
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// 会话结束 / 新会话：未念缓冲与显示缓冲一起清（跨会话不累计）。
    fn clear_unread(&mut self) {
        self.unread.clear();
        self.pending_unread.clear();
        self.unread_spoken = None;
        self.unread_last_reasons.clear();
        self.unread_dirty = true;
        self.apply_unread_pause();
    }

    fn enqueue_tts(&mut self, utt: u64, text: &str) {
        // 入队 +1（唯一持有者：前端不累计）；同一句重复入队/补读不重复计数。
        self.note_unread(utt, text);
        if self.tts_blocked() && !self.hold_for_preview() {
            // 一键全停闸门关着（B90②/P3-v1-05-1/2）或暂停朗读（句数口径/设备/音量/发言让路）：
            // 新句与补读都不出声、不入队；字幕照常；告诉前端“未朗读”（恢复后可再补读）。
            // 例外：试听让路（N-1127）只暂存不略过，试听结束按原顺序续播。
            self.d.sink.tts_skipped(utt, "paused");
            return;
        }
        if self.d.voice.is_none() {
            // 语音未装配也要发 skip 事实并计数（spec/ipc/08），不能因为没装声音就不计。
            if !self.voice_warned {
                self.voice_warned = true;
                tracing::info!(target: "ptt::listen", "listen voice backend not wired; subtitles only");
            }
            self.d.sink.tts_skipped(utt, "paused");
            return;
        }
        self.tts.push_back(TtsItem {
            utt,
            text: text.to_string(),
            lang: self.cfg.mine.clone(),
            enq: Instant::now(),
        });
        self.trim_tts_queue();
        self.pump_tts();
    }

    /// 队列追赶（X-04/B107/B124；ADR-0008 只丢朗读、不丢字幕）：
    /// ① 硬上限 `pipeline.tts_queue_max`，超出丢最旧；② 积压 ≥L2 且 `skip_to_latest` 只读最新；
    /// ③ 排队超 `tts_expire_s` 且已有更新句的作废。被略过的句子发 `tts_skipped`，①② 另发 `playback_backlog`。
    fn trim_tts_queue(&mut self) {
        let mut skipped: Vec<(u64, &'static str)> = Vec::new();
        let why = if self.tts_gate.paused() || self.gate_closed {
            "paused"
        } else {
            "skip_latest"
        };
        while self.tts.len() > self.cfg.tts_queue_max {
            if let Some(t) = self.tts.pop_front() {
                skipped.push((t.utt, why));
            }
        }
        if self.cfg.catchup
            && self.cfg.skip_to_latest
            && !self.tts_gate.paused()
            && self.reported_level >= BacklogLevel::L2
        {
            while self.tts.len() > 1 {
                if let Some(t) = self.tts.pop_front() {
                    skipped.push((t.utt, "skip_latest"));
                }
            }
        }
        let capped = !skipped.is_empty();
        if self.cfg.catchup {
            let expire = Duration::from_secs(u64::from(self.cfg.tts_expire_s));
            let now = Instant::now();
            // FIFO：只看队首；已有更新句才作废（只剩一句时仍读，避免静默）。
            while self.tts.len() > 1
                && self
                    .tts
                    .front()
                    .is_some_and(|t| now.saturating_duration_since(t.enq) > expire)
            {
                if let Some(t) = self.tts.pop_front() {
                    skipped.push((t.utt, "expired"));
                }
            }
        }
        if skipped.is_empty() {
            return;
        }
        if capped {
            let ids: Vec<u64> = skipped
                .iter()
                .filter(|(_, r)| *r != "expired")
                .map(|(u, _)| *u)
                .collect();
            self.d
                .sink
                .playback_backlog(self.tts.len(), self.reported_rate, ids);
        }
        for (utt, reason) in skipped {
            self.d.sink.tts_skipped(utt, reason);
        }
    }

    /// 清空朗读队列并把每句标“未朗读”（一键全停/清队列；字幕仍在，可补读）。
    fn skip_all_queued(&mut self, reason: &'static str) {
        for t in std::mem::take(&mut self.tts) {
            self.d.sink.tts_skipped(t.utt, reason);
        }
    }

    fn pump_tts(&mut self) {
        if self.tts_busy || self.tts_gate.paused() || self.gate_closed || self.preview_hold {
            return;
        }
        self.trim_tts_queue();
        let (Some(voice), Some(item)) = (self.d.voice.clone(), self.tts.pop_front()) else {
            return;
        };
        // 追赶倍速（U4b/N-030）：按积压档位 + 队列深度（含将读的这句）渐升 1.1→max_rate；关追赶或回到 L0 恒 1.0。
        let rate = self.catchup_rate(self.tts.len() as u32 + 1);
        self.report_rate(rate);
        self.tts_busy = true;
        self.tts_cur = Some(item.utt);
        self.tts_playing = Some(item.clone());
        self.begin_listen_playback();
        let tok = CancellationToken::new();
        *self
            .shared
            .tts_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = tok.clone();
        let (tx, epoch) = (self.tx.clone(), self.epoch);
        tokio::spawn(async move {
            let res = voice.speak(item.text, item.lang, rate, tok).await;
            let _ = tx.send(Msg::TtsDone { epoch, res });
        });
    }

    /// 当前应使用的朗读倍速。积压档位本身已带滞回（升档 2s / 降档 5s），这里不再叠加防抖。
    fn catchup_rate(&self, depth: u32) -> f32 {
        if !self.cfg.catchup {
            return 1.0;
        }
        TtsPlanner::new(
            self.cfg.max_rate,
            self.cfg.tts_expire_s,
            self.cfg.skip_to_latest,
        )
        .plan(self.reported_level, depth)
        .rate
    }

    /// 倍速变化（含恢复 1.0）时发 `playback_backlog{rate}`，前端据此显示/撤下“朗读已加速”。
    fn report_rate(&mut self, rate: f32) {
        if (rate - self.reported_rate).abs() < 1e-3 {
            return;
        }
        self.reported_rate = rate;
        self.d
            .sink
            .playback_backlog(self.tts.len(), rate, Vec::new());
    }

    fn on_tts_done(&mut self, res: Result<(), AppError>) {
        self.tts_busy = false;
        self.end_listen_playback();
        let cur = self.tts_cur.take();
        // N-1127：被试听打断的句已放回队首，这次完成回调（无论取消返回 Ok/Err）不计“已念”、不标 skipped。
        if std::mem::take(&mut self.tts_yield_cancel) {
            self.tts_playing = None;
            self.unread_dirty = true;
            self.pump_tts();
            return;
        }
        self.tts_playing = None;
        match res {
            Ok(()) => {
                // 实际播放成功一次才 −1；行内「未念 ▶」只由这里清除。
                if let Some(utt) = cur {
                    if self.unread.played(utt) {
                        self.unread_spoken = Some(utt);
                        self.unread_dirty = true;
                        self.apply_unread_pause();
                    }
                }
            }
            Err(e) => {
                // 该句合成/播放失败（降级链用尽）：标“未朗读”（P3-v2-03-b；与发言侧 W-05 同口径）。
                if let Some(utt) = cur {
                    self.d.sink.tts_skipped(utt, "failed");
                }
                self.fb(Event::TtsErr(e));
            }
        }
        self.pump_tts();
        // 队列读空（没有接着读下一句）：积压消除，倍速恢复 1.0 并通知前端撤下“已加速”。
        if !self.tts_busy {
            self.report_rate(1.0);
        }
        self.unread_dirty = true;
    }

    /// GA-3：一句朗读开始出声。平台未进程级排除本进程输出时，暂停旁听采集并如实上报
    /// 「播报中 · 已暂停收听」（`listen_health.playback_paused`）；能排除时什么也不做。
    fn begin_listen_playback(&mut self) {
        // both 的房间腿听得到本机朗读（平台排除不了）：只暂停房间腿，系统腿按自己的采集结论走。
        if self.room.is_some() {
            let _ = self.room_echo.playback_started();
        }
        if self.echo.playback_started() {
            let c = self.health.pause_for_playback(self.d.clock.now_ms());
            self.emit_health(c);
        }
    }

    /// GA-3：一句朗读播完。最后一句结束 + `audio.cooldown_ms` 后恢复采集（连续多句不中途恢复）。
    fn end_listen_playback(&mut self) {
        let main = self.echo.playback_finished();
        let room = self.room.is_some() && self.room_echo.playback_finished();
        if !(main || room) {
            return;
        }
        self.echo_resume_token = self.echo_resume_token.wrapping_add(1);
        let token = self.echo_resume_token;
        let (tx, ms) = (self.tx.clone(), self.cfg.audio_cooldown_ms);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let _ = tx.send(Msg::PlaybackResumeDue(token));
        });
    }

    /// GA-3：冷却到期，恢复旁听采集（仍在播报则不动），并清除暂停事实。
    fn resume_listen_capture(&mut self) {
        if self.room.is_some() {
            let _ = self.room_echo.resume();
        }
        if self.echo.resume() {
            let c = self.health.resume_after_playback(self.d.clock.now_ms());
            self.emit_health(c);
        }
    }

    /// 停朗读：取消当前合成/播放并清队列；`lock` 时同时关输出闸门（一键全停，PTT 再按/OutputUnlock 才开）。
    fn stop_voice(&mut self, lock: bool) {
        if lock {
            self.skip_all_queued("paused");
        } else {
            self.tts.clear();
        }
        self.shared
            .tts_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancel();
        if lock {
            self.gate_closed = true;
            // 一键全停：状态机已把在途句作废（gen+1），但它拦不住 actor 侧的标注结果与等标注定时器。
            // 这里一并作废标注槽与等待表，否则停后仍会给已作废的句子补 speaker patch / 补发翻译。
            self.diar.clear();
            self.diar_wait.clear();
        }
        // 队列已清空/全略过：积压不再存在，倍速回到 1.0 并通知前端撤下“朗读正在加速追赶”
        // （暂停/会话结束/全停时在途句的完成回调会被 epoch 作废，不能指望它来复位，否则提示会一直挂着）。
        self.report_rate(1.0);
    }

    // ───────────── 取消 / 积压 ─────────────

    /// 作废在途识别与翻译（暂停/会话开始结束）：epoch +1、取消子任务、清句子与朗读队列。
    fn cancel_inflight(&mut self) {
        self.epoch += 1;
        self.job.cancel();
        self.job = CancellationToken::new();
        self.utts.clear();
        self.diar.clear();
        self.diar_wait.clear();
        self.pcm_for.clear();
        self.tr_inflight.clear();
        self.tr_deferred.clear();
        self.pending_merge = None;
        self.merge_gen += 1;
        // 去重状态随在途句一起作废：暂停/会话结束后迟到的房间句不得与上一段历史归并。
        self.held_room.clear();
        self.released_room.clear();
        self.recent_system.clear();
        self.last_system_voice_at_ms = None;
        self.room_hold_gen = self.room_hold_gen.wrapping_add(1);
        self.clear_spill();
        self.stop_voice(false);
        self.tts_busy = false;
        self.tts_cur = None;
        self.tts_playing = None;
        self.tts_yield_cancel = false;
    }

    fn on_tick(&mut self) {
        // 长草稿自切也要在草稿文本不变时推进（静音/停顿/停滞分支；Cicada 用定时器，我们随 500ms tick）。
        self.maybe_draft_cut(None, false);
        let now = Instant::now();
        let mut q_t = 0_u32;
        for u in self.utts.values() {
            if u.phase == UttPhase::Translating && u.dst.is_none() {
                q_t += 1;
            }
        }
        let lag_sub = sub_lag_s(now, self.utts.values());
        let q_s = u32::try_from(self.tts.len()).unwrap_or(u32::MAX) + u32::from(self.tts_busy);
        let lag_tts = self
            .tts
            .front()
            .map_or(0.0, |t| now.saturating_duration_since(t.enq).as_secs_f32());
        let inp = BacklogInput {
            q_s,
            q_t,
            lag_sub_s: lag_sub,
            lag_tts_s: lag_tts,
        };
        if let Some(level) = self.backlog.observe(self.d.clock.now_ms(), inp) {
            self.last_in = inp;
            self.fb(Event::BacklogChanged { level });
        }
        // L4 起切 `translate.backlog.fast_model`，档位回落即解除（走同一翻译句柄；切换日志由路由层写）。
        let fast = self.backlog.level() >= BacklogLevel::L4;
        if fast != self.fast_mode {
            self.fast_mode = fast;
            self.d.translator.set_fast_model(fast);
        }
        // `idle` / `silent_frames` / `too_quiet` 靠时间推进成立：定时复核。
        let c = self.health.tick(self.d.clock.now_ms());
        self.emit_health(c);
        // #153：tick 让之后才出现的非零信号（`live_signal_seen`）反映到权限/来源腿；已拒绝的不会被翻案。
        self.refresh_listen_status();
        // 自愈：VAD 瞬时失败后重建（X-05）；补译定时重试（X-08）；朗读队列过期清理（X-04）。
        self.maybe_rebuild_vad();
        // M7：云端在静音期回落本地时，靠 tick 也要触发延迟加载，不依赖下一帧才暴露缺失模型。
        if self.engines_deferred
            && !self.cloud_engaged()
            && self.want_capture
            && matches!(self.cap, CapState::Running(_))
        {
            self.begin_lazy_warm();
        }
        // M6：退出云端回到本地时按句边界 flush 曾暂停的房间腿；若云端时引擎已就绪而跳过起腿，则补起。
        if !self.cloud_engaged() && self.room_cloud_paused {
            self.room_cloud_paused = false;
            self.flush_room_on_cloud_resume();
        }
        if !self.cloud_engaged()
            && self.want_capture
            && matches!(self.cap, CapState::Running(_))
            && self.seg.is_some()
            && self.room.is_none()
            && !self.room_perm_reported
        {
            self.maybe_start_room_leg();
        }
        // 听源/设备变更等句边界：没在来帧（安静/停顿）时靠 tick 也能生效。
        self.maybe_apply_src_change();
        if self.session.is_some()
            && self.bf_retry_at.is_some_and(|t| Instant::now() >= t)
            && !self.backfilling
        {
            self.start_backfill();
        }
        self.trim_tts_queue();
        // 未念 N / 暂停原因变化：≤2Hz 合并（500ms tick 即上限）。
        self.flush_unread(false);
        for seq in self.spill.purge_expired(self.d.clock.now_ms()) {
            self.spill_store.remove(seq);
            self.mark_retryable(seq, false);
        }
    }

    /// 健康分类变化 → `listen_health`（`AppSink` 同步写 `tray_state.health` 与翻译健康）。
    fn emit_health(&mut self, c: Option<HealthChange>) {
        if let Some(c) = c {
            self.health_since_ms = c.since_ms;
            self.d.sink.listen_health(ListenHealthEvent {
                kind: c.kind,
                since_ms: c.since_ms,
                tr_fail_streak: self.tr_fail_streak,
                translate_broken: self.translate_broken,
            });
        }
    }

    /// 一句最终翻译的结果（成功 / 不再重试的失败）→ 连续失败计数；降级边界变化才补发一次 `listen_health`。
    fn note_translate_result(&mut self, ok: bool) {
        let was = self.translate_broken;
        if ok {
            self.tr_fail_streak = 0;
        } else {
            self.tr_fail_streak = self.tr_fail_streak.saturating_add(1);
        }
        self.translate_broken = self.tr_fail_streak >= TRANSLATE_BROKEN_AFTER_FINAL_FAILS;
        if self.translate_broken != was {
            let (kind, since_ms) = (self.health.current(), self.health_since_ms);
            self.d.sink.listen_health(ListenHealthEvent {
                kind,
                since_ms,
                tr_fail_streak: self.tr_fail_streak,
                translate_broken: self.translate_broken,
            });
        }
    }

    /// 新会话/会话结束：翻译健康重新起算（降级边界变化时对外发一次清零）。
    fn reset_translate_health(&mut self) {
        let was = self.translate_broken;
        self.tr_fail_streak = 0;
        self.translate_broken = false;
        if was {
            let (kind, since_ms) = (self.health.current(), self.health_since_ms);
            self.d.sink.listen_health(ListenHealthEvent {
                kind,
                since_ms,
                tr_fail_streak: 0,
                translate_broken: false,
            });
        }
    }

    fn emit_backlog(&mut self, level: BacklogLevel) {
        let prev = self.reported_level;
        if level == prev {
            return;
        }
        self.reported_level = level;
        let i = self.last_in;
        self.d.sink.backlog_level(BacklogEvent {
            level,
            prev,
            reason: backlog_reason(&i, level, prev),
            q_t: i.q_t,
            q_s: i.q_s,
            lag_sub_s: i.lag_sub_s,
            lag_tts_s: i.lag_tts_s,
        });
    }
}

async fn recv_opt<T: Clone>(
    r: &mut Option<broadcast::Receiver<T>>,
) -> Result<T, broadcast::error::RecvError> {
    match r {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

/// 测试专用：把某句的识别任务闸在入口，模拟「已受理、但还没开始识别」。
///
/// 只存在于 `cfg(test)` 构建；生产路径不引用（`run_asr` 里的调用点也在 `cfg(test)` 下）。
/// 用途见 ORD-3：构造「大 utt 先起跑」的调度，验证定稿顺序不依赖它。
#[cfg(test)]
pub(crate) mod admission {
    use std::collections::BTreeSet;
    use std::sync::{Mutex, OnceLock};
    use tokio::sync::Notify;

    #[derive(Default)]
    struct State {
        held: BTreeSet<u64>,
        started: BTreeSet<u64>,
    }

    fn state() -> &'static Mutex<State> {
        static S: OnceLock<Mutex<State>> = OnceLock::new();
        S.get_or_init(|| Mutex::new(State::default()))
    }

    fn notify() -> &'static Notify {
        static N: OnceLock<Notify> = OnceLock::new();
        N.get_or_init(Notify::new)
    }

    /// 让 `utt` 的识别任务停在入口，直到 [`release`]。
    pub(crate) fn hold(utt: u64) {
        state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .held
            .insert(utt);
    }

    /// 该句的识别任务是否已跑到入口（被闸住也算）。
    pub(crate) fn started(utt: u64) -> bool {
        state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .started
            .contains(&utt)
    }

    /// 放行被闸住的 `utt`。
    pub(crate) fn release(utt: u64) {
        state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .held
            .remove(&utt);
        notify().notify_waiters();
    }

    /// 清空闸门与已起跑记录（用例开始时调用，避免上一条用例的残留）。
    pub(crate) fn reset() {
        {
            let mut g = state()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g.held.clear();
            g.started.clear();
        }
        notify().notify_waiters();
    }

    /// 识别任务入口：登记「已起跑」，被 hold 则等放行。
    pub(crate) async fn pass(utt: u64) {
        loop {
            let n = notify().notified();
            tokio::pin!(n);
            n.as_mut().enable();
            {
                let mut g = state()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.started.insert(utt);
                if !g.held.contains(&utt) {
                    return;
                }
            }
            n.await;
        }
    }
}

#[cfg(test)]
mod helper_tests {
    use super::*;

    /// AC-03 major b：未开启标注时零等待（第一个条件即 false，不进等待分支）；
    /// 没有槽/已有标签/标注已结束都不等；只有「槽在、无标签、未结束、没等过」才让路。
    #[test]
    fn should_wait_for_diar_only_for_a_pending_unwaited_slot() {
        let mut slot = DiarSlot::default();
        assert!(
            !should_wait_for_diar(false, Some(&slot)),
            "未开启标注不得等待"
        );
        assert!(!should_wait_for_diar(true, None), "没有槽不等");
        assert!(should_wait_for_diar(true, Some(&slot)), "槽在且无标签才等");
        slot.prompt_waited = true;
        assert!(!should_wait_for_diar(true, Some(&slot)), "等过一次不再等");
        slot.prompt_waited = false;
        slot.finished = true;
        assert!(!should_wait_for_diar(true, Some(&slot)), "标注已结束不等");
        slot.finished = false;
        slot.tag = Some(SpeakerTag {
            label: "spk1".into(),
            uncertain: false,
            degraded: None,
        });
        assert!(!should_wait_for_diar(true, Some(&slot)), "标签已到不等");
    }

    /// 整次调用上限必须大于单次超时×尝试次数，否则外层会掐断路由器内部重试。
    #[test]
    fn tr_call_deadline_leaves_room_for_retries() {
        assert_eq!(
            tr_call_deadline(Duration::from_secs(8), 2),
            Duration::from_secs(26)
        );
        assert_eq!(
            tr_call_deadline(Duration::from_secs(8), 0),
            Duration::from_secs(10)
        );
    }

    #[tokio::test]
    async fn nonstream_translate_deadline_maps_to_timeout() {
        struct Hang;
        impl Translator for Hang {
            fn translate<'a>(
                &'a self,
                _: &'a TranslateRequest,
            ) -> ptt_translate::BoxFuture<'a, Result<TranslateResponse, TranslateError>>
            {
                Box::pin(std::future::pending())
            }
        }
        let req = TranslateRequest {
            id: UtteranceId(1),
            chain: ptt_core::Chain::Listen,
            src_lang: Lang::new("en"),
            dst_lang: Lang::new("zh"),
            text: "hi".into(),
            speaker: None,
            context: vec![],
            system: String::new(),
            max_tokens: 64,
            fixes: false,
        };
        let e = translate_nonstream(&Hang, &req, Duration::from_millis(20))
            .await
            .unwrap_err();
        assert_eq!(e.kind, ptt_translate::TrKind::Timeout);
        assert_eq!(e.code(), ErrorCode::TrTimeout);
    }

    #[test]
    fn lag_gap_uses_real_frame_length_not_a_fixed_100ms() {
        // 20ms 一帧（320 样本@16k）丢 5 条 = 100ms，而不是旧估算的 5×100ms = 500ms。
        assert_eq!(lag_gap_samples(5, 320), 1_600);
        // 默认假定 100ms 一帧
        assert_eq!(lag_gap_samples(3, 1_600), 4_800);
        assert_eq!(lag_gap_samples(u64::MAX, usize::MAX), usize::MAX);
    }

    #[test]
    fn listen_numcheck_detects_missing_and_extra_numbers() {
        // 数字一致：不标记。
        assert_eq!(listen_numcheck("预算 1200 元", "预算 1200 元"), None);
        // 缺一个、多一个：两条都检出（与发言链路同一套 numcheck）。
        assert_eq!(
            listen_numcheck("预算 1200 元，增长 3%", "The budget is 1500 yuan"),
            Some((2, 1))
        );
        // 译文多出原文没有的数：只报 extra。
        assert_eq!(
            listen_numcheck("请明天发报告", "Please send the report at 5 pm"),
            Some((0, 1))
        );
        // 完全一致 → None（不改写正文，只决定是否记录）。
        assert_eq!(listen_numcheck("Hello", "你好"), None);
    }

    /// 造一句只用于字幕轴口径测试的 `Utt`（其余字段取默认）。
    fn utt_for_lag(ended: Instant, dst: Option<&str>) -> Utt {
        Utt {
            phase: UttPhase::Translating,
            ended,
            leg: Leg::Main,
            started_at_ms: 0,
            ended_ms: 0,
            speaker: String::new(),
            speaker_uncertain: false,
            raw: "x".into(),
            dst: dst.map(str::to_string),
            attempts: 0,
            store_id: None,
            tr_t0: None,
            translatable_at: Instant::now(),
            tr_first_shown: false,
            same_lang: false,
            engine: None,
            seg_start_sample: 0,
            seg_end_sample: 0,
            held: false,
            start_requested: false,
            merge_count: 1,
            forced: false,
            interrupted: false,
            prompt_speaker: PromptSpeaker::Pending,
            asr_attempt: 0,
            late: false,
        }
    }

    #[test]
    fn sub_lag_ignores_finalized_utterances() {
        let now = Instant::now();
        let old_done = utt_for_lag(now - Duration::from_secs(9), Some("译文"));
        let pending = utt_for_lag(now - Duration::from_secs(2), None);
        // 已定稿 9s 的句子不再算“字幕落后”：只取还没出译文的 2s 句。
        let lag = sub_lag_s(now, [&old_done, &pending].into_iter());
        assert!((lag - 2.0).abs() < 0.05, "lag={lag}");
        assert_eq!(sub_lag_s(now, [&old_done].into_iter()), 0.0);
    }

    #[test]
    fn sub_lag_includes_asr_phase_utterances() {
        // 字幕轴是“说完 → 字幕定稿”的端到端口径：还在识别、未定稿的句子也必须计入，
        // 否则 CPU 争抢下 ASR 变慢会被漏报（N-1157）。
        let now = Instant::now();
        let mut in_asr = utt_for_lag(now - Duration::from_millis(1500), None);
        in_asr.phase = UttPhase::Asr;
        let lag = sub_lag_s(now, [&in_asr].into_iter());
        assert!((lag - 1.5).abs() < 0.05, "lag={lag}");
    }
}
