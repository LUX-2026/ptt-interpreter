//! 豆包云腿运行时（票 15a）：无重连、401、双路字幕、person、80ms 分片、无轮换。
//!
//! **夹具自证，非协议实测**：回包帧按字节跳动官方字段表手工构造（见 `doubao_wire.rs` 说明），
//! 本文件只验证运行时编排，不验证网络。

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::type_complexity
)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ptt_core::interpreter::{
    Direction, InterpreterEvent, LinkError, LinkMode, LinkPhase, Provider, Scheme,
};
use ptt_link::assembler::IdentityNormalizer;
use ptt_link::doubao::{DoubaoConfig, DoubaoMode, VOICE_FEMALE};
use ptt_link::error::{AuthReason, LinkFailure};
use ptt_link::runtime::{CloudRuntime, Connector, EventSink};
use ptt_link::session::{BoxFuture, Transport, WireFrame};

// ---------- 手工回包编码（与官方字段表一致；见 doubao_wire.rs 注释） ----------

fn put_varint(out: &mut Vec<u8>, mut n: u64) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn frame(event: i64, text: &str, start: i64, end: i64) -> WireFrame {
    let mut out = Vec::new();
    put_varint(&mut out, 2 << 3);
    put_varint(&mut out, u64::from_ne_bytes(event.to_ne_bytes()));
    if !text.is_empty() {
        put_varint(&mut out, (4 << 3) | 2);
        put_varint(&mut out, text.len() as u64);
        out.extend_from_slice(text.as_bytes());
    }
    for (tag, value) in [(5u32, start), (6, end)] {
        put_varint(&mut out, u64::from(tag) << 3);
        put_varint(&mut out, u64::from_ne_bytes(value.to_ne_bytes()));
    }
    WireFrame::Binary(out)
}

/// `SessionFailed` 夹具：事件号 153 + `responseMeta.StatusCode`（tag 3）。
fn failed_frame(status: i64) -> WireFrame {
    let mut meta = Vec::new();
    put_varint(&mut meta, 3 << 3);
    put_varint(&mut meta, u64::from_ne_bytes(status.to_ne_bytes()));
    let mut out = Vec::new();
    put_varint(&mut out, 2 << 3);
    put_varint(&mut out, 153);
    put_varint(&mut out, (1 << 3) | 2);
    put_varint(&mut out, meta.len() as u64);
    out.extend_from_slice(&meta);
    WireFrame::Binary(out)
}

fn source_start(speaker: Option<&str>) -> WireFrame {
    let mut out = Vec::new();
    put_varint(&mut out, 2 << 3);
    put_varint(&mut out, 650);
    if let Some(id) = speaker {
        put_varint(&mut out, (9 << 3) | 2);
        put_varint(&mut out, id.len() as u64);
        out.extend_from_slice(id.as_bytes());
        put_varint(&mut out, 7 << 3);
        put_varint(&mut out, 1);
    }
    WireFrame::Binary(out)
}

// ---------- 假传输 / 连接器 ----------

struct ScriptTransport {
    steps: VecDeque<Step>,
    outbound: Arc<Mutex<Vec<WireFrame>>>,
}

enum Step {
    Frame(WireFrame),
    Closed,
    Pending,
}

impl Transport for ScriptTransport {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        self.outbound.lock().unwrap().push(frame);
        Box::pin(async { Ok(()) })
    }

    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        let step = self.steps.pop_front().unwrap_or(Step::Pending);
        Box::pin(async move {
            match step {
                Step::Frame(f) => Ok(Some(f)),
                Step::Closed => Ok(None),
                Step::Pending => {
                    std::future::pending::<Result<Option<WireFrame>, LinkFailure>>().await
                }
            }
        })
    }
}

struct ScriptConnector {
    scripts: VecDeque<Vec<Step>>,
    attempts: Arc<Mutex<u32>>,
    outbound: Arc<Mutex<Vec<WireFrame>>>,
    fail_with: Option<LinkFailure>,
}

