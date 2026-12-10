//! 旁听链路（app 层 actor）：系统声音采集 → 回声门控 → VAD → 识别 → 翻译 → 字幕定稿/草稿事件（±朗读）。
//!
//! 结构与分工：
//! - **决策者是 `ptt_core::step`**（旁听状态机，由 `AppState` 的 `SessionCore` 持有，会话/暂停/一键全停都经它）。
//!   本模块的 [`ListenPipeline`] 实现 [`PipelineHandle`]：接收状态机吐出的 `Action` 并落成 IO（开关采集、起识别/翻译、
//!   落库、补译、朗读），再把识别/翻译/采集结果作为 `Event` 经 [`ports::ListenFeedback`] 回灌给状态机。
//! - 各实现 crate（asr/audio/translate/diar/platform）互不依赖，经 [`ports`] 里的 trait 在 app 层汇合；
//!   真实后端（sherpa SenseVoice/Silero、翻译 router、diar）按特性/装配注入，测试用 fake（`fakes`）。
//! - 并发模型：单个 tokio 任务串行处理一个 mpsc 队列；子任务带 `epoch`，暂停/会话结束后的迟到结果丢弃。
//!
//! 回声：系统声音采集路径先过 `EchoGate::gate_samples(GatePath::System, ..)` 再进 VAD（`gate` 与发言链路共享同一实例）。
//! 旁听朗读默认不进 `EchoGate`（tap 能排除本进程时没有自环，门控反而会误静音朗读期间对方的话）；
//! 仅当采集不能排除本进程声音（SelfLoopGuard/耳机场景，actor 在 `SelfCheckDone` 时 `set_listen_self_loop`）时，
//! `voice::EngineListenVoice` 出声期间让系统声音路径进门控（X-06）。
//!
//! 同室收音（ADR-0023 / 票 A2）：听源 `room`/`both` 时采集换成 `PlatformServices.room_mic`（独立 `MicCapture` 实例，
//! 只以 `link.listen.room_mic` 的 UID 启动、绝不回落默认输入），帧是平台内已转好的 16k 单声道 `FrameSource::Mic`，
//! 经同一个 `on_frame` 进同一 Segmenter/ASR/翻译；运行中改听源/设备在句边界停旧源重建，在途句按原源完成。
//!
//! 日志与消息 `Debug` 不含识别/翻译文本。

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod actor;
pub mod diar;
pub mod draft;
mod echo_match;
pub mod engines;
#[doc(hidden)]
pub mod fakes;
pub mod glue;
pub mod health;
pub mod lang;
mod noise_gate;
pub mod ports;
mod save_guard;
pub mod signal;
mod spill;
pub mod status;
pub mod terms;
#[cfg(test)]
mod tests;
pub mod voice;

use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_core::{Action, Chain, Config, UiEvent};
use ptt_platform::{MicCapture, PermissionManager, SystemAudioCapture};
use ptt_translate::{Clock, Translator};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::composition::pipeline::PipelineHandle;
use crate::composition::SharedStore;
use crate::speak::gate::EchoGate;
use actor::{Actor, Msg};

/// `retry_system_mt`（票 19 遗留②）的同步校验结果：命令层据此给出明确的错误码，
/// 不静默；重复调用幂等（已受理/已在补译也返回 `Accepted`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetrySystemMtReply {
    Accepted,
    NotInSession,
    NoFailedSentence,
}
use ports::{
    AsrFactory, FeedbackSlot, ListenSink, ListenVoice, PeerBus, SpeakerTagger, VadFactory,
};

/// 积压观测定时器默认间隔（`BacklogTracker` 的防抖按毫秒时钟算，与间隔无关）。
pub const DEFAULT_TICK: Duration = Duration::from_millis(500);

