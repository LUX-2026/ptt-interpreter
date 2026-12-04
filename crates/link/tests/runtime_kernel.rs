//! 云腿运行时内核（卡 04a）：假传输 + 假时钟覆盖 setup 门、双路字幕、重连阶梯、
//! 会话轮换与译音尾部裁剪。所有时间由测试显式给出，不读系统时钟。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use ptt_core::interpreter::{
    DegradedEvent, DegradedReason, Direction, InterpreterEvent, LinkError, LinkPhase, Scheme,
    SubtitleStage,
};
use ptt_link::assembler::{IdentityNormalizer, TextNormalizer};
use ptt_link::error::{AuthReason, DropReason, LinkFailure, OfflineReason};
use ptt_link::protocol::LiveConfig;
use ptt_link::runtime::{
    CloudRuntime, Connector, EventSink, UsageSnapshot, HEARTBEAT_MISS_LIMIT, HEARTBEAT_MS,
};
use ptt_link::session::{BoxFuture, Transport, WireFrame};
use serde_json::json;

/// 运行时捕获的全部事件（测试看序列用）。
type Events = Arc<Mutex<Vec<InterpreterEvent>>>;
/// `runtime` 夹具：运行时 + 事件 + 每次建连的时刻。
type ConnectTimes = Arc<Mutex<Vec<u64>>>;
type Rig = (CloudRuntime, Events, ConnectTimes);
/// `half_open_runtime` 夹具：运行时 + 入站帧计数 + ping 计数 + 事件。
type HalfOpenRig = (CloudRuntime, Arc<AtomicU64>, Arc<AtomicU64>, Events);

// ---------- 假传输 ----------

#[derive(Clone)]
enum Step {
    Line(String),
    Pending,
    Closed,
}

#[derive(Clone, Default)]
struct Script {
    steps: Arc<Mutex<VecDeque<Step>>>,
    outbound: Arc<Mutex<Vec<String>>>,
}

impl Script {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: Arc::new(Mutex::new(steps.into())),
            outbound: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn outbound(&self) -> Vec<String> {
        self.outbound.lock().unwrap().clone()
    }
}

struct ScriptTransport(Script);

impl Transport for ScriptTransport {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        if let WireFrame::Text(text) = frame {
            self.0.outbound.lock().unwrap().push(text);
        }
        Box::pin(async { Ok(()) })
    }

    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        let step = self
            .0
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Step::Closed);
        Box::pin(async move {
            match step {
                Step::Line(text) => Ok(Some(WireFrame::Text(text))),
                Step::Closed => Ok(None),
                Step::Pending => {
                    futures_util::future::pending::<()>().await;
                    Ok(None)
                }
            }
        })
    }
}

struct ScriptConnector {
    scripts: VecDeque<Script>,
    connects_at: Arc<Mutex<Vec<u64>>>,
}

impl ScriptConnector {
    fn new(scripts: Vec<Script>) -> (Self, Arc<Mutex<Vec<u64>>>) {
        let connects_at = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                scripts: scripts.into(),
                connects_at: connects_at.clone(),
            },
            connects_at,
        )
    }
}

impl Connector for ScriptConnector {
    fn connect(&mut self, now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        self.connects_at.lock().unwrap().push(now_ms);
        let script = self
            .scripts
            .pop_front()
            .unwrap_or_else(|| Script::new(vec![Step::Closed]));
        Box::pin(async move { Ok(Box::new(ScriptTransport(script)) as Box<dyn Transport>) })
    }
}

/// 可中途追加的脚本（票 07 用量时序）：队列空时挂起，不判断连。
#[derive(Clone, Default)]
struct LiveScript {
    steps: Arc<Mutex<VecDeque<Step>>>,
}

impl LiveScript {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: Arc::new(Mutex::new(steps.into())),
        }
    }

    fn push(&self, step: Step) {
        self.steps.lock().unwrap().push_back(step);
    }
}

struct LiveScriptTransport(LiveScript);

impl Transport for LiveScriptTransport {
    fn send_frame(&mut self, _frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        Box::pin(async { Ok(()) })
    }

    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        let step = self.0.steps.lock().unwrap().pop_front();
        Box::pin(async move {
            match step {
                Some(Step::Line(text)) => Ok(Some(WireFrame::Text(text))),
                Some(Step::Closed) => Ok(None),
                _ => std::future::pending::<Result<Option<WireFrame>, LinkFailure>>().await,
            }
        })
    }
}

struct LiveScriptConnector(LiveScript);

impl Connector for LiveScriptConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        let script = self.0.clone();
        Box::pin(async move { Ok(Box::new(LiveScriptTransport(script)) as Box<dyn Transport>) })
    }
}

struct FailingConnector {
    failure: LinkFailure,
    connects_at: Arc<Mutex<Vec<u64>>>,
}
impl Connector for FailingConnector {
    fn connect(&mut self, now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        self.connects_at.lock().unwrap().push(now_ms);
        let failure = self.failure;
        Box::pin(async move { Err(failure) })
    }
}

/// 按脚本逐次给出「成功（带传输）或失败」的建连结果，用于限流闸测试。
enum Outcome {
    Ok(Script),
    Fail(LinkFailure),
}

struct QueuedConnector {
    outcomes: VecDeque<Outcome>,
    connects_at: Arc<Mutex<Vec<u64>>>,
}

impl QueuedConnector {
    fn new(outcomes: Vec<Outcome>) -> (Self, ConnectTimes) {
        let connects_at = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                outcomes: outcomes.into(),
                connects_at: connects_at.clone(),
            },
            connects_at,
        )
    }
}

impl Connector for QueuedConnector {
    fn connect(&mut self, now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        self.connects_at.lock().unwrap().push(now_ms);
        match self
            .outcomes
            .pop_front()
            .unwrap_or(Outcome::Fail(LinkFailure::Drop(DropReason::Closed)))
        {
            Outcome::Ok(script) => {
                Box::pin(async move { Ok(Box::new(ScriptTransport(script)) as Box<dyn Transport>) })
            }
            Outcome::Fail(failure) => Box::pin(async move { Err(failure) }),
        }
    }
}

/// 「只发不收」的假传输：交完 `setupComplete` 后永远不再有入站帧，但发送始终成功。
/// 用于心跳破坏性自检——没有主动心跳时，这种半开连接会永远停在 `live`。
struct HalfOpenTransport {
    setup_delivered: bool,
    inbound: Arc<AtomicU64>,
    pings: Arc<AtomicU64>,
    supports: bool,
}

impl Transport for HalfOpenTransport {
    fn send_frame(&mut self, _frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        Box::pin(async { Ok(()) })
    }

    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        if !self.setup_delivered {
            self.setup_delivered = true;
            return Box::pin(async {
                Ok(Some(WireFrame::Text(r#"{"setupComplete":{}}"#.to_owned())))
            });
        }
        // 永远没有下一条入站帧。
        Box::pin(async { std::future::pending::<Result<Option<WireFrame>, LinkFailure>>().await })
    }

    fn supports_heartbeat(&self) -> bool {
        self.supports
    }

    fn inbound_seq(&self) -> u64 {
        self.inbound.load(Ordering::SeqCst)
    }

    fn send_ping(&mut self) -> BoxFuture<'_, Result<(), LinkFailure>> {
        self.pings.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

struct HalfOpenConnector(Option<HalfOpenTransport>);

impl Connector for HalfOpenConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        let transport = self.0.take().expect("测试只建连一次");
        Box::pin(async move { Ok(Box::new(transport) as Box<dyn Transport>) })
    }
}

fn half_open_runtime(supports: bool) -> HalfOpenRig {
    let inbound = Arc::new(AtomicU64::new(0));
    let pings = Arc::new(AtomicU64::new(0));
    let events = Arc::new(Mutex::new(Vec::new()));
    let transport = HalfOpenTransport {
        setup_delivered: false,
        inbound: inbound.clone(),
        pings: pings.clone(),
        supports,
    };
    let rt = CloudRuntime::new(
        Direction::Listen,
        cfg(),
        Arc::new(IdentityNormalizer) as Arc<dyn TextNormalizer>,
        Box::new(HalfOpenConnector(Some(transport))),
        Box::new(CollectSink(events.clone())),
    )
    .unwrap();
    (rt, inbound, pings, events)
}

// ---------- 假订阅端 ----------

struct CollectSink(Events);

impl EventSink for CollectSink {
    fn publish(&mut self, event: InterpreterEvent) {
        self.0.lock().unwrap().push(event);
    }
}

type Usages = Arc<Mutex<Vec<UsageSnapshot>>>;

/// 除事件外还收集用量回调（票 07）。
struct UsageSink {
    events: Events,
    usages: Usages,
}

impl EventSink for UsageSink {
    fn publish(&mut self, event: InterpreterEvent) {
        self.events.lock().unwrap().push(event);
    }

