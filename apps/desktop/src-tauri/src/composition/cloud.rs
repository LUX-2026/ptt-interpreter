//! 云端腿装配（ADR-0020 卡 04b）：把 `ptt_link::runtime::CloudRuntime` 接成旁听方向的
//! `ptt_core::interpreter::Interpreter`，完成四环：
//!
//! 1. **入口**：`link.listen.scheme` + `run.enabled`（经 [`CloudLifecycle`] 的 `configure`）→
//!    `CloudRuntime::{start,stop}`；
//! 2. **装配点**：本模块建 [`CloudLeg`]（sync 端口 + 音频槽）、专用驱动任务（单调 `now_ms` 的 tick）、
//!    `EventSink` → 端口扇出 + IPC + 译音播放；
//! 3. **实现**：16k `feed_audio`（旁听 actor 在采音单点分流）、字幕经既有 `ListenSink` 带
//!    `scheme/origin/stable_len`、`voice_frame` → 耳机 sink（250ms 抖动缓冲）、`link_state`/`degraded` → IPC；
//!    `fallback_local` 由本装配注入（内核不硬编码）。
//! 4. **断言**：`tests/e2e_wiring_link.rs` 用真实 `compose()` + 假 `Connector`（只换传输，不 mock 端口）。
//!
//! 控制面 async、端口 sync：驱动任务独占 `CloudRuntime`（`&mut self`），端口方法只发命令 + 读快照；
//! 不在 async 上下文里嵌套 runtime，也不静默 no-op。
//!
//! 日志红线：本模块不打印识别/翻译文本、音频样本或凭据。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use crate::speak::CloudVoiceGate;
use ptt_core::interpreter::{
    DegradedEvent, DegradedReason, Direction, Interpreter, InterpreterEvent, LinkError, LinkMode,
    LinkPhase, LinkState, Provider, Scheme, VoiceFrame,
};
use ptt_core::{Chain, Config};
use ptt_link::assembler::{IdentityNormalizer, TextNormalizer};
use ptt_link::auth::{AdcTokenProvider, ApiKeyProvider, TokenProvider};
use ptt_link::doubao::{self, DoubaoConfig, DoubaoMode};
use ptt_link::error::LinkFailure;
use ptt_link::glossary::{Glossary, GlossaryEntry};
use ptt_link::protocol::{ConfigError, GeminiMode, LiveConfig};
use ptt_link::runtime::{CloudRuntime, Connector, EventSink, UsageSnapshot};
use ptt_link::session::{BoxFuture, Transport};
use ptt_link::ws::{self, WsCredential};
use ptt_store::{
    ChainKind, GlossaryDirection, NewCloudUsage, NewUtterance, SourceTag, Stage, Store,
    UtteranceScheme,
};
use ptt_translate::Clock;
use tokio::sync::Notify;

use crate::ipc::{AppState, ChainTag};
use crate::ipc_events as ev;
use crate::listen::glue::OutSend;
use crate::listen::ports::{
    BacklogEvent, CloudAudioSink, DraftStage, LangHintEvent, ListenHealthEvent, ListenSink,
    PatchField, PatchStatus, Secret, SubtitleDraft, SubtitleExtras, SubtitleFinal, SubtitlePatch,
    UnreadEvent,
};
use crate::speak::audio::StreamResampler;
use crate::speak::gate::EchoGate;
use crate::speak::ports::VirtualMicSink;

/// 驱动任务节拍（毫秒）。
const DRIVE_TICK_MS: u64 = 20;
/// 译音抖动缓冲（毫秒）：研究记录 §8 的 200–300ms，取中值。
const JITTER_LEAD_MS: u64 = 250;
/// 译音写入块（毫秒）。
const VOICE_BLOCK_MS: u64 = 20;
/// 票 16：同一失败指纹的告警日志退避窗口。失败后**每次**配置分发仍会重试建腿，
/// 这里只压日志，避免用户反复保存 / 配置分发频繁时刷屏；指纹变化或窗口过期立刻再报。
const REBUILD_FAILURE_LOG_BACKOFF: Duration = Duration::from_secs(60);
/// 热切换：旧腿「停稳确认」的最长等待。超时即按事件隔离兜底（`superseded` 门控丢弃旧腿
/// 迟到事件），不让配置保存被一条卡住的网络写无限拖住。
const STOP_ACK_TIMEOUT: Duration = Duration::from_millis(1_500);
/// 云端命令队列上限（64 × 20ms ≈ 1.28s）：音频本就可丢（评审 05 P2-7），队满时丢最旧的
/// 音频命令；控制命令（Start/Stop/Tick/停稳确认）保留，不能被音频积压挤掉。
const CMD_QUEUE_CAP: usize = 64;

/// 采音归属三态（P1-1）：云端接管 / 已回本地 / 挂起（`fallback_local=false` 降级后）。
/// 挂起时旁听 actor 既不喂云腿也不跑本地识别，避免「静默换源」。
const LEG_LOCAL: u8 = 0;
const LEG_CLOUD: u8 = 1;
const LEG_SUSPENDED: u8 = 2;

/// 测试注入点：为某方向新建一个 `Connector`。生产不走这里（见 [`production_connector`]）。
pub type ConnectorMaker = Arc<dyn Fn(Direction) -> Box<dyn Connector> + Send + Sync>;

/// 云端腿句柄：sync 端口 + 音频槽。`Interpreter` 实现只发命令/读快照，async 控制面在驱动任务里。
pub struct CloudLeg {
    direction: Direction,
    /// 本腿的供应商（`link.cloud.provider`）：决定首次告知键、`mark_pending` 与落库标注。
    provider: Provider,
    shared: Arc<CloudShared>,
    tx: Arc<CmdChannel>,
    alive: Arc<AtomicBool>,
}

/// 驱动任务命令。
enum Cmd {
    Start,
    Stop,
    /// 停腿并在驱动任务收尾后解除字幕/日志出口（热切换替换旧腿用；打断「腿自引用」）。
    /// 带着停稳确认：驱动任务在 `runtime.stop()` 返回、出口解除后才回执。
    StopAndUnbind(Sender<()>),
    Audio(Vec<i16>),
    Tick(u64),
}

/// 有界命令队列（评审 05 P2-7）：驱动任务卡在网络写时，音频命令不得无界堆积。
/// 队满丢最旧的 **音频** 命令（音频可丢是既有设计）；控制命令永不被音频挤掉，
/// 只有极端情况下队列全是控制命令时才退化为丢队首。
struct CmdChannel {
    queue: Mutex<VecDeque<Cmd>>,
    notify: Notify,
    closed: AtomicBool,
}

impl CmdChannel {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            notify: Notify::new(),
            closed: AtomicBool::new(false),
        })
    }

    /// 入队；腿已关闭/驱动任务已退出时返回 false。
    fn send(&self, cmd: Cmd) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        {
            let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            if q.len() >= CMD_QUEUE_CAP {
                if let Some(oldest_audio) = q.iter().position(|c| matches!(c, Cmd::Audio(_))) {
                    q.remove(oldest_audio);
                } else {
                    q.pop_front();
                }
            }
            q.push_back(cmd);
        }
        self.notify.notify_one();
        true
    }

    fn pop(&self) -> Option<Cmd> {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    async fn recv(&self) -> Option<Cmd> {
        loop {
            // 先挂通知再查队列，避免「查空 → 入队通知 → 再 await」丢唤醒。
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(cmd) = self.pop() {
                return Some(cmd);
            }
            if self.closed.load(Ordering::SeqCst) {
                return None;
            }
            notified.await;
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UttDecision {
    Hold,
    Release,
    Discard,
}

struct GateState {
    confirm: bool,
    capture: bool,
    voice: bool,
    /// 全局代际：整轮丢弃/重置（静音、全停、取消、腿停止/降级）时 +1，
    /// 使之前已入队的帧与按句决策自然失效，防止重连后 `utt_id` 从头计数引发串号。
    epoch: u64,
    /// 按 `utt_id` 记录本轮内已明确做出的放行/丢弃决定（早于或晚于帧到达都有效）。
    decisions: HashMap<u64, UttDecision>,
    /// 无参 `release()` 的兜底计数（确认前若句尚未入队，不丢失本次放行）。
    unclaimed_releases: usize,
}

struct VoicePacket {
    epoch: u64,
    frame: VoiceFrame,
}

/// 云端发言译音的暂存闸（15b/票 79 + M10）：服务端送来的译音按 `utt_id` 隔离暂存，
/// `speak.confirm` 生效时仅放行被用户确认的句（`release_utt`），丢弃仅作用于目标句（`discard_utt`），
/// 不会因后一句到达或空闲节拍误清前一句的缓冲与放行决定。
/// 也把「发言忙」暴露给直通控制器，保证原声与译音不会同时写虚拟麦。
pub struct SpeakGate {
    /// `speak.confirm` 生效（且 `speak.trigger != live`）：为真时帧先暂存。
    confirm: AtomicBool,
    state: Mutex<GateState>,
    /// 直通控制器读的合并忙标志：`capture || voice`。
    busy: Arc<AtomicBool>,
}

impl SpeakGate {
    fn new(confirm: bool) -> Self {
        Self {
            confirm: AtomicBool::new(confirm),
            state: Mutex::new(GateState {
                confirm,
                capture: false,
                voice: false,
                epoch: 0,
                decisions: HashMap::new(),
                unclaimed_releases: 0,
            }),
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    fn refresh_busy_locked(&self, st: &GateState) {
        self.busy.store(st.capture || st.voice, Ordering::SeqCst);
    }

    pub fn confirm_on(&self) -> bool {
        self.confirm.load(Ordering::SeqCst)
    }

    fn set_confirm(&self, on: bool) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if st.confirm != on {
            st.confirm = on;
            self.confirm.store(on, Ordering::SeqCst);
        }
    }

    fn epoch(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .epoch
    }

    fn set_voice(&self, on: bool) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if st.voice != on {
            st.voice = on;
            self.refresh_busy_locked(&st);
        }
    }

    /// 同步单条缓冲句的最新决定；若当前仍为 `Hold` 且有未领用的无参 `release()`，在此按 FIFO 领用。
    fn sync_entry_decision(
        &self,
        utt_id: Option<u64>,
        current: UttDecision,
    ) -> (UttDecision, bool) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let confirm = st.confirm;
        let decision = match utt_id.and_then(|id| st.decisions.get(&id).copied()) {
            Some(UttDecision::Discard) => UttDecision::Discard,
            Some(UttDecision::Release) => UttDecision::Release,
            Some(UttDecision::Hold) | None => {
                if current == UttDecision::Release || !confirm {
                    UttDecision::Release
                } else if st.unclaimed_releases > 0 {
                    st.unclaimed_releases -= 1;
                    if let Some(id) = utt_id {
                        st.decisions.insert(id, UttDecision::Release);
                    }
                    UttDecision::Release
                } else {
                    UttDecision::Hold
                }
            }
        };
        (decision, confirm)
    }

    fn finish_utt(&self, utt_id: Option<u64>, voice_remaining: bool) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(id) = utt_id {
            st.decisions.remove(&id);
        }
        st.voice = voice_remaining;
        self.refresh_busy_locked(&st);
    }

    fn prune_discarded_utt(&self, utt_id: Option<u64>, ended: bool, voice_remaining: bool) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if ended {
            if let Some(id) = utt_id {
                st.decisions.remove(&id);
            }
        }
        st.voice = voice_remaining;
        self.refresh_busy_locked(&st);
    }

    fn trim_old_decisions(decisions: &mut HashMap<u64, UttDecision>, current_utt: u64) {
        if decisions.len() > 64 {
            let cutoff = current_utt.saturating_sub(32);
            decisions.retain(|id, _| *id >= cutoff);
        }
    }

    /// 腿停止/降级：递增代际丢掉已暂存内容并解除忙，避免下一次开口被旧句卡住。
    fn reset(&self) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.epoch = st.epoch.wrapping_add(1);
        st.decisions.clear();
        st.unclaimed_releases = 0;
        st.voice = false;
        st.capture = false;
        self.refresh_busy_locked(&st);
    }
}

impl super::super::speak::CloudVoiceGate for SpeakGate {
    fn release(&self) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.unclaimed_releases = st.unclaimed_releases.saturating_add(1);
    }

    fn release_utt(&self, utt_id: u64) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        Self::trim_old_decisions(&mut st.decisions, utt_id);
        st.decisions.insert(utt_id, UttDecision::Release);
    }

    fn discard(&self) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.epoch = st.epoch.wrapping_add(1);
        st.decisions.clear();
        st.unclaimed_releases = 0;
        st.voice = false;
        self.refresh_busy_locked(&st);
    }

    fn discard_utt(&self, utt_id: u64) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        Self::trim_old_decisions(&mut st.decisions, utt_id);
        st.decisions.insert(utt_id, UttDecision::Discard);
    }

    fn active(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .voice
    }

    fn set_capture(&self, on: bool) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.capture = on;
        self.refresh_busy_locked(&st);
    }
}

/// 端口与事件出口共享的快照/扇出。
struct CloudShared {
    direction: Direction,
    /// 本腿创建时的不可变供应商与模式快照（M8：不随运行时降级切回本地而丢失）。
    cloud_profile: (Provider, LinkMode),
    state: Mutex<LinkState>,
    subscribers: Mutex<Vec<Sender<InterpreterEvent>>>,
    /// 采音归属三态（云端 / 本地 / 挂起）；`LEG_CLOUD` 时旁听 actor 跳过本地 VAD/ASR/MT。
    mode: AtomicU8,
    /// `link.cloud.fallback_local`：降级时是否回本地（装配注入，内核不硬编码）。
    fallback_local: AtomicBool,
    /// `link.cloud.consent.gemini`：首次告知是否已确认（fail-closed，未确认不建连、不发音频）。
    consent_ok: AtomicBool,
    /// 本次运行内第几次 `start`（0 起）：内核每次 start 重建装配器、`utt_id` 从头计数，
    /// 记录去重键带上它，避免重开后同号句被误判为重复。
    epoch: AtomicU64,
    /// 晚绑定的 IPC/字幕出口（`AppState` 晚于旁听 actor 创建）。
    out: RwLock<Option<CloudOut>>,
    /// 旁听译音开关（`listen.voice`，运行中可切）：关 = 不出声，字幕照常。
    voice_enabled: AtomicBool,
    /// 一键全停后的译音闸：只静音译音，不停连接。
    voice_muted: AtomicBool,
    /// 发言让路（票 12）：按住说话/确认等待期间云译音不出声，与本地听译文的 `PauseListenTts`
    /// 同一语义；只作用于旁听腿（发言腿不响应）。
    tts_yield: AtomicBool,
    /// 一键全停后的字幕闸（2026-11-29 裁定）：全停停采集与识别、在途句作废，服务端晚到的
    /// draft/final/patch 一律丢弃；解锁（`OutputUnlocked`）后新句照常。
    subtitle_locked: AtomicBool,
    /// 回声门控 + 与旁听采集同源的毫秒时钟（播放期间登记 `listen_playback`，采音置零防自环）。
    gate: Arc<EchoGate>,
    clock: Arc<dyn Clock>,
    /// 发言方向的译音暂存闸（票 79）；旁听方向为 `None`。
    speak_gate: Option<Arc<SpeakGate>>,
    /// 译音写设备是否处于失败轮（票 06 `E_LINK_AUDIO`）：同一轮只报一次，恢复后清零。
    audio_fault: AtomicBool,
    /// 本段连接在 `cloud_usage` 里的行 id（票 07）：建连时建行，句末/断连刷累计值。
    usage_row: Mutex<Option<i64>>,
    /// 票 16：新配置热重建失败、本腿（旧腿）仍在服务时的失败码。单独存，不写进 `state`
    /// （内核下一次 `set_phase` 会整条覆盖 `state`）；只在对外快照/事件里叠加。
    rebuild_error: Mutex<Option<LinkError>>,
    /// 热切换（评审 01b P1）：本腿已被槽替换（或停稳超时）。之后本腿的一切事件丢弃，
    /// 避免旧腿迟到 `link_state` / `cancel` / `final` 与新腿 `utt_id` 串号。
    superseded: AtomicBool,
}

/// 云端腿的事件出口（晚绑定）：字幕走既有 `ListenSink`，状态走既有 IPC 通道。
struct CloudOut {
    state: AppState,
    send: OutSend,
    app_sink: Arc<dyn ListenSink>,
}

impl CloudShared {
    /// 对外快照：内核原始状态 + 票 16 的「新配置没建成」原因（旧腿服务期间持续可见）。
    fn link_state(&self) -> LinkState {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        self.overlay_rebuild_error_state(&mut st);
        st
    }

    /// 方案切换（降级回本地）按 `spec/ipc/19` 让该链路过期事件失效：`gen +1`。
    /// 快照在 `AppState` 晚绑定后才有；未绑定时是 no-op（不改端口事件）。
    fn bump_gen(&self) {
        let out = self.out.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(o) = out.as_ref() {
            o.state.bump_gen(chain_of(self.direction));
        }
    }

    /// 云端用量写入端（票 17 的表，票 07 补真实计数）：每次**建连成功**建一行（次数=真实建连次数），
    /// 句末与断连时由内核回调把累计的 `audio_ms`/token 刷进同一行（[`Self::record_usage`]）。
    fn record_cloud_call(&self, provider: Option<&'static str>, mode: Option<&'static str>) {
        let out = self.out.read().unwrap_or_else(PoisonError::into_inner);
        let Some(o) = out.as_ref() else {
            return;
        };
        let svc = o.state.services();
        let sid = svc.session_marker.load(Ordering::Relaxed);
        let session_id = (sid != 0).then(|| i64::try_from(sid).unwrap_or(0));
        let ts = wall_ms();
        let row = {
            let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
            store.add_cloud_usage(NewCloudUsage {
                session_id,
                ts,
                provider: provider.unwrap_or("gemini").to_owned(),
                mode: mode.map(str::to_owned),
                audio_ms: 0,
                in_tokens: 0,
                out_tokens: 0,
            })
        };
        match row {
            Ok(id) => {
                *self
                    .usage_row
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(id);
            }
            Err(_) => {
                tracing::warn!(target: "ptt::link", "cloud usage row dropped");
            }
        }
    }