/// actor 的外部依赖（全部经 trait 注入）。
pub struct ListenDeps {
    pub capture: Arc<dyn SystemAudioCapture>,
    /// 房间麦克风采集（同室收音，ADR-0023 / 票 A2）：听源 room/both 时替掉 `capture`；独立实例，不与发言麦共用。
    pub room_mic: Arc<dyn MicCapture>,
    /// 现在是否该给房间麦开 AEC（AC-02）：由装配层按实际输出设备判定（耳机类 = false）。
    /// 只在 `link.listen.aec=true` 时被读取；判定本身可能阻塞（枚举设备），调用点在阻塞任务里。
    pub aec_eligible: Arc<dyn Fn() -> bool + Send + Sync>,
    /// 权限事实（房间麦运行中疑似失效时回读 `Microphone` 二次确认；T-0035 无声≠未授权）。
    pub perms: Arc<dyn PermissionManager>,
    /// “系统音频录制”权限探测（#153）：采集启动时读 preflight/tap，tick 时再读 `live_signal_seen()`。
    pub system_audio_perm: Arc<dyn ptt_platform::SystemAudioPermProbe>,
    /// 回声门控（与发言链路共享同一实例，见 `Services::echo_gate`）。
    pub gate: Arc<EchoGate>,
    pub asr: Arc<dyn AsrFactory>,
    pub vad: Arc<dyn VadFactory>,
    /// 草稿（流式）识别工厂；`None` = 无草稿通道（旁听行为同接线前）。
    pub draft: Option<Arc<dyn ports::DraftFactory>>,
    pub translator: Arc<dyn Translator>,
    pub store: Arc<SharedStore>,
    pub sink: Arc<dyn ListenSink>,
    /// 云腿音频出口（ADR-0020 卡 04b）：采音单点按方案分流；未绑定 → 本地路径零变化。
    pub cloud: Arc<ports::CloudAudioSlot>,
    /// 纪要术语板（票 18）：纪要轮次产出、旁听定稿句翻译注入；与纪要运行时共享同一实例。
    pub terms: Arc<terms::TermsBoard>,
    /// 回灌槽：`AppState` 建好后 `bind`（见 [`ListenPipeline::feedback`]）。
    pub feedback: Arc<FeedbackSlot>,
    /// 旁听 → 发言侧信号通道（`Services::peer`）。
    pub peer: Arc<PeerBus>,
    /// 说话人标注（可选）。
    pub tagger: Option<Arc<dyn SpeakerTagger>>,
    /// 旁听朗读后端（可选；无则只出字幕）。
    pub voice: Option<Arc<dyn ListenVoice>>,
    /// 单调毫秒时钟（回声门控与积压防抖共用）。
    pub clock: Arc<dyn Clock>,
    pub tick: Duration,
    /// 识别落盘目录（队列满/识别失败的句子音频，N-286）；`None` = 退回内存保存。
    pub spill_dir: Option<PathBuf>,
    /// 逐句方案标注来源（票 17）：落库时读取当前方案；测试可注入可变实现构造混源会话。
    pub scheme: Arc<dyn ports::SchemeSource>,
}

/// 与 actor 任务共享、需要在调用线程上立即生效的状态（一键全停不等队列）。
pub(crate) struct Shared {
    /// 当前朗读的取消令牌；`panic_stop` 在调用线程上同步 `cancel`。
    pub(crate) tts_cancel: Mutex<CancellationToken>,
    /// 最近进入朗读流程的译文（`(utt_id, 译文)`，仅内存、会话结束清空）：`tts_replay` 补读/重播旁听句用，
    /// 含被“只读最新”略过、从未出声的句子。译文属敏感文本：不进日志。
    pub(crate) replay: Mutex<VecDeque<(u64, String)>>,
    /// 最近入库句的“actor 句 id → 库内 id”（仅内存、会话结束清空）：字幕行内编辑译文（X-13）要由字幕行 id 找回库行。
    pub(crate) store_ids: Mutex<VecDeque<(u64, i64)>>,
    /// 最近定稿句的“句 id → 原文”（仅内存）：**无记录时**字幕行内改译文没有库行可找，靠它定位翻译上下文那一轮（G07 id 映射）。
    pub(crate) raws: Mutex<VecDeque<(u64, String)>>,
    /// 仍保留落盘音频、可“重新识别”的句 id（`asr_retry` 同步判定，N-286）。
    pub(crate) retryable: Mutex<BTreeSet<u64>>,
    /// 未念快照（`listen_unread_count` 与 `subtitle_unread` 同源；actor 写、命令读）。
    pub(crate) unread: Mutex<UnreadSnapshot>,
    /// 识别队列实时深度（`AsrSpill.live` 的大小；e2e 计数，经 `sys_stats` 上报）。
    pub(crate) asr_live_depth: AtomicU32,
    /// 识别丢句累计：当前实现从不丢音频（队列满即落盘补识别），恒为 0；e2e 用它证明没丢。
    pub(crate) asr_drop_total: AtomicU64,
    /// 草稿帧因有界队列满被丢的累计（草稿可丢、定稿不丢）。
    pub(crate) draft_drop_total: Arc<AtomicU64>,
    /// 已消费的采集帧数：测试台按容量喂帧（`Rig::play`）用，不靠 `yield_now` 的运气。
    pub(crate) frames_in: AtomicU64,
    /// 识别顺序闸门（值 = `AsrSpill.live` 的最小 seq，一个事实一个家）。
    pub(crate) gate: Arc<AsrGate>,
}