    fn usage(&mut self, usage: UsageSnapshot) {
        self.usages.lock().unwrap().push(usage);
    }
}

fn runtime_with_usage(script: LiveScript) -> (CloudRuntime, Usages) {
    let events: Events = Arc::new(Mutex::new(Vec::new()));
    let usages: Usages = Arc::new(Mutex::new(Vec::new()));
    let rt = CloudRuntime::new(
        Direction::Listen,
        cfg(),
        Arc::new(IdentityNormalizer) as Arc<dyn TextNormalizer>,
        Box::new(LiveScriptConnector(script)),
        Box::new(UsageSink {
            events,
            usages: usages.clone(),
        }),
    )
    .unwrap();
    (rt, usages)
}

// ---------- 消息构造 ----------

fn line(v: serde_json::Value) -> Step {
    Step::Line(v.to_string())
}

fn setup_complete() -> Step {
    line(json!({"setupComplete": {}}))
}

fn input(text: &str) -> Step {
    line(json!({"serverContent": {"inputTranscription": {"text": text}}}))
}

fn output(text: &str) -> Step {
    line(json!({"serverContent": {"outputTranscription": {"text": text}}}))
}

fn turn_complete() -> Step {
    line(json!({"serverContent": {"turnComplete": true}}))
}

fn interrupted() -> Step {
    line(json!({"serverContent": {"interrupted": true}}))
}

fn go_away() -> Step {
    line(json!({"goAway": {"timeLeft": "5s"}}))
}

fn go_away_in(time_left: &str) -> Step {
    line(json!({"goAway": {"timeLeft": time_left}}))
}

fn audio(samples: &[i16]) -> Step {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    line(json!({"serverContent": {"modelTurn": {"parts": [{
        "inlineData": {"mimeType": "audio/pcm;rate=24000", "data": data}
    }]}}}))
}

fn cfg() -> LiveConfig {
    LiveConfig::translate("p1", "en")
}

fn runtime(scripts: Vec<Script>) -> Rig {
    let (connector, connects_at) = ScriptConnector::new(scripts);
    let events = Arc::new(Mutex::new(Vec::new()));
    let rt = CloudRuntime::new(
        Direction::Listen,
        cfg(),
        Arc::new(IdentityNormalizer) as Arc<dyn TextNormalizer>,
        Box::new(connector),
        Box::new(CollectSink(events.clone())),
    )
    .unwrap();
    (rt, events, connects_at)
}

fn queued_runtime(outcomes: Vec<Outcome>) -> (CloudRuntime, Events, ConnectTimes) {
    let (connector, connects_at) = QueuedConnector::new(outcomes);
    let events = Arc::new(Mutex::new(Vec::new()));
    let rt = CloudRuntime::new(
        Direction::Listen,
        cfg(),
        Arc::new(IdentityNormalizer) as Arc<dyn TextNormalizer>,
        Box::new(connector),
        Box::new(CollectSink(events.clone())),
    )
    .unwrap();
    (rt, events, connects_at)
}

fn states(events: &Events) -> Vec<LinkPhase> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::LinkState(s) => Some(s.phase),
            _ => None,
        })
        .collect()
}

/// 取唯一的一条 `degraded` 事件（没有则 None）。
fn degraded(events: &Events) -> Option<DegradedEvent> {
    events.lock().unwrap().iter().find_map(|e| match e {
        InterpreterEvent::Degraded(d) => Some(*d),
        _ => None,
    })
}

/// 取唯一的一条 `link_recovered` 事件（没有则 None）。
fn recovered(events: &Events) -> Option<ptt_core::interpreter::LinkRecoveredEvent> {
    events.lock().unwrap().iter().find_map(|e| match e {
        InterpreterEvent::LinkRecovered(r) => Some(*r),
        _ => None,
    })
}

fn finals(events: &Events) -> Vec<(u32, String, Option<String>)> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::SubtitleFinal(f) => Some((
                f.origin.unwrap_or(u32::MAX),
                f.raw.as_str().to_owned(),
                f.translated.as_ref().map(|t| t.as_str().to_owned()),
            )),
            _ => None,
        })
        .collect()
}

fn voice(events: &Events) -> Vec<(u64, bool, Vec<i16>)> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::VoiceFrame(v) => Some((v.seq, v.is_last, v.samples.to_vec())),
            _ => None,
        })
        .collect()
}

/// 译音帧的句标识（`VoiceFrame.utt_id`，spec/ipc/19：来自方案内 origin）。
fn voice_utts(events: &Events) -> Vec<Option<u64>> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::VoiceFrame(v) => Some(v.utt_id),
            _ => None,
        })
        .collect()
}

/// 取指定译文文本的 `SubtitleFinal` 的 `utt_id`（没有则 None）。
fn translated_final_utt(events: &Events, text: &str) -> Option<u64> {
    events.lock().unwrap().iter().find_map(|e| match e {
        InterpreterEvent::SubtitleFinal(f)
            if f.translated.as_ref().is_some_and(|t| t.as_str() == text) =>
        {
            Some(f.utt_id)
        }
        _ => None,
    })
}

// ---------- 测试 ----------

#[tokio::test]
async fn setup_gate_holds_audio_until_setup_complete() {
    let script = Script::new(vec![
        Step::Pending,
        Step::Pending,
        setup_complete(),
        Step::Pending,
    ]);
    let shared = script.clone();
    let (mut rt, events, _) = runtime(vec![script]);

    rt.start(0).await;
    // 还没收到 setupComplete：连接中，不得进入 live。
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Connecting);
    assert!(!states(&events).contains(&LinkPhase::Live));

    // 送一块 100ms 音频；setup 门未过前不得写进传输。
    rt.feed_audio(&vec![7_i16; 1_600]);
    rt.tick(1).await;
    assert!(shared
        .outbound()
        .iter()
        .all(|m| !m.contains("realtimeInput")));

    // 第二个 tick 收到 setupComplete → live；再一个 tick 才送出音频。
    rt.tick(2).await;
    assert_eq!(rt.phase(), LinkPhase::Live);
    rt.tick(3).await;
    let out = shared.outbound();
    assert_eq!(out.len(), 2, "一条 setup + 一条音频，实际 {out:?}");
    assert!(out[1].contains("realtimeInput") && out[1].contains("audio/pcm;rate=16000"));
}

#[tokio::test]
async fn usage_flushes_real_audio_and_provider_tokens_at_sentence_end() {
    // 票 07 句末写入：音频按真正送出的 16k 采样换算，token 取供应商回报值。
    let script = LiveScript::new(vec![setup_complete()]);
    let (mut rt, usages) = runtime_with_usage(script.clone());
    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    // 1s 上行音频：本 tick 全部出队后才计入。
    rt.feed_audio(&vec![7_i16; 16_000]);
    rt.tick(2).await;

    script.push(input("hello"));
    script.push(output("你好"));
    script.push(line(
        json!({"usageMetadata": {"promptTokenCount": 120, "responseTokenCount": 40}}),
    ));
    rt.tick(3).await;
    assert!(
        usages.lock().unwrap().is_empty(),
        "句末之前不得刷用量（只在句末/断连写）"
    );

    script.push(turn_complete());
    rt.tick(4).await;

    let got = usages.lock().unwrap().clone();
    assert_eq!(
        got,
        vec![UsageSnapshot {
            audio_ms: 1_000,
            in_tokens: 120,
            out_tokens: 40,
        }],
        "句末应上报真实上行时长与供应商 token"
    );
}