    /// 刷新本段连接的用量行（票 07）：句末与断连各一次，覆盖为内核给的累计快照。
    /// 未建行（未绑定出口/本段没进过 `live`）时静默忽略；数值来自真实测量，不估算。
    fn record_usage(&self, usage: UsageSnapshot) {
        let row = *self
            .usage_row
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(id) = row else {
            return;
        };
        let out = self.out.read().unwrap_or_else(PoisonError::into_inner);
        let Some(o) = out.as_ref() else {
            return;
        };
        let svc = o.state.services();
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        let clamp = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
        if store
            .update_cloud_usage(
                id,
                clamp(usage.audio_ms),
                clamp(usage.in_tokens),
                clamp(usage.out_tokens),
            )
            .is_err()
        {
            tracing::warn!(target: "ptt::link", "cloud usage refresh dropped");
        }
    }

    fn publish_port(&self, event: InterpreterEvent) {
        let mut subs = self
            .subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        subs.retain(|s| s.send(event.clone()).is_ok());
    }

    /// 票 16：本腿仍在服务时，把「新配置没建成」的失败码叠加到对外快照。
    /// 旧腿自己降级/停止时以它自己的 `error` 为准（不叠加、不掩盖真实断因）。
    fn overlay_rebuild_error_state(&self, st: &mut LinkState) {
        if !matches!(
            st.phase,
            LinkPhase::Connecting | LinkPhase::Live | LinkPhase::Reconnecting
        ) {
            return;
        }
        if let Some(code) = *self
            .rebuild_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            st.error = Some(code);
        }
    }

    fn overlay_rebuild_error(&self, event: InterpreterEvent) -> InterpreterEvent {
        match event {
            InterpreterEvent::LinkState(mut st) => {
                self.overlay_rebuild_error_state(&mut st);
                InterpreterEvent::LinkState(st)
            }
            other => other,
        }
    }

    /// 菜单栏/托盘状态同步（06）：`run.enabled` 之外的「云端同传不可用」事实。
    /// 只在晚绑定后生效；变化时触发一次 `tray_state`/图标重建。不改配置、不落库。
    fn set_cloud_degraded(&self, broken: bool) {
        let out = self.out.read().unwrap_or_else(PoisonError::into_inner);
        let Some(o) = out.as_ref() else {
            return;
        };
        let svc = o.state.services();
        // 按方向分槽：旁听恢复不得清掉发言仍在降级的标记（票 06）。
        let prev = svc.cloud_degraded.any();
        svc.cloud_degraded.store(self.direction, broken);
        if prev != svc.cloud_degraded.any() {
            svc.quick.notify_changed();
        }
    }

    /// 译音写入设备失败（票 06，`E_LINK_AUDIO`）：**不换源、不改相位**，云腿保持 `live`，
    /// 只发一次降级提示（`to="cloud"`）；同一轮连续失败不重复发。
    fn note_audio_fault(&self) {
        if self.audio_fault.swap(true, Ordering::SeqCst) {
            return;
        }
        let reason = match self.direction {
            Direction::Listen => DegradedReason::Device,
            Direction::Speak => DegradedReason::Vmic,
        };
        let ev = InterpreterEvent::Degraded(DegradedEvent {
            direction: self.direction,
            code: LinkError::Audio,
            from: Scheme::Cloud,
            to: Scheme::Cloud,
            reason: Some(reason),
            attempt: None,
        });
        self.publish_port(ev.clone());
        self.dispatch_out(&ev);
    }

    /// 写设备恢复：补一条当前 `link_state{cloud,live}`，让对应方向的降级条收起（spec/ipc/19）。
    fn note_audio_ok(&self) {
        if !self.audio_fault.swap(false, Ordering::SeqCst) {
            return;
        }
        // 评审 01c P2-2：必须走对外快照（叠加 rebuild_error），否则这条 `error=null` 的
        // `link_state` 会把票 16 的「新配置没建成，仍用旧链路」横幅清掉。
        let snapshot = self.link_state();
        if snapshot.scheme == Scheme::Cloud && snapshot.phase == LinkPhase::Live {
            let ev = InterpreterEvent::LinkState(snapshot);
            self.publish_port(ev.clone());
            self.dispatch_out(&ev);
        }
    }

    fn leg_active(&self) -> bool {
        self.mode.load(Ordering::SeqCst) == LEG_CLOUD
    }

    /// 把端口事件落到 IPC / 字幕。
    fn dispatch_out(&self, event: &InterpreterEvent) {
        let out = self
            .out
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|o| OutHandle {
                state: o.state.clone(),
                send: Arc::clone(&o.send),
                app_sink: Arc::clone(&o.app_sink),
            });
        let Some(out) = out else {
            return;
        };
        // 2026-11-29 裁定（票 11）：全停停采集与识别、在途句作废——服务端晚到的云字幕
        // 一律不上屏也不落库（`app_sink` 下游就是 `CloudPersistSink`）；连接与状态事件照常，不是停腿。
        if self.subtitle_locked.load(Ordering::SeqCst)
            && matches!(
                event,
                InterpreterEvent::SubtitleDraft(_)
                    | InterpreterEvent::SubtitleFinal(_)
                    | InterpreterEvent::SubtitlePatch(_)
            )
        {
            return;
        }
        match event {
            InterpreterEvent::SubtitleDraft(d) => out.app_sink.subtitle_draft(port_draft(d)),
            InterpreterEvent::SubtitleFinal(f) => out.app_sink.subtitle_final(port_final(f)),
            InterpreterEvent::SubtitlePatch(p) => out.app_sink.subtitle_patch(port_patch(p)),
            InterpreterEvent::LinkState(s) => {
                let o = out
                    .state
                    .ui_out(chain_of(s.direction), |env| ev::link_state_event(env, s));
                (out.send)(&o);
            }
            InterpreterEvent::Degraded(d) => {
                let o = out
                    .state
                    .ui_out(chain_of(d.direction), |env| ev::degraded_event(env, d));
                (out.send)(&o);
            }
            // fix-04：断线后自动重建成功 → 字幕窗「已重启，本场继续」轻提示（非模态）。
            InterpreterEvent::LinkRecovered(r) => {
                let o = out.state.ui_out(chain_of(r.direction), |env| {
                    ev::link_recovered_event(env, r)
                });
                (out.send)(&o);
            }
            // 译音由播放线程消费（见 `CloudSink`），不经 `CloudOut`。
            InterpreterEvent::VoiceFrame(_) => {}
        }
    }
}

#[derive(Clone)]
struct OutHandle {
    state: AppState,
    send: OutSend,
    app_sink: Arc<dyn ListenSink>,
}

/// `degraded.to` 的装配层真值：音频失败不换源；其余按 `link.cloud.fallback_local`。
fn degraded_to(code: LinkError, fallback_local: bool) -> Scheme {
    match code {
        LinkError::Audio => Scheme::Cloud,
        _ if fallback_local => Scheme::Local,
        _ => Scheme::Cloud,
    }
}

fn chain_of(direction: Direction) -> Chain {
    match direction {
        Direction::Listen => Chain::Listen,
        Direction::Speak => Chain::Speak,
    }
}

fn chain_kind(direction: Direction) -> ChainKind {
    match direction {
        Direction::Listen => ChainKind::Listen,
        Direction::Speak => ChainKind::Speak,
    }
}

fn port_draft(d: &ptt_core::interpreter::SubtitleDraftEvent) -> SubtitleDraft {
    SubtitleDraft {
        utt_id: d.utt_id,
        speaker: d.speaker.clone(),
        speaker_uncertain: d.speaker_uncertain,
        raw: d.raw.as_ref().map(|t| Secret(t.as_str().to_owned())),
        translated: d.translated.as_ref().map(|t| Secret(t.as_str().to_owned())),
        stage: match d.stage {
            ptt_core::interpreter::SubtitleStage::Draft => DraftStage::Draft,
            ptt_core::interpreter::SubtitleStage::Stable => DraftStage::Stable,
            ptt_core::interpreter::SubtitleStage::Cancel => DraftStage::Cancel,
        },
        ext: SubtitleExtras {
            scheme: Some(d.scheme),
            origin: d.origin,
            stable_len: d.stable_len,
            heard: d.heard.clone(),
            person: d.person.clone(),
        },
    }
}

fn port_final(f: &ptt_core::interpreter::SubtitleFinalEvent) -> SubtitleFinal {
    SubtitleFinal {
        utt_id: f.utt_id,
        speaker: f.speaker.clone(),
        speaker_uncertain: f.speaker_uncertain,
        raw: Secret(f.raw.as_str().to_owned()),
        translated: f.translated.as_ref().map(|t| Secret(t.as_str().to_owned())),
        same_lang: f.same_lang,
        engine: f.engine.clone(),
        ended_ago_ms: f.ended_ago_ms,
        interrupted: f.interrupted,
        // 云端腿没有落盘补识别，不存在 late 定稿。
        late: false,
        // 云端腿没有本地定稿释放位，不存在 1.5s 逃生口。
        translation_pending: false,
        ext: SubtitleExtras {
            scheme: Some(f.scheme),
            origin: f.origin,
            stable_len: f.stable_len,
            heard: f.heard.clone(),
            person: f.person.clone(),
        },
    }
}

fn port_patch(p: &ptt_core::interpreter::SubtitlePatchEvent) -> SubtitlePatch {
    SubtitlePatch {
        utt_id: p.utt_id,
        field: match p.field {
            ptt_core::interpreter::PatchField::Raw => PatchField::Raw,
            ptt_core::interpreter::PatchField::Translated => PatchField::Translated,
        },
        text: Secret(p.text.as_str().to_owned()),
        // 端口字段缺省 = done；只有逃生口失败终态是 failed。云端腿没有本地定稿释放位，
        // 但端口事件可能来自本地腿的转发，必须按 status 还原，不能把空文本当成功。
        status: match p.status {
            None | Some(ptt_core::interpreter::PatchStatus::Done) => PatchStatus::Done,
            Some(ptt_core::interpreter::PatchStatus::Failed) => PatchStatus::Failed,
        },
        // 云端腿不产出说话人补丁。
        speaker_uncertain: None,
        ext: SubtitleExtras {
            scheme: Some(p.scheme),
            origin: p.origin,
            ..SubtitleExtras::default()
        },
    }
}

/// `EventSink` 适配器：更新快照 → 端口扇出 → IPC/字幕/译音；按 `fallback_local` 在降级后切回本地。
struct CloudSink {
    shared: Arc<CloudShared>,
    voice: Sender<VoicePacket>,
}

impl EventSink for CloudSink {
    /// 票 07：内核在句末/断连回调真实用量快照 → 刷进本段连接的 `cloud_usage` 行。
    fn usage(&mut self, usage: UsageSnapshot) {
        self.shared.record_usage(usage);
    }

    fn publish(&mut self, event: InterpreterEvent) {
        // 评审 01b P1：本腿已被热切换替换（或停稳超时）——旧腿迟到事件一律丢弃，
        // 不能让同号 `utt_id` 的 cancel/final/link_state 命中新腿。停止过程中仍放行，
        // 以便在途句按句边界收尾（cancel/final 先于新腿 connecting）。
        if self.shared.superseded.load(Ordering::SeqCst) {
            return;
        }
        // `to` 的真值在装配层（`fallback_local` 是配置，内核不读），见 spec/ipc/19：
        // 音频失败不换源（`to=cloud`）；其余降级按 `fallback_local` 决定是否 `to=local`。
        let event = match event {
            InterpreterEvent::Degraded(mut d) => {
                d.to = degraded_to(d.code, self.shared.fallback_local.load(Ordering::SeqCst));
                InterpreterEvent::Degraded(d)
            }
            other => other,
        };
        if let InterpreterEvent::VoiceFrame(v) = &event {
            let epoch = self.shared.speak_gate.as_ref().map_or(0, |g| g.epoch());
            let _ = self.voice.send(VoicePacket {
                epoch,
                frame: v.clone(),
            });
        }
        let mut prev_phase = None;
        if let InterpreterEvent::LinkState(s) = &event {
            let mut guard = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            prev_phase = Some(guard.phase);
            *guard = s.clone();
            // 三态（P1-1）：只有云端真正接管时才 `LEG_CLOUD`；降级时按 `fallback_local`
            // 决定「已回本地」（本地腿继续）还是「挂起」（不静默换源）。
            let next = if s.scheme == Scheme::Cloud {
                match s.phase {
                    LinkPhase::Connecting | LinkPhase::Live | LinkPhase::Reconnecting => LEG_CLOUD,
                    LinkPhase::Degraded if !self.shared.fallback_local.load(Ordering::SeqCst) => {
                        LEG_SUSPENDED
                    }
                    LinkPhase::Degraded => LEG_LOCAL,
                    // Idle / Stopped：云端没在接管采音，本地腿可照旧。
                    _ => LEG_LOCAL,
                }
            } else {
                LEG_LOCAL
            };
            self.shared.mode.store(next, Ordering::SeqCst);
            // 菜单栏状态同步（06）：云端降级期间置「有问题」；恢复 live 或停止时解除。
            self.shared
                .set_cloud_degraded(s.phase == LinkPhase::Degraded);
            // 票 79：腿停了/降级了，发言方向上已暂存的半句不可能再完整播放——丢掉并解除「发言忙」。
            if let Some(g) = &self.shared.speak_gate {
                if !matches!(
                    s.phase,
                    LinkPhase::Connecting | LinkPhase::Live | LinkPhase::Reconnecting
                ) {
                    g.reset();
                }
            }
        }
        // 票 16：旧腿仍服务时叠加「新配置没建成」的原因，内核后续 `live` 事件也不会把它冲掉。
        let event = self.shared.overlay_rebuild_error(event);
        self.shared.publish_port(event.clone());
        self.shared.dispatch_out(&event);

        if let InterpreterEvent::LinkState(s) = &event {
            // 建连成功（含重连/轮换后的新会话）：记一次真实云端调用（票 17 写入端）。
            if s.scheme == Scheme::Cloud
                && s.phase == LinkPhase::Live
                && prev_phase != Some(LinkPhase::Live)
            {
                self.shared
                    .record_cloud_call(s.provider.map(|p| p.as_str()), s.mode.map(|m| m.as_str()));
            }
            // 降级：内核按契约先发 `Degraded`、再发 `link_state{cloud,degraded}`。等后者上屏后，
            // 若 `link.cloud.fallback_local=true`，装配层补 `link_state{local,live}`（spec/ipc/19）。
            if s.phase == LinkPhase::Degraded
                && s.scheme == Scheme::Cloud
                && self.shared.fallback_local.load(Ordering::SeqCst)
            {
                let local = LinkState {
                    direction: self.shared.direction,
                    scheme: Scheme::Local,
                    provider: None,
                    mode: None,
                    phase: LinkPhase::Live,
                    error: None,
                };
                *self
                    .shared
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = local.clone();
                self.shared.mode.store(LEG_LOCAL, Ordering::SeqCst);
                // 回本地属于方案切换：先 +1，让切换后的本地事件带新代际（陈旧云端事件随后被前端丢弃）。
                // 破坏性自检：注释下一行 → `e2e_wiring_cloud_degrade_*` 的 gen 断言必须变红。
                self.shared.bump_gen();
                let ev = InterpreterEvent::LinkState(local);
                self.shared.publish_port(ev.clone());
                self.shared.dispatch_out(&ev);
            }
        }
    }
}

/// 云端字幕落记录（票 17 的逐句标注，卡 04b 接）：云腿不经过旁听 actor，按句在这里写库。
/// 方案/provider/mode 取云腿实时快照；本地腿不经过本装饰器（actor 自己落库，零变化）。
pub struct CloudPersistSink {
    inner: Arc<dyn ListenSink>,
    leg: Arc<CloudLeg>,
    seen: Mutex<PersistSeen>,
}

#[derive(Default)]
struct PersistSeen {
    session: Option<i64>,
    /// (会话, 腿实例, 运行纪元, utt_id)：同一句只写一行；热切换换腿后 `utt_id` 从头计，
    /// 靠腿实例 + 纪元区分，跨腿同号不误判为同句。
    keys: HashSet<(i64, usize, u64, u64)>,
}

impl CloudPersistSink {
    pub fn new(inner: Arc<dyn ListenSink>, leg: Arc<CloudLeg>) -> Self {
        Self {
            inner,
            leg,
            seen: Mutex::new(PersistSeen::default()),
        }
    }

    fn persist_final(&self, e: &SubtitleFinal) {
        // 只认字幕事件自带的方案：缺省/本地 = 不归云腿（旧行为由 actor 落库）。
        if e.ext.scheme != Some(Scheme::Cloud) {
            return;
        }
        let shared = &self.leg.shared;
        // 票 79：发言方向开启确认时，这一句在用户点「发送」前不算已发送——落库由 actor 在确认时完成；
        // 放弃的句子不落库。确认关闭时保持原行为（云腿直接落库）。
        if shared.direction == Direction::Speak
            && shared.speak_gate.as_ref().is_some_and(|g| g.confirm_on())
        {
            return;
        }
        let out = shared.out.read().unwrap_or_else(PoisonError::into_inner);
        let Some(out) = out.as_ref() else {
            return;
        };
        let svc = out.state.services();
        let sid = svc.session_marker.load(Ordering::Relaxed);
        if sid == 0 {
            return;
        }
        let sid = i64::try_from(sid).unwrap_or(0);
        let epoch = shared.epoch.load(Ordering::SeqCst);
        // 热切换换腿后每条腿的 utt_id 都从头计：把腿实例并入去重键，避免跨腿同号被误吞。
        let instance = Arc::as_ptr(&self.leg) as usize;
        {
            let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
            if seen.session != Some(sid) {
                seen.session = Some(sid);
                seen.keys.clear();
            }
            if !seen.keys.insert((sid, instance, epoch, e.utt_id)) {
                return;
            }
        }
        let ls = shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let (fallback_p, fallback_m) = shared.cloud_profile;
        let (provider, mode) = if ls.scheme == Scheme::Cloud {
            (
                ls.provider.unwrap_or(fallback_p),
                ls.mode.unwrap_or(fallback_m),
            )
        } else {
            (fallback_p, fallback_m)
        };
        let source = SourceTag {
            scheme: UtteranceScheme::Cloud,
            provider: Some(provider.as_str().to_owned()),
            mode: Some(mode.as_str().to_owned()),
        };
        let mut row = NewUtterance::new(sid, chain_kind(shared.direction), &e.raw.0, wall_ms());
        row.translated = e.translated.as_ref().map(|t| t.0.clone());
        row.tr_status = if row.translated.is_some() {
            Stage::Done
        } else {
            Stage::Pending
        };
        row.source = source;
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        row.speaker_id = if e.speaker.is_empty() {
            None
        } else {
            store.upsert_speaker(sid, &e.speaker).ok()
        };
        if let Err(err) = store.add_utterance(row) {
            tracing::warn!(target: "ptt::link", err = %err, "persist cloud utterance failed");
        }
    }
}