/// 共享出站帧槽（测试里先取出，再交给连接器）。
fn new_outbound() -> Arc<Mutex<Vec<WireFrame>>> {
    Arc::new(Mutex::new(Vec::new()))
}

impl ScriptConnector {
    fn build(scripts: Vec<Vec<Step>>, outbound: Arc<Mutex<Vec<WireFrame>>>) -> Self {
        Self {
            scripts: scripts.into(),
            attempts: Arc::new(Mutex::new(0)),
            outbound,
            fail_with: None,
        }
    }

    fn failing(failure: LinkFailure) -> Self {
        Self {
            scripts: VecDeque::new(),
            attempts: Arc::new(Mutex::new(0)),
            outbound: Arc::new(Mutex::new(Vec::new())),
            fail_with: Some(failure),
        }
    }

    fn attempts(&self) -> Arc<Mutex<u32>> {
        Arc::clone(&self.attempts)
    }
}

impl Connector for ScriptConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        *self.attempts.lock().unwrap() += 1;
        if let Some(failure) = self.fail_with {
            return Box::pin(async move { Err(failure) });
        }
        let steps = self
            .scripts
            .pop_front()
            .unwrap_or_else(|| vec![Step::Closed]);
        let outbound = Arc::clone(&self.outbound);
        Box::pin(async move {
            Ok(Box::new(ScriptTransport {
                steps: steps.into(),
                outbound,
            }) as Box<dyn Transport>)
        })
    }
}

struct CollectSink(pub Vec<InterpreterEvent>);
impl EventSink for CollectSink {
    fn publish(&mut self, event: InterpreterEvent) {
        self.0.push(event);
    }
}

fn config(mode: DoubaoMode) -> DoubaoConfig {
    let mut c = DoubaoConfig::new("test-key", "zh", "en");
    c.mode = mode;
    c.voice = VOICE_FEMALE.to_owned();
    c
}

/// 取走 sink 里的事件，返回（sink 留在 runtime 内）。用 `Mutex` 共享收集。
struct SharedSink(Arc<Mutex<Vec<InterpreterEvent>>>);
impl EventSink for SharedSink {
    fn publish(&mut self, event: InterpreterEvent) {
        self.0.lock().unwrap().push(event);
    }
}

fn runtime_with(
    connector: ScriptConnector,
    mode: DoubaoMode,
) -> (
    CloudRuntime,
    Arc<Mutex<Vec<InterpreterEvent>>>,
    Arc<Mutex<u32>>,
) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let attempts = connector.attempts();
    let rt = CloudRuntime::new_doubao(
        Direction::Listen,
        config(mode),
        Arc::new(IdentityNormalizer),
        Box::new(connector),
        Box::new(SharedSink(Arc::clone(&events))),
    )
    .expect("豆包配置合法");
    (rt, events, attempts)
}