#[tokio::test]
async fn usage_flushes_on_disconnect_without_sentence_end() {
    // 票 07 断连写入：一轮尚未句末就断连，已上行时长也必须刷出去。
    let script = LiveScript::new(vec![setup_complete()]);
    let (mut rt, usages) = runtime_with_usage(script.clone());
    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    rt.feed_audio(&vec![7_i16; 8_000]); // 0.5s
    rt.tick(2).await;

    script.push(Step::Closed);
    rt.tick(3).await;

    let got = usages.lock().unwrap().clone();
    assert_eq!(
        got.last().copied(),
        Some(UsageSnapshot {
            audio_ms: 500,
            in_tokens: 0,
            out_tokens: 0,
        }),
        "断连应刷新已上行时长（token 未回报即 0）"
    );
    assert_ne!(rt.phase(), LinkPhase::Live, "断连后不得仍停在 live");
}

#[tokio::test]
async fn cloud_does_not_finalize_on_local_silence_before_server_turn_complete() {
    // 卡 20：云端腿句边界只认服务端 final。本机没有上行音频（本地静音），但服务端已推一句、
    // 还没 turnComplete —— 1.4s 内不得定稿（空闲兜底阈值 1.5s 按服务端转写计，不按本地静音）。
    let script = Script::new(vec![
        setup_complete(),
        input("hello"),
        output("你好"),
        Step::Pending,
    ]);
    let (mut rt, events, _) = runtime(vec![script]);
    rt.start(0).await;
    for i in 1..=14 {
        rt.tick(i * 100).await;
    }
    assert!(
        finals(&events).is_empty(),
        "服务端 final 前不得用本地静音补发定稿：{:?}",
        finals(&events)
    );
}

#[tokio::test]
async fn dual_lane_drafts_finals_and_interrupt_share_origin_per_turn() {
    let script = Script::new(vec![
        setup_complete(),
        input("你好"),
        output("Hello"),
        input("，世界。"),
        input("半句"),
        output("half"),
        interrupted(),
        Step::Pending,
    ]);
    let (mut rt, events, _) = runtime(vec![script]);
    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    let drafts: Vec<(u32, Option<String>, Option<String>)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::SubtitleDraft(d) => Some((
                d.origin.unwrap_or(u32::MAX),
                d.raw.as_ref().map(|t| t.as_str().to_owned()),
                d.translated.as_ref().map(|t| t.as_str().to_owned()),
            )),
            _ => None,
        })
        .collect();
    assert!(!drafts.is_empty(), "两路都应有草稿");
    assert!(drafts
        .iter()
        .all(|(origin, _, _)| *origin == 0 || *origin == 1));

    let finals: Vec<(u32, String, Option<String>, bool)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::SubtitleFinal(f) => Some((
                f.origin.unwrap_or(u32::MAX),
                f.raw.as_str().to_owned(),
                f.translated.as_ref().map(|t| t.as_str().to_owned()),
                f.interrupted,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        finals,
        vec![
            (
                0,
                "你好，世界。".to_owned(),
                Some("Hello".to_owned()),
                false
            ),
            // 卡 20：打断时在途句照常定稿并标 interrupted，不整句丢弃。
            (1, "半句".to_owned(), Some("half".to_owned()), true),
        ],
        "标点收尾定稿；打断按收尾定稿并带 interrupted 标记"
    );

    let cancels: Vec<(u32, SubtitleStage)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::SubtitleDraft(d) if d.stage == SubtitleStage::Cancel => {
                Some((d.origin.unwrap_or(u32::MAX), d.stage))
            }
            _ => None,
        })
        .collect();
    assert!(cancels.is_empty(), "打断不再按取消处理");
}

#[tokio::test]
async fn origin_survives_reconnect_and_voice_seq_restarts() {
    let first = Script::new(vec![
        setup_complete(),
        input("第一句"),
        output("first"),
        audio(&[9_i16; 480]),
        turn_complete(),
        Step::Closed,
    ]);
    let second = Script::new(vec![
        setup_complete(),
        input("第二句"),
        output("second"),
        audio(&[8_i16; 480]),
        turn_complete(),
        Step::Pending,
    ]);
    let (mut rt, events, _) = runtime(vec![first, second]);

    rt.start(0).await;
    rt.tick(0).await; // handshake → live
    rt.tick(1).await; // 第一句 + 关闭
    assert_eq!(rt.phase(), LinkPhase::Reconnecting);

    // 阶梯第 1 档 0ms：同一时刻即可重试；新会话 setup 完成后回到 live。
    rt.tick(1).await; // connect 第二次
    rt.tick(1).await; // handshake
    assert_eq!(rt.phase(), LinkPhase::Live);
    rt.tick(2).await; // 第二句

    assert_eq!(
        finals(&events),
        vec![
            (0, "第一句".to_owned(), Some("first".to_owned())),
            (1, "第二句".to_owned(), Some("second".to_owned())),
        ],
        "重连不清零 origin"
    );
    let voice = voice(&events);
    assert_eq!(voice.len(), 2);
    assert_eq!(voice[0].0, 0, "首段第一帧 seq=0");
    assert_eq!(voice[1].0, 0, "重连后 seq 从 0 重新计数");
    assert_eq!(
        states(&events),
        vec![
            LinkPhase::Connecting,
            LinkPhase::Live,
            LinkPhase::Reconnecting,
            LinkPhase::Live,
        ]
    );
}

#[tokio::test]
async fn reconnect_success_emits_link_recovered_and_never_degraded() {
    // fix-04：断线后自动重建成功必须发 `link_recovered`（供「已重启，本场继续」），
    // 且同一次断线不得误报 `degraded`；`link_state{live}` 先于恢复事实。
    let first = Script::new(vec![setup_complete(), Step::Closed]);
    let second = Script::new(vec![setup_complete(), Step::Pending]);
    let (mut rt, events, _) = runtime(vec![first, second]);

    rt.start(0).await;
    rt.tick(0).await; // 首次建连 → live（这不是“重启”，不得发 recovered）
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert!(recovered(&events).is_none(), "首次建连不算重启");

    rt.tick(1).await; // 服务端关闭 → reconnecting
    assert_eq!(rt.phase(), LinkPhase::Reconnecting);
    assert!(
        degraded(&events).is_none(),
        "可重试断线先走重建，不立刻降级"
    );

    rt.tick(1).await; // 阶梯第 1 档立即重连
    rt.tick(1).await; // 新会话 setup → live
    assert_eq!(rt.phase(), LinkPhase::Live);

    let r = recovered(&events).expect("重建成功应发 link_recovered");
    assert_eq!(r.direction, Direction::Listen);
    assert_eq!(r.attempts, 0, "断线后第一拍即恢复，阶梯失败 0 次");
    assert!(
        degraded(&events).is_none(),
        "重建成功不得误报 degraded（与降级提示互斥）"
    );

    let order: Vec<&str> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::LinkState(s) if s.phase == LinkPhase::Live => Some("live"),
            InterpreterEvent::LinkRecovered(_) => Some("recovered"),
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        vec!["live", "live", "recovered"],
        "首次 live + 重建 live 后才是 recovered；恢复事实不得先于 live"
    );
}