impl ListenSink for CloudPersistSink {
    fn subtitle_draft(&self, e: SubtitleDraft) {
        self.inner.subtitle_draft(e);
    }
    fn subtitle_final(&self, e: SubtitleFinal) {
        self.persist_final(&e);
        self.inner.subtitle_final(e);
    }
    fn subtitle_patch(&self, e: SubtitlePatch) {
        self.inner.subtitle_patch(e);
    }
    fn backlog_level(&self, e: BacklogEvent) {
        self.inner.backlog_level(e);
    }
    fn lang_hint(&self, e: LangHintEvent) {
        self.inner.lang_hint(e);
    }
    fn listen_health(&self, e: ListenHealthEvent) {
        self.inner.listen_health(e);
    }
    fn subtitle_unread(&self, e: UnreadEvent) {
        self.inner.subtitle_unread(e);
    }
    fn save_paused(&self, paused: bool) {
        self.inner.save_paused(paused);
    }
    fn tts_skipped(&self, utt_id: u64, reason: &'static str) {
        self.inner.tts_skipped(utt_id, reason);
    }
    fn playback_backlog(&self, depth: usize, rate: f32, skipped_utt_ids: Vec<u64>) {
        self.inner.playback_backlog(depth, rate, skipped_utt_ids);
    }
    fn diar_degraded(&self, reason: &'static str) {
        self.inner.diar_degraded(reason);
    }
}

/// 发言方向云端字幕出口（15b）：与旁听 `AppSink` 走同一套端口事件 → IPC，但链路固定为 `speak`，
/// 并带上云端的 `scheme/origin/stable_len`。发言云腿不经过发言 actor，故不伪装成旁听字幕。
pub struct CloudSpeakSink {
    pub state: AppState,
    pub send: OutSend,
}

impl CloudSpeakSink {
    fn out(&self, f: impl FnOnce(ev::Env) -> ev::UiOut) {
        (self.send)(&self.state.ui_out(Chain::Speak, f));
    }
}

impl ListenSink for CloudSpeakSink {
    fn subtitle_draft(&self, e: SubtitleDraft) {
        self.out(|env| ev::draft_event_for(env, ChainTag::Speak, e));
    }
    fn subtitle_final(&self, e: SubtitleFinal) {
        self.state.mark_subtitle_seen();
        self.out(|env| ev::final_event_for(env, ChainTag::Speak, e));
    }
    fn subtitle_patch(&self, e: SubtitlePatch) {
        self.out(|env| ev::patch_event(env, e));
    }
    // 以下事件由旁听 actor 产生，云腿不会发；保持静默即可。
    fn backlog_level(&self, _e: BacklogEvent) {}
    fn lang_hint(&self, _e: LangHintEvent) {}
    fn listen_health(&self, _e: ListenHealthEvent) {}
}

/// 云端供应商配置（两家只有配置结构与 `Wire` 不同，运行时编排共用）。
enum CloudConfig {
    Gemini(LiveConfig),
    Doubao(DoubaoConfig),
}

impl CloudConfig {
    fn provider(&self) -> Provider {
        match self {
            Self::Gemini(_) => Provider::Gemini,
            Self::Doubao(_) => Provider::Doubao,
        }
    }

    fn mode(&self) -> LinkMode {
        match self {
            Self::Gemini(cfg) => match cfg.mode {
                GeminiMode::Translate => LinkMode::Translate,
                GeminiMode::Live => LinkMode::Live,
            },
            Self::Doubao(cfg) => match cfg.mode {
                DoubaoMode::S2s => LinkMode::S2s,
                DoubaoMode::S2t => LinkMode::S2t,
            },
        }
    }
}

/// 建云腿所需的依赖（参数多，打包成一个结构，避免超长构造器）。
struct CloudLegDeps {
    direction: Direction,
    config: CloudConfig,
    connector: Box<dyn Connector>,
    normalizer: Arc<dyn TextNormalizer>,
    fallback_local: bool,
    consent_ok: bool,
    voice_enabled: bool,
    voice_sink: Arc<dyn VirtualMicSink>,
    gate: Arc<EchoGate>,
    clock: Arc<dyn Clock>,
    /// 发言方向的译音暂存闸；旁听方向 `None`。
    speak_gate: Option<Arc<SpeakGate>>,
    /// 心跳周期（`link.cloud.keepalive_ms`；`None` = 15s 默认）。仅 Gemini 生效。
    keepalive_ms: Option<u64>,
}

impl CloudLeg {
    fn new(
        CloudLegDeps {
            direction,
            config,
            connector,
            normalizer,
            fallback_local,
            consent_ok,
            voice_enabled,
            voice_sink,
            gate,
            clock,
            speak_gate,
            keepalive_ms,
        }: CloudLegDeps,
        rt: &tokio::runtime::Handle,
    ) -> Result<Arc<Self>, String> {
        let base = Instant::now();
        let provider = config.provider();
        let mode = config.mode();
        let alive = Arc::new(AtomicBool::new(true));
        let shared = Arc::new(CloudShared {
            direction,
            cloud_profile: (provider, mode),
            state: Mutex::new(LinkState::local(direction)),
            subscribers: Mutex::new(Vec::new()),
            mode: AtomicU8::new(LEG_LOCAL),
            fallback_local: AtomicBool::new(fallback_local),
            consent_ok: AtomicBool::new(consent_ok),
            epoch: AtomicU64::new(0),
            out: RwLock::new(None),
            voice_enabled: AtomicBool::new(voice_enabled),
            voice_muted: AtomicBool::new(false),
            tts_yield: AtomicBool::new(false),
            subtitle_locked: AtomicBool::new(false),
            gate,
            clock,
            speak_gate,
            audio_fault: AtomicBool::new(false),
            usage_row: Mutex::new(None),
            rebuild_error: Mutex::new(None),
            superseded: AtomicBool::new(false),
        });
        let (voice_tx, voice_rx) = mpsc::channel();
        spawn_voice_player(
            voice_rx,
            voice_sink,
            Arc::clone(&alive),
            Arc::clone(&shared),
        );
        let sink: Box<dyn EventSink> = Box::new(CloudSink {
            shared: Arc::clone(&shared),
            voice: voice_tx,
        });
        let runtime = match config {
            CloudConfig::Gemini(cfg) => {
                CloudRuntime::new(direction, cfg, normalizer, connector, sink)
                    .map_err(|e| e.message().to_owned())?
            }
            // 豆包配置错误映射 `E_LINK_AUTH`（不建连、不重试）；只给枚举原因，不含凭据。
            CloudConfig::Doubao(cfg) => {
                CloudRuntime::new_doubao(direction, cfg, normalizer, connector, sink)
                    .map_err(|e| e.message().to_owned())?
            }
        };
        // 批 D：保活周期接上 `link.cloud.keepalive_ms`（越界由运行时夹取；豆包无心跳，值不生效）。
        let runtime = runtime.with_heartbeat_ms(keepalive_ms);
        // 评审 05 P2-7：有界命令队列（音频可丢，控制命令保留），驱动任务卡网络写时不无界堆积。
        let tx = CmdChannel::new();
        rt.spawn(drive(runtime, Arc::clone(&tx), base, Arc::clone(&shared)));
        Ok(Arc::new(Self {
            direction,
            provider,
            shared,
            tx,
            alive,
        }))
    }

    /// 晚绑定 IPC/字幕出口（`AppState` 建好后调用一次）。
    pub fn bind_out(&self, state: AppState, send: OutSend, app_sink: Arc<dyn ListenSink>) {
        *self
            .shared
            .out
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(CloudOut {
            state,
            send,
            app_sink,
        });
    }

    /// 创建时确定的不可变云端供应商与模式快照（M8）。
    pub fn cloud_profile(&self) -> (Provider, LinkMode) {
        self.shared.cloud_profile
    }

    /// 采音是否处于挂起态（未同意告知或 `fallback_local=false` 降级）。
    pub fn suspended(&self) -> bool {
        self.shared.mode.load(Ordering::SeqCst) == LEG_SUSPENDED
    }

    fn send_cmd(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    /// 票 16：新配置热重建失败、本腿（旧腿）仍在服务时，把失败码挂到本腿对外
    /// `link_state.error` 并补发一条事件（复用既有 IPC 字段，不新增字段）。
    /// 同一失败码重复挂不重复发；本腿未在服务时不发（避免冒充「仍用旧链路」）。
    pub fn note_rebuild_failure(&self, code: LinkError) {
        let changed = {
            let mut g = self
                .shared
                .rebuild_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let changed = *g != Some(code);
            *g = Some(code);
            changed
        };
        if !changed {
            return;
        }
        let snapshot = self.link_state();
        if snapshot.error != Some(code) {
            return;
        }
        let ev = InterpreterEvent::LinkState(snapshot);
        self.shared.publish_port(ev.clone());
        self.shared.dispatch_out(&ev);
    }

    /// 票 16：新配置构建成功后清除挂在本腿上的失败原因（恢复即消失）。
    pub fn clear_rebuild_failure(&self) {
        let changed = self
            .shared
            .rebuild_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .is_some();
        if !changed {
            return;
        }
        let ev = InterpreterEvent::LinkState(self.link_state());
        self.shared.publish_port(ev.clone());
        self.shared.dispatch_out(&ev);
    }

    /// 「重试云端」（06 就地修复）：未确认告知时不建连（fail-closed）。
    pub fn retry(&self) {
        if !self.shared.consent_ok.load(Ordering::SeqCst) {
            return;
        }
        self.shared.mode.store(LEG_CLOUD, Ordering::SeqCst);
        self.send_cmd(Cmd::Start);
    }

    /// 热切换用：停旧腿，并在驱动任务收尾后解除出口（打断 `out → CloudPersistSink → 本腿`
    /// 自引用）。**等停稳确认再返回**（有界）：旧腿的 `cancel`/`final`/`stopped` 必须先于
    /// 新腿事件；超时则置 `superseded` 由事件门控兜底，不让旧腿迟到事件与新腿串号。
    /// 返回 true = 已确认停稳；false = 超时（已切换为事件隔离）。
    pub fn stop_and_unbind(&self) -> bool {
        self.shared.mode.store(LEG_LOCAL, Ordering::SeqCst);
        let (ack_tx, ack_rx) = mpsc::channel();
        if !self.tx.send(Cmd::StopAndUnbind(ack_tx)) {
            self.shared.superseded.store(true, Ordering::SeqCst);
            return true;
        }
        match ack_rx.recv_timeout(STOP_ACK_TIMEOUT) {
            Ok(()) => true,
            Err(_) => {
                self.shared.superseded.store(true, Ordering::SeqCst);
                false
            }
        }
    }

    /// 未就绪（方案=cloud 但首次告知未确认，P2-4）：状态如实为 `cloud/idle`，采音挂起，
    /// 不建连、不发音频、也不静默回本地。`mode=None` 表示配置未给出供应商内模式。
    pub fn mark_pending(&self, mode: Option<LinkMode>) {
        let want = LinkState {
            direction: self.direction,
            scheme: Scheme::Cloud,
            provider: Some(self.provider),
            mode,
            phase: LinkPhase::Idle,
            error: None,
        };
        if self.link_state() == want && self.shared.mode.load(Ordering::SeqCst) == LEG_SUSPENDED {
            return;
        }
        *self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = want.clone();
        self.shared.mode.store(LEG_SUSPENDED, Ordering::SeqCst);
        self.shared.set_cloud_degraded(false);
        let ev = InterpreterEvent::LinkState(want);
        self.shared.publish_port(ev.clone());
        self.shared.dispatch_out(&ev);
    }

    /// 运行总闸关闭（`run.enabled=false`）：云端相位直接 `stopped`（`spec/state-machine/05`），
    /// 不是先建连再丢弃；初始配置即关闭时也不得停在 `idle`。幂等：同快照不重复发。
    pub fn mark_stopped(&self, mode: Option<LinkMode>) {
        let want = LinkState {
            direction: self.direction,
            scheme: Scheme::Cloud,
            provider: Some(self.provider),
            mode,
            phase: LinkPhase::Stopped,
            error: None,
        };
        if self.link_state() == want && self.shared.mode.load(Ordering::SeqCst) == LEG_LOCAL {
            return;
        }
        *self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = want.clone();
        self.shared.mode.store(LEG_LOCAL, Ordering::SeqCst);
        self.shared.set_cloud_degraded(false);
        let ev = InterpreterEvent::LinkState(want);
        self.shared.publish_port(ev.clone());
        self.shared.dispatch_out(&ev);
    }
}

impl Drop for CloudLeg {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        // 关闭命令队列：驱动任务处理完在途命令后退出（旧行为靠 unbounded tx 被丢弃）。
        self.tx.close();
    }
}

impl Interpreter for CloudLeg {
    fn direction(&self) -> Direction {
        self.direction
    }

    fn scheme(&self) -> Scheme {
        self.link_state().scheme
    }

    fn link_state(&self) -> LinkState {
        self.shared.link_state()
    }

    fn subscribe(&self) -> Receiver<InterpreterEvent> {
        let (tx, rx) = mpsc::channel();
        self.shared
            .subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tx);
        rx
    }

    fn start(&self) {
        // 同步置位云端接管：避免同批次 `Action::StartCapture` 先于驱动任务执行时误跑本地引擎装载（M7）或起房间腿（M6）。
        self.shared.mode.store(LEG_CLOUD, Ordering::SeqCst);
        self.send_cmd(Cmd::Start);
    }

    fn stop(&self) {
        // 同步归位本地：避免 `run.enabled=false` 或停止后驱动任务未处理完 `Cmd::Stop` 前仍残留 `LEG_CLOUD`/`LEG_SUSPENDED`。
        self.shared.mode.store(LEG_LOCAL, Ordering::SeqCst);
        self.send_cmd(Cmd::Stop);
    }

    fn feed_audio(&self, pcm_16k: &[i16]) {
        self.send_cmd(Cmd::Audio(pcm_16k.to_vec()));
    }

    fn tick(&self, now_ms: u64) {
        self.send_cmd(Cmd::Tick(now_ms));
    }

    fn suspended(&self) -> bool {
        Self::suspended(self)
    }
}

impl CloudAudioSink for CloudLeg {
    fn active(&self) -> bool {
        self.shared.leg_active()
    }

    fn suspended(&self) -> bool {
        Self::suspended(self)
    }

    fn feed_16k(&self, pcm_16k: &[f32]) {
        let pcm: Vec<i16> = pcm_16k
            .iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
            .collect();
        self.send_cmd(Cmd::Audio(pcm));
    }
}

fn elapsed_ms(base: &Instant) -> u64 {
    u64::try_from(base.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// 墙上时钟毫秒（落库 `ts` 用；单调推进另有 `elapsed_ms`）。
fn wall_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
    )
    .unwrap_or(i64::MAX)
}

/// 驱动任务：独占 `CloudRuntime`，按 20ms 节拍推进，时间单调（`Instant` 起点）。
async fn drive(
    mut runtime: CloudRuntime,
    rx: Arc<CmdChannel>,
    base: Instant,
    shared: Arc<CloudShared>,
) {
    let mut tick = tokio::time::interval(Duration::from_millis(DRIVE_TICK_MS));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                None => break,
                Some(Cmd::Start) => {
                    // 内核每次真正 start 都重建装配器（utt_id 从头计）；幂等 start 不算新纪元。
                    if !matches!(
                        runtime.phase(),
                        LinkPhase::Connecting | LinkPhase::Live | LinkPhase::Reconnecting
                    ) {
                        shared.epoch.fetch_add(1, Ordering::SeqCst);
                    }
                    runtime.start(elapsed_ms(&base)).await;
                }
                Some(Cmd::Stop) => runtime.stop(elapsed_ms(&base)).await,
                Some(Cmd::StopAndUnbind(ack)) => {
                    runtime.stop(elapsed_ms(&base)).await;
                    // 热切换：出口里包着本腿（CloudPersistSink 持 Arc<CloudLeg>），必须断开自引用。
                    *shared.out.write().unwrap_or_else(PoisonError::into_inner) = None;
                    // 停稳后门控关闭：此后本腿任何迟到事件都不得再进 IPC/字幕。
                    shared.superseded.store(true, Ordering::SeqCst);
                    let _ = ack.send(());
                }
                Some(Cmd::Audio(pcm)) => runtime.feed_audio(&pcm),
                Some(Cmd::Tick(now)) => runtime.tick(now).await,
            },
            _ = tick.tick() => {
                let _ = &shared;
                runtime.tick(elapsed_ms(&base)).await;
            }
        }
    }
    // 驱动任务退出：仍要停腿；并解除可能还挂着的出口（旧行为由 rx 关闭触发）。
    let _ = runtime.stop(elapsed_ms(&base)).await;
    *shared.out.write().unwrap_or_else(PoisonError::into_inner) = None;
}

struct BufferedUtt {
    utt_id: Option<u64>,
    samples: Vec<f32>,
    ended: bool,
    started: bool,
    decision: UttDecision,
}