fn states(events: &[InterpreterEvent]) -> Vec<(Provider, LinkMode, LinkPhase)> {
    events
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::LinkState(s) => Some((
                s.provider.expect("云端必须带 provider"),
                s.mode.expect("云端必须带模式"),
                s.phase,
            )),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn drop_retries_once_immediately_then_degrades() {
    let outbound = new_outbound();
    let connector = ScriptConnector::build(
        vec![vec![Step::Frame(frame(150, "", 0, 0)), Step::Closed]],
        outbound,
    );
    let (mut rt, events, attempts) = runtime_with(connector, DoubaoMode::S2s);

    rt.start(0).await;
    rt.tick(0).await; // 握手完成 → live
    assert_eq!(rt.phase(), LinkPhase::Live);
    assert_eq!(*attempts.lock().unwrap(), 1);

    rt.tick(10).await; // 对端关闭 → 一次快速重试（不进退避阶梯）
    assert_eq!(
        rt.phase(),
        LinkPhase::Reconnecting,
        "豆包断线先快速重试一次"
    );
    rt.tick(20).await; // 立即再建连（第二次尝试；脚本默认再断开）
    assert_eq!(*attempts.lock().unwrap(), 2, "应恰好重试一次");
    rt.tick(30).await; // 第二次握手失败 → 直接 degraded
    assert_eq!(rt.phase(), LinkPhase::Degraded);
    rt.tick(100_000).await;
    assert_eq!(*attempts.lock().unwrap(), 2, "快速重试用尽后不得继续重连");
    assert_eq!(
        states(&events.lock().unwrap())
            .into_iter()
            .collect::<Vec<_>>(),
        vec![
            (Provider::Doubao, LinkMode::S2s, LinkPhase::Connecting),
            (Provider::Doubao, LinkMode::S2s, LinkPhase::Live),
            (Provider::Doubao, LinkMode::S2s, LinkPhase::Reconnecting),
            (Provider::Doubao, LinkMode::S2s, LinkPhase::Degraded),
        ]
    );
    let degraded: Vec<ptt_core::interpreter::DegradedEvent> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::Degraded(d) => Some(*d),
            _ => None,
        })
        .collect();
    assert_eq!(degraded.len(), 1);
    assert_eq!(degraded[0].code, LinkError::Drop);
    assert_eq!(
        degraded[0].reason,
        Some(ptt_core::interpreter::DegradedReason::Closed),
        "detail.reason 应如实记录断开原因"
    );
    assert_eq!(
        degraded[0].to,
        Scheme::Cloud,
        "内核不硬编码回本地（装配层按 fallback_local 改写）"
    );
}

#[tokio::test(start_paused = true)]
async fn auth_failure_is_e_link_auth_and_never_retried() {
    let connector = ScriptConnector::failing(LinkFailure::Auth(AuthReason::Rejected));
    let (mut rt, events, attempts) = runtime_with(connector, DoubaoMode::S2s);

    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Degraded);
    for t in [10, 1_000, 60_000] {
        rt.tick(t).await;
    }
    assert_eq!(*attempts.lock().unwrap(), 1);
    let codes: Vec<LinkError> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::Degraded(d) => Some(d.code),
            _ => None,
        })
        .collect();
    assert_eq!(codes, vec![LinkError::Auth]);
}

#[tokio::test(start_paused = true)]
async fn session_failed_status_maps_to_config_auth_without_retry() {
    // 45000001 = 请求参数无效（官方错误码表）→ 配置错误，映射 E_LINK_AUTH。
    let mut failed = Vec::new();
    put_varint(&mut failed, 2 << 3);
    put_varint(&mut failed, 153);
    let mut meta = Vec::new();
    put_varint(&mut meta, 3 << 3);
    put_varint(&mut meta, 45_000_001);
    put_varint(&mut failed, (1 << 3) | 2);
    put_varint(&mut failed, meta.len() as u64);
    failed.extend_from_slice(&meta);

    let outbound = new_outbound();
    let connector = ScriptConnector::build(
        vec![vec![
            Step::Frame(frame(150, "", 0, 0)),
            Step::Frame(WireFrame::Binary(failed)),
        ]],
        outbound,
    );
    let (mut rt, events, attempts) = runtime_with(connector, DoubaoMode::S2s);
    rt.start(0).await;
    rt.tick(0).await;
    rt.tick(10).await;
    assert_eq!(rt.phase(), LinkPhase::Degraded);
    assert_eq!(*attempts.lock().unwrap(), 1);
    assert!(events.lock().unwrap().iter().any(|e| matches!(
        e,
        InterpreterEvent::Degraded(d) if d.code == LinkError::Auth
    )));
}

#[tokio::test(start_paused = true)]
async fn handshake_failure_frame_is_classified_immediately() {
    // 票 25：握手期就到的失败帧按状态码分类，不等 15s 超时被误判成 E_LINK_DROP。
    let outbound = new_outbound();
    let connector =
        ScriptConnector::build(vec![vec![Step::Frame(failed_frame(45_000_001))]], outbound);
    let (mut rt, events, attempts) = runtime_with(connector, DoubaoMode::S2s);
    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Degraded, "失败帧必须立刻降级");
    assert_eq!(*attempts.lock().unwrap(), 1);
    assert!(events.lock().unwrap().iter().any(|e| matches!(
        e,
        InterpreterEvent::Degraded(d) if d.code == LinkError::Auth
    )));
}