/// 识别顺序闸门（ORD-3）：进入识别的先后不再由「谁先抢到锁」决定。
///
/// 闸门值只有一个来源：`AsrSpill.live` 的最小 seq。actor 在每次 `live` 变化后把新值写进来
/// （受理 → 可能下调；`live_done` → 前进到新最小值；`clear_spill` → 清空并换代）；识别任务
/// 只在 `head == 自己的 utt` 时进入识别，否则等 [`tokio::sync::Notify`]。被闸住的只是
/// 「进入识别的顺序」，真正的识别仍在 `spawn_blocking` 里跑。
pub(crate) struct AsrGate {
    state: Mutex<GateState>,
    notify: tokio::sync::Notify,
}

#[derive(Debug, Clone, Copy, Default)]
struct GateState {
    head: Option<u64>,
    epoch: u64,
}

impl AsrGate {
    fn new() -> Self {
        Self {
            state: Mutex::new(GateState::default()),
            notify: tokio::sync::Notify::new(),
        }
    }

    /// 用 `live` 的当前最小值更新闸门（actor 在每次 `live` 变化后调用）。
    pub(crate) fn set_head(&self, head: Option<u64>) {
        let changed = {
            let mut g = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = g.head != head;
            g.head = head;
            changed
        };
        if changed {
            self.notify.notify_waiters();
        }
    }

    /// epoch 失效（`clear_spill`）：闸门回到空，并**显式唤醒**等待者——它们看到 epoch 变化后退出，
    /// 否则永远等不到自己的 seq。
    pub(crate) fn reset(&self, epoch: u64) {
        {
            let mut g = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g.head = None;
            g.epoch = epoch;
        }
        self.notify.notify_waiters();
    }

    /// 等到轮到 `utt`（闸门值等于它）返回 `true`；epoch 已变返回 `false`（任务应直接退出）。
    pub(crate) async fn wait_turn(&self, utt: u64, epoch: u64) -> bool {
        loop {
            let n = self.notify.notified();
            tokio::pin!(n);
            n.as_mut().enable();
            {
                let g = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if g.epoch != epoch {
                    return false;
                }
                if g.head == Some(utt) {
                    return true;
                }
            }
            n.await;
        }
    }

    /// 当前闸门值（测试断言“回到空”用）。
    #[cfg(test)]
    pub(crate) fn head(&self) -> Option<u64> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .head
    }
}

/// 旁听识别/草稿计数（只经 `sys_stats` 在 `PTT_E2E=1` 下外发，不是线上指标）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListenStats {
    pub asr_live_depth: u32,
    pub asr_drop_total: u64,
    pub draft_drop_total: u64,
}

/// 未念缓冲快照（载荷不含文本）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnreadSnapshot {
    pub count: u32,
    pub first_utt_id: Option<u64>,
    pub first_seq: Option<u64>,
    pub pause_reasons: Vec<&'static str>,
}