#[tokio::test]
async fn reconnect_ladder_is_replicated_value_by_value_and_expires_to_offline_when_never_live() {
    let connects_at = Arc::new(Mutex::new(Vec::new()));
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut rt = CloudRuntime::new(
        Direction::Listen,
        cfg(),
        Arc::new(IdentityNormalizer) as Arc<dyn TextNormalizer>,
        Box::new(FailingConnector {
            failure: LinkFailure::Offline(OfflineReason::Other),
            connects_at: connects_at.clone(),
        }),
        Box::new(CollectSink(events.clone())),
    )
    .unwrap();

    // 首次连接失败（now=0）→ 进入重连；预算 30s、阶梯从第 1 档 0ms 起。
    rt.start(0).await;
    assert_eq!(rt.phase(), LinkPhase::Reconnecting);

    for now in [
        0_u64, 1, 250, 750, 1_750, 3_750, 7_750, 11_750, 15_750, 19_750, 23_750, 27_750, 30_000,
    ] {
        rt.tick(now).await;
    }

    let times = connects_at.lock().unwrap().clone();
    assert_eq!(
        times,
        vec![0, 0, 250, 750, 1_750, 3_750, 7_750, 11_750, 15_750, 19_750, 23_750, 27_750],
        "阶梯必须是 0/250/500/1k/2k/4k（破坏性自检：改成固定 1s 这里会红）"
    );
    assert_eq!(rt.phase(), LinkPhase::Degraded);
    // 失败注入矩阵 2026-11-28：本场从未 live → 终端码是 E_LINK_OFFLINE（建连失败），
    // 不是 E_LINK_DROP（那会让用户看到「连接断了」而其实从未连上）。
    let d = degraded(&events).expect("应发布 degraded");
    assert_eq!(d.code, LinkError::Offline);
    assert_eq!(d.reason, None);
    let last = events.lock().unwrap().last().cloned().unwrap();
    match last {
        InterpreterEvent::LinkState(s) => {
            assert_eq!(s.phase, LinkPhase::Degraded);
            assert_eq!(s.error, Some(LinkError::Offline));
        }
        other => panic!("最后一条应是 degraded link_state，实际 {other:?}"),
    }
}

/// 失败注入矩阵 2026-11-28：建连阶段 DNS 失败耗尽预算 → `E_LINK_OFFLINE.reason=dns`。
#[tokio::test]
async fn never_live_dns_exhaustion_degrades_offline_with_dns_reason() {
    let connects_at = Arc::new(Mutex::new(Vec::new()));
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut rt = CloudRuntime::new(
        Direction::Listen,
        cfg(),
        Arc::new(IdentityNormalizer) as Arc<dyn TextNormalizer>,
        Box::new(FailingConnector {
            failure: LinkFailure::Offline(OfflineReason::Dns),
            connects_at: connects_at.clone(),
        }),
        Box::new(CollectSink(events.clone())),
    )
    .unwrap();

    rt.start(0).await;
    for now in [
        0_u64, 1, 250, 750, 1_750, 3_750, 7_750, 11_750, 15_750, 19_750, 23_750, 27_750, 30_000,
    ] {
        rt.tick(now).await;
    }
    assert_eq!(rt.phase(), LinkPhase::Degraded);
    let d = degraded(&events).expect("应发布 degraded");
    assert_eq!(d.code, LinkError::Offline);
    assert_eq!(d.reason, Some(DegradedReason::Dns));
    assert_eq!(d.from, Scheme::Cloud);
}

/// 失败注入矩阵 2026-11-28：曾 live 过的腿，重连阶梯耗尽仍是 `E_LINK_DROP.exhausted`
/// （spec/errors.md「重连阶梯耗尽」），不因最后一次失败是离线而改成 OFFLINE。
#[tokio::test]
async fn live_then_all_reconnects_offline_still_degrades_drop_exhausted() {
    let mut outcomes = vec![Outcome::Ok(Script::new(vec![
        setup_complete(),
        Step::Closed,
    ]))];
    for _ in 0..12 {
        outcomes.push(Outcome::Fail(LinkFailure::Offline(OfflineReason::Dns)));
    }
    let (mut rt, events, _) = queued_runtime(outcomes);

    rt.start(0).await;
    rt.tick(0).await; // 握手完成 → live
    rt.tick(1).await; // 服务端关闭 → reconnecting（预算至 1+30s）
    assert_eq!(rt.phase(), LinkPhase::Reconnecting);

    for now in [
        1_u64, 251, 751, 1_751, 3_751, 7_751, 11_751, 15_751, 19_751, 23_751, 27_751, 31_000,
    ] {
        rt.tick(now).await;
    }

    assert_eq!(rt.phase(), LinkPhase::Degraded);
    let d = degraded(&events).expect("应发布 degraded");
    assert_eq!(d.code, LinkError::Drop);
    assert_eq!(d.reason, Some(DegradedReason::Exhausted));
}