#[tokio::test(start_paused = true)]
async fn dual_lane_final_carries_person_engine_and_sentence_span() {
    let outbound = new_outbound();
    let connector = ScriptConnector::build(
        vec![vec![
            Step::Frame(frame(150, "", 0, 0)),
            Step::Frame(source_start(Some("spk-7"))),
            Step::Frame(frame(651, "你好", 200, 400)),
            Step::Frame(frame(652, "你好，世界。", 200, 900)),
            Step::Frame(frame(653, "", 200, 200)),
            Step::Frame(frame(654, "Hello", 200, 500)),
            Step::Frame(frame(655, "Hello, world.", 200, 900)),
        ]],
        outbound,
    );
    let (mut rt, events, _) = runtime_with(connector, DoubaoMode::S2s);
    rt.start(0).await;
    rt.tick(0).await; // 握手 → live
    rt.tick(1).await; // 收完全部字幕帧

    let events = events.lock().unwrap();
    let finals: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::SubtitleFinal(f) => Some(f),
            _ => None,
        })
        .collect();
    // 端口契约是「一条字幕行同时带原文与译文」，所以双路 End 合成**一条**定稿事件。
    assert_eq!(finals.len(), 1, "同一句只出一条定稿（含双路）");
    let f = finals[0];
    assert_eq!(f.origin, Some(0));
    assert_eq!(f.scheme, Scheme::Cloud);
    assert_eq!(f.raw.as_str(), "你好，世界。");
    assert_eq!(
        f.translated.as_ref().map(|t| t.as_str()),
        Some("Hello, world.")
    );
    assert_eq!(f.engine.as_deref(), Some("doubao"));
    assert_eq!(f.person.as_deref(), Some("spk-7"));
    let heard = f.heard.as_ref().expect("豆包句级时间");
    assert_eq!(heard[0].start_ms, 0);
    assert_eq!(heard[0].end_ms, 700, "900-200");
    // 草稿阶段也带 person，且字幕方案是 cloud。
    assert!(events.iter().any(|e| matches!(
        e,
        InterpreterEvent::SubtitleDraft(d) if d.person.as_deref() == Some("spk-7") && d.scheme == Scheme::Cloud
    )));
}

#[tokio::test(start_paused = true)]
async fn doubao_punctuation_and_idle_never_finalize_a_sentence() {
    // 票 25：豆包唯一句边界是 `*End`；`*Response` 带句号、或静音超过 1.5s 都不得定稿。
    let outbound = new_outbound();
    let connector = ScriptConnector::build(
        vec![vec![
            Step::Frame(frame(150, "", 0, 0)),
            Step::Frame(frame(651, "第一句。", 0, 400)),
            // 之后没有 *End：停在 Pending。
        ]],
        outbound,
    );
    let (mut rt, events, _) = runtime_with(connector, DoubaoMode::S2s);
    rt.start(0).await;
    rt.tick(0).await; // 握手 → live
    rt.tick(1).await; // 收到带句号的 delta
    rt.tick(2_000).await; // 越过 1.5s 静音阈值
    let guard = events.lock().unwrap();
    assert!(
        !guard
            .iter()
            .any(|e| matches!(e, InterpreterEvent::SubtitleFinal(_))),
        "delta 带句号 + 静音都不算句边界"
    );
    assert!(guard
        .iter()
        .any(|e| matches!(e, InterpreterEvent::SubtitleDraft(d) if d.stage == ptt_core::interpreter::SubtitleStage::Draft)));
}