/// 可编辑（`utt_edit_translation`）的最近句数上限。
pub(crate) const STORE_IDS_KEEP: usize = 200;

/// 补读缓存保留的句数上限。
pub(crate) const REPLAY_KEEP: usize = 20;

/// 旁听链路句柄：实现 [`PipelineHandle`]，由 `Services::pipeline`（经 `FanOutPipeline`）持有。
pub struct ListenPipeline {
    tx: mpsc::UnboundedSender<Msg>,
    shared: Arc<Shared>,
    feedback: Arc<FeedbackSlot>,
}

impl ListenPipeline {
    /// 启动 actor 任务（在给定的 tokio 运行时上）。
    pub fn spawn(deps: ListenDeps, rt: &tokio::runtime::Handle) -> Arc<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            tts_cancel: Mutex::new(CancellationToken::new()),
            replay: Mutex::new(VecDeque::new()),
            store_ids: Mutex::new(VecDeque::new()),
            raws: Mutex::new(VecDeque::new()),
            retryable: Mutex::new(BTreeSet::new()),
            unread: Mutex::new(UnreadSnapshot::default()),
            asr_live_depth: AtomicU32::new(0),
            asr_drop_total: AtomicU64::new(0),
            draft_drop_total: Arc::new(AtomicU64::new(0)),
            frames_in: AtomicU64::new(0),
            gate: Arc::new(AsrGate::new()),
        });
        let feedback = Arc::clone(&deps.feedback);
        let actor = Actor::new(deps, Arc::clone(&shared), tx.clone());
        rt.spawn(actor.run(rx));
        Arc::new(Self {
            tx,
            shared,
            feedback,
        })
    }

    /// 回灌槽：装配 `AppState` 后 `feedback().bind(..)`。
    pub fn feedback(&self) -> Arc<FeedbackSlot> {
        Arc::clone(&self.feedback)
    }

    /// 字幕窗是否因 `subtitle.hide_when_sharing` 被隐藏（`listen_health.sharing_hidden` 的输入）。
    pub fn set_sharing_hidden(&self, hidden: bool) {
        self.send(Msg::SharingHidden(hidden));
    }

    /// 当前未念快照（`listen_unread_count`；与 `subtitle_unread` 同源）。
    pub fn unread_snapshot(&self) -> UnreadSnapshot {
        self.shared
            .unread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 识别/草稿计数（`sys_stats` 的三个字段；只在 `PTT_E2E=1` 下被读取并外发）。
    pub fn stats(&self) -> ListenStats {
        ListenStats {
            asr_live_depth: self.shared.asr_live_depth.load(Ordering::Relaxed),
            asr_drop_total: self.shared.asr_drop_total.load(Ordering::Relaxed),
            draft_drop_total: self.shared.draft_drop_total.load(Ordering::Relaxed),
        }
    }

    /// actor 已消费的采集帧数（测试台按容量喂帧用）。
    pub fn frames_received(&self) -> u64 {
        self.shared.frames_in.load(Ordering::Relaxed)
    }

    /// 当前顺序闸门值（ORD-4 取消用例断言“回到空”）。
    #[cfg(test)]
    pub fn gate_head(&self) -> Option<u64> {
        self.shared.gate.head()
    }

    /// 字幕行内「听」已起播：该句不再算「未念」（成功起播才调用，失败保留标记）。
    pub fn mark_spoken(&self, utt_id: u64) {
        self.send(Msg::MarkSpoken { utt: utt_id });
    }

    /// `listen_replay_unread`：从最早未念句开始回放到耳机。返回是否排上了队。
    pub fn replay_unread(&self) -> bool {
        let has = self.unread_snapshot().count > 0;
        if has {
            self.send(Msg::ReplayUnread);
        }
        has
    }

    /// LE-1 / BA-6：设置独立暂停原因（各原因互不覆盖）。
    pub fn set_pause_reason(&self, reason: ptt_core::listen_unread::TtsPauseReason, on: bool) {
        self.send(Msg::PauseReason { reason, on });
    }

    /// 试听优先（N-1127 / Q98）：停当前朗读、暂存被打断句与试听期间到句，结束后续播。
    pub fn preview_paused(&self, on: bool) {
        self.send(Msg::PreviewYield(on));
    }

    /// 面板「继续听译文」：立即恢复并清掉句数暂停闸（U-30）。
    pub fn manual_resume(&self) {
        self.send(Msg::ManualResume);
    }

    fn send(&self, m: Msg) {
        // 链路已退出（运行时关闭）时静默丢弃。
        let _ = self.tx.send(m);
    }

    /// 测试专用：某句的标注槽是否还在（AC-03 去重清槽用例）。
    #[cfg(test)]
    pub(crate) async fn diar_has(&self, utt: u64) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self.tx.send(Msg::QueryDiar { utt, reply: tx }).is_err() {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// 测试专用：某句的等标注窗口是否还挂着（AC-03 重识别取消/代际用例）。
    #[cfg(test)]
    pub(crate) async fn diar_wait_has(&self, utt: u64) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self.tx.send(Msg::QueryDiarWait { utt, reply: tx }).is_err() {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// 测试专用：某句当前等标注窗口的代际（AC-03 旧定时器作废用例）。
    #[cfg(test)]
    pub(crate) async fn diar_wait_attempt(&self, utt: u64) -> Option<u64> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .tx
            .send(Msg::QueryDiarWaitAttempt { utt, reply: tx })
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// 测试专用：按指定代际投递一次等标注到期（不经真实定时器，AC-03 用例）。
    #[cfg(test)]
    pub(crate) fn fire_diar_wait(&self, utt: u64, attempt: u64) {
        self.send(Msg::FireDiarWait { utt, attempt });
    }

    /// 测试专用：某句的标注槽是否已产出标签（AC-03 重识别快照用例）。
    #[cfg(test)]
    pub(crate) async fn diar_tagged(&self, utt: u64) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self.tx.send(Msg::QueryDiarTag { utt, reply: tx }).is_err() {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// 测试专用：某句的翻译是否已在途（#129 空原文用例）。
    #[cfg(test)]
    pub(crate) async fn tr_inflight_has(&self, utt: u64) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .tx
            .send(Msg::QueryTrInflight { utt, reply: tx })
            .is_err()
        {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// 测试专用：某句是否在翻译暂缓队列（#128 快照用例）。
    #[cfg(test)]
    pub(crate) async fn tr_deferred_has(&self, utt: u64) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .tx
            .send(Msg::QueryTrDeferred { utt, reply: tx })
            .is_err()
        {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// 测试专用：模拟“句被取消/摘除”（不经 UI，只走 actor 的终态清理）。
    #[cfg(test)]
    pub(crate) fn cancel_utt_for_test(&self, utt: u64) {
        self.send(Msg::CancelUtt { utt });
    }

    /// 测试专用：给某句补一份保留音频并立即重新识别（模拟 N-286 重新识别）。
    #[cfg(test)]
    pub(crate) fn retry_for_test(&self, utt: u64, pcm: Vec<f32>) {
        self.send(Msg::RetryForTest { utt, pcm });
    }

    /// 测试专用：取消并立即重新识别（同一个 actor 消息，避免定时器插到两者之间）。
    #[cfg(test)]
    pub(crate) fn cancel_and_retry_for_test(&self, utt: u64, pcm: Vec<f32>) {
        self.send(Msg::CancelRetryForTest { utt, pcm });
    }

    /// 测试专用：直接调用 `spawn_translate_now`（验证发起路径不变量）。
    #[cfg(test)]
    pub(crate) fn translate_now_for_test(&self, utt: u64) {
        self.send(Msg::TranslateNowForTest { utt });
    }
}

impl ports::ListenReplay for ListenPipeline {
    fn mark_spoken(&self, utt_id: u64) {
        ListenPipeline::mark_spoken(self, utt_id);
    }

    fn replay_latest(&self) -> bool {
        let last = self
            .shared
            .replay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .back()
            .map(|(id, _)| *id);
        last.is_some_and(|id| self.replay(id))
    }

    fn replay(&self, utt_id: u64) -> bool {
        let text = self
            .shared
            .replay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(id, _)| *id == utt_id)
            .map(|(_, t)| t.clone());
        match text {
            Some(text) => {
                self.send(Msg::Replay { utt: utt_id, text });
                true
            }
            None => false,
        }
    }

    fn store_id_of(&self, utt_id: u64) -> Option<i64> {
        self.shared
            .store_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(u, _)| *u == utt_id)
            .map(|(_, id)| *id)
    }

    fn raw_of(&self, utt_id: u64) -> Option<String> {
        self.shared
            .raws
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(u, _)| *u == utt_id)
            .map(|(_, r)| r.clone())
    }

    fn retry_asr(&self, utt_id: u64) -> bool {
        let has = self
            .shared
            .retryable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&utt_id);
        if has {
            self.send(Msg::RetryAsr(utt_id));
        }
        has
    }

    /// 系统翻译不可用横幅的「重试」（票 19 遗留②）：`utt=None` = 重试当前队列里所有失败句。
    /// 幂等：已在补译队列/正在补译时直接受理并触发；不在会话/没有失败句时返回明确状态。
    /// 句级错误（语言包缺失/不支持）已按 P2-8 摘出队列，用户装好语言包后可按句 id 重新入队。
    fn retry_system_mt(&self, utt: Option<u64>) -> ptt_platform::BoxFuture<RetrySystemMtReply> {
        // 只把发送端移进 future（不借 self），返回 `'static` future，符合 ports 的 BoxFuture 别名。
        let pipe = self.tx.clone();
        Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            if pipe.send(Msg::RetrySystemMt { utt, reply: tx }).is_err() {
                return RetrySystemMtReply::NotInSession;
            }
            rx.await.unwrap_or(RetrySystemMtReply::NotInSession)
        })
    }

    fn unread_snapshot(&self) -> UnreadSnapshot {
        ListenPipeline::unread_snapshot(self)
    }

    fn replay_unread(&self) -> bool {
        ListenPipeline::replay_unread(self)
    }

    fn set_pause_reason(&self, reason: ptt_core::listen_unread::TtsPauseReason, on: bool) {
        ListenPipeline::set_pause_reason(self, reason, on);
    }

    fn preview_paused(&self, on: bool) {
        ListenPipeline::preview_paused(self, on);
    }

    fn manual_resume(&self) {
        ListenPipeline::manual_resume(self);
    }

    fn edit_translation(&self, utt_id: u64, raw: &str, text: &str) {
        // 补读缓存里若还有这句，补读改读编辑后的译文；翻译上下文由 actor 自己改（`history` 归它所有）。
        if let Some(e) = self
            .shared
            .replay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
            .find(|(id, _)| *id == utt_id)
        {
            e.1 = text.to_string();
        }
        self.send(Msg::EditContext {
            raw: raw.to_string(),
            text: text.to_string(),
        });
    }
}

impl PipelineHandle for ListenPipeline {
    fn run_actions(&self, chain: Chain, actions: &[Action]) {
        if chain == Chain::Listen {
            self.send(Msg::Actions(actions.to_vec()));
        }
    }

    fn system_audio_perm_changed(&self, granted: bool) {
        self.send(Msg::SystemAudioPermChanged { granted });
    }

    fn panic_stop(&self) {
        // 立即停朗读（不等 actor 排到这条消息）；队列清理与闸门由消息完成。
        self.shared
            .tts_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancel();
        self.send(Msg::Panic);
    }

    fn session_started(&self, session_id: u64) {
        self.send(Msg::SessionStarted(session_id));
    }

    fn session_ended(&self, _session_id: u64) {
        self.send(Msg::SessionEnded);
    }

    fn live_started(&self) {
        self.send(Msg::LiveStarted);
    }

    fn run_ui(&self, events: &[(Chain, UiEvent)]) {
        if !events.is_empty() {
            self.send(Msg::Ui(events.to_vec()));
        }
    }

    fn configure(&self, cfg: &Config) {
        self.send(Msg::Config(Box::new(cfg.clone())));
    }
}