#[tokio::test]
async fn rotation_at_eight_minutes_keeps_origin_and_never_finalizes_twice() {
    let first = Script::new(vec![
        setup_complete(),
        input("第一句"),
        output("first"),
        turn_complete(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        // 轮换后旧会话尾部重放的同一句：必须被忽略，不得再出定稿。
        input("第一句"),
        output("first"),
        turn_complete(),
        Step::Pending,
    ]);
    let second = Script::new(vec![
        Step::Pending, // 预建握手先等一拍
        setup_complete(),
        Step::Pending,
        input("第二句"),
        output("second"),
        turn_complete(),
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, _) = runtime(vec![first, second]);

    rt.start(0).await;
    rt.tick(0).await; // live, live_since=0
    rt.tick(1).await; // 第一句（origin=0）
    assert_eq!(finals(&events).len(), 1);

    // 8 分钟预建：480s 触发连接，481s 完成握手并切换。
    rt.tick(480_000).await;
    rt.tick(480_001).await;
    rt.tick(480_002).await;
    rt.tick(480_003).await;
    rt.tick(480_004).await;

    assert_eq!(
        finals(&events),
        vec![
            (0, "第一句".to_owned(), Some("first".to_owned())),
            (1, "第二句".to_owned(), Some("second".to_owned())),
        ],
        "轮换不得重置 origin，同一句不得产生两条定稿"
    );
    assert_eq!(rt.phase(), LinkPhase::Live);
}

#[tokio::test]
async fn trailing_silence_is_never_emitted_but_midstream_pauses_are_kept() {
    let speech = vec![1_000_i16; 480];
    let silence = vec![0_i16; 480];
    let script = Script::new(vec![
        setup_complete(),
        audio(&speech),
        audio(&silence),
        audio(&silence),
        turn_complete(),
        // 第二回合：句中有停顿，停顿应保留。
        audio(&speech),
        audio(&silence),
        audio(&speech),
        turn_complete(),
        Step::Pending,
    ]);
    let (mut rt, events, _) = runtime(vec![script]);
    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await;

    let frames = voice(&events);
    assert_eq!(
        frames.len(),
        4,
        "尾部静音应被裁掉，句中停顿保留：{frames:?}"
    );
    // 第一回合：只有 speech 一帧，且 is_last=true。
    assert_eq!((frames[0].0, frames[0].1), (0, true));
    assert!(frames[0].2.iter().all(|s| *s != 0));
    // 第二回合：speech(false) / silence(false) / speech(true)。
    assert_eq!(
        frames[1..].iter().map(|f| f.1).collect::<Vec<_>>(),
        vec![false, false, true]
    );
    assert!(frames[1].2.iter().all(|s| *s != 0), "停顿前的语音");
    assert!(frames[2].2.iter().all(|s| *s == 0), "句中停顿必须保留");
    assert!(frames[3].2.iter().all(|s| *s != 0));
    assert_eq!(
        frames.iter().map(|f| f.0).collect::<Vec<_>>(),
        vec![0, 1, 2, 3],
        "seq 单调递增"
    );
}

#[tokio::test]
async fn handshake_timeout_is_judged_by_runtime_clock_not_reset_each_tick() {
    // R1 回归：`Session::handshake` 每次被 `now_or_never` 轮询不能重置 15s 预算。
    // 破坏性自检：删掉 runtime 的 `connecting_since` 判断，本测试会永远停在 Connecting。
    let script = Script::new(vec![Step::Pending; 200]);
    let (mut rt, _events, _) = runtime(vec![script, Script::new(vec![Step::Closed])]);
    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Connecting);

    for t in (100..=14_900).step_by(100) {
        rt.tick(t).await;
    }
    assert_eq!(rt.phase(), LinkPhase::Connecting, "未满 15s 不得提前判失败");
    rt.tick(15_000).await;
    assert_eq!(
        rt.phase(),
        LinkPhase::Reconnecting,
        "服务端不回应 setup 时第 15s 必须判失败并走重连阶梯"
    );
}

/// 失败注入矩阵 2026-11-28（首包超时）：服务端始终不回 setup，预算耗尽时本场从未 live →
/// 终端码 `E_LINK_OFFLINE.reason=timeout`（建连超时），不是 `E_LINK_DROP.exhausted`。
#[tokio::test]
async fn never_live_handshake_timeout_degrades_offline_timeout() {
    let script = || Script::new(vec![Step::Pending; 400]);
    let (mut rt, events, _) = runtime(vec![script(), script(), script()]);

    rt.start(0).await;
    rt.tick(15_000).await; // 第 1 次握手超时 → 重连（预算至 45s）
    assert_eq!(rt.phase(), LinkPhase::Reconnecting);
    rt.tick(15_000).await; // 阶梯第 1 档 0ms：立即重连
    rt.tick(30_000).await; // 第 2 次握手超时，排下一次
    rt.tick(30_250).await; // 第 3 次建连
    rt.tick(45_000).await; // 预算耗尽
    assert_eq!(rt.phase(), LinkPhase::Degraded);
    let d = degraded(&events).expect("应发布 degraded");
    assert_eq!(d.code, LinkError::Offline);
    assert_eq!(d.reason, Some(DegradedReason::Timeout));
}

#[tokio::test]
async fn rotation_waits_for_sentence_boundary_and_covers_all_speech_once() {
    // R2 回归：句中触发轮换不得丢旧段尾部文字。旧写法（预建就绪即切）会丢掉
    // tick(3) 才到的句末标点；新写法等定稿后再切，两段字幕合起来覆盖全部语音。
    let first = Script::new(vec![
        setup_complete(),
        input("前半句"),
        output("first half"),
        go_away(),
        Step::Pending,
        input("继续"),
        Step::Pending,
        input("。"),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let second = Script::new(vec![
        Step::Pending,
        setup_complete(),
        Step::Pending,
        Step::Pending,
        input("后半句"),
        output("second half"),
        input("。"),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, _) = runtime(vec![first, second]);

    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await; // 前半句/译文草稿 + 服务端 goAway（立即预建）
    assert_eq!(finals(&events).len(), 0, "句中不得提前定稿");

    rt.tick(2).await; // 预建就绪；但旧会话仍有在途草稿，必须继续等
    assert_eq!(finals(&events).len(), 0);
    assert_eq!(rt.phase(), LinkPhase::Live);

    rt.tick(3).await; // 旧会话句末定稿；同 tick 的空闲点才切换
    assert_eq!(
        finals(&events),
        vec![(0, "前半句继续。".to_owned(), Some("first half".to_owned()))],
        "切换必须发生在旧段定稿之后，而不是句中"
    );

    rt.tick(4).await; // 新会话开始
    rt.tick(5).await;
    rt.tick(6).await; // 新会话后半句定稿

    assert_eq!(
        finals(&events),
        vec![
            (0, "前半句继续。".to_owned(), Some("first half".to_owned())),
            (1, "后半句。".to_owned(), Some("second half".to_owned())),
        ],
        "两段字幕必须合起来覆盖全部语音，无缺无重"
    );
    assert_eq!(rt.phase(), LinkPhase::Live);
}

#[tokio::test]
async fn link_state_is_truthful_and_stop_is_explicit() {
    let script = Script::new(vec![setup_complete(), Step::Pending]);
    let (mut rt, events, _) = runtime(vec![script]);
    assert_eq!(rt.phase(), LinkPhase::Idle);

    rt.start(0).await;
    assert_eq!(rt.phase(), LinkPhase::Connecting, "start 后不得提前 live");
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    rt.stop(1).await;
    assert_eq!(rt.phase(), LinkPhase::Stopped);
    assert_eq!(
        states(&events),
        vec![LinkPhase::Connecting, LinkPhase::Live, LinkPhase::Stopped]
    );
}

#[tokio::test]
async fn heartbeat_declares_dead_without_any_inbound_and_reconnects() {
    // 破坏性自检：把 tick_live 里的 tick_heartbeat 调用注释掉，本测试会停在 Live（红）。
    assert_eq!(
        HEARTBEAT_MS * u64::from(HEARTBEAT_MISS_LIMIT),
        30_000,
        "判死预算 = 2 个 15s 周期"
    );
    let (mut rt, inbound, pings, events) = half_open_runtime(true);
    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert_eq!(pings.load(Ordering::SeqCst), 0, "只有 live 后才发心跳");

    // 第一个周期：还不能判死（Pong 可能还在路上）。
    rt.tick(HEARTBEAT_MS).await;
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert_eq!(inbound.load(Ordering::SeqCst), 0, "前提：一直没有入站帧");

    // 差 1ms 满 2 个周期：不得误判。
    rt.tick(HEARTBEAT_MS * 2 - 1).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    // 满 2 个周期无任何入站帧：半开连接判死。
    rt.tick(HEARTBEAT_MS * 2).await;
    assert_eq!(
        rt.phase(),
        LinkPhase::Reconnecting,
        "只发不收必须按既有阶梯重连，不是直接降级"
    );
    assert!(pings.load(Ordering::SeqCst) >= 1, "每周期必须主动 Ping");
    assert_eq!(
        states(&events),
        vec![
            LinkPhase::Connecting,
            LinkPhase::Live,
            LinkPhase::Reconnecting,
        ],
        "判死后不得提前发 degraded"
    );
}

#[tokio::test]
async fn heartbeat_liveness_is_any_inbound_frame_not_audio_silence() {
    let (mut rt, inbound, _pings, _events) = half_open_runtime(true);
    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    // 静音 20s：没有音频、没有转写，但有一个入站帧（例如 Pong）→ 不得判死。
    inbound.store(1, Ordering::SeqCst);
    rt.tick(20_000).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    // 从最后一个入站帧起再满 30s 才判死。
    rt.tick(49_999).await;
    assert_eq!(rt.phase(), LinkPhase::Live, "未满 30s 不得判死");
    rt.tick(50_000).await;
    assert_eq!(rt.phase(), LinkPhase::Reconnecting);
}

/// 保活周期可配（`link.cloud.keepalive_ms`，批 D）：判死预算 = 2 × 周期，随配置缩放；
/// 越界值夹取到契约区间（1000–120000），不产生 50ms 级 Ping 风暴。
#[tokio::test]
async fn configurable_keepalive_scales_the_dead_threshold_and_clamps() {
    let (rt, _inbound, _pings, _events) = half_open_runtime(true);
    assert_eq!(
        rt.with_heartbeat_ms(Some(5_000)).heartbeat_interval_ms(),
        5_000
    );
    let (rt, _inbound, _pings, _events) = half_open_runtime(true);
    assert_eq!(
        rt.with_heartbeat_ms(Some(50)).heartbeat_interval_ms(),
        1_000,
        "低于下限夹到 1000ms"
    );
    let (rt, _inbound, _pings, _events) = half_open_runtime(true);
    assert_eq!(
        rt.with_heartbeat_ms(None).heartbeat_interval_ms(),
        HEARTBEAT_MS
    );

    let (rt, _inbound, pings, _events) = half_open_runtime(true);
    let mut rt = rt.with_heartbeat_ms(Some(5_000));
    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Live);
    rt.tick(9_999).await;
    assert_eq!(rt.phase(), LinkPhase::Live, "未满 2 × 5s 不得判死");
    rt.tick(10_000).await;
    assert_eq!(
        rt.phase(),
        LinkPhase::Reconnecting,
        "2 × 5s 无入站帧 → 按阶梯重连"
    );
    assert!(pings.load(Ordering::SeqCst) >= 1, "缩短周期后仍要发 Ping");
}

#[tokio::test]
async fn transports_without_heartbeat_keep_the_old_liveness_contract() {
    // 脚本回放 / 非 WebSocket 传输：supports_heartbeat=false 时必须完全不介入，
    // 不能因为「没有入站帧」就判死（否则既有夹具全部误伤）。
    let (mut rt, _inbound, pings, _events) = half_open_runtime(false);
    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Live);
    rt.tick(10 * HEARTBEAT_MS).await;
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert_eq!(pings.load(Ordering::SeqCst), 0);
}

// ---------- 卡 12：限流闸 / 词表投影 / 时间轴 ----------

#[tokio::test]
async fn rate_limit_429_pauses_the_whole_gate_and_retries_the_same_request_without_reconnecting() {
    // 出处：Cicada `retryWaits(.translate, audio:true) = [1,2,4,8]` 秒；429 **整闸暂停**、
    // 保号重试。契约（spec/errors.md E_LINK_RATE / 05-link-phases）本场超 3 次即回本地，
    // 所以这里只走前三次（1/2/4s）；第 4 次的降级由下一条测试覆盖。
    // 破坏性自检：把 429 处理改成「只重试当前请求、不暂停」或把等待表改成固定 1s，
    // 下面的 connect 时刻与闸暂停断言都会红。
    let (mut rt, events, connects_at) = queued_runtime(vec![
        Outcome::Fail(LinkFailure::Rate),
        Outcome::Fail(LinkFailure::Rate),
        Outcome::Fail(LinkFailure::Rate),
        Outcome::Ok(Script::new(vec![setup_complete(), Step::Pending])),
    ]);

    rt.start(0).await;
    assert_eq!(
        rt.phase(),
        LinkPhase::Connecting,
        "429 不得让连接进入重连相位"
    );

    // 暂停未到期：一个请求都不得发出（整闸，而不是只有失败的那条等）。
    rt.tick(999).await;
    assert_eq!(rt.phase(), LinkPhase::Connecting);
    assert_eq!(connects_at.lock().unwrap().clone(), vec![0]);

    for (now, expected) in [
        (1_000_u64, vec![0_u64, 1_000]),
        (3_000, vec![0, 1_000, 3_000]),
    ] {
        rt.tick(now - 1).await;
        assert_eq!(
            connects_at.lock().unwrap().clone(),
            expected[..expected.len() - 1].to_vec(),
            "{now}ms 之前的 1ms 不得提前重试"
        );
        rt.tick(now).await;
        assert_eq!(connects_at.lock().unwrap().clone(), expected);
        assert_eq!(rt.phase(), LinkPhase::Connecting);
    }

    // 第 3 次等待 4s 后成功建连；握手完成才 live。
    rt.tick(6_999).await;
    assert_eq!(connects_at.lock().unwrap().len(), 3);
    rt.tick(7_000).await;
    assert_eq!(
        connects_at.lock().unwrap().clone(),
        vec![0, 1_000, 3_000, 7_000]
    );
    assert_eq!(rt.phase(), LinkPhase::Connecting, "建连成功≠已 live");
    rt.tick(7_001).await;

    assert_eq!(rt.phase(), LinkPhase::Live);
    assert_eq!(
        states(&events),
        vec![LinkPhase::Connecting, LinkPhase::Live],
        "429 全程不得出现 Reconnecting"
    );
}

#[tokio::test]
async fn rate_limit_fourth_hit_degrades_with_rate_not_reconnect() {
    // spec/errors.md E_LINK_RATE：本场继续、超 3 次回本地。前 3 次按 1/2/4s 退避，
    // 第 4 次 429 即降级（detail.attempt=4），不再等第 5 次。
    let (mut rt, events, connects_at) = queued_runtime(vec![
        Outcome::Fail(LinkFailure::Rate),
        Outcome::Fail(LinkFailure::Rate),
        Outcome::Fail(LinkFailure::Rate),
        Outcome::Fail(LinkFailure::Rate),
    ]);

    rt.start(0).await;
    for now in [1_000_u64, 3_000] {
        rt.tick(now).await;
        assert_eq!(rt.phase(), LinkPhase::Connecting);
    }
    rt.tick(7_000).await; // 第 4 次 429 → 超 3 次 → 降级
    assert_eq!(
        connects_at.lock().unwrap().clone(),
        vec![0, 1_000, 3_000, 7_000],
        "第 4 次 429 必须放弃（不是第 5 次）"
    );

    assert_eq!(rt.phase(), LinkPhase::Degraded);
    assert_eq!(
        states(&events),
        vec![LinkPhase::Connecting, LinkPhase::Degraded],
        "限流超阈值走 E_LINK_RATE 降级，不是重连"
    );
    let d = degraded(&events).expect("第 4 次 429 必须发 degraded");
    assert_eq!(d.code, LinkError::Rate);
    assert_eq!(d.attempt, Some(4), "detail.attempt 记本场第 4 次");
    match events.lock().unwrap().last().cloned().unwrap() {
        InterpreterEvent::LinkState(s) => {
            assert_eq!(s.phase, LinkPhase::Degraded);
            assert_eq!(s.error, Some(LinkError::Rate));
        }
        other => panic!("最后一条应是 degraded link_state，实际 {other:?}"),
    };
}

#[tokio::test]
async fn prebuild_goes_through_the_same_gate_and_429_never_disturbs_the_live_session() {
    // 轮换预建也是云请求：429 时同样整闸暂停、按表重试；期间在线的会话必须继续 live。
    let live = Script::new(vec![
        setup_complete(),
        go_away(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let next = Script::new(vec![
        setup_complete(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, connects_at) = queued_runtime(vec![
        Outcome::Ok(live),
        Outcome::Fail(LinkFailure::Rate),
        Outcome::Fail(LinkFailure::Rate),
        Outcome::Ok(next),
    ]);

    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    rt.tick(1).await; // goAway → 立即预建，第一次 429
    assert_eq!(rt.phase(), LinkPhase::Live);
    rt.tick(500).await; // 闸暂停中：不得再建连
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert_eq!(connects_at.lock().unwrap().clone(), vec![0, 1]);

    rt.tick(1_001).await; // 第二次 429
    assert_eq!(rt.phase(), LinkPhase::Live);
    rt.tick(3_001).await; // 预建成功
    rt.tick(3_002).await; // 预建握手完成，空闲点切换
    assert_eq!(
        connects_at.lock().unwrap().clone(),
        vec![0, 1, 1_001, 3_001],
        "预建也必须按 Live 等待表 [1,2,…] 秒重试"
    );
    assert_eq!(
        states(&events),
        vec![LinkPhase::Connecting, LinkPhase::Live],
        "预建 429 不得让主会话重连或降级"
    );
    assert_eq!(rt.phase(), LinkPhase::Live);
}

// ---------- 票 14：预建连失败与正式连接同口径分类 ----------

#[tokio::test]
async fn prebuild_auth_failure_degrades_immediately_and_never_blind_retries() {
    // spec/errors.md：预建连与正式连接同口径——401/403 不可重试，立即 E_LINK_AUTH 降级。
    // 破坏性自检：把 `begin_prebuild` 的 `Err(_)` 改回固定 1s 盲重试 → 下面 phase/connect 断言必红。
    let live = Script::new(vec![
        setup_complete(),
        go_away(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, connects_at) = queued_runtime(vec![
        Outcome::Ok(live),
        Outcome::Fail(LinkFailure::Auth(AuthReason::Rejected)),
    ]);

    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    rt.tick(1).await; // goAway → 立即预建；401
    assert_eq!(rt.phase(), LinkPhase::Degraded, "凭证失效必须立即降级");
    assert_eq!(
        connects_at.lock().unwrap().clone(),
        vec![0, 1],
        "鉴权失败不得盲重试"
    );
    let d = degraded(&events).expect("401 预建失败必须发 degraded");
    assert_eq!(d.code, LinkError::Auth, "与正式连接同码，不报 E_LINK_DROP");
    assert_eq!(d.from, Scheme::Cloud);
    assert_eq!(d.reason, None);

    // 原实现会每秒重试一次；降级后不得再发起任何预建/主连接。
    rt.tick(2_000).await;
    rt.tick(60_000).await;
    assert_eq!(
        connects_at.lock().unwrap().clone(),
        vec![0, 1],
        "降级后仍不得再盲重试"
    );
    assert_eq!(
        states(&events),
        vec![LinkPhase::Connecting, LinkPhase::Live, LinkPhase::Degraded]
    );
}

#[tokio::test]
async fn prebuild_network_failure_backs_off_records_failure_and_keeps_the_live_session() {
    // 网络类预建失败：1/2/4/8s 有界退避，最多 4 次；期间当前会话保持 live，不得降级或重连。
    // 破坏性自检：去掉 `prebuild_failures` 退避（固定 1s 或无限重试）→ 下面 connect 时刻必红。
    let live = Script::new(vec![
        setup_complete(),
        go_away(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, connects_at) = queued_runtime(vec![
        Outcome::Ok(live),
        Outcome::Fail(LinkFailure::Offline(OfflineReason::Dns)),
        Outcome::Fail(LinkFailure::Offline(OfflineReason::Dns)),
        Outcome::Fail(LinkFailure::Offline(OfflineReason::Dns)),
        Outcome::Fail(LinkFailure::Offline(OfflineReason::Dns)),
    ]);

    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Live);

    rt.tick(1).await; // 第 1 次失败 → 1s 后重试
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert_eq!(
        rt.last_failure(),
        Some(LinkFailure::Offline(OfflineReason::Dns)),
        "预建失败要记录 last_failure"
    );

    rt.tick(1_000).await; // 未到 1001ms：不得提前重试
    assert_eq!(connects_at.lock().unwrap().clone(), vec![0, 1]);
    rt.tick(1_001).await; // 第 2 次失败 → 2s 后重试
    rt.tick(3_000).await; // 未到 3001ms
    assert_eq!(connects_at.lock().unwrap().clone(), vec![0, 1, 1_001]);
    rt.tick(3_001).await; // 第 3 次失败 → 4s 后重试
    rt.tick(7_000).await; // 未到 7001ms
    assert_eq!(
        connects_at.lock().unwrap().clone(),
        vec![0, 1, 1_001, 3_001]
    );
    rt.tick(7_001).await; // 第 4 次失败 → 有界预算耗尽，不再尝试
    rt.tick(8_000).await;
    rt.tick(60_000).await;
    assert_eq!(
        connects_at.lock().unwrap().clone(),
        vec![0, 1, 1_001, 3_001, 7_001],
        "预建有界退避：1/2/4/8s 共 4 次，耗尽后不得无限盲重试"
    );
    assert_eq!(
        rt.last_failure(),
        Some(LinkFailure::Offline(OfflineReason::Dns))
    );
    assert_eq!(rt.phase(), LinkPhase::Live, "预建失败不得扰动当前会话");
    assert!(degraded(&events).is_none(), "网络类预建失败不降级");
    assert_eq!(
        states(&events),
        vec![LinkPhase::Connecting, LinkPhase::Live]
    );
}

#[tokio::test]
async fn cut_from_either_lane_closes_both_with_the_same_origin() {
    // 卡 12 时间轴对齐：任一路的切点都关闭同一回合的两路，共享同一 origin；
    // 之后的 turnComplete 不得让同一句再出一次或跳号（与卡 07 卡拉 OK 共用）。
    let script = Script::new(vec![
        setup_complete(),
        input("你好"),
        output("Hello。"), // 译文侧切点
        turn_complete(),   // 回合已清空：no-op
        Step::Pending,
    ]);
    let (mut rt, events, _) = runtime(vec![script]);
    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await;

    assert_eq!(
        finals(&events),
        vec![(0, "你好".to_owned(), Some("Hello。".to_owned()))],
        "单条定稿、两路同 origin，源侧未被另起一号"
    );
    let drafts: Vec<u32> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::SubtitleDraft(d) => Some(d.origin.unwrap_or(u32::MAX)),
            _ => None,
        })
        .collect();
    assert!(
        drafts.iter().all(|o| *o == 0),
        "草稿也只能属于 origin=0：{drafts:?}"
    );
}

// ---------- 卡 12：goAway timeLeft / 预建保活 / 旧段接续 ----------

#[tokio::test]
async fn goaway_time_left_forces_the_switch_before_the_server_closes_the_old_session() {
    // P1：旧写法忽略 timeLeft、固定等 90s，旧会话按服务端时限关掉后预建被清、强制重连。
    // 新写法在 `timeLeft - 收尾余量` 强制切换。破坏性自检：忽略 timeLeft（等空闲/等 90s），
    // t=2001 的 audioStreamEnd 标记不会出现，旧会话随后关闭还会触发重连。
    let live = Script::new(vec![
        setup_complete(),
        input("话"),
        output("talk"),
        go_away_in("4s"),
        Step::Pending,
        Step::Pending,
        input("续"), // 刷新 last_text，避免 1.5s 静音判句提前把草稿定稿
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let next = Script::new(vec![
        setup_complete(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, connects_at) = runtime(vec![live.clone(), next]);

    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await; // 草稿在途 + goAway（预建并已就绪）
    rt.tick(2).await;
    rt.tick(1_000).await; // 收到「续」
    rt.tick(1_999).await;
    rt.tick(2_000).await; // 余量边界前 1ms
    assert!(
        !live.outbound().iter().any(|m| m.contains("audioStreamEnd")),
        "timeLeft 还剩 2s，不得提前切走"
    );

    rt.tick(2_001).await; // 4s - 2s 余量 = 安全边界：强制切，预建接管
    assert!(
        live.outbound().iter().any(|m| m.contains("audioStreamEnd")),
        "到达 timeLeft 安全边界必须切换（旧会话即将被服务端关闭）"
    );
    assert_eq!(
        connects_at.lock().unwrap().clone(),
        vec![0, 1],
        "只允许两次建连"
    );

    rt.tick(5_000).await; // 时间已跨过 timeLeft，旧会话若关也只是尾巴
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert_eq!(
        states(&events),
        vec![LinkPhase::Connecting, LinkPhase::Live],
        "全程不得出现 Reconnecting / Degraded"
    );
    let cancels = events
        .lock()
        .unwrap()
        .iter()
        .filter(
            |e| matches!(e, InterpreterEvent::SubtitleDraft(d) if d.stage == SubtitleStage::Cancel),
        )
        .count();
    assert_eq!(cancels, 0, "在途草稿不得被 abandon");
}

#[tokio::test]
async fn old_session_closing_after_goaway_hands_over_to_the_prebuilt_session_without_reconnect() {
    // P1 ③：服务端可能不等我们切就关旧会话。此时预建接管，不走重连、不取消在途草稿。
    let live = Script::new(vec![
        setup_complete(),
        input("话"),
        output("talk"),
        go_away_in("10s"),
        Step::Pending,
        Step::Closed,
    ]);
    let next = Script::new(vec![
        setup_complete(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, connects_at) = runtime(vec![live, next]);

    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await; // 草稿 + goAway；预建建连并握手就绪
    rt.tick(2).await; // 旧会话先关
    assert_eq!(
        rt.phase(),
        LinkPhase::Live,
        "旧会话关闭后应由预建接管，而不是重连"
    );
    assert_eq!(connects_at.lock().unwrap().clone(), vec![0, 1]);

    rt.tick(3_500).await; // 在途草稿按 1.5s 静音判句收尾（不取消）
    assert_eq!(
        finals(&events),
        vec![(0, "话".to_owned(), Some("talk".to_owned()))],
        "在途草稿必须保留并收尾"
    );
    assert_eq!(
        states(&events),
        vec![LinkPhase::Connecting, LinkPhase::Live],
        "不得出现 Reconnecting"
    );
}

#[tokio::test]
async fn just_sent_audio_blocks_idle_rotation_until_transcript_catches_up() {
    // R2 残留：tick 内先发音频后判空闲的 1 tick 窗口。破坏性自检：删掉
    // `last_audio_sent_at` 判据，t=480000 就会切走（audioStreamEnd 提前出现）。
    let live = Script::new(vec![
        setup_complete(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let next = Script::new(vec![
        setup_complete(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, _) = runtime(vec![live.clone(), next]);

    rt.start(0).await;
    rt.tick(0).await;
    rt.feed_audio(&vec![7_i16; 1_600]);
    rt.tick(480_000).await; // 发出最后一块音频；8 分钟预建就绪
    assert_eq!(
        rt.phase(),
        LinkPhase::Live,
        "预建就绪但转写未回来，不得切换"
    );
    assert!(
        !live.outbound().iter().any(|m| m.contains("audioStreamEnd")),
        "刚发完音频的 tick 不得判空闲切句"
    );

    rt.tick(480_001).await; // 仍无转写 → 继续等
    assert!(!live.outbound().iter().any(|m| m.contains("audioStreamEnd")));

    // 一直等不到转写：只能到段硬上限（10 分钟）兜底切换，此时明确牺牲这块音频的尾字。
    rt.tick(600_000).await;
    assert!(
        live.outbound().iter().any(|m| m.contains("audioStreamEnd")),
        "段硬上限必须兜底切换，不能死等"
    );
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert!(finals(&events).is_empty(), "没有转写就没有定稿");
}

#[tokio::test]
async fn forced_switch_keeps_reading_the_old_tail_so_the_sentence_is_not_split() {
    // P2①：强制切换时旧段还有在途转写。切换后短窗内继续消费、按 origin 去重接续，
    // 同一句在切换后收尾（票面「字幕不断行」），而不是断在「话」。
    let live = Script::new(vec![
        setup_complete(),
        input("话"),
        go_away_in("4s"),
        Step::Pending,
        Step::Pending,
        input("续"), // 刷新 last_text，保证切换时草稿仍在途
        Step::Pending,
        Step::Pending,   // 切换发生在消费完这一拍之后
        Step::Pending,   // 切换当拍的旧尾巴还没轮到这个
        input("尾字。"), // 下一拍才从旧尾巴回来
        turn_complete(),
        Step::Pending,
        Step::Pending,
    ]);
    let next = Script::new(vec![
        setup_complete(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        input("新句"),
        output("new"),
        input("。"),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, _) = runtime(vec![live, next]);

    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await;
    rt.tick(2).await;
    rt.tick(2_000).await; // 「续」到达，草稿仍非空
    rt.tick(2_001).await; // goAway 4s - 2s 余量 → 强制切换（在途草稿「话续」）
    assert_eq!(finals(&events), vec![], "还没收到尾字，不得提前定稿");

    rt.tick(2_002).await; // 旧尾巴把「尾字。」补回来 → 同一 origin 收尾
    assert_eq!(
        finals(&events),
        vec![(0, "话续尾字。".to_owned(), None)],
        "旧段尾字必须接到同一 origin 上"
    );

    for now in 2_003_u64..=2_010 {
        rt.tick(now).await; // 新会话进入 origin=1
    }
    assert_eq!(
        finals(&events),
        vec![
            (0, "话续尾字。".to_owned(), None),
            (1, "新句。".to_owned(), Some("new".to_owned())),
        ],
        "新旧段不得重号、不得丢字"
    );
    assert_eq!(rt.phase(), LinkPhase::Live);
    let cancels = events
        .lock()
        .unwrap()
        .iter()
        .filter(
            |e| matches!(e, InterpreterEvent::SubtitleDraft(d) if d.stage == SubtitleStage::Cancel),
        )
        .count();
    assert_eq!(cancels, 0);
}

#[tokio::test]
async fn a_prebuilt_session_that_dies_while_waiting_is_dropped_and_rebuilt() {
    // P2②：就绪的预建会话在等待期不读帧 → 服务端关掉也察觉不到，切换时拿到死会话。
    let live = Script::new(vec![
        setup_complete(),
        input("话"),
        go_away_in("10s"),
        Step::Pending,
        Step::Pending,
        input("续"),
        Step::Pending,
        input("续"),
        Step::Pending,
        input("续"),
        Step::Pending,
        Step::Pending,
    ]);
    let dead = Script::new(vec![setup_complete(), Step::Closed]);
    let good = Script::new(vec![
        setup_complete(),
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
        Step::Pending,
    ]);
    let (mut rt, events, connects_at) = runtime(vec![live, dead, good]);

    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(1).await; // 草稿 + goAway → 预建 #1 就绪
    rt.tick(2).await; // 读帧发现它已关闭 → 丢弃
    rt.tick(3_000).await; // 按重试间隔重建 #2
    assert_eq!(
        connects_at.lock().unwrap().clone(),
        vec![0, 1, 3_000],
        "死掉的预建必须被重建，而不是拿去切换"
    );

    rt.tick(5_000).await; // 刷新 last_text，避免静音判句提前收尾
    rt.tick(8_000).await;
    rt.tick(9_001).await; // goAway 10s - 2s 余量 → 用活的预建切换
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert_eq!(
        states(&events),
        vec![LinkPhase::Connecting, LinkPhase::Live],
        "预建死亡不得让主会话重连"
    );
}

#[tokio::test]
async fn voice_frames_keep_translation_utt_when_text_finalizes_before_audio() {
    // 真实 Gemini 下行顺序（2026-12-01 ADC 探针）：译文文本按句末标点先定稿并推进 origin，
    // 译音帧随后才到，接着原文定稿再推进一次 origin，尾音继续到达。
    // 契约（spec/ipc/19）：`VoiceFrame.utt_id` 是「所属句标识（来自方案内 origin）」——
    // 译音必须仍归属译文定稿的那一句，而不是到达时刻的 origin。
    let script = LiveScript::new(vec![setup_complete()]);
    let events: Events = Arc::new(Mutex::new(Vec::new()));
    let mut rt = CloudRuntime::new(
        Direction::Listen,
        cfg(),
        Arc::new(IdentityNormalizer) as Arc<dyn TextNormalizer>,
        Box::new(LiveScriptConnector(script.clone())),
        Box::new(CollectSink(events.clone())),
    )
    .unwrap();
    rt.start(0).await;
    rt.tick(0).await; // handshake → live
    assert_eq!(rt.phase(), LinkPhase::Live);

    // 第一回合：译文分三片，末片带句号 → 定稿 origin 0 并推进到 1。
    script.push(output("你好，"));
    script.push(output("世界，"));
    script.push(output("再见。"));
    rt.tick(1).await;
    assert_eq!(
        finals(&events),
        vec![(
            0,
            "你好，世界，再见。".to_owned(),
            Some("你好，世界，再见。".to_owned())
        )],
        "译文按句末标点先定稿"
    );

    // 译音在译文定稿之后到达（此时 origin 已推进）；随后原文才定稿、再推进 origin，尾音继续。
    script.push(audio(&[100_i16; 4_800]));
    rt.tick(2).await;
    script.push(input("Hello world."));
    rt.tick(3).await;
    script.push(audio(&[100_i16; 5_760]));
    script.push(audio(&[100_i16; 4_800]));
    rt.tick(4).await;
    script.push(line(json!({"serverContent": {"generationComplete": true}})));
    script.push(turn_complete());
    rt.tick(5).await;

    let first_utt = translated_final_utt(&events, "你好，世界，再见。").expect("应有译文定稿");
    assert_eq!(first_utt, 0, "译文定稿的 utt 应为 0");
    let first_voice = voice_utts(&events);
    assert_eq!(
        first_voice,
        vec![Some(0), Some(0), Some(0)],
        "译音帧必须全部标到译文定稿的那一句（到达时 origin 已推进到 1/2）"
    );

    // 第二回合：新的译文定稿推进 origin；其译音必须跟到新句，而不是沿用上一句。
    script.push(output("第二句。"));
    rt.tick(6).await;
    let second_utt = translated_final_utt(&events, "第二句。").expect("第二句应为译文定稿");
    assert_eq!(second_utt, 2, "第一回合两次定稿后 origin 应为 2");

    script.push(audio(&[200_i16; 4_800]));
    script.push(audio(&[200_i16; 4_800]));
    rt.tick(7).await;
    script.push(turn_complete());
    rt.tick(8).await;

    let all_voice = voice_utts(&events);
    assert_eq!(all_voice.len(), 5, "两段各应成帧");
    assert_eq!(
        &all_voice[3..],
        &[Some(second_utt), Some(second_utt)],
        "第二句的译音标签应推进到它自己的定稿 utt"
    );
}