#[tokio::test(start_paused = true)]
async fn missing_speaker_id_degrades_person_to_none() {
    let outbound = new_outbound();
    let connector = ScriptConnector::build(
        vec![vec![
            Step::Frame(frame(150, "", 0, 0)),
            Step::Frame(source_start(None)),
            Step::Frame(frame(652, "一句话。", 0, 500)),
        ]],
        outbound,
    );
    let (mut rt, events, _) = runtime_with(connector, DoubaoMode::S2t);
    rt.start(0).await;
    rt.tick(0).await; // 握手 → live
    rt.tick(1).await; // 收到 SourceEnd；s2t 只有原文路，这一条 End 就是整句定稿
    let guard = events.lock().unwrap();
    let finals: Vec<_> = guard
        .iter()
        .filter_map(|e| match e {
            InterpreterEvent::SubtitleFinal(f) => Some(f),
            _ => None,
        })
        .collect();
    assert!(!finals.is_empty(), "s2t 在唯一一路 End 到达时定稿");
    assert!(finals.iter().all(|f| f.person.is_none()));
    assert!(finals
        .iter()
        .all(|f| f.origin.is_some() && f.engine.as_deref() == Some("doubao")));
}

#[tokio::test(start_paused = true)]
async fn sixty_ms_under_the_chunk_does_not_emit_a_frame() {
    // 豆包建议 80ms = 1280 样本；不足一片不发。破坏性自检：改成 100ms/1600，下面必红。
    let outbound = new_outbound();
    let connector = ScriptConnector::build(
        vec![vec![Step::Frame(frame(150, "", 0, 0))]],
        Arc::clone(&outbound),
    );
    let (mut rt, _events, _) = runtime_with(connector, DoubaoMode::S2s);
    rt.start(0).await;
    rt.tick(0).await; // live（setup 已发）
    let before = outbound.lock().unwrap().len();
    rt.feed_audio(&vec![100_i16; 1_279]);
    rt.tick(10).await;
    assert_eq!(outbound.lock().unwrap().len(), before, "1279 样本不足 80ms");
    rt.feed_audio(&[100_i16]);
    rt.tick(20).await;
    let sent = outbound.lock().unwrap().len();
    assert_eq!(sent, before + 1, "凑满 1280 样本发一包");

    // 解出 TaskRequest 的 binary_data 长度 = 1280 × 2 字节。
    let frames = outbound.lock().unwrap();
    let WireFrame::Binary(bytes) = &frames[sent - 1] else {
        panic!("音频帧必须是二进制");
    };
    assert!(bytes.len() > 2560, "帧里含 event/session_id 等字段");
}

#[tokio::test(start_paused = true)]
async fn no_session_rotation_even_past_eight_minutes() {
    let outbound = new_outbound();
    let connector = ScriptConnector::build(vec![vec![Step::Frame(frame(150, "", 0, 0))]], outbound);
    let (mut rt, _events, attempts) = runtime_with(connector, DoubaoMode::S2s);
    rt.start(0).await;
    rt.tick(0).await;
    assert_eq!(rt.phase(), LinkPhase::Live);
    rt.tick(480_001).await;
    rt.tick(600_000).await;
    assert_eq!(*attempts.lock().unwrap(), 1, "豆包不做预建轮换");
    assert_eq!(rt.phase(), LinkPhase::Live);
}

#[test]
fn runtime_reports_provider_and_mode() {
    let outbound = new_outbound();
    let connector = ScriptConnector::build(Vec::new(), outbound);
    let (rt, _events, _) = runtime_with(connector, DoubaoMode::S2t);
    assert_eq!(rt.provider(), Provider::Doubao);
    assert_eq!(rt.mode(), LinkMode::S2t);
}

#[test]
fn invalid_config_is_rejected_before_connecting() {
    let outbound = new_outbound();
    let connector = ScriptConnector::build(Vec::new(), outbound);
    let mut c = DoubaoConfig::new("", "zh", "en");
    c.voice = VOICE_FEMALE.to_owned();
    let err = CloudRuntime::new_doubao(
        Direction::Listen,
        c,
        Arc::new(IdentityNormalizer),
        Box::new(connector),
        Box::new(CollectSink(Vec::new())),
    )
    .expect_err("缺凭据必须拒绝");
    assert_eq!(err, ptt_link::doubao::DoubaoConfigError::MissingCredential);
}