/// 译音播放线程：250ms 抖动缓冲 + 20ms 块 paced 写入耳机 sink；不落盘、不进 IPC。
fn spawn_voice_player(
    rx: Receiver<VoicePacket>,
    sink: Arc<dyn VirtualMicSink>,
    alive: Arc<AtomicBool>,
    shared: Arc<CloudShared>,
) {
    std::thread::Builder::new()
        .name("ptt-cloud-voice".into())
        .spawn(move || voice_loop(rx, sink, alive, shared))
        .ok();
}

fn push_voice_packet(
    pkt: VoicePacket,
    gate_epoch: u64,
    gate: Option<&Arc<SpeakGate>>,
    out_rate: u32,
    rs: &mut Option<StreamResampler>,
    last_rs_utt: &mut Option<u64>,
    queue: &mut VecDeque<BufferedUtt>,
) {
    if gate.is_some() && pkt.epoch != gate_epoch {
        return;
    }
    let frame = pkt.frame;
    let append_to_back = queue
        .back()
        .is_some_and(|back| !back.ended && back.utt_id == frame.utt_id);
    let current = if append_to_back {
        queue.back().map_or(UttDecision::Hold, |b| b.decision)
    } else {
        UttDecision::Hold
    };
    let decision = if let Some(g) = gate {
        g.sync_entry_decision(frame.utt_id, current).0
    } else {
        UttDecision::Release
    };
    if decision == UttDecision::Discard {
        let mut idx = 0;
        while idx < queue.len() {
            if queue.get(idx).is_some_and(|u| u.utt_id == frame.utt_id) {
                queue.remove(idx);
            } else {
                idx += 1;
            }
        }
        if let Some(g) = gate {
            g.prune_discarded_utt(frame.utt_id, frame.is_last, !queue.is_empty());
        }
        return;
    }
    let mut mono = Vec::new();
    append_voice_into(&frame, out_rate, rs, last_rs_utt, &mut mono);
    if append_to_back {
        if let Some(back) = queue.back_mut() {
            back.samples.extend_from_slice(&mono);
            back.ended = frame.is_last;
            back.decision = decision;
        }
    } else {
        queue.push_back(BufferedUtt {
            utt_id: frame.utt_id,
            samples: mono,
            ended: frame.is_last,
            started: false,
            decision,
        });
    }
    if let Some(g) = gate {
        g.set_voice(!queue.is_empty());
    }
}

/// 译音是否应静音：`listen.voice` 关 / 一键全停 / 发言让路任一成立。
/// `voice_loop` 在循环开头与每次写耳机之前各查一次（见下方写入处）。
fn voice_silent(shared: &CloudShared) -> bool {
    !shared.voice_enabled.load(Ordering::SeqCst)
        || shared.voice_muted.load(Ordering::SeqCst)
        || shared.tts_yield.load(Ordering::SeqCst)
}

fn voice_loop(
    rx: Receiver<VoicePacket>,
    sink: Arc<dyn VirtualMicSink>,
    alive: Arc<AtomicBool>,
    shared: Arc<CloudShared>,
) {
    let out_rate = sink.format().sample_rate.max(1);
    let block = (u64::from(out_rate) * VOICE_BLOCK_MS / 1000) as usize;
    let lead = (u64::from(out_rate) * JITTER_LEAD_MS / 1000) as usize;
    // 回声门控只服务「译音从扬声器出来、可能被采集回灌」的旁听方向；发言方向的译音直接进虚拟麦，
    // 不经过扬声器（发言人自己耳机也不播），系统采集不可能听到它，登记门控只会错误静音。
    let gate_enabled = shared.direction == Direction::Listen;
    // 票 79 + M10：发言方向的按句译音暂存闸（旁听方向为 None，路径零变化）。
    let gate = shared.speak_gate.clone();
    let mut queue: VecDeque<BufferedUtt> = VecDeque::new();
    let mut rs: Option<StreamResampler> = None;
    let mut last_rs_utt: Option<u64> = None;
    let mut last_epoch = gate.as_ref().map_or(0, |g| g.epoch());
    // 暂存上限 30 秒：超长句只留最近内容，避免长时间不确认时无限吃内存。
    let hold_cap = (u64::from(out_rate) * 30) as usize;
    // 当前是否已向 EchoGate 登记本次旁听播放（仅自环风险下生效，须配对结束）。
    let mut gated = false;
    while alive.load(Ordering::SeqCst) {
        // `listen.voice` 关 / 一键全停 / 发言让路：不出声、丢弃到达的译音帧（队列清了才不滞后）。
        if voice_silent(&shared) {
            if queue.iter().any(|u| u.started) {
                sink.clear(); // 硬停：丢掉已写进耳机缓冲但还没播的部分
            }
            queue.clear();
            // 票 79：静音/全停期间到达的发言译音一律丢弃，恢复后也不会补放旧句。
            if let Some(g) = &gate {
                g.discard();
                last_epoch = g.epoch();
            }
            if gated {
                shared.gate.end_listen_playback(shared.clock.now_ms());
                gated = false;
            }
            // 排空已入队的帧（不阻塞、不写 sink）。
            loop {
                match rx.try_recv() {
                    Ok(_) => {}
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            // 20ms 粒度轮询开关，避免空转吃 CPU。
            std::thread::sleep(Duration::from_millis(VOICE_BLOCK_MS));
            continue;
        }
        if let Some(g) = &gate {
            let cur_epoch = g.epoch();
            if cur_epoch != last_epoch {
                last_epoch = cur_epoch;
                if queue.iter().any(|u| u.started) {
                    sink.clear();
                }
                queue.clear();
                g.set_voice(false);
                if gated {
                    shared.gate.end_listen_playback(shared.clock.now_ms());
                    gated = false;
                }
            }
        }
        match rx.recv_timeout(Duration::from_millis(VOICE_BLOCK_MS)) {
            Ok(pkt) => {
                push_voice_packet(
                    pkt,
                    last_epoch,
                    gate.as_ref(),
                    out_rate,
                    &mut rs,
                    &mut last_rs_utt,
                    &mut queue,
                );
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        let mut confirm = gate.as_ref().is_some_and(|g| g.confirm_on());
        if let Some(g) = &gate {
            let cur_epoch = g.epoch();
            if cur_epoch != last_epoch {
                last_epoch = cur_epoch;
                if queue.iter().any(|u| u.started) {
                    sink.clear();
                }
                queue.clear();
                g.set_voice(false);
                if gated {
                    shared.gate.end_listen_playback(shared.clock.now_ms());
                    gated = false;
                }
                continue;
            }
            let mut idx = 0;
            while idx < queue.len() {
                let (utt_id, cur_dec, ended) = match queue.get(idx) {
                    Some(entry) => (entry.utt_id, entry.decision, entry.ended),
                    None => break,
                };
                let (next_dec, c) = g.sync_entry_decision(utt_id, cur_dec);
                confirm = c;
                if next_dec == UttDecision::Discard {
                    queue.remove(idx);
                    g.prune_discarded_utt(utt_id, ended, !queue.is_empty());
                    continue;
                }
                if let Some(entry) = queue.get_mut(idx) {
                    entry.decision = next_dec;
                }
                idx += 1;
            }
            g.set_voice(!queue.is_empty());
        }
        for entry in &mut queue {
            if confirm && entry.decision == UttDecision::Hold && entry.samples.len() > hold_cap {
                let cut = entry.samples.len() - hold_cap;
                entry.samples.drain(..cut);
            }
        }
        if let Some(front) = queue.front_mut() {
            let play_now = !confirm || front.decision == UttDecision::Release;
            if play_now {
                if !front.started
                    && !front.samples.is_empty()
                    && (front.samples.len() >= lead || front.ended)
                {
                    front.started = true;
                }
                if front.started && !front.samples.is_empty() {
                    // 循环开头的检查之后还要等 `recv_timeout`（最长一个块，线程被饿住时更久）。让路/静音/全停
                    // 若恰在这段等待里生效，这一块不能再写：规格 05-link-phases §7 要求云译音「立即停声」。
                    // 回到循环开头，由那里的静音分支清掉已写进耳机缓冲但还没播的部分。
                    if voice_silent(&shared) {
                        continue;
                    }
                    if !gated && gate_enabled {
                        // 与本地听译文路径同一套：出声期间登记回声门控（自环风险下才生效），采音侧据此置零。
                        gated = shared.gate.begin_listen_playback();
                    }
                    let take = front.samples.len().min(block);
                    if sink.write(&front.samples[..take]).is_ok() {
                        // 写设备恢复：若上一轮报过 `E_LINK_AUDIO`，补当前 `link_state{cloud,live}` 收起提示。
                        shared.note_audio_ok();
                        front.samples.drain(..take);
                    } else {
                        // 设备写失败（票 06）：字幕/链路继续，只报一次降级提示并从本句缓冲丢掉这一块，
                        // 避免同一块每 20ms 重试、把后面到达的译音永远堵在队列里。
                        shared.note_audio_fault();
                        front.samples.drain(..take);
                        front.started = false;
                    }
                }
                if front.samples.is_empty() && front.ended {
                    let finished_utt = front.utt_id;
                    queue.pop_front();
                    sink.end_utterance();
                    if gated {
                        shared.gate.end_listen_playback(shared.clock.now_ms());
                        gated = false;
                    }
                    if let Some(g) = &gate {
                        g.finish_utt(finished_utt, !queue.is_empty());
                    }
                }
            }
        }
    }
    if let Some(g) = &gate {
        g.reset();
    }
    if gated {
        shared.gate.end_listen_playback(shared.clock.now_ms());
    }
    sink.end_utterance();
}

fn append_voice_into(
    frame: &VoiceFrame,
    out_rate: u32,
    rs: &mut Option<StreamResampler>,
    last_rs_utt: &mut Option<u64>,
    pending: &mut Vec<f32>,
) {
    if *last_rs_utt != frame.utt_id {
        *rs = None;
        *last_rs_utt = frame.utt_id;
    }
    let mut mono: Vec<f32> = frame
        .samples
        .iter()
        .map(|s| f32::from(*s) / 32_768.0)
        .collect();
    if frame.sample_rate != out_rate && frame.sample_rate > 0 {
        if rs.as_ref().map(StreamResampler::in_rate) != Some(frame.sample_rate) {
            *rs = StreamResampler::new(frame.sample_rate, out_rate, 20).ok();
        }
        if let Some(r) = rs.as_mut() {
            let mut out = Vec::with_capacity(mono.len());
            r.process(&mono, &mut out);
            mono = out;
        }
    }
    pending.extend_from_slice(&mono);
}

/// 装配层给每个（含热重建的）云腿挂字幕/日志出口的钩子。`AppState` 建好之前无法绑定，
/// 由组合根在装配末尾注入；之后每次换腿都自动绑定，旧腿出口由驱动任务收尾时解除。
pub trait CloudSlotBinder: Send + Sync {
    fn bind(&self, direction: Direction, leg: Arc<CloudLeg>);
    /// 没有可用腿（构建失败）时，仍要按真实状态发 IPC（`link_state` 带 `E_LINK_*`）。
    fn publish(&self, direction: Direction, event: InterpreterEvent);
}

/// 可热替换的云腿槽：消费方只持槽，重建时整条换掉；未装配/构建失败时按槽状态如实报告。
/// 「未装配过的方向按需建腿」也由此成立：槽先存在，腿可以后补。
pub struct CloudLegSlot {
    direction: Direction,
    leg: RwLock<Option<Arc<CloudLeg>>>,
    /// 无腿时的如实状态：本地方案，或云端构建失败的 `cloud/idle + error`。
    state: Mutex<LinkState>,
    /// 构建失败挂起：`scheme=cloud` 但没有可用腿时采音挂起，不静默回本地。
    suspended: AtomicBool,
    /// 槽级订阅者：跨腿持续存在的事件通道（发言定稿桥等）。
    subscribers: Arc<Mutex<Vec<Sender<InterpreterEvent>>>>,
    binder: RwLock<Option<Arc<dyn CloudSlotBinder>>>,
}

impl CloudLegSlot {
    pub fn new(direction: Direction) -> Arc<Self> {
        Arc::new(Self {
            direction,
            leg: RwLock::new(None),
            state: Mutex::new(LinkState::local(direction)),
            suspended: AtomicBool::new(false),
            subscribers: Arc::new(Mutex::new(Vec::new())),
            binder: RwLock::new(None),
        })
    }

    pub fn direction(&self) -> Direction {
        self.direction
    }

    pub fn current(&self) -> Option<Arc<CloudLeg>> {
        self.leg
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn has_leg(&self) -> bool {
        self.current().is_some()
    }

    /// 组合根在 `AppState` 建好后注入出口钩子；已有腿立即补绑。
    pub fn bind_with(&self, binder: Arc<dyn CloudSlotBinder>) {
        *self.binder.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&binder));
        if let Some(leg) = self.current() {
            binder.bind(self.direction, leg);
        }
    }

    /// 换上新腿：清失败挂起、补绑出口、把新腿事件转发给槽级订阅者。
    pub fn set_leg(&self, leg: Arc<CloudLeg>) {
        self.suspended.store(false, Ordering::SeqCst);
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = leg.link_state();
        *self.leg.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&leg));
        if let Some(b) = self
            .binder
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
        {
            b.bind(self.direction, Arc::clone(&leg));
        }
        // 每条腿一个转发线程：旧腿断开时线程自行退出；槽订阅者跨腿不断线。
        let rx = leg.subscribe();
        let subs = Arc::clone(&self.subscribers);
        let _ = std::thread::Builder::new()
            .name("ptt-cloud-slot-fanout".into())
            .spawn(move || {
                while let Ok(ev) = rx.recv() {
                    let mut list = subs.lock().unwrap_or_else(PoisonError::into_inner);
                    list.retain(|s| s.send(ev.clone()).is_ok());
                }
            });
    }

    /// 切回本地方案：停旧腿（等停稳确认，驱动任务收尾时解除出口），槽如实回到本地。
    /// 评审 04 P2-3：无论有没有腿，只要对外状态不是本地就补发 `link_state{scheme:"local"}`，
    /// 否则界面停在最后一次云端标识（显示≠真值）。
    pub fn clear_to_local(&self) {
        let had_leg = {
            let mut g = self.leg.write().unwrap_or_else(PoisonError::into_inner);
            g.take()
        };
        if let Some(old) = had_leg.as_ref() {
            if !old.stop_and_unbind() {
                tracing::warn!(
                    target: "ptt::link",
                    direction = self.direction.as_str(),
                    "old cloud leg stop ack timed out; late events isolated by leg gate"
                );
            }
        }
        self.suspended.store(false, Ordering::SeqCst);
        let local = LinkState::local(self.direction);
        let changed = {
            let mut cur = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let changed = *cur != local;
            *cur = local.clone();
            changed
        };
        if changed || had_leg.is_some() {
            self.publish_state(local);
        }
    }

    /// 槽级事件出口：binder（IPC/字幕出口）+ 跨腿订阅者（发言定稿桥等）各一份。
    fn publish_state(&self, state: LinkState) {
        let ev = InterpreterEvent::LinkState(state);
        if let Some(b) = self
            .binder
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
        {
            b.publish(self.direction, ev.clone());
        }
        let mut list = self
            .subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        list.retain(|s| s.send(ev.clone()).is_ok());
    }

    /// 构建失败且没有旧腿可继续服务：如实停用（`cloud/idle + E_LINK_*`），采音挂起。
    pub fn set_failure(&self, state: LinkState) {
        let wants_emit = {
            let mut cur = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let changed = *cur != state || self.leg.read().is_ok_and(|l| l.is_some());
            *cur = state.clone();
            changed
        };
        self.suspended.store(true, Ordering::SeqCst);
        if wants_emit {
            let ev = InterpreterEvent::LinkState(state);
            if let Some(b) = self
                .binder
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .map(Arc::clone)
            {
                b.publish(self.direction, ev.clone());
            }
            let mut list = self
                .subscribers
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            list.retain(|s| s.send(ev.clone()).is_ok());
        }
    }

    /// 槽当前是否处于本地方案（无腿且不是云端失败态）。
    pub fn is_local(&self) -> bool {
        self.link_state().scheme == Scheme::Local
    }

    /// 「重试云端」：有腿则交给腿；无腿（本地方案/构建失败）返回 false，由命令层给「去设置」。
    pub fn retry(&self) -> bool {
        match self.current() {
            Some(leg) => {
                leg.retry();
                true
            }
            None => false,
        }
    }

    pub fn mark_pending(&self, mode: Option<LinkMode>) {
        if let Some(leg) = self.current() {
            leg.mark_pending(mode);
            return;
        }
        // 构建失败的原因不能被「未确认告知」的通用挂起态覆盖。
        if self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .error
            .is_some()
        {
            return;
        }
        let provider = link_state_provider(&self.link_state());
        self.set_failure(LinkState {
            direction: self.direction,
            scheme: Scheme::Cloud,
            provider,
            mode,
            phase: LinkPhase::Idle,
            error: None,
        });
    }

    /// `provider` 是当前配置的供应商：槽里没有可沿用的供应商事实时才用它（票 15 P2-3，
    /// 不得把无腿停止态硬编码成 Gemini）。
    pub fn mark_stopped(&self, provider: Provider, mode: Option<LinkMode>) {
        if let Some(leg) = self.current() {
            leg.mark_stopped(mode);
            return;
        }
        let provider = link_state_provider(&self.link_state()).unwrap_or(provider);
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = LinkState {
            direction: self.direction,
            scheme: Scheme::Cloud,
            provider: Some(provider),
            mode,
            phase: LinkPhase::Stopped,
            error: None,
        };
        self.suspended.store(false, Ordering::SeqCst);
    }

    /// 当前腿（或失败态）的供应商/模式快照，供发言定稿桥标注来源；跨热重建实时读取。
    pub fn cloud_profile(&self) -> (Provider, LinkMode) {
        if let Some(leg) = self.current() {
            return leg.cloud_profile();
        }
        let st = self.link_state();
        (
            st.provider.unwrap_or(Provider::Gemini),
            st.mode.unwrap_or(LinkMode::Translate),
        )
    }

    pub fn active(&self) -> bool {
        self.current().is_some_and(|l| l.active())
    }

    pub fn suspended(&self) -> bool {
        match self.current() {
            Some(leg) => leg.suspended(),
            None => self.suspended.load(Ordering::SeqCst),
        }
    }
}

fn link_state_provider(st: &LinkState) -> Option<Provider> {
    st.provider
}

impl Interpreter for CloudLegSlot {
    fn direction(&self) -> Direction {
        self.direction
    }

    fn scheme(&self) -> Scheme {
        self.link_state().scheme
    }

    fn link_state(&self) -> LinkState {
        match self.current() {
            Some(leg) => leg.link_state(),
            None => self
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }

    fn subscribe(&self) -> Receiver<InterpreterEvent> {
        let (tx, rx) = mpsc::channel();
        self.subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tx);
        rx
    }

    fn start(&self) {
        if let Some(leg) = self.current() {
            leg.start();
        }
    }

    fn stop(&self) {
        if let Some(leg) = self.current() {
            leg.stop();
        }
    }

    fn feed_audio(&self, pcm_16k: &[i16]) {
        if let Some(leg) = self.current() {
            leg.feed_audio(pcm_16k);
        }
    }

    fn tick(&self, now_ms: u64) {
        if let Some(leg) = self.current() {
            leg.tick(now_ms);
        }
    }

    fn suspended(&self) -> bool {
        Self::suspended(self)
    }
}

impl CloudAudioSink for CloudLegSlot {
    fn active(&self) -> bool {
        Self::active(self)
    }

    fn suspended(&self) -> bool {
        Self::suspended(self)
    }

    fn feed_16k(&self, pcm_16k: &[f32]) {
        if let Some(leg) = self.current() {
            leg.feed_16k(pcm_16k);
        }
    }
}

/// 建腿所需的全部长期依赖（热重建时复用，不随每次配置变化重造）。
pub struct CloudBuildCtx {
    store: Arc<super::SharedStore>,
    maker: Option<ConnectorMaker>,
    listen_voice_sink: Arc<dyn Fn() -> Arc<dyn VirtualMicSink> + Send + Sync>,
    speak_voice_sink: Arc<dyn Fn() -> Arc<dyn VirtualMicSink> + Send + Sync>,
    gate: Arc<EchoGate>,
    clock: Arc<dyn Clock>,
    rt: tokio::runtime::Handle,
}

impl CloudBuildCtx {
    fn build(
        &self,
        cfg: &Config,
        direction: Direction,
        speak_gate: Option<Arc<SpeakGate>>,
    ) -> Result<Arc<CloudLeg>, BuildFailure> {
        let store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        build_leg(
            direction,
            cfg,
            &**store,
            self.maker.as_ref(),
            match direction {
                Direction::Listen => (self.listen_voice_sink)(),
                Direction::Speak => (self.speak_voice_sink)(),
            },
            Arc::clone(&self.gate),
            Arc::clone(&self.clock),
            speak_gate,
            &self.rt,
        )
    }
}

/// 建腿失败：`code` 是给界面/`link_state.error` 的终点码，`reason` 只进日志（不含凭据）。
#[derive(Debug)]
struct BuildFailure {
    code: LinkError,
    reason: String,
}

/// 端口入口的装配结果：两个方向各一个**可热替换**的云腿槽（按 `link.{listen,speak}.scheme`
/// 独立决定是否建腿）。未选择云端的方向也保留空槽，运行中切云端时按需建腿。
pub struct CloudWiring {
    pub listen: Arc<CloudLegSlot>,
    pub speak: Arc<CloudLegSlot>,
    /// 发言方向的译音暂存闸（票 79）：随配置创建一次，换腿时复用同一个对象。
    pub speak_gate: Arc<SpeakGate>,
    /// 发言忙（采集或译音未播完）——直通控制器据此暂停原声。
    pub speak_busy: Arc<AtomicBool>,
    build: Arc<CloudBuildCtx>,
    /// 各方向当前装配对应的配置指纹（`None` = 未建腿 / 上次构建失败待重试）。
    built: Mutex<[Option<u64>; 2]>,
    /// 各方向最近一次失败告警的（指纹, 时刻）；票 16 的日志退避用。
    failure_log: Mutex<[Option<(u64, Instant)>; 2]>,
}

impl CloudWiring {
    /// 按当前配置装配两个方向的起点；之后由 `CloudLifecycle` 在运行中热重建。
    /// `listen_voice_sink` 延迟到确认要建旁听腿时才构造（耳机 opener）；`speak_voice_sink` 由
    /// 组合根传入**同一个**虚拟麦写入端（不新建第二个 sink）。`store` 用于读取该方向术语表真值。
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        cfg: &Config,
        store: Arc<super::SharedStore>,
        maker: Option<ConnectorMaker>,
        listen_voice_sink: impl Fn() -> Arc<dyn VirtualMicSink> + Send + Sync + 'static,
        speak_voice_sink: impl Fn() -> Arc<dyn VirtualMicSink> + Send + Sync + 'static,
        gate: Arc<EchoGate>,
        clock: Arc<dyn Clock>,
        rt: &tokio::runtime::Handle,
    ) -> Arc<Self> {
        let confirm = cfg.get_bool("speak.confirm").unwrap_or(true)
            && cfg.get_str("speak.trigger").unwrap_or("hold") != "live";
        let speak_gate = Arc::new(SpeakGate::new(confirm));
        let speak_busy = Arc::clone(&speak_gate.busy);
        let build = Arc::new(CloudBuildCtx {
            store,
            maker,
            listen_voice_sink: Arc::new(listen_voice_sink),
            speak_voice_sink: Arc::new(speak_voice_sink),
            gate,
            clock,
            rt: rt.clone(),
        });
        let wiring = Arc::new(Self {
            listen: CloudLegSlot::new(Direction::Listen),
            speak: CloudLegSlot::new(Direction::Speak),
            speak_gate,
            speak_busy,
            build,
            built: Mutex::new([None, None]),
            failure_log: Mutex::new([None, None]),
        });
        for direction in [Direction::Listen, Direction::Speak] {
            if scheme_of(cfg, direction) != Scheme::Cloud {
                continue;
            }
            let slot = wiring.slot(direction);
            match wiring
                .build
                .build(cfg, direction, wiring.speak_gate_for(direction))
            {
                Ok(leg) => {
                    slot.set_leg(leg);
                    wiring.set_built(direction, Some(cloud_fingerprint(cfg, direction)));
                }
                Err(failure) => {
                    tracing::warn!(
                        target: "ptt::link",
                        direction = direction.as_str(),
                        provider = provider_of(cfg).as_str(),
                        code = failure.code.as_str(),
                        reason = %failure.reason,
                        "cloud config invalid; cloud leg disabled"
                    );
                    // 失败态交给首次 `configure` 统一发布（此时还没有 IPC 出口）。
                }
            }
        }
        wiring
    }

    pub fn slot(&self, direction: Direction) -> Arc<CloudLegSlot> {
        match direction {
            Direction::Listen => Arc::clone(&self.listen),
            Direction::Speak => Arc::clone(&self.speak),
        }
    }

    fn speak_gate_for(&self, direction: Direction) -> Option<Arc<SpeakGate>> {
        match direction {
            Direction::Listen => None,
            Direction::Speak => Some(Arc::clone(&self.speak_gate)),
        }
    }

    fn built_of(&self, direction: Direction) -> Option<u64> {
        let g = self.built.lock().unwrap_or_else(PoisonError::into_inner);
        g[match direction {
            Direction::Listen => 0,
            Direction::Speak => 1,
        }]
    }

    fn set_built(&self, direction: Direction, fp: Option<u64>) {
        let mut g = self.built.lock().unwrap_or_else(PoisonError::into_inner);
        g[match direction {
            Direction::Listen => 0,
            Direction::Speak => 1,
        }] = fp;
    }

    /// 票 16：同一失败指纹在退避窗口内只报一次 warn（首次 / 指纹变化 / 窗口过期照常报）。
    fn should_log_failure(&self, direction: Direction, fp: u64) -> bool {
        let idx = match direction {
            Direction::Listen => 0,
            Direction::Speak => 1,
        };
        let now = Instant::now();
        let mut g = self
            .failure_log
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match g[idx] {
            Some((last_fp, at))
                if last_fp == fp && now.duration_since(at) < REBUILD_FAILURE_LOG_BACKOFF =>
            {
                false
            }
            _ => {
                g[idx] = Some((fp, now));
                true
            }
        }
    }

    /// 构建成功或切回本地：下一次失败重新计退避，不沿用旧指纹的静默窗口。
    fn clear_failure_log(&self, direction: Direction) {
        let idx = match direction {
            Direction::Listen => 0,
            Direction::Speak => 1,
        };
        self.failure_log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)[idx] = None;
    }
}

/// 建腿相关配置的稳定指纹：只有这些值变化才需要重建云腿；`consent` / `fallback_local` /
/// `listen.voice` 等可热更键不在内（由 `CloudLifecycle::configure` 就地更新）。
///
/// 按方向取指纹（票 10）：本方向的 scheme 与词表只影响本方向；服务商 / 凭据 / 模式 / 语言对
/// 是两方向共用配置，变化时两边各自重建。避免「只切发言方式却重建旁听腿」打断另一方向在途句。
pub fn cloud_fingerprint(cfg: &Config, direction: Direction) -> u64 {
    use std::hash::{Hash, Hasher};
    const SHARED_KEYS: &[&str] = &[
        "link.cloud.provider",
        "link.cloud.gemini.mode",
        "link.cloud.gemini.auth",
        "link.cloud.gemini.project",
        "link.cloud.gemini.location",
        "link.cloud.gemini.model",
        "link.cloud.gemini.target_language",
        "link.cloud.gemini.echo_target_language",
        "link.cloud.gemini.session_resumption",
        "link.cloud.gemini.api_key",
        "link.cloud.doubao.api_key",
        "link.cloud.doubao.app_key",
        "link.cloud.doubao.access_key",
        "link.cloud.doubao.voice",
        "link.cloud.doubao.mode",
        "link.cloud.keepalive_ms",
        "lang.peer",
        "lang.mine",
    ];
    let (scheme_key, hotword_key) = match direction {
        Direction::Listen => ("link.listen.scheme", "hotwords.peer"),
        Direction::Speak => ("link.speak.scheme", "hotwords.mine"),
    };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for key in SHARED_KEYS.iter().copied().chain([scheme_key, hotword_key]) {
        key.hash(&mut h);
        cfg.get(key).map(|v| v.to_string()).hash(&mut h);
    }
    h.finish()
}

/// `link.cloud.provider` → 供应商（缺省 gemini）。
pub fn provider_of(cfg: &Config) -> Provider {
    match cfg.get_str("link.cloud.provider").unwrap_or("gemini") {
        "doubao" => Provider::Doubao,
        _ => Provider::Gemini,
    }
}

fn scheme_of(cfg: &Config, direction: Direction) -> Scheme {
    let key = match direction {
        Direction::Listen => "link.listen.scheme",
        Direction::Speak => "link.speak.scheme",
    };
    if cfg.get_str(key).unwrap_or("local") == "cloud" {
        Scheme::Cloud
    } else {
        Scheme::Local
    }
}

/// 心跳周期（`link.cloud.keepalive_ms`）：`null` / 缺省 / 非法负数 → `None`（运行时用 15s 默认）。
/// 仅 Gemini 生效；越界夹取在 `CloudRuntime::with_heartbeat_ms` 内完成。
pub(crate) fn keepalive_ms(cfg: &Config) -> Option<u64> {
    cfg.get_i64("link.cloud.keepalive_ms")
        .and_then(|v| u64::try_from(v).ok())
}

#[allow(clippy::too_many_arguments)]
fn build_leg(
    direction: Direction,
    cfg: &Config,
    store: &dyn Store,
    maker: Option<&ConnectorMaker>,
    voice_sink: Arc<dyn VirtualMicSink>,
    gate: Arc<EchoGate>,
    clock: Arc<dyn Clock>,
    speak_gate: Option<Arc<SpeakGate>>,
    rt: &tokio::runtime::Handle,
) -> Result<Arc<CloudLeg>, BuildFailure> {
    let config = cloud_config(cfg, direction, store)?;
    let provider = config.provider();
    let connector = match maker {
        Some(m) => m(direction),
        None => production_connector(cfg, &config),
    };
    let normalizer: Arc<dyn TextNormalizer> = Arc::new(IdentityNormalizer);
    // 旁听出声跟 `listen.voice`；发言方向的译音就是本方向要送进会议的产物，恒出声（无第二个开关）。
    let voice_enabled = match direction {
        Direction::Listen => cfg.get_bool("listen.voice").unwrap_or(false),
        Direction::Speak => true,
    };
    // 降级回本地策略在本装配内读一次（与 `CloudLifecycle::configure` 同键、同缺省）。
    let fallback_local = cfg.get_bool("link.cloud.fallback_local").unwrap_or(true);
    // 首次告知**按供应商记账**：换 provider 必须重新告知（spec/config.schema.json）。
    let consent_ok = cfg.get_bool(consent_key(provider)).unwrap_or(false);
    match CloudLeg::new(
        CloudLegDeps {
            direction,
            config,
            connector,
            normalizer,
            fallback_local,
            consent_ok,
            voice_enabled,
            voice_sink,
            gate,
            clock,
            speak_gate,
            keepalive_ms: keepalive_ms(cfg),
        },
        rt,
    ) {
        Ok(leg) => Ok(leg),
        Err(reason) => {
            tracing::warn!(
                target: "ptt::link",
                direction = direction.as_str(),
                provider = provider.as_str(),
                reason = %reason,
                "cloud setup invalid; cloud leg disabled"
            );
            Err(BuildFailure {
                code: LinkError::Auth,
                reason,
            })
        }
    }
}

/// 首次告知的配置键（按供应商分别记账）。
pub fn consent_key(provider: Provider) -> &'static str {
    match provider {
        Provider::Gemini => "link.cloud.consent.gemini",
        Provider::Doubao => "link.cloud.consent.doubao",
    }
}

/// 按 `link.cloud.provider` 分派配置。错误只给枚举原因（不含凭据）。
fn cloud_config(
    cfg: &Config,
    direction: Direction,
    store: &dyn Store,
) -> Result<CloudConfig, BuildFailure> {
    match cfg.get_str("link.cloud.provider").unwrap_or("gemini") {
        "doubao" => doubao_config(cfg, direction)
            .map(CloudConfig::Doubao)
            .map_err(|e| BuildFailure {
                code: match e {
                    ptt_link::doubao::DoubaoConfigError::MissingCredential => {
                        LinkError::Unconfigured
                    }
                    _ => LinkError::Auth,
                },
                reason: e.message().to_owned(),
            }),
        _ => live_config(cfg, direction, store)
            .map(CloudConfig::Gemini)
            .map_err(|e| BuildFailure {
                code: LinkError::Auth,
                reason: e.message().to_owned(),
            }),
    }
}

/// 把配置映射成 `DoubaoConfig`（`link.cloud.doubao.*` + `hotwords.*`）。
///
/// 语言方向与 Gemini 相反：旁听（对方说）源=对方语言、目标=我的语言；发言反过来。
/// 词表与 12 的投影共用同一份数据源（`hotwords.peer` / `hotwords.mine`），只取 `on=true`。
pub fn doubao_config(
    cfg: &Config,
    direction: Direction,
) -> Result<DoubaoConfig, ptt_link::doubao::DoubaoConfigError> {
    let (source, target) = match direction {
        Direction::Listen => (
            cfg.get_str("lang.peer").unwrap_or("en"),
            cfg.get_str("lang.mine").unwrap_or("zh"),
        ),
        Direction::Speak => (
            cfg.get_str("lang.mine").unwrap_or("zh"),
            cfg.get_str("lang.peer").unwrap_or("en"),
        ),
    };
    let mut doubao = DoubaoConfig::new(
        cfg.get_str("link.cloud.doubao.api_key").unwrap_or(""),
        source,
        target,
    );
    doubao.app_key = cfg
        .get_str("link.cloud.doubao.app_key")
        .unwrap_or("")
        .to_owned();
    doubao.access_key = cfg
        .get_str("link.cloud.doubao.access_key")
        .unwrap_or("")
        .to_owned();
    doubao.voice = cfg
        .get_str("link.cloud.doubao.voice")
        .unwrap_or("")
        .to_owned();
    doubao.mode = match cfg.get_str("link.cloud.doubao.mode").unwrap_or("s2s") {
        "s2t" => DoubaoMode::S2t,
        _ => DoubaoMode::S2s,
    };
    doubao.glossary = glossary_from_config(cfg, direction);
    doubao.validate()?;
    Ok(doubao)
}

/// 从 `hotwords.{peer,mine}` 读同一份词表（与卡 12 的投影共源），投给豆包。
pub fn glossary_from_config(cfg: &Config, direction: Direction) -> Glossary {
    use serde_json::Value;
    let key = match direction {
        Direction::Listen => "hotwords.peer",
        Direction::Speak => "hotwords.mine",
    };
    let Some(Value::Array(items)) = cfg.get(key) else {
        return Glossary::default();
    };
    let mut entries = Vec::new();
    for item in items {
        if item.get("on").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let term = item
            .get("term")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if term.is_empty() {
            continue;
        }
        let translation = item
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let misheard = item
            .get("misheard")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        entries.push(GlossaryEntry {
            written: term.to_owned(),
            translation: translation.to_owned(),
            misheard,
        });
    }
    Glossary {
        entries,
        // 豆包官方没有会议背景字段（`Corpus.context` 的 JSON 形态未在文档给出）：不投递。
        background: None,
    }
}

/// 从会话库取某方向的术语表真值（票 23）：旁听=对方说（peer），发言=我说（mine）。
/// 只取启用表 + 逐词启用的条目；缺译名/空词仍如实搬运，由 `LiveConfig::projected()` 统一判无效并统计忽略。
fn glossary_from_store(store: &dyn Store, direction: Direction) -> Glossary {
    let dir = match direction {
        Direction::Listen => GlossaryDirection::Peer,
        Direction::Speak => GlossaryDirection::Mine,
    };
    let tables = store.list_glossary_tables();
    let entries = super::glossary_svc::active_words(&tables, dir)
        .into_iter()
        .filter(|w| w.enabled)
        .map(|w| GlossaryEntry {
            written: w.word,
            translation: w.target,
            misheard: w.misheard,
        })
        .collect();
    Glossary {
        entries,
        background: None,
    }
}

/// 把配置映射成 `LiveConfig`（`link.cloud.gemini.*`）。目标语言缺省跟随 `lang.*` 方向。
/// 术语表取自**会话库**该方向的启用词条（票 23）；`projected()` 再按 provider/mode 能力确定性投影。
pub fn live_config(
    cfg: &Config,
    direction: Direction,
    store: &dyn Store,
) -> Result<LiveConfig, ConfigError> {
    let mode = match cfg.get_str("link.cloud.gemini.mode").unwrap_or("translate") {
        "live" => GeminiMode::Live,
        _ => GeminiMode::Translate,
    };
    let explicit = cfg
        .get_str("link.cloud.gemini.target_language")
        .unwrap_or("")
        .trim()
        .to_owned();
    let target = if explicit.is_empty() {
        match direction {
            Direction::Listen => cfg.get_str("lang.mine").unwrap_or("zh").to_owned(),
            Direction::Speak => cfg.get_str("lang.peer").unwrap_or("en").to_owned(),
        }
    } else {
        explicit
    };
    let mut live = LiveConfig::translate(
        cfg.get_str("link.cloud.gemini.project").unwrap_or(""),
        target,
    );
    live.mode = mode;
    live.model = cfg
        .get_str("link.cloud.gemini.model")
        .unwrap_or("")
        .to_owned();
    live.location = cfg
        .get_str("link.cloud.gemini.location")
        .unwrap_or("global")
        .to_owned();
    live.echo_target_language = cfg
        .get_bool("link.cloud.gemini.echo_target_language")
        .unwrap_or(false);
    live.session_resumption = cfg
        .get_bool("link.cloud.gemini.session_resumption")
        .unwrap_or(true);
    // 票 23：槽位在这里接上，否则 provider 门口恒收到空词表。translate 模式也照常带上，
    // 由 `projected()` 按能力投影为空（界面已声明），此处不做模式特判。
    live.glossary = glossary_from_store(store, direction);
    Ok(live)
}

/// 生产连接器：按供应商分派。Gemini 走 ADC（默认）/ API Key；豆包走 HTTP 头凭据。
/// token/key 只在建连时取用，不进日志。
fn production_connector(cfg: &Config, config: &CloudConfig) -> Box<dyn Connector> {
    if let CloudConfig::Doubao(doubao) = config {
        return Box::new(DoubaoConnector {
            config: doubao.clone(),
        });
    }
    let provider: Arc<dyn TokenProvider> =
        match cfg.get_str("link.cloud.gemini.auth").unwrap_or("adc") {
            "api_key" => Arc::new(ApiKeyProvider::new(
                cfg.get_str("link.cloud.gemini.api_key").unwrap_or(""),
            )),
            _ => {
                let adc = AdcTokenProvider::from_default_path();
                match adc {
                    Ok(p) => Arc::new(p),
                    // 读不到 ADC 时仍给一个连接器：建连即 Auth 失败 → degraded → 回本地并提示。
                    Err(_) => Arc::new(ApiKeyProvider::new("")),
                }
            }
        };
    let location = cfg
        .get_str("link.cloud.gemini.location")
        .unwrap_or("global")
        .to_owned();
    Box::new(GeminiConnector { provider, location })
}

/// 豆包 WebSocket 连接器：凭据走 HTTP 头（不是 URL query），建连失败按 `E_LINK_*` 分类。
struct DoubaoConnector {
    config: DoubaoConfig,
}

impl Connector for DoubaoConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        Box::pin(async move {
            // 凭据从未填写 → `E_LINK_UNCONFIGURED`（不建连、不重试）；绝不归为 `E_LINK_AUTH`（那是服务端拒绝已提交凭据）。
            let headers = self.config.headers().map_err(|e| match e {
                ptt_link::doubao::DoubaoConfigError::MissingCredential => LinkFailure::Unconfigured,
                _ => LinkFailure::Config,
            })?;
            let transport = ws::connect_with_headers(doubao::ENDPOINT, &headers).await?;
            Ok(Box::new(transport) as Box<dyn Transport>)
        })
    }
}

/// Gemini WebSocket 连接器（卡 03 的 `ws::connect` + ADC/API Key token）。
struct GeminiConnector {
    provider: Arc<dyn TokenProvider>,
    location: String,
}

impl Connector for GeminiConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        Box::pin(async move {
            let token = self.provider.token().await?;
            let transport = ws::connect(&self.location, WsCredential::Bearer(&token)).await?;
            Ok(Box::new(transport) as Box<dyn Transport>)
        })
    }
}

/// 生命周期：`run.enabled` + `link.{listen,speak}.scheme` → 云腿热重建与 start/stop（入口环）。
/// 运行中方案/供应商/凭据变化按新配置重建该方向的腿，不重启进程；未装配过的方向按需建腿。
pub struct CloudLifecycle {
    wiring: Arc<CloudWiring>,
    direction: Direction,
    started: AtomicBool,
}

impl CloudLifecycle {
    pub fn new(wiring: Arc<CloudWiring>, direction: Direction) -> Self {
        Self {
            wiring,
            direction,
            started: AtomicBool::new(false),
        }
    }

    fn slot(&self) -> Arc<CloudLegSlot> {
        self.wiring.slot(self.direction)
    }

    /// `link.*` 变化 → 停旧腿、按新 scheme/provider/凭据建新腿；失败时旧腿继续服务，
    /// 没有旧腿则如实停用（`cloud/idle + E_LINK_*`，采音挂起）。
    fn rebuild_if_needed(&self, cfg: &Config) {
        let slot = self.slot();
        if scheme_of(cfg, self.direction) == Scheme::Local {
            if slot.has_leg() || !slot.is_local() {
                slot.clear_to_local();
            }
            self.started.store(false, Ordering::SeqCst);
            self.wiring.set_built(self.direction, None);
            self.wiring.clear_failure_log(self.direction);
            return;
        }
        let fp = cloud_fingerprint(cfg, self.direction);
        if self.wiring.built_of(self.direction) == Some(fp) {
            return;
        }
        match self.wiring.build.build(
            cfg,
            self.direction,
            self.wiring.speak_gate_for(self.direction),
        ) {
            Ok(leg) => {
                let consent = cfg.get_bool(consent_key(leg.provider)).unwrap_or(false);
                if let Some(old) = slot.current() {
                    // 票 16：新配置已建成——清除旧腿上的「仍用旧链路」原因并发一条
                    // `link_state`（error=None），再停旧腿换新腿。
                    old.clear_rebuild_failure();
                    // 评审 01b P1：等旧腿停稳（有界）才换腿——在途句的 cancel/final 与新腿
                    // `connecting` 的顺序由这里保证；超时由 `superseded` 事件门控兜底。
                    if !old.stop_and_unbind() {
                        tracing::warn!(
                            target: "ptt::link",
                            direction = self.direction.as_str(),
                            "old cloud leg stop ack timed out; late events isolated by leg gate"
                        );
                    }
                }
                slot.set_leg(leg);
                // 运行中已在服务：新腿立刻接上，不等下一次配置分发。但首次告知按供应商
                // 分别记账：新供应商未确认时不得启动（否则会短暂建连/接音频），也不得让
                // `configure` 再对新腿发 Stop（会把待确认态覆盖成 stopped）；新腿视为未启动，
                // 交 `configure` 走 `mark_pending`（票 15 P1-1）。
                if self.started.load(Ordering::SeqCst) {
                    if consent {
                        slot.start();
                    } else {
                        self.started.store(false, Ordering::SeqCst);
                    }
                }
                self.wiring.set_built(self.direction, Some(fp));
                self.wiring.clear_failure_log(self.direction);
            }
            Err(failure) => {
                let provider = provider_of(cfg);
                // 票 16：日志带 provider / direction / 终点码；`reason` 只来自静态配置错误文案，
                // 不含 Key、地址或设备信息。同一失败指纹按窗口退避，避免反复保存刷日志。
                if self.wiring.should_log_failure(self.direction, fp) {
                    tracing::warn!(
                        target: "ptt::link",
                        direction = self.direction.as_str(),
                        provider = provider.as_str(),
                        code = failure.code.as_str(),
                        reason = %failure.reason,
                        "cloud rebuild failed; retrying on next config dispatch"
                    );
                } else {
                    tracing::debug!(
                        target: "ptt::link",
                        direction = self.direction.as_str(),
                        provider = provider.as_str(),
                        code = failure.code.as_str(),
                        "cloud rebuild failed (repeated; log throttled)"
                    );
                }
                if let Some(old) = slot.current() {
                    // 旧腿继续服务：把原因挂到它对外 `link_state.error`（不新增 IPC 字段）。
                    old.note_rebuild_failure(failure.code);
                } else {
                    slot.set_failure(LinkState {
                        direction: self.direction,
                        scheme: Scheme::Cloud,
                        provider: Some(provider),
                        mode: link_mode_of(cfg, provider),
                        phase: LinkPhase::Idle,
                        error: Some(failure.code),
                    });
                }
                // spec/state-machine/05：有旧腿时保持旧腿继续服务；无旧腿时上方已如实停用。
                // 票 16：失败**不**记指纹——下一次配置分发（含再次保存同一份配置）重新尝试建腿。
                self.wiring.set_built(self.direction, None);
            }
        }
    }
}

impl super::pipeline::PipelineHandle for CloudLifecycle {
    fn run_actions(&self, chain: Chain, actions: &[ptt_core::Action]) {
        // 每条云腿只响应自己方向的批（15b：发言云腿与旁听云腿各自独立静音）。
        if chain != chain_of(self.direction) {
            return;
        }
        let Some(leg) = self.slot().current() else {
            return;
        };
        // 发言让路（票 12）：本地状态机在 Speak 链也会发这两个动作（指旁听朗读），只让旁听腿响应，
        // 发言腿的译音不能被误静音。
        if self.direction == Direction::Listen {
            if actions.contains(&ptt_core::Action::PauseListenTts) {
                leg.shared.tts_yield.store(true, Ordering::SeqCst);
            }
            if actions.contains(&ptt_core::Action::ResumeListenTts) {
                leg.shared.tts_yield.store(false, Ordering::SeqCst);
            }
        }
        // 一键全停批：静音译音 + 丢弃在途云字幕（2026-11-29 裁定：旁听停采集/识别、在途句作废）。
        // 解除由 `OutputUnlocked` 触发。
        if actions.contains(&ptt_core::Action::CloseGate) {
            leg.shared.voice_muted.store(true, Ordering::SeqCst);
            leg.shared.subtitle_locked.store(true, Ordering::SeqCst);
        }
    }
    fn panic_stop(&self) {
        // 2026-11-29 裁定：全停停采集与识别、在途句作废、不再出字幕；恢复后重新开始。
        // **不停会话**：停腿会让连接断掉再重建，且用量/降级状态跟着抖；这里只关译音与字幕出口
        // （`PipelineHandle` 锁的是输出，不是连接），解锁由 `OutputUnlocked` 触发。
        let Some(leg) = self.slot().current() else {
            return;
        };
        leg.shared.voice_muted.store(true, Ordering::SeqCst);
        leg.shared.subtitle_locked.store(true, Ordering::SeqCst);
    }
    fn run_ui(&self, events: &[(Chain, ptt_core::UiEvent)]) {
        // 用户手动恢复（任一链路宣告 `OutputUnlocked`）→ 重新允许云译音出声、云字幕上屏。
        if events
            .iter()
            .any(|(_, e)| matches!(e, ptt_core::UiEvent::OutputUnlocked))
        {
            let Some(leg) = self.slot().current() else {
                return;
            };
            leg.shared.voice_muted.store(false, Ordering::SeqCst);
            leg.shared.subtitle_locked.store(false, Ordering::SeqCst);
        }
    }
    fn session_started(&self, _session_id: u64) {}
    fn session_ended(&self, _session_id: u64) {}
    fn configure(&self, cfg: &Config) {
        // 票 10：link.* 变化 → 先热重建该方向的云腿（非会话立即生效；会话中旧腿停止时
        // 由运行时对在途句发明确的 cancel，不静默丢句、不双写）。
        self.rebuild_if_needed(cfg);
        let slot = self.slot();
        let leg = slot.current();
        // 票 79：确认口径跟随配置（`speak.confirm` 且非 live）；关确认时已暂存的整句立即放行。
        if let Some(leg) = &leg {
            if let Some(g) = &leg.shared.speak_gate {
                let trigger = cfg.get_str("speak.trigger").unwrap_or("hold");
                g.set_confirm(cfg.get_bool("speak.confirm").unwrap_or(true) && trigger != "live");
            }
            if self.direction == Direction::Listen {
                leg.shared.voice_enabled.store(
                    cfg.get_bool("listen.voice").unwrap_or(false),
                    Ordering::SeqCst,
                );
            }
            leg.shared.fallback_local.store(
                cfg.get_bool("link.cloud.fallback_local").unwrap_or(true),
                Ordering::SeqCst,
            );
            // P2-4 fail-closed：首次告知未确认（默认 false）→ 不建连、不发音频。
            // 告知按供应商分别记账：换 provider 必须重新确认。
            let consent = cfg.get_bool(consent_key(leg.provider)).unwrap_or(false);
            leg.shared.consent_ok.store(consent, Ordering::SeqCst);
        }
        let provider = leg
            .as_ref()
            .map_or_else(|| provider_of(cfg), |l| l.provider);
        let consent = cfg.get_bool(consent_key(provider)).unwrap_or(false);
        let run = cfg.get_bool("run.enabled").unwrap_or(true);
        let cloud = scheme_of(cfg, self.direction) == Scheme::Cloud;
        let want = run && cloud && consent;
        let was = self.started.load(Ordering::SeqCst);
        if want && !was {
            self.started.store(true, Ordering::SeqCst);
            slot.start();
        } else if !want && was {
            self.started.store(false, Ordering::SeqCst);
            slot.stop();
        }
        if run && cloud && !consent {
            // 选了云端但还没确认告知：状态如实「未就绪」，采音挂起——不得静默回本地继续识别上屏。
            slot.mark_pending(link_mode_of(cfg, provider));
        } else if !run || !cloud {
            // 总闸关闭或切回本地方案：已无腿时也要同步解除挂起态。
            if !run && cloud {
                // spec/state-machine/05：`run.enabled=false` 时云端相位直接 `stopped`（含初始配置）。
                slot.mark_stopped(provider, link_mode_of(cfg, provider));
            }
        }
    }
}

/// 供应商内模式（`link_state` 快照用）；键缺省按各供应商默认（豆包 s2s / Gemini translate）。
fn link_mode_of(cfg: &Config, provider: Provider) -> Option<LinkMode> {
    match provider {
        Provider::Doubao => Some(
            match cfg.get_str("link.cloud.doubao.mode").unwrap_or("s2s") {
                "s2t" => LinkMode::S2t,
                _ => LinkMode::S2s,
            },
        ),
        Provider::Gemini => Some(
            match cfg.get_str("link.cloud.gemini.mode").unwrap_or("translate") {
                "live" => LinkMode::Live,
                _ => LinkMode::Translate,
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// #123：端口补丁缺省 `status` = `done`；失败终态（空文本）必须还原为 `failed`，
    /// 不能被读成「翻译成功但文本为空」。
    #[test]
    fn port_patch_treats_absent_status_as_done_and_keeps_failed() {
        use ptt_core::interpreter::{
            Direction, PatchField as CorePatchField, PatchStatus as CorePatchStatus, Scheme,
            SubtitlePatchEvent, Text,
        };
        let patch = |text: &str, status: Option<CorePatchStatus>| SubtitlePatchEvent {
            direction: Direction::Listen,
            utt_id: 7,
            scheme: Scheme::Local,
            field: CorePatchField::Translated,
            text: Text::new(text),
            status,
            origin: None,
        };

        assert_eq!(
            port_patch(&patch("译", None)).status,
            PatchStatus::Done,
            "缺省 status = done（旧生产者/黄金样例的语义）"
        );
        assert_eq!(
            port_patch(&patch("译", Some(CorePatchStatus::Done))).status,
            PatchStatus::Done
        );

        let failed = port_patch(&patch("", Some(CorePatchStatus::Failed)));
        assert_eq!(failed.status, PatchStatus::Failed, "失败终态必须还原");
        assert_eq!(failed.text.0, "", "失败终态不写正文");
    }

    /// 豆包未填 Key：建连前即判定为 `E_LINK_UNCONFIGURED`，绝不是 `E_LINK_AUTH`（后者只给服务端拒绝已提交凭据用）。
    #[tokio::test]
    async fn doubao_without_credentials_is_unconfigured_not_auth() {
        let mut c = DoubaoConnector {
            config: DoubaoConfig::new("", "en", "zh"),
        };
        match c.connect(0).await {
            Err(failure) => {
                assert_eq!(failure, LinkFailure::Unconfigured);
                assert_eq!(failure.kind().as_str(), "E_LINK_UNCONFIGURED");
            }
            Ok(_) => panic!("未填凭据不得建连"),
        }
    }

    /// 在 schema 默认值上打补丁，再过一遍校验（与真实加载同路径）。
    fn config_with(pairs: &[(&str, Value)]) -> Config {
        let mut root = Config::default().as_value().clone();
        for (path, value) in pairs {
            let keys: Vec<&str> = path.split('.').collect();
            let mut node = &mut root;
            for key in &keys[..keys.len() - 1] {
                node = node
                    .as_object_mut()
                    .and_then(|o| o.get_mut(*key))
                    .expect("路径前缀必须是对象");
            }
            node[keys[keys.len() - 1]] = value.clone();
        }
        Config::from_value(root).expect("补丁后的配置必须合法")
    }

    /// 票 15 P2-3：无腿时的 `stopped` 快照必须沿用当前配置供应商，不能硬编码 Gemini。
    #[test]
    fn no_leg_mark_stopped_uses_given_provider() {
        let slot = CloudLegSlot::new(Direction::Listen);
        slot.mark_stopped(Provider::Doubao, Some(LinkMode::S2s));
        let st = slot.link_state();
        assert_eq!(st.scheme, Scheme::Cloud);
        assert_eq!(st.provider, Some(Provider::Doubao));
        assert_eq!(st.phase, LinkPhase::Stopped);
    }

    fn doubao_cfg(over: &[(&str, Value)]) -> DoubaoConfig {
        let mut pairs = vec![
            ("link.cloud.provider", json!("doubao")),
            ("link.cloud.doubao.api_key", json!("test-api-key")),
            ("lang.peer", json!("en")),
            ("lang.mine", json!("zh")),
        ];
        pairs.extend_from_slice(over);
        let cfg = config_with(&pairs);
        match cloud_config(&cfg, Direction::Listen, &MemoryStore::new()).expect("豆包配置合法")
        {
            CloudConfig::Doubao(d) => d,
            CloudConfig::Gemini(_) => panic!("provider=doubao 必须映射成豆包"),
        }
    }

    /// 批 D：`link.cloud.keepalive_ms` → 云腿心跳周期。null / 缺省 → `None`（15s 默认）；
    /// 数字原样下传（越界夹取在运行时）；负数按缺省。
    #[test]
    fn keepalive_maps_from_config() {
        assert_eq!(keepalive_ms(&config_with(&[])), None);
        assert_eq!(
            keepalive_ms(&config_with(&[("link.cloud.keepalive_ms", json!(null))])),
            None
        );
        assert_eq!(
            keepalive_ms(&config_with(&[("link.cloud.keepalive_ms", json!(5_000))])),
            Some(5_000)
        );
    }

    #[test]
    fn provider_selects_the_right_config_branch() {
        let gemini = config_with(&[("link.cloud.gemini.project", json!("proj"))]);
        assert!(matches!(
            cloud_config(&gemini, Direction::Listen, &MemoryStore::new()),
            Ok(CloudConfig::Gemini(_))
        ));
        let doubao = config_with(&[
            ("link.cloud.provider", json!("doubao")),
            ("link.cloud.doubao.api_key", json!("k")),
        ]);
        assert!(matches!(
            cloud_config(&doubao, Direction::Listen, &MemoryStore::new()),
            Ok(CloudConfig::Doubao(_))
        ));
    }

    #[test]
    fn doubao_maps_credentials_mode_and_voice() {
        let d = doubao_cfg(&[
            ("link.cloud.doubao.app_key", json!("app")),
            ("link.cloud.doubao.access_key", json!("access")),
            (
                "link.cloud.doubao.voice",
                json!(ptt_link::doubao::VOICE_MALE),
            ),
            ("link.cloud.doubao.mode", json!("s2t")),
        ]);
        assert_eq!(d.api_key, "test-api-key");
        assert_eq!(d.app_key, "app");
        assert_eq!(d.access_key, "access");
        assert_eq!(d.voice, ptt_link::doubao::VOICE_MALE);
        assert_eq!(d.mode, DoubaoMode::S2t);
        // 旁听：对方是源，我是目标。
        assert_eq!(d.source_language, "en");
        assert_eq!(d.target_language, "zh");
    }

    #[test]
    fn doubao_language_direction_flips_for_speak() {
        let cfg = config_with(&[
            ("link.cloud.provider", json!("doubao")),
            ("link.cloud.doubao.api_key", json!("k")),
            ("lang.peer", json!("en")),
            ("lang.mine", json!("zh")),
        ]);
        let CloudConfig::Doubao(d) =
            cloud_config(&cfg, Direction::Speak, &MemoryStore::new()).expect("合法")
        else {
            panic!("豆包");
        };
        assert_eq!(d.source_language, "zh");
        assert_eq!(d.target_language, "en");
    }

    #[test]
    fn hotwords_on_off_and_empty_terms_are_projected_for_the_direction() {
        let cfg = config_with(&[
            (
                "hotwords.peer",
                json!([
                    {"term": "理赔", "target": "claim", "misheard": ["理培"]},
                    {"term": "已停用", "target": "off", "on": false},
                    {"term": "   ", "target": "blank"}
                ]),
            ),
            (
                "hotwords.mine",
                json!([{"term": "我的词", "target": "mine"}]),
            ),
        ]);
        let listen = glossary_from_config(&cfg, Direction::Listen);
        assert_eq!(listen.entries.len(), 1, "停用与空词条跳过");
        assert_eq!(listen.entries[0].written, "理赔");
        assert_eq!(listen.entries[0].translation, "claim");
        assert_eq!(listen.entries[0].misheard, vec!["理培".to_owned()]);
        assert!(listen.background.is_none(), "豆包不投会议背景");

        let speak = glossary_from_config(&cfg, Direction::Speak);
        assert_eq!(speak.entries.len(), 1);
        assert_eq!(speak.entries[0].written, "我的词");
    }

    #[test]
    fn consent_is_booked_per_provider() {
        assert_eq!(consent_key(Provider::Gemini), "link.cloud.consent.gemini");
        assert_eq!(consent_key(Provider::Doubao), "link.cloud.consent.doubao");
    }

    #[test]
    fn missing_credentials_fail_closed_without_echoing_any_key() {
        let cfg = config_with(&[
            ("link.cloud.provider", json!("doubao")),
            ("link.cloud.doubao.app_key", json!("only-app-no-access")),
        ]);
        let err = match cloud_config(&cfg, Direction::Listen, &MemoryStore::new()) {
            Err(reason) => reason,
            Ok(_) => panic!("缺凭据必须拒绝"),
        };
        assert!(
            !err.reason.contains("only-app-no-access"),
            "错误串不得回显凭据：{}",
            err.reason
        );
    }

    #[test]
    fn credential_error_from_doubao_config_is_redacted() {
        // 无 api_key、只给 app_key/access_key 缺失的组合 → validate 报错；消息只给枚举原因。
        let mut d = DoubaoConfig::new("", "en", "zh");
        d.app_key = "secret-app".to_owned();
        let err = d.validate().expect_err("缺凭据");
        let text = err.message().to_owned();
        assert!(!text.contains("secret-app"), "不得回显 app_key：{text}");
        assert!(!text.is_empty(), "必须给出可读原因");
    }

    use ptt_store::MemoryStore;

    fn live_cfg() -> Config {
        Config::from_value(json!({
            "link": {"cloud": {"gemini": {"mode": "live", "model": "gemini-live-test", "project": "p1"}}}
        }))
        .expect("配置应合法")
    }

    /// 票 23 输入侧：store 写一条带 target 的词 → `live_config()` 产物的 glossary 里真的出现它，
    /// 且按方向只取对应一侧（旁听=对方说，发言=我说）。
    #[test]
    fn store_glossary_words_reach_live_config_by_direction() {
        let cfg = live_cfg();
        let mut store = MemoryStore::new();
        let peer =
            super::super::glossary_svc::create(&mut store, "对方术语", Some("peer")).unwrap();
        super::super::glossary_svc::add_word(&mut store, &peer.id, "Zephyr").unwrap();
        super::super::glossary_svc::set_word(
            &mut store,
            &peer.id,
            "Zephyr",
            "微风",
            &["Zefir".to_string()],
            true,
        )
        .unwrap();
        let mine =
            super::super::glossary_svc::create(&mut store, "我方术语", Some("mine")).unwrap();
        super::super::glossary_svc::add_word(&mut store, &mine.id, "同传箱").unwrap();
        super::super::glossary_svc::set_word(
            &mut store,
            &mine.id,
            "同传箱",
            "interpreter box",
            &[],
            true,
        )
        .unwrap();

        let listen = live_config(&cfg, Direction::Listen, &store).unwrap();
        let zephyr = listen
            .glossary
            .entries
            .iter()
            .find(|e| e.written == "Zephyr")
            .expect("旁听方向应带上对方术语");
        assert_eq!(zephyr.translation, "微风");
        assert_eq!(zephyr.misheard, vec!["Zefir".to_string()]);
        assert!(
            !listen
                .glossary
                .entries
                .iter()
                .any(|e| e.written == "同传箱"),
            "旁听不得取我方术语"
        );

        let speak = live_config(&cfg, Direction::Speak, &store).unwrap();
        assert_eq!(
            speak.glossary.entries[0].translation, "interpreter box",
            "发言方向应带上我方术语"
        );
        assert!(
            !speak.glossary.entries.iter().any(|e| e.written == "Zephyr"),
            "发言不得取对方术语"
        );
    }

    /// 逐词关掉的词不交给 provider（整表开、行内关）。
    #[test]
    fn disabled_words_are_not_sent_to_the_provider() {
        let cfg = live_cfg();
        let mut store = MemoryStore::new();
        let t = super::super::glossary_svc::create(&mut store, "对方术语", Some("peer")).unwrap();
        super::super::glossary_svc::add_word(&mut store, &t.id, "Zephyr").unwrap();
        super::super::glossary_svc::set_word(&mut store, &t.id, "Zephyr", "微风", &[], false)
            .unwrap();
        let listen = live_config(&cfg, Direction::Listen, &store).unwrap();
        assert!(listen.glossary.entries.is_empty());
    }

    struct CaptureVoiceSink {
        rate: u32,
        written: Mutex<Vec<f32>>,
        ended: AtomicU64,
    }

    impl CaptureVoiceSink {
        fn new(rate: u32) -> Self {
            Self {
                rate,
                written: Mutex::new(Vec::new()),
                ended: AtomicU64::new(0),
            }
        }

        fn samples(&self) -> Vec<f32> {
            self.written
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl VirtualMicSink for CaptureVoiceSink {
        fn format(&self) -> ptt_platform::OutFormat {
            ptt_platform::OutFormat {
                sample_rate: self.rate,
                channels: 1,
            }
        }

        fn write(&self, samples: &[f32]) -> Result<(), crate::speak::ports::SpeakError> {
            self.written
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(samples);
            Ok(())
        }

        fn clear(&self) {}

        fn end_utterance(&self) {
            self.ended.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn test_voice_shared(speak_gate: Arc<SpeakGate>) -> Arc<CloudShared> {
        Arc::new(CloudShared {
            direction: Direction::Speak,
            cloud_profile: (Provider::Gemini, LinkMode::Translate),
            state: Mutex::new(LinkState::local(Direction::Speak)),
            subscribers: Mutex::new(Vec::new()),
            mode: AtomicU8::new(LEG_CLOUD),
            fallback_local: AtomicBool::new(true),
            consent_ok: AtomicBool::new(true),
            epoch: AtomicU64::new(0),
            out: RwLock::new(None),
            voice_enabled: AtomicBool::new(true),
            voice_muted: AtomicBool::new(false),
            tts_yield: AtomicBool::new(false),
            subtitle_locked: AtomicBool::new(false),
            gate: Arc::new(EchoGate::new(crate::speak::gate::GateCfg::default())),
            clock: Arc::new(crate::speak::MonotonicClock::new()),
            speak_gate: Some(speak_gate),
            audio_fault: AtomicBool::new(false),
            usage_row: Mutex::new(None),
            rebuild_error: Mutex::new(None),
            superseded: AtomicBool::new(false),
        })
    }

    /// 票 12：旁听腿的 `CloudShared`（无发言暂存闸、无方向门控）。
    fn test_listen_shared() -> Arc<CloudShared> {
        Arc::new(CloudShared {
            direction: Direction::Listen,
            cloud_profile: (Provider::Gemini, LinkMode::Translate),
            state: Mutex::new(LinkState::local(Direction::Listen)),
            subscribers: Mutex::new(Vec::new()),
            mode: AtomicU8::new(LEG_CLOUD),
            fallback_local: AtomicBool::new(true),
            consent_ok: AtomicBool::new(true),
            epoch: AtomicU64::new(0),
            out: RwLock::new(None),
            voice_enabled: AtomicBool::new(true),
            voice_muted: AtomicBool::new(false),
            tts_yield: AtomicBool::new(false),
            subtitle_locked: AtomicBool::new(false),
            gate: Arc::new(EchoGate::new(crate::speak::gate::GateCfg::default())),
            clock: Arc::new(crate::speak::MonotonicClock::new()),
            speak_gate: None,
            audio_fault: AtomicBool::new(false),
            usage_row: Mutex::new(None),
            rebuild_error: Mutex::new(None),
            superseded: AtomicBool::new(false),
        })
    }

    /// 票 12：旁听译音在 `PauseListenTts`（`tts_yield`）期间不出声；解除后只放解除之后到达的新帧，
    /// 不补播让路期间的旧句。能变红的点：`voice_loop` 的 `silent` 判据漏掉 `tts_yield`。
    #[test]
    fn listen_voice_respects_tts_yield() {
        let sink = Arc::new(CaptureVoiceSink::new(24_000));
        let alive = Arc::new(AtomicBool::new(true));
        let shared = test_listen_shared();
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn({
            let sink = Arc::clone(&sink) as Arc<dyn VirtualMicSink>;
            let alive = Arc::clone(&alive);
            let shared = Arc::clone(&shared);
            move || voice_loop(rx, sink, alive, shared)
        });

        let packet = |seq: u32| VoicePacket {
            epoch: 0,
            frame: VoiceFrame {
                direction: Direction::Listen,
                seq: u64::from(seq),
                sample_rate: 24_000,
                samples: Arc::from(vec![2_048_i16; 480]),
                is_last: true,
                utt_id: Some(u64::from(seq)),
            },
        };

        shared.tts_yield.store(true, Ordering::SeqCst);
        tx.send(packet(1)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(sink.samples().is_empty(), "让路期间不得写耳机");

        shared.tts_yield.store(false, Ordering::SeqCst);
        tx.send(packet(2)).unwrap();
        assert!(
            wait_until_sync(500, || !sink.samples().is_empty()),
            "让路解除后新到达的译音应恢复出声"
        );
        alive.store(false, Ordering::SeqCst);
        handle.join().expect("voice loop 线程应正常退出");
    }

    /// 让路在 `voice_loop` 阻塞于 `recv_timeout` 期间生效时，随后到达的那一块不得写进耳机（规格
    /// 05-link-phases §7「立即停声」）。能变红的点：写耳机前不再查 `voice_silent`，只靠循环开头那一次。
    #[test]
    fn listen_voice_yield_during_recv_wait_drops_the_next_block() {
        // Each round uses a fresh loop and channel. The yield flag is never cleared and the sender is
        // dropped after the packet, so `join` returns only once the loop has consumed the packet and
        // seen the disconnect. Checking the sink after the join cannot be fooled by a slow runner
        // (a packet consumed late, after the flag was cleared, used to fail this test spuriously).
        for round in 0..10_u32 {
            let sink = Arc::new(CaptureVoiceSink::new(24_000));
            let alive = Arc::new(AtomicBool::new(true));
            let shared = test_listen_shared();
            let (tx, rx) = mpsc::channel();
            let handle = std::thread::spawn({
                let sink = Arc::clone(&sink) as Arc<dyn VirtualMicSink>;
                let alive = Arc::clone(&alive);
                let shared = Arc::clone(&shared);
                move || voice_loop(rx, sink, alive, shared)
            });
            // 让循环越过开头的检查、停在 recv_timeout 里，再置让路并立刻送一块。
            std::thread::sleep(Duration::from_millis(3));
            shared.tts_yield.store(true, Ordering::SeqCst);
            tx.send(VoicePacket {
                epoch: 0,
                frame: VoiceFrame {
                    direction: Direction::Listen,
                    seq: u64::from(round),
                    sample_rate: 24_000,
                    samples: Arc::from(vec![2_048_i16; 480]),
                    is_last: true,
                    utt_id: Some(u64::from(round)),
                },
            })
            .unwrap();
            drop(tx);
            handle.join().expect("voice loop thread exits cleanly");
            assert!(
                sink.samples().is_empty(),
                "round {round}: a block arriving after the yield took effect must not reach the headphones"
            );
        }
    }

    /// 票 15 P1-1：运行中从已同意供应商切到未同意供应商时，新腿不得先 start（短暂建连/接音频），
    /// 应保持未启动并交 `configure` 走「未就绪」挂起态。能变红的点：`rebuild_if_needed` 只看
    /// `started` 就 `slot.start()`，新腿会发出 Start 命令去建连。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn switching_to_unconsented_provider_does_not_start_new_leg() {
        use super::super::pipeline::PipelineHandle;
        use std::sync::atomic::AtomicUsize;

        struct FailingConnector {
            connects: Arc<AtomicUsize>,
        }

        impl Connector for FailingConnector {
            fn connect(
                &mut self,
                _now_ms: u64,
            ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
                self.connects.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Err(LinkFailure::Config) })
            }
        }

        let connects = Arc::new(AtomicUsize::new(0));
        let maker: ConnectorMaker = {
            let connects = Arc::clone(&connects);
            Arc::new(move |_dir| {
                Box::new(FailingConnector {
                    connects: Arc::clone(&connects),
                }) as Box<dyn Connector>
            })
        };

        let gemini = config_with(&[
            ("run.enabled", json!(true)),
            ("link.listen.scheme", json!("cloud")),
            ("link.cloud.provider", json!("gemini")),
            ("link.cloud.consent.gemini", json!(true)),
            ("link.cloud.gemini.project", json!("proj")),
        ]);
        let doubao = config_with(&[
            ("run.enabled", json!(true)),
            ("link.listen.scheme", json!("cloud")),
            ("link.cloud.provider", json!("doubao")),
            ("link.cloud.doubao.api_key", json!("k")),
            ("link.cloud.consent.gemini", json!(true)),
            ("link.cloud.consent.doubao", json!(false)),
        ]);

        let store: Arc<super::super::SharedStore> =
            Arc::new(Mutex::new(Box::new(MemoryStore::new())));
        let sink = || Arc::new(CaptureVoiceSink::new(24_000)) as Arc<dyn VirtualMicSink>;
        let wiring = CloudWiring::build(
            &gemini,
            store,
            Some(maker),
            sink,
            sink,
            Arc::new(EchoGate::new(crate::speak::gate::GateCfg::default())),
            Arc::new(crate::speak::MonotonicClock::new()),
            &tokio::runtime::Handle::current(),
        );
        let lifecycle = CloudLifecycle::new(Arc::clone(&wiring), Direction::Listen);
        lifecycle.configure(&gemini);
        assert!(
            wait_until_sync(500, || connects.load(Ordering::SeqCst) == 1),
            "已同意供应商在运行态应正常启动并建连"
        );
        connects.store(0, Ordering::SeqCst);

        // 切到未同意的新供应商：新腿不得启动（不得发 Start 去建连）。
        lifecycle.configure(&doubao);
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(
            connects.load(Ordering::SeqCst),
            0,
            "未同意供应商的新腿不得启动建连"
        );
        let leg = wiring.listen.current().expect("新腿应已建好");
        assert_eq!(leg.provider, Provider::Doubao);
        assert!(leg.suspended(), "未同意告知时新腿应处于挂起（不接音频）");
        let st = leg.link_state();
        assert_eq!(st.scheme, Scheme::Cloud);
        assert_eq!(st.provider, Some(Provider::Doubao));
        assert_eq!(st.phase, LinkPhase::Idle);
        assert!(st.error.is_none(), "未同意不是失败，不得报 E_LINK_*");
    }

    fn wait_until_sync(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(ms) {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        cond()
    }

    /// 票 16：新配置建腿失败且旧腿仍在服务时，失败码挂到旧腿对外状态（不新增 IPC 字段），
    /// 下一次配置分发（含同一份失败配置再次保存）必须重试；修复后热重建成功、原因消失。
    /// 能变红的点：失败分支不挂 `link_state.error`；失败后仍 `set_built(Some(fp))` 导致不再重试。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rebuild_failure_keeps_old_leg_state_and_retries_on_next_dispatch() {
        use std::sync::atomic::AtomicUsize;

        struct NeverConnector;
        impl Connector for NeverConnector {
            fn connect(
                &mut self,
                _now_ms: u64,
            ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
                Box::pin(async { Err(LinkFailure::Config) })
            }
        }

        let builds = Arc::new(AtomicUsize::new(0));
        let maker: ConnectorMaker = {
            let builds = Arc::clone(&builds);
            Arc::new(move |_dir| {
                builds.fetch_add(1, Ordering::SeqCst);
                Box::new(NeverConnector) as Box<dyn Connector>
            })
        };

        // 起点：合法的 Gemini 云端配置，运行总闸关着（建腿不建连，测试不碰网络）。
        let good = config_with(&[
            ("run.enabled", json!(false)),
            ("link.listen.scheme", json!("cloud")),
            ("link.cloud.provider", json!("gemini")),
            ("link.cloud.gemini.project", json!("proj-ok")),
            ("link.cloud.consent.gemini", json!(true)),
        ]);
        let store: Arc<super::super::SharedStore> =
            Arc::new(Mutex::new(Box::new(MemoryStore::new())));
        let sink = || Arc::new(CaptureVoiceSink::new(24_000)) as Arc<dyn VirtualMicSink>;
        let wiring = CloudWiring::build(
            &good,
            store,
            Some(maker),
            sink,
            sink,
            Arc::new(EchoGate::new(crate::speak::gate::GateCfg::default())),
            Arc::new(crate::speak::MonotonicClock::new()),
            &tokio::runtime::Handle::current(),
        );
        let life = CloudLifecycle::new(Arc::clone(&wiring), Direction::Listen);
        let old = wiring.listen.current().expect("起点应建好旧腿");
        // 模拟旧腿正在服务（真实 live 要建连；这里只验证状态叠加与事件出口）。
        *old.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = LinkState {
            direction: Direction::Listen,
            scheme: Scheme::Cloud,
            provider: Some(Provider::Gemini),
            mode: Some(LinkMode::Translate),
            phase: LinkPhase::Live,
            error: None,
        };
        old.shared.mode.store(LEG_CLOUD, Ordering::SeqCst);
        let events = old.subscribe();

        // 新配置缺项目 ID：`CloudLeg::new` 校验失败（连接器已造出，可计构建次数）。
        let bad = config_with(&[
            ("run.enabled", json!(false)),
            ("link.listen.scheme", json!("cloud")),
            ("link.cloud.provider", json!("gemini")),
            ("link.cloud.gemini.project", json!("")),
            ("link.cloud.consent.gemini", json!(true)),
        ]);
        let before = builds.load(Ordering::SeqCst);
        life.rebuild_if_needed(&bad);
        assert!(
            Arc::ptr_eq(&old, &wiring.listen.current().expect("旧腿应继续服务")),
            "构建失败不得换掉仍可用的旧腿"
        );
        let st = wiring.listen.link_state();
        assert_eq!(st.phase, LinkPhase::Live, "旧腿相位保持不变");
        assert_eq!(
            st.error,
            Some(LinkError::Auth),
            "失败原因必须挂在仍服务的旧腿 link_state.error 上"
        );
        let ev = events
            .recv_timeout(Duration::from_millis(300))
            .expect("失败原因应作为 link_state 上报");
        match ev {
            InterpreterEvent::LinkState(s) => assert_eq!(s.error, Some(LinkError::Auth)),
            other => panic!("应上报 link_state，实际 {other:?}"),
        }

        let after_first = builds.load(Ordering::SeqCst);
        assert_eq!(after_first, before + 1, "失败配置也要真正尝试建腿");
        // 同一份失败配置再次分发：不得因指纹已记录而跳过重试。
        life.rebuild_if_needed(&bad);
        assert_eq!(
            builds.load(Ordering::SeqCst),
            after_first + 1,
            "同一失败指纹再次保存必须重试构建"
        );

        // 修复配置：热重建成功、换上新腿，旧腿上的失败原因清除。
        let fixed = config_with(&[
            ("run.enabled", json!(false)),
            ("link.listen.scheme", json!("cloud")),
            ("link.cloud.provider", json!("gemini")),
            ("link.cloud.gemini.project", json!("proj-ok-2")),
            ("link.cloud.consent.gemini", json!(true)),
        ]);
        life.rebuild_if_needed(&fixed);
        let new_leg = wiring.listen.current().expect("修复后应有新腿");
        assert!(!Arc::ptr_eq(&old, &new_leg), "修复后应热重建换腿");
        assert_eq!(
            new_leg.link_state().error,
            None,
            "恢复成功后不得残留失败原因"
        );
        let cleared = events
            .recv_timeout(Duration::from_millis(300))
            .expect("旧腿应上报一条清除原因的 link_state");
        match cleared {
            InterpreterEvent::LinkState(s) => assert_eq!(s.error, None, "恢复后原因应清除"),
            other => panic!("应上报 link_state，实际 {other:?}"),
        }
    }

    /// P2-2（评审 01c）：写设备恢复补发的 `link_state` 必须走对外快照，带上仍挂在本腿上的
    /// 重建失败码；否则前端按 `error=null` 清掉票 16 的「新配置没建成，仍用旧链路」横幅。
    /// 能变红的点：`note_audio_ok` 直接 clone `self.state`（未叠加 `rebuild_error`）。
    #[test]
    fn audio_recovery_keeps_rebuild_error_in_link_state() {
        let shared = test_listen_shared();
        *shared.state.lock().unwrap_or_else(PoisonError::into_inner) = LinkState {
            direction: Direction::Listen,
            scheme: Scheme::Cloud,
            provider: Some(Provider::Gemini),
            mode: Some(LinkMode::Translate),
            phase: LinkPhase::Live,
            error: None,
        };
        shared.audio_fault.store(true, Ordering::SeqCst);
        *shared
            .rebuild_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(LinkError::Auth);
        let (tx, rx) = mpsc::channel();
        shared
            .subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tx);

        shared.note_audio_ok();
        match rx
            .recv_timeout(Duration::from_millis(300))
            .expect("写设备恢复应补发 link_state")
        {
            InterpreterEvent::LinkState(s) => {
                assert_eq!(
                    s.error,
                    Some(LinkError::Auth),
                    "音频恢复事件不得冲掉票 16 的重建失败原因"
                );
            }
            other => panic!("应上报 link_state，实际 {other:?}"),
        }
    }

    /// 评审 01b P1：已被替换（或停稳超时）的旧腿，其 `EventSink` 事件必须全部丢弃，
    /// 不能在新腿 `connecting/live` 之后到达 IPC/字幕。能变红的点：删掉 `publish` 门控。
    #[test]
    fn superseded_leg_events_are_dropped() {
        let shared = test_listen_shared();
        let (tx, rx) = mpsc::channel();
        shared
            .subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tx);
        let (voice_tx, _voice_rx) = mpsc::channel();
        let mut sink = CloudSink {
            shared: Arc::clone(&shared),
            voice: voice_tx,
        };
        let live = LinkState {
            direction: Direction::Listen,
            scheme: Scheme::Cloud,
            provider: Some(Provider::Gemini),
            mode: Some(LinkMode::Translate),
            phase: LinkPhase::Live,
            error: None,
        };
        sink.publish(InterpreterEvent::LinkState(live.clone()));
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_ok(),
            "未替换腿的事件应正常扇出（正向对照）"
        );

        shared.superseded.store(true, Ordering::SeqCst);
        sink.publish(InterpreterEvent::LinkState(live));
        assert!(
            rx.recv_timeout(Duration::from_millis(100)).is_err(),
            "被替换的旧腿迟到事件必须丢弃"
        );
    }

    /// 评审 05 P2-7：命令队列有界；音频积压时丢最旧的音频，控制命令保留。
    /// 能变红的点：换回 unbounded 通道 / 队满直接丢新命令。
    #[test]
    fn cmd_queue_is_bounded_and_drops_oldest_audio() {
        let ch = CmdChannel::new();
        for _ in 0..(CMD_QUEUE_CAP * 4) {
            assert!(ch.send(Cmd::Audio(vec![7_i16; 320])));
        }
        assert_eq!(ch.len(), CMD_QUEUE_CAP, "音频命令不得无界堆积");
        // 队满时再投控制命令：必须被接收，且仍保持上限（挤掉最旧音频）。
        let (ack_tx, _ack_rx) = mpsc::channel();
        assert!(ch.send(Cmd::StopAndUnbind(ack_tx)));
        assert_eq!(ch.len(), CMD_QUEUE_CAP);
        // 收尾：队列里最后一条是控制命令（没有被音频挤掉）。
        let mut last_is_control = false;
        while let Some(cmd) = ch.pop() {
            last_is_control = matches!(cmd, Cmd::StopAndUnbind(_));
        }
        assert!(last_is_control, "控制命令必须保留到队尾");
    }

    /// 命令通道关闭后：`recv` 处理完在途命令即返回 None（驱动任务正常退出）。
    #[tokio::test]
    async fn cmd_queue_closes_after_in_flight() {
        let ch = CmdChannel::new();
        assert!(ch.send(Cmd::Tick(1)));
        ch.close();
        match ch.recv().await {
            Some(Cmd::Tick(1)) => {}
            other => panic!("关闭后仍应处理在途命令，实际 {}", other.is_some()),
        }
        assert!(ch.recv().await.is_none(), "关闭且队列空应返回 None");
        assert!(!ch.send(Cmd::Tick(2)), "关闭后不得再入队");
    }

    /// P2-4（评审 04）：无腿时从 cloud（构建失败/待建）切回 local，槽必须补发一条
    /// `link_state{scheme:"local"}`，否则界面一直停在云端标识。能变红的点：`clear_to_local`
    /// 只改内部 state、不发布。
    #[test]
    fn clear_to_local_publishes_local_link_state() {
        use std::sync::atomic::AtomicUsize;

        #[derive(Default)]
        struct Capture {
            publishes: AtomicUsize,
            seen_local: Mutex<Vec<LinkState>>,
        }

        impl CloudSlotBinder for Capture {
            fn bind(&self, _direction: Direction, _leg: Arc<CloudLeg>) {}
            fn publish(&self, _direction: Direction, event: InterpreterEvent) {
                self.publishes.fetch_add(1, Ordering::SeqCst);
                if let InterpreterEvent::LinkState(s) = event {
                    if s.scheme == Scheme::Local {
                        self.seen_local
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(s);
                    }
                }
            }
        }

        let slot = CloudLegSlot::new(Direction::Listen);
        let capture = Arc::new(Capture::default());
        slot.bind_with(Arc::clone(&capture) as Arc<dyn CloudSlotBinder>);
        let rx = slot.subscribe();
        // 无腿的云端失败态（例如新配置缺凭据）：最近一条对外状态是 cloud/idle+error。
        slot.set_failure(LinkState {
            direction: Direction::Listen,
            scheme: Scheme::Cloud,
            provider: Some(Provider::Doubao),
            mode: Some(LinkMode::S2s),
            phase: LinkPhase::Idle,
            error: Some(LinkError::Unconfigured),
        });
        rx.try_recv().expect("先消费 set_failure 的既有事件");

        slot.clear_to_local();

        let ev = rx
            .recv_timeout(Duration::from_millis(300))
            .expect("切回本地应给槽订阅者补发 link_state");
        match ev {
            InterpreterEvent::LinkState(s) => assert_eq!(s, LinkState::local(Direction::Listen)),
            other => panic!("应上报 link_state，实际 {other:?}"),
        }
        assert_eq!(
            capture
                .seen_local
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len(),
            1,
            "槽级 binder 也必须收到 local 快照（界面的方案标识来源）"
        );
    }

    /// M10-B：在首帧 `VoiceFrame` 到达之前提前调用 `release_utt`（中间隔着多个 20ms 空闲节拍），
    /// 空闲节拍不得把放行决定覆写成 `Hold`，随后到达的该句译音必须顺利写出。
    #[test]
    fn m10b_early_release_survives_idle_ticks_before_first_voice_frame() {
        let gate = Arc::new(SpeakGate::new(true));
        let sink = Arc::new(CaptureVoiceSink::new(24_000));
        let alive = Arc::new(AtomicBool::new(true));
        let shared = test_voice_shared(Arc::clone(&gate));
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn({
            let sink = Arc::clone(&sink) as Arc<dyn VirtualMicSink>;
            let alive = Arc::clone(&alive);
            let shared = Arc::clone(&shared);
            move || voice_loop(rx, sink, alive, shared)
        });

        gate.release_utt(1);
        // 故意等待多个 20ms 空闲节拍再送首帧。
        std::thread::sleep(Duration::from_millis(90));
        tx.send(VoicePacket {
            epoch: gate.epoch(),
            frame: VoiceFrame {
                direction: Direction::Speak,
                seq: 1,
                sample_rate: 24_000,
                samples: Arc::from(vec![8_000_i16; 240]),
                is_last: true,
                utt_id: Some(1),
            },
        })
        .unwrap();

        assert!(
            wait_until_sync(500, || !sink.samples().is_empty()),
            "提前放行后到来的首帧必须写出到虚拟麦"
        );
        alive.store(false, Ordering::SeqCst);
        drop(tx);
        handle.join().expect("voice 播放线程不得 panic");
    }

    /// M10-C：第 1 句译音在闸内等待确认时，第 2 句的译音到达并被 `discard_utt(2)` 丢弃，
    /// 随后确认第 1 句（`release_utt(1)`）——虚拟麦只能收到第 1 句的音频，绝不能被清空或混入第 2 句。
    #[test]
    fn m10c_discarding_second_utterance_preserves_first_and_never_writes_second() {
        let gate = Arc::new(SpeakGate::new(true));
        let sink = Arc::new(CaptureVoiceSink::new(24_000));
        let alive = Arc::new(AtomicBool::new(true));
        let shared = test_voice_shared(Arc::clone(&gate));
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn({
            let sink = Arc::clone(&sink) as Arc<dyn VirtualMicSink>;
            let alive = Arc::clone(&alive);
            let shared = Arc::clone(&shared);
            move || voice_loop(rx, sink, alive, shared)
        });

        // 第 1 句译音到达并进入暂存。
        tx.send(VoicePacket {
            epoch: gate.epoch(),
            frame: VoiceFrame {
                direction: Direction::Speak,
                seq: 1,
                sample_rate: 24_000,
                samples: Arc::from(vec![4_096_i16; 480]),
                is_last: true,
                utt_id: Some(1),
            },
        })
        .unwrap();
        assert!(wait_until_sync(300, || gate.active()), "第 1 句应进入暂存");

        // 第 2 句译音到达，随后被丢弃（也覆盖先丢弃再到达的场景：第 2 句分成两帧，丢弃夹在中间）。
        tx.send(VoicePacket {
            epoch: gate.epoch(),
            frame: VoiceFrame {
                direction: Direction::Speak,
                seq: 2,
                sample_rate: 24_000,
                samples: Arc::from(vec![16_384_i16; 240]),
                is_last: false,
                utt_id: Some(2),
            },
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(40));
        gate.discard_utt(2);
        tx.send(VoicePacket {
            epoch: gate.epoch(),
            frame: VoiceFrame {
                direction: Direction::Speak,
                seq: 3,
                sample_rate: 24_000,
                samples: Arc::from(vec![16_384_i16; 240]),
                is_last: true,
                utt_id: Some(2),
            },
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(sink.samples().is_empty(), "确认第 1 句前不得写入任何样本");

        // 确认第 1 句：只能写出第 1 句的 480 个样本（约 0.125），绝不能混入第 2 句（约 0.5）。
        gate.release_utt(1);
        assert!(
            wait_until_sync(500, || sink.samples().len() == 480),
            "确认第 1 句后必须完整写出第 1 句样本，实际={}",
            sink.samples().len()
        );
        std::thread::sleep(Duration::from_millis(50));
        let written = sink.samples();
        assert_eq!(written.len(), 480);
        assert!(
            written.iter().all(|s| (*s - 0.125).abs() < 1e-3),
            "写出的样本必须全部来自第 1 句，不得混入第 2 句"
        );

        alive.store(false, Ordering::SeqCst);
        drop(tx);
        handle.join().expect("voice 播放线程不得 panic");
    }
}
