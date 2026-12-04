//! 装配测试·方案端口（ADR-0020 B0）：本地腿经真实 `compose()` 接入 `ptt_core::interpreter`，
//! 统一事件必须与既有 IPC 字幕事件逐字段相等（时间戳除外），且 `scheme=local`、新字段全 `None`。
//!
//! 黄金样例：旁听跑一段固定音频、发言按一次键；两边的 `subtitle_draft/final` 序列做同一归一化后必须完全一致。
//! 破坏性自检：把 `LocalListenSink` 里的 `publish` 注掉，本文件必须变红（见票 02 Comments）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use ptt_app::ipc::{ChainTag, Outbound, PhaseDto};
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until};
use ptt_app::speak::commands as cmds;
use ptt_app::speak::hotkeys::HK_HOLD;
use ptt_core::interpreter::{
    Direction, Interpreter, InterpreterEvent, LinkMode, LinkPhase, Provider, Scheme, SubtitleStage,
};

/// 旁听默认关（UX-8）；本文件沿用显式开启。
async fn rig_listening(opts: Opts) -> Rig {
    let mut opts = opts;
    let mut patch = opts.patch.clone();
    if let Some(obj) = patch.as_object_mut() {
        let listen = obj.entry("listen").or_insert_with(|| serde_json::json!({}));
        if let Some(l) = listen.as_object_mut() {
            l.insert("enabled".into(), serde_json::json!(true));
        }
    }
    opts.patch = patch;
    common::rig(opts).await
}

/// 归一化后的事件：时间戳与信封字段不参与比较（端口不承载它们）。
#[derive(Debug, PartialEq, Eq)]
enum Norm {
    Draft {
        chain: ChainTag,
        utt_id: u64,
        speaker: String,
        uncertain: bool,
        raw: Option<String>,
        translated: Option<String>,
        stage: String,
        append: bool,
    },
    Final {
        chain: ChainTag,
        utt_id: u64,
        speaker: String,
        uncertain: bool,
        raw: String,
        translated: Option<String>,
        same_lang: bool,
        engine: Option<String>,
        ended_ago_ms: u32,
    },
}

fn norm_ipc(o: &Outbound) -> Option<Norm> {
    match o {
        Outbound::Ui(UiOut::SubtitleDraft(e)) => Some(Norm::Draft {
            chain: e.data.chain,
            utt_id: e.data.utt_id,
            speaker: e.data.speaker.clone(),
            uncertain: e.data.speaker_uncertain,
            raw: e.data.raw.clone(),
            translated: e.data.translated.clone(),
            stage: e.data.stage.clone(),
            append: e.data.append,
        }),
        Outbound::Ui(UiOut::SubtitleFinal(e)) => Some(Norm::Final {
            chain: e.data.chain,
            utt_id: e.data.utt_id,
            speaker: e.data.speaker.clone(),
            uncertain: e.data.speaker_uncertain,
            raw: e.data.raw.clone(),
            translated: e.data.translated.clone(),
            same_lang: e.data.same_lang,
            engine: e.data.engine.clone(),
            ended_ago_ms: e.data.ended_ago_ms,
        }),
        _ => None,
    }
}

/// 端口事件 → 同一归一化；顺带校验 `scheme=local` 与 B0 新字段全 `None`。
fn norm_port(e: &InterpreterEvent) -> Option<Norm> {
    match e {
        InterpreterEvent::SubtitleDraft(d) => {
            assert_eq!(d.scheme, Scheme::Local);
            assert!(
                d.origin.is_none()
                    && d.stable_len.is_none()
                    && d.heard.is_none()
                    && d.person.is_none(),
                "B0 新字段必须全 None"
            );
            Some(Norm::Draft {
                chain: match d.direction {
                    Direction::Listen => ChainTag::Listen,
                    Direction::Speak => ChainTag::Speak,
                },
                utt_id: d.utt_id,
                speaker: d.speaker.clone(),
                uncertain: d.speaker_uncertain,
                raw: d.raw.as_ref().map(|t| t.as_str().to_owned()),
                translated: d.translated.as_ref().map(|t| t.as_str().to_owned()),
                stage: match d.stage {
                    SubtitleStage::Draft => "draft",
                    SubtitleStage::Stable => "stable",
                    SubtitleStage::Cancel => "cancel",
                }
                .to_owned(),
                append: d.append,
            })
        }
        InterpreterEvent::SubtitleFinal(f) => {
            assert_eq!(f.scheme, Scheme::Local);
            assert!(
                f.origin.is_none()
                    && f.stable_len.is_none()
                    && f.heard.is_none()
                    && f.person.is_none(),
                "B0 新字段必须全 None"
            );
            Some(Norm::Final {
                chain: match f.direction {
                    Direction::Listen => ChainTag::Listen,
                    Direction::Speak => ChainTag::Speak,
                },
                utt_id: f.utt_id,
                speaker: f.speaker.clone(),
                uncertain: f.speaker_uncertain,
                raw: f.raw.as_str().to_owned(),
                translated: f.translated.as_ref().map(|t| t.as_str().to_owned()),
                same_lang: f.same_lang,
                engine: f.engine.clone(),
                ended_ago_ms: f.ended_ago_ms,
            })
        }
        _ => None,
    }
}

#[tokio::test]
async fn e2e_wiring_local_port_mirrors_listen_events() {
    let r = rig_listening(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;
    assert_eq!(r.root.link.listen.direction(), Direction::Listen);
    assert_eq!(r.root.link.listen.scheme(), Scheme::Local);
    assert_eq!(r.root.link.listen.link_state().phase, LinkPhase::Idle);

    // 先订阅，再开始：保证拿到从第一句起的全部事件。
    let port = r.root.link.listen.subscribe();
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.translated.as_deref() == Some("Translated text")
        ))
        .await
    );

    let port_seq: Vec<Norm> = port.try_iter().filter_map(|e| norm_port(&e)).collect();
    let ipc_seq: Vec<Norm> = r
        .events()
        .iter()
        .filter(|o| match o {
            Outbound::Ui(UiOut::SubtitleDraft(e)) => e.data.chain == ChainTag::Listen,
            Outbound::Ui(UiOut::SubtitleFinal(e)) => e.data.chain == ChainTag::Listen,
            _ => false,
        })
        .filter_map(norm_ipc)
        .collect();

    assert!(!port_seq.is_empty(), "端口应收到字幕事件");
    assert_eq!(port_seq, ipc_seq, "端口事件必须与 IPC 字幕事件逐字段相等");
    assert_eq!(r.root.link.listen.link_state().phase, LinkPhase::Live);
}

#[tokio::test]
async fn e2e_wiring_local_port_mirrors_speak_events() {
    let r = rig(Opts {
        // 自动发送：定稿在确认面板之前产生，便于只比字幕事件（确认链路另有测试）。
        patch: serde_json::json!({"speak": {"confirm": false}}),
        ..Opts::default()
    })
    .await;
    assert_eq!(r.root.link.speak.direction(), Direction::Speak);
    assert_eq!(
        r.root.link.speak.link_state().phase,
        LinkPhase::Idle,
        "未开口时应是 idle"
    );
    let port = r.root.link.speak.subscribe();

    r.hold_and_speak(600).await;
    assert!(
        wait_until(10, || r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.chain == ChainTag::Speak
        )))
        .await,
        "发言应产出定稿字幕事件"
    );
    // 契约：本地腿 `idle` → 首个字幕事件 `live`，之后**不回落** idle（回落会让 `link_state` 每句抖动，
    // 卡 05 的界面标识会闪）。这里等这句走完（含 Outputting→Idle 的既有相位），端口相位必须仍是 live。
    assert!(
        wait_until(5, || r.root.link.speak.link_state().phase
            == LinkPhase::Live)
        .await,
        "开口后端口应锁存到 live"
    );

    let port_seq: Vec<Norm> = port.try_iter().filter_map(|e| norm_port(&e)).collect();
    let ipc_seq: Vec<Norm> = r
        .events()
        .iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::SubtitleDraft(e)) if e.data.chain == ChainTag::Speak => norm_ipc(o),
            Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.chain == ChainTag::Speak => norm_ipc(o),
            _ => None,
        })
        .collect();

    assert!(!port_seq.is_empty(), "端口应收到发言字幕事件");
    assert_eq!(
        port_seq, ipc_seq,
        "发言端口事件必须与 IPC 字幕事件逐字段相等"
    );

    // 再说一句：两句之间端口不得出现 `idle`（相位锁存，不会每句抖动）。
    r.hold_and_speak(600).await;
    let phases: Vec<LinkPhase> = port
        .try_iter()
        .filter_map(|e| match e {
            InterpreterEvent::LinkState(s) => Some(s.phase),
            _ => None,
        })
        .collect();
    assert!(
        !phases.contains(&LinkPhase::Idle),
        "live 之后端口不得再发 idle（相位抖动会让卡 05 的方案标识闪烁）: {phases:?}"
    );
}

// ───────────────────────── 云腿真实装配（卡 04b） ─────────────────────────
//
// 真实 `compose()` + 假 `Connector`（只换传输，不 mock 端口）：验证入口（scheme+run → start）、
// 装配（CloudRuntime/驱动/EventSink→端口扇出/单点分流）、实现（16k 上行、字幕带 scheme/origin/stable_len、
// 译音→耳机 sink、link_state/degraded→IPC）与断言（本地黄金样例不变，见上面两个用例）。

use ptt_app::composition::cloud::ConnectorMaker;
use ptt_app::composition::glossary_svc;
use ptt_app::listen::ports::CloudAudioSink;
use ptt_link::error::{AuthReason, DropReason, LinkFailure};
use ptt_link::runtime::Connector;
use ptt_link::session::{BoxFuture, Transport, WireFrame};
use ptt_store::UtteranceScheme;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
enum Step {
    Line(String),
    /// 二进制入站帧（豆包 AST 2.0 = protobuf）；与 [`Step::Line`] 互补。
    Binary(Vec<u8>),
    /// 入站失败（模拟会话中途鉴权失效等）：用于句边界降级用例。
    Fail(LinkFailure),
    /// 不再有入站帧（保持 live，避免测试期间触发重连/降级）。
    Pending,
}

/// 上行音频计数（P2-D）：从 `realtimeInput.audio.data` 的 base64 取帧/字节数。
#[derive(Default)]
struct AudioProbe {
    frames: AtomicUsize,
    bytes: AtomicUsize,
}

impl AudioProbe {
    fn record(&self, text: &str) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
            return;
        };
        let Some(data) = v["realtimeInput"]["audio"]["data"].as_str() else {
            return;
        };
        self.frames.fetch_add(1, Ordering::SeqCst);
        // base64 长度 → 原始字节数（去掉尾部填充）。
        let pad = data.bytes().rev().take_while(|c| *c == b'=').count();
        self.bytes
            .fetch_add(data.len() / 4 * 3 - pad, Ordering::SeqCst);
    }
}

struct ScriptTransport {
    steps: VecDeque<Step>,
    audio: Option<Arc<AudioProbe>>,
}

impl Transport for ScriptTransport {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        if let (Some(probe), WireFrame::Text(text)) = (&self.audio, &frame) {
            probe.record(text);
        }
        Box::pin(async { Ok(()) })
    }

    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        match self.steps.pop_front() {
            Some(Step::Line(text)) => Box::pin(async move { Ok(Some(WireFrame::Text(text))) }),
            Some(Step::Binary(bytes)) => {
                Box::pin(async move { Ok(Some(WireFrame::Binary(bytes))) })
            }
            Some(Step::Fail(f)) => Box::pin(async move { Err(f) }),
            Some(Step::Pending) | None => Box::pin(async {
                std::future::pending::<Result<Option<WireFrame>, LinkFailure>>().await
            }),
        }
    }
}

struct ScriptConnector {
    steps: VecDeque<Step>,
    audio: Option<Arc<AudioProbe>>,
}

impl Connector for ScriptConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        let steps = std::mem::take(&mut self.steps);
        let audio = self.audio.take();
        Box::pin(
            async move { Ok(Box::new(ScriptTransport { steps, audio }) as Box<dyn Transport>) },
        )
    }
}

fn cloud_maker(steps: Vec<Step>) -> ConnectorMaker {
    cloud_maker_probed(steps, Arc::new(AudioProbe::default()))
}

/// 同 [`cloud_maker`]，但把上行音频计数交给调用方断言（P2-D 输入侧）。
fn cloud_maker_probed(steps: Vec<Step>, probe: Arc<AudioProbe>) -> ConnectorMaker {
    Arc::new(move |_dir| {
        Box::new(ScriptConnector {
            steps: steps.clone().into(),
            audio: Some(Arc::clone(&probe)),
        }) as Box<dyn Connector>
    })
}

fn line(v: serde_json::Value) -> Step {
    Step::Line(v.to_string())
}

/// 不依赖外部 base64 依赖的最小编码器（测试内联）。
fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn audio_step(samples: &[i16]) -> Step {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    line(json!({"serverContent": {"modelTurn": {"parts": [{
        "inlineData": {"mimeType": "audio/pcm;rate=24000", "data": b64(&bytes)}
    }]}}}))
}

fn success_script() -> Vec<Step> {
    // 300ms 非静音译音：> 250ms 抖动缓冲，句边界时必被播放。
    let voice = vec![1_000_i16; 7_200];
    vec![
        line(json!({"setupComplete": {}})),
        line(json!({"serverContent": {"inputTranscription": {"text": "Hello"}}})),
        line(json!({"serverContent": {"outputTranscription": {"text": "你好"}}})),
        audio_step(&voice),
        // 票 07：供应商回报的 token 用量（句末之前到达，句末统一刷进用量行）。
        line(json!({"usageMetadata": {"promptTokenCount": 120, "responseTokenCount": 40}})),
        line(json!({"serverContent": {"turnComplete": true}})),
        Step::Pending,
    ]
}

/// 长译音（3s）：给「播放中触发 panic / 观察回声门控」留出真实时间窗。
fn long_voice_script() -> Vec<Step> {
    let voice = vec![1_000_i16; 72_000];
    vec![
        line(json!({"setupComplete": {}})),
        line(json!({"serverContent": {"inputTranscription": {"text": "Hello"}}})),
        line(json!({"serverContent": {"outputTranscription": {"text": "你好"}}})),
        audio_step(&voice),
        line(json!({"serverContent": {"turnComplete": true}})),
        Step::Pending,
    ]
}

/// 可中途追加的脚本（P2-C）：测试在任意时刻 push，传输下一拍拉取；空 = pending（不算心跳）。
#[derive(Default)]
struct LiveFeed {
    steps: Mutex<VecDeque<Step>>,
}

impl LiveFeed {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: Mutex::new(steps.into()),
        }
    }
    fn push(&self, s: Step) {
        self.steps.lock().unwrap().push_back(s);
    }
    fn pop(&self) -> Option<Step> {
        self.steps.lock().unwrap().pop_front()
    }
}

struct LiveScriptTransport {
    feed: Arc<LiveFeed>,
}

impl Transport for LiveScriptTransport {
    fn send_frame(&mut self, _frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        Box::pin(async { Ok(()) })
    }
    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        let feed = Arc::clone(&self.feed);
        Box::pin(async move {
            match feed.pop() {
                Some(Step::Line(t)) => Ok(Some(WireFrame::Text(t))),
                Some(Step::Fail(f)) => Err(f),
                _ => std::future::pending::<Result<Option<WireFrame>, LinkFailure>>().await,
            }
        })
    }
}

struct LiveScriptConnector {
    feed: Arc<LiveFeed>,
}

impl Connector for LiveScriptConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        let feed = Arc::clone(&self.feed);
        Box::pin(async move { Ok(Box::new(LiveScriptTransport { feed }) as Box<dyn Transport>) })
    }
}

fn live_cloud_maker(feed: Arc<LiveFeed>) -> ConnectorMaker {
    Arc::new(move |_dir| {
        Box::new(LiveScriptConnector {
            feed: Arc::clone(&feed),
        }) as Box<dyn Connector>
    })
}

/// 同 [`live_cloud_maker`]，上行音频交给调用方断言（票 07 用量时序用例）。
fn live_cloud_maker_probed(feed: Arc<LiveFeed>, probe: Arc<AudioProbe>) -> ConnectorMaker {
    Arc::new(move |_dir| {
        Box::new(DirProbeConnector {
            feed: Arc::clone(&feed),
            audio: Arc::clone(&probe),
        }) as Box<dyn Connector>
    })
}

/// 15b：按方向分流的可追加脚本 + 上行音频探针（旁听/发言两条腿各自一份）。
struct DirProbeTransport {
    feed: Arc<LiveFeed>,
    audio: Arc<AudioProbe>,
}

impl Transport for DirProbeTransport {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        if let WireFrame::Text(text) = &frame {
            self.audio.record(text);
        }
        Box::pin(async { Ok(()) })
    }
    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        let feed = Arc::clone(&self.feed);
        Box::pin(async move {
            match feed.pop() {
                Some(Step::Line(t)) => Ok(Some(WireFrame::Text(t))),
                Some(Step::Fail(f)) => Err(f),
                _ => std::future::pending::<Result<Option<WireFrame>, LinkFailure>>().await,
            }
        })
    }
}

struct DirProbeConnector {
    feed: Arc<LiveFeed>,
    audio: Arc<AudioProbe>,
}

impl Connector for DirProbeConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        let feed = Arc::clone(&self.feed);
        let audio = Arc::clone(&self.audio);
        Box::pin(
            async move { Ok(Box::new(DirProbeTransport { feed, audio }) as Box<dyn Transport>) },
        )
    }
}

fn dir_cloud_maker(
    listen: (Arc<LiveFeed>, Arc<AudioProbe>),
    speak: (Arc<LiveFeed>, Arc<AudioProbe>),
) -> ConnectorMaker {
    Arc::new(move |dir| {
        let (feed, audio) = match dir {
            Direction::Listen => (&listen.0, &listen.1),
            Direction::Speak => (&speak.0, &speak.1),
        };
        Box::new(DirProbeConnector {
            feed: Arc::clone(feed),
            audio: Arc::clone(audio),
        }) as Box<dyn Connector>
    })
}

fn cloud_patch(fallback: bool) -> serde_json::Value {
    json!({
        "listen": {"enabled": true},
        "link": {
            "listen": {"scheme": "cloud"},
            "cloud": {
                "fallback_local": fallback,
                "consent": {"gemini": true},
                "gemini": {"project": "ptt-test"}
            }
        }
    })
}

/// `live` 模式夹具：只有通用 Live 有 system instruction，术语才会真的进建连请求（translate 投影为空）。
fn cloud_live_patch() -> serde_json::Value {
    json!({
        "listen": {"enabled": true},
        "link": {
            "listen": {"scheme": "cloud"},
            "cloud": {
                "fallback_local": true,
                "consent": {"gemini": true},
                "gemini": {"project": "ptt-test", "mode": "live", "model": "gemini-live-test"}
            }
        }
    })
}

/// 记录连接上发出的全部文本（setup / 音频 / audioStreamEnd），供断言建连请求内容。
#[derive(Default)]
struct SentProbe {
    texts: Mutex<Vec<String>>,
}

impl SentProbe {
    fn record(&self, text: &str) {
        self.texts.lock().unwrap().push(text.to_owned());
    }

    /// 建连发出的 setup 里的系统指令文本（无 systemInstruction 时为 None）。
    fn setup_instruction(&self) -> Option<String> {
        let texts = self.texts.lock().unwrap();
        for text in texts.iter() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
                continue;
            };
            if let Some(setup) = v.get("setup") {
                return setup["systemInstruction"]["parts"][0]["text"]
                    .as_str()
                    .map(str::to_owned);
            }
        }
        None
    }
}

struct CaptureTransport {
    feed: Arc<LiveFeed>,
    sent: Arc<SentProbe>,
}

impl Transport for CaptureTransport {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        if let WireFrame::Text(text) = &frame {
            self.sent.record(text);
        }
        Box::pin(async { Ok(()) })
    }
    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        let feed = Arc::clone(&self.feed);
        Box::pin(async move {
            match feed.pop() {
                Some(Step::Line(t)) => Ok(Some(WireFrame::Text(t))),
                Some(Step::Fail(f)) => Err(f),
                _ => std::future::pending::<Result<Option<WireFrame>, LinkFailure>>().await,
            }
        })
    }
}

struct CaptureConnector {
    feed: Arc<LiveFeed>,
    sent: Arc<SentProbe>,
}

impl Connector for CaptureConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        let feed = Arc::clone(&self.feed);
        let sent = Arc::clone(&self.sent);
        Box::pin(async move { Ok(Box::new(CaptureTransport { feed, sent }) as Box<dyn Transport>) })
    }
}

#[tokio::test]
async fn e2e_wiring_cloud_leg_glossary_reaches_the_setup_request() {
    // 票 23 输出侧：真值写入会话库 → compose 装配 → 建连请求（替换 connector，不走真网）
    // 的系统指令里出现该词条（含「常被听成」）。
    let sent = Arc::new(SentProbe::default());
    let feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let maker: ConnectorMaker = {
        let (feed, sent) = (Arc::clone(&feed), Arc::clone(&sent));
        Arc::new(move |_dir| {
            Box::new(CaptureConnector {
                feed: Arc::clone(&feed),
                sent: Arc::clone(&sent),
            }) as Box<dyn Connector>
        })
    };
    let r = rig(Opts {
        patch: cloud_live_patch(),
        cloud_connector: Some(maker),
        // 云腿在 compose 时读库，播种必须在装配前（经 svc 写接口，不直接造配置）。
        before_compose: Some(Arc::new(|svc: &ptt_app::composition::Services| {
            let mut store = svc.store.lock().unwrap();
            let t = glossary_svc::create(&mut **store, "产品术语", Some("peer")).unwrap();
            glossary_svc::add_word(&mut **store, &t.id, "Zephyr").unwrap();
            glossary_svc::set_word(
                &mut **store,
                &t.id,
                "Zephyr",
                "微风",
                &["Zefir".to_string()],
                true,
            )
            .unwrap();
        })),
        ..Opts::default()
    })
    .await;

    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || sent.setup_instruction().is_some()).await,
        "云端腿建连应发出 setup"
    );
    let instruction = sent.setup_instruction().unwrap();
    // render_terms 产物：`- Zephyr => 微风 (often heard as: Zefir)`。
    assert!(
        instruction.contains("Zephyr => 微风"),
        "系统指令应含用户填的目标译名：{instruction}"
    );
    assert!(
        instruction.contains("often heard as: Zefir"),
        "系统指令应含「常被听成」：{instruction}"
    );
}

#[tokio::test]
async fn e2e_wiring_cloud_leg_publishes_subtitles_voice_and_state() {
    // P2-D 输入侧：云端方案确实把 16k 上行音频送到传输层。
    // 票 07：句末（turnComplete）由测试在音频真的送出之后再推，保证「句末刷新」读到非零上行时长。
    let probe = Arc::new(AudioProbe::default());
    let feed = Arc::new(LiveFeed::new(vec![
        line(json!({"setupComplete": {}})),
        line(json!({"serverContent": {"inputTranscription": {"text": "Hello"}}})),
        line(json!({"serverContent": {"outputTranscription": {"text": "你好"}}})),
        audio_step(&vec![1_000_i16; 7_200]),
        line(json!({"usageMetadata": {"promptTokenCount": 120, "responseTokenCount": 40}})),
    ]));
    let r = rig(Opts {
        patch: cloud_patch(true),
        cloud_connector: Some(live_cloud_maker_probed(
            Arc::clone(&feed),
            Arc::clone(&probe),
        )),
        ..Opts::default()
    })
    .await;
    let leg = r
        .root
        .cloud
        .current()
        .expect("scheme=cloud 且 project 已填，应装配云腿");
    let port = leg.subscribe();

    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);

    // 入口环：run.enabled + link.listen.scheme → start → CloudRuntime → live。
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen" && e.data.scheme == "cloud" && e.data.phase == "live"
        ))
        .await,
        "启动云端后应收到 cloud/live 的 link_state IPC"
    );
    assert!(leg.active(), "live 相位应把采音交给云腿");

    // 票 07 用量写入端：建连成功先记一行（calls=真实建连次数），音频/token 随后按句末/断连刷新。
    assert!(
        wait_until(5, || !r
            .root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_cloud_usage()
            .is_empty())
        .await,
        "建连成功应写一行云用量"
    );
    let usage = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_cloud_usage();
    assert_eq!(usage.len(), 1, "一次建连只记一行: {usage:?}");
    assert_eq!(usage[0].provider, "gemini");
    assert_eq!(usage[0].mode.as_deref(), Some("translate"));
    assert!(usage[0].session_id.is_some(), "用量行应挂到当前会话");
    assert_eq!(
        (usage[0].audio_ms, usage[0].in_tokens, usage[0].out_tokens),
        (0, 0, 0),
        "刚建连、尚未上行/回报时计数应为 0: {usage:?}"
    );

    // 16k 采音单点分流：云腿接管时本地 VAD/ASR 被跳过。
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    // 输入侧（P2-D）：云端方案必须真的有音频送进传输层（帧 + 字节）。
    assert!(
        wait_until(5, || probe.frames.load(Ordering::SeqCst) > 0).await,
        "云端方案应把采音送到云腿传输层（输入侧）"
    );
    assert!(
        wait_until(5, || probe.bytes.load(Ordering::SeqCst) >= 70_000).await,
        "2.5s 采音应大部分已送出后才算句末: {}",
        probe.bytes.load(Ordering::SeqCst)
    );
    // 音频先出队（真实发送），再让服务端句末——句末刷新时上行时长必须已非零。
    feed.push(line(json!({"serverContent": {"turnComplete": true}})));

    // 实现环：字幕经既有 IPC 带 scheme/origin/stable_len。
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Listen
                    && e.data.scheme.as_deref() == Some("cloud")
                    && e.data.origin == Some(0)
                    && e.data.stable_len.is_some()
                    && e.data.raw == "Hello"
                    && e.data.translated.as_deref() == Some("你好")
        ))
        .await,
        "云端定稿应带 scheme=cloud / origin / stable_len 走既有字幕 IPC"
    );

    // 票 07 句末写入：定稿时把真实上行音频时长与供应商回报 token 刷进建连那一行（不新增行）。
    assert!(
        wait_until(5, || {
            let rows = r
                .root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_cloud_usage();
            rows.len() == 1
                && rows[0].audio_ms >= 1_000
                && rows[0].in_tokens == 120
                && rows[0].out_tokens == 40
        })
        .await,
        "句末应刷新真实用量（上行音频 + 供应商 token）: {:?}",
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_cloud_usage()
    );

    // 装配环：端口扇出与 IPC 同源（VoiceFrame 只走端口/播放，不进 IPC）。
    let port_events: Vec<InterpreterEvent> = port.try_iter().collect();
    assert!(
        port_events.iter().any(|e| matches!(
            e,
            InterpreterEvent::SubtitleFinal(f) if f.scheme == Scheme::Cloud && f.origin == Some(0)
        )),
        "端口应收到云腿定稿"
    );
    assert!(
        port_events
            .iter()
            .any(|e| matches!(e, InterpreterEvent::VoiceFrame(v) if !v.samples.is_empty())),
        "端口应收到云腿译音帧（不跨 IPC）"
    );

    // 译音 → 耳机 sink：本夹具 `listen.output=subtitle`（= `listen.voice=false`），**必须不出声**。
    // 正例（voice 开 → 出声 + 回声门控）见 `e2e_wiring_cloud_voice_respects_listen_voice_and_echo_gate`。
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        r.hp_writer.samples.load(Ordering::SeqCst),
        0,
        "listen.voice=false 时云端译音不得写入耳机 sink"
    );

    // 票 17 逐句标注（卡 04b 接）：云腿不经过旁听 actor，定稿必须在这里按句落库并带方案。
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::Relaxed);
    assert_ne!(sid, 0, "记录中应有当前会话");
    let sid = i64::try_from(sid).unwrap();
    assert!(
        wait_until(5, || r
            .root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .iter()
            .any(|u| u.raw == "Hello"))
        .await,
        "云端定稿应按句落库"
    );
    let rows = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid);
    let cloud_rows: Vec<_> = rows.iter().filter(|u| u.raw == "Hello").collect();
    assert_eq!(cloud_rows.len(), 1, "同一句只写一行: {rows:?}");
    assert_eq!(cloud_rows[0].scheme, UtteranceScheme::Cloud);
    assert_eq!(cloud_rows[0].provider.as_deref(), Some("gemini"));
    assert_eq!(cloud_rows[0].mode.as_deref(), Some("translate"));
    assert_eq!(cloud_rows[0].translated.as_deref(), Some("你好"));

    // 云腿接管期间不得混入本地字幕。
    let listen_finals = r.listen_finals();
    assert!(!listen_finals.is_empty());
    assert!(
        listen_finals
            .iter()
            .all(|f| f.scheme.as_deref() == Some("cloud")),
        "云腿接管期间不得产出本地字幕: {listen_finals:?}"
    );
}

#[tokio::test]
async fn e2e_wiring_cloud_usage_flushes_on_disconnect() {
    // 票 07 断连写入：一轮尚未句末就断连，也必须把已上行的音频时长刷进建连那一行，且不新增行。
    let probe = Arc::new(AudioProbe::default());
    let feed = Arc::new(LiveFeed::new(vec![
        line(json!({"setupComplete": {}})),
        Step::Pending,
    ]));
    let maker: ConnectorMaker = {
        let feed = Arc::clone(&feed);
        let probe = Arc::clone(&probe);
        Arc::new(move |_dir| {
            Box::new(DirProbeConnector {
                feed: Arc::clone(&feed),
                audio: Arc::clone(&probe),
            }) as Box<dyn Connector>
        })
    };

    let r = rig(Opts {
        patch: cloud_patch(false),
        cloud_connector: Some(maker),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配云腿");

    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Live).await,
        "云腿应建连并进入 live"
    );
    assert!(
        wait_until(5, || {
            r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_cloud_usage()
                .len()
                == 1
        })
        .await,
        "建连应写一行云用量"
    );

    // 送一段音频并确认进传输层，但**不等句末**（没有 turnComplete）。
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        wait_until(5, || probe.bytes.load(Ordering::SeqCst) >= 3_200).await,
        "断连前应已有音频送进传输层"
    );

    feed.push(Step::Fail(LinkFailure::Drop(DropReason::Closed)));
    assert!(
        wait_until(5, || {
            let rows = r
                .root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_cloud_usage();
            rows.len() == 1 && rows[0].audio_ms >= 1_000
        })
        .await,
        "断连应把已上行音频刷进建连那一行: {:?}",
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_cloud_usage()
    );
    let rows = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_cloud_usage();
    assert_eq!(
        rows.len(),
        1,
        "刷新不得新增行（calls 仍为真实建连次数）: {rows:?}"
    );
}

#[tokio::test]
async fn e2e_wiring_cloud_degrade_falls_back_to_local_link_state() {
    struct FailConnector;
    impl Connector for FailConnector {
        fn connect(
            &mut self,
            _now_ms: u64,
        ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
            Box::pin(async { Err(LinkFailure::Auth(AuthReason::Missing)) })
        }
    }
    let maker: ConnectorMaker =
        std::sync::Arc::new(|_dir| Box::new(FailConnector) as Box<dyn Connector>);

    let r = rig(Opts {
        patch: cloud_patch(true),
        cloud_connector: Some(maker),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配云腿");

    r.root.state.session_start().unwrap();

    // 失败码保真：鉴权失败 → degraded（不是统一 E_LINK_DROP）。
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::Degraded(e))
                if e.data.direction == "listen"
                    && e.data.code == "E_LINK_AUTH"
                    && e.data.from == "cloud"
                    && e.data.to == "local"
        ))
        .await,
        "鉴权失败应发 degraded{{E_LINK_AUTH, cloud→local}}"
    );
    // 顺序契约：degraded 之后有 link_state{degraded}，回本地后再发 link_state{local, live}。
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen" && e.data.scheme == "local" && e.data.phase == "live"
        ))
        .await,
        "fallback_local=true 时应补 link_state{{local, live}}"
    );
    assert!(!leg.active(), "降级后采音应回到本地");
    assert_eq!(leg.link_state().scheme, Scheme::Local);

    // 方案切换的代际：回本地时 gen+1（spec/ipc/19），让切换后的本地事件不被前端按旧基线丢掉。
    let gens: Vec<(String, u32)> = r
        .events()
        .iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::LinkState(e)) => Some((e.data.scheme.clone(), e.gen)),
            _ => None,
        })
        .collect();
    let cloud_gen = gens
        .iter()
        .find(|(s, _)| s == "cloud")
        .map(|(_, g)| *g)
        .expect("应有 cloud 的 link_state");
    let local_gen = gens
        .iter()
        .rev()
        .find(|(s, _)| s == "local")
        .map(|(_, g)| *g)
        .expect("应有回本地的 link_state");
    assert!(
        local_gen > cloud_gen,
        "回本地应按 spec/ipc/19 使 gen+1: {gens:?}"
    );

    // P1-2（真实 compose，不 mock 端口）：回本地后本场产生的字幕来自真实承接方——本地 actor 出句，
    // 事件 scheme=local、逐句落库 scheme=local（不得因云腿仍存在而误记 cloud）。
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "回本地后采集应继续"
    );
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        wait_until(8, || {
            r.listen_finals()
                .iter()
                .any(|f| f.scheme.is_none() || f.scheme.as_deref() == Some("local"))
        })
        .await,
        "回本地后应产出本地方案的字幕（缺省即 local）: {:?}",
        r.listen_finals()
    );
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::Relaxed);
    if sid != 0 {
        let sid = i64::try_from(sid).unwrap();
        assert!(
            r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid)
                .iter()
                .any(|u| u.scheme == UtteranceScheme::Local),
            "回本地后的字幕应逐句落库 scheme=local"
        );
    }
}

/// P1-1（真实 compose）：`fallback_local=false` 时云端降级**不换源**——采音挂起，不跑本地识别/上屏/落库，
/// 云腿停在 `cloud/degraded`，菜单栏据 `cloud_degraded` 显示「有问题」。
///
/// 能变红的点：删掉 actor 的 `suspended()` 分支（静默回本地）→ 出现本地字幕/落库，本用例红；
/// 把 `LEG_SUSPENDED` 错写成 `LEG_LOCAL` → 同上。
#[tokio::test]
async fn e2e_wiring_cloud_degrade_fallback_off_suspends_without_local() {
    struct FailConnector;
    impl Connector for FailConnector {
        fn connect(
            &mut self,
            _now_ms: u64,
        ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
            Box::pin(async { Err(LinkFailure::Auth(AuthReason::Missing)) })
        }
    }
    let maker: ConnectorMaker = Arc::new(|_dir| Box::new(FailConnector) as Box<dyn Connector>);

    let r = rig(Opts {
        patch: cloud_patch(false),
        cloud_connector: Some(maker),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配云腿");

    r.root.state.session_start().unwrap();
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::Degraded(e))
                if e.data.direction == "listen"
                    && e.data.code == "E_LINK_AUTH"
                    && e.data.to == "cloud"
                    && e.data.detail.is_none()
        ))
        .await,
        "鉴权失败应发 degraded{{E_LINK_AUTH, to=cloud}}（不换源时不得宣称回本地；AUTH 无 detail）"
    );
    assert!(
        wait_until(5, || leg.suspended()).await,
        "降级后采音应挂起（fallback_local=false）"
    );
    // 停在句边界：云端仍为当前方案（degraded），不得补 `link_state{local,live}`。
    let link_states: Vec<(String, String)> = r
        .events()
        .iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::LinkState(e)) if e.data.direction == "listen" => {
                Some((e.data.scheme.clone(), e.data.phase.clone()))
            }
            _ => None,
        })
        .collect();
    assert!(
        link_states
            .iter()
            .any(|(s, p)| s == "cloud" && p == "degraded"),
        "云腿应停在 cloud/degraded: {link_states:?}"
    );
    assert!(
        !link_states.iter().any(|(s, _)| s == "local"),
        "fallback_local=false 不得回本地: {link_states:?}"
    );
    assert!(leg.suspended(), "采音应挂起（既不喂云腿也不跑本地）");
    assert!(!leg.active());
    // 菜单栏状态同步：降级期间「有问题」。
    assert!(
        r.root.state.tray_inputs().degraded,
        "降级期间菜单栏应显示有问题"
    );
    assert_eq!(
        r.root.state.tray_inputs().degraded_reason,
        Some("cloud_link"),
        "降级原因应指向云端同传"
    );

    // 继续送会议音频：挂起意味着没有本地识别/上屏/落库。
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    // 给本地识别留出整句窗口：静默换源若发生，这里必然出句（回本地正例在 ~1.4s 内出 final）。
    tokio::time::sleep(std::time::Duration::from_millis(2_000)).await;
    assert!(
        r.listen_finals().is_empty(),
        "挂起期间不得产出任何字幕（含本地）: {:?}",
        r.listen_finals()
    );
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::Relaxed);
    if sid != 0 {
        let sid = i64::try_from(sid).unwrap();
        assert!(
            r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid)
                .is_empty(),
            "挂起期间不得落库"
        );
    }
}

/// P2-4（真实 compose）：`link.cloud.consent.gemini` 未确认（缺省 false）时 fail-closed——
/// 不建连、不发音频；状态如实 `cloud/idle`（未就绪），采音挂起，不静默回本地。
///
/// 能变红的点：把 `want = run && cloud && consent` 里的 `&& consent` 删掉 → 会建连，本用例红。
#[tokio::test]
async fn e2e_wiring_cloud_consent_missing_does_not_connect() {
    struct CountConnector(Arc<AtomicUsize>);
    impl Connector for CountConnector {
        fn connect(
            &mut self,
            _now_ms: u64,
        ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                std::future::pending::<Result<Box<dyn Transport>, LinkFailure>>().await
            })
        }
    }
    let connects = Arc::new(AtomicUsize::new(0));
    let maker: ConnectorMaker = {
        let c = Arc::clone(&connects);
        Arc::new(move |_dir| Box::new(CountConnector(Arc::clone(&c))) as Box<dyn Connector>)
    };

    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": true},
            "link": {
                "listen": {"scheme": "cloud"},
                "cloud": {"gemini": {"project": "ptt-test"}}
            }
        }),
        cloud_connector: Some(maker),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配云腿");

    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;

    assert_eq!(
        connects.load(Ordering::SeqCst),
        0,
        "首次告知未确认时不得建连（fail-closed）"
    );
    assert!(leg.suspended(), "未就绪时采音挂起，不喂云腿也不跑本地");
    assert_eq!(leg.link_state().scheme, Scheme::Cloud);
    assert_eq!(leg.link_state().phase, LinkPhase::Idle, "状态如实为未就绪");
    assert!(
        r.listen_finals().is_empty(),
        "未确认告知时不得产出字幕（含本地）: {:?}",
        r.listen_finals()
    );
    assert!(
        !r.root.state.tray_inputs().degraded,
        "未确认不是降级：菜单栏不应报「有问题」"
    );
}

/// P2-3（真实 compose）：降级前有在途半句时，必须先发 `subtitle_draft{stage:"cancel"}`（句边界），
/// 再发 `degraded`；该句不得出现 `subtitle_final`（不得半句静默成句）。
///
/// 能变红的点：删掉 `CloudRuntime::degrade()` 的 `abort_in_flight()` → 没有 cancel、顺序断言红。
#[tokio::test]
async fn e2e_wiring_cloud_degrade_cancels_in_flight_sentence_before_degraded() {
    let feed = Arc::new(LiveFeed::new(vec![
        line(json!({"setupComplete": {}})),
        line(json!({"serverContent": {"inputTranscription": {"text": "Half"}}})),
    ]));
    let r = rig(Opts {
        patch: cloud_patch(true),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&feed))),
        ..Opts::default()
    })
    .await;
    assert!(r.root.cloud.current().is_some(), "应装配云腿");

    r.root.state.session_start().unwrap();
    assert!(
        wait_until(8, || r.events().iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleDraft(e)) if e.data.raw.as_deref() == Some("Half")
        )))
        .await,
        "应先看到在途半句草稿"
    );
    let utt_id = r
        .events()
        .iter()
        .find_map(|o| match o {
            Outbound::Ui(UiOut::SubtitleDraft(e)) if e.data.raw.as_deref() == Some("Half") => {
                Some(e.data.utt_id)
            }
            _ => None,
        })
        .expect("应有半句草稿的 utt_id");

    // 会话中途鉴权失效（不可重试）→ 句边界降级。
    feed.push(Step::Fail(LinkFailure::Auth(AuthReason::Rejected)));
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::Degraded(_))))
            .await,
        "应发 degraded"
    );

    let events = r.events();
    let cancel_at = events.iter().position(|o| {
        matches!(
            o,
            Outbound::Ui(UiOut::SubtitleDraft(e))
                if e.data.utt_id == utt_id && e.data.stage == "cancel"
        )
    });
    let degraded_at = events
        .iter()
        .position(|o| matches!(o, Outbound::Ui(UiOut::Degraded(e)) if e.data.code == "E_LINK_AUTH"))
        .expect("应有 degraded");
    let cancel_at = cancel_at.expect("在途半句必须先发 cancel（句边界），不得静默丢弃");
    assert!(
        cancel_at < degraded_at,
        "cancel 必须先于 degraded（在途句在降级前收尾）"
    );
    assert!(
        !events.iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.utt_id == utt_id
        )),
        "在途半句不得出现 final（未完成即取消）"
    );
}

/// 票 06（真实 compose）：译音写设备失败必须发 `E_LINK_AUDIO`（`to=cloud`、`reason=device`），
/// **不换源、不改相位**；写设备恢复后补 `link_state{cloud,live}` 收起提示。
///
/// 能变红的点：
/// - 删掉 `voice_loop` 的 `note_audio_fault()` → 永远没有 `E_LINK_AUDIO`，首个断言红；
/// - 把装配层 `degraded_to` 对 Audio 的分支改成吃 `fallback_local` → `to` 断言红；
/// - 让音频失败走 `degrade`（相位降级）→ 出现 `cloud/degraded`，断言红。
#[tokio::test]
async fn e2e_wiring_cloud_audio_failure_reports_e_link_audio_without_switching_scheme() {
    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": true, "voice": true},
            "link": {
                "listen": {"scheme": "cloud"},
                "cloud": {
                    "fallback_local": true,
                    "consent": {"gemini": true},
                    "gemini": {"project": "ptt-test"}
                }
            }
        }),
        cloud_connector: Some(cloud_maker(long_voice_script())),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配云腿");
    // 耳机输出打不开：云端译音写设备失败（字幕与链路不受影响）。
    r.hp_opener.fail.store(true, Ordering::SeqCst);

    r.root.state.session_start().unwrap();
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::Degraded(e))
                if e.data.direction == "listen"
                    && e.data.code == "E_LINK_AUDIO"
                    && e.data.from == "cloud"
                    && e.data.to == "cloud"
                    && e.data.detail.as_deref() == Some("reason=device")
        ))
        .await,
        "写设备失败应发 E_LINK_AUDIO（to=cloud、detail=reason=device）"
    );
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Live).await,
        "音频失败不换源：云腿应保持 live"
    );
    assert!(leg.active(), "云腿仍应接管采音");
    assert!(
        !r.events().iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen" && e.data.scheme == "cloud" && e.data.phase == "degraded"
        )),
        "E_LINK_AUDIO 不得把相位推到 degraded"
    );
    assert!(
        !r.events().iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e)) if e.data.direction == "listen" && e.data.scheme == "local"
        )),
        "E_LINK_AUDIO 不得回本地"
    );
    assert!(
        !r.root.state.tray_inputs().degraded,
        "音频写失败不是方案降级：菜单栏不应报「有问题」"
    );

    // 恢复：设备可写后继续出声，并补一条 `link_state{cloud,live}` 让降级条收起（spec/ipc/19）。
    let degraded_at = r
        .events()
        .iter()
        .position(
            |o| matches!(o, Outbound::Ui(UiOut::Degraded(e)) if e.data.code == "E_LINK_AUDIO"),
        )
        .expect("应有 E_LINK_AUDIO");
    r.hp_opener.fail.store(false, Ordering::SeqCst);
    assert!(
        wait_until(8, || r.hp_writer.samples.load(Ordering::SeqCst) > 0).await,
        "设备恢复后译音应重新写入耳机 sink"
    );
    assert!(
        wait_until(8, || r.events().iter().skip(degraded_at + 1).any(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen" && e.data.scheme == "cloud" && e.data.phase == "live"
        )))
        .await,
        "恢复后应补 link_state{{cloud,live}}（收起降级提示）"
    );
}

/// 票 06（真实 compose）：`run.enabled=false` 时云端相位**初始即 `stopped`**（不是 idle、不建连）。
///
/// 能变红的点：删掉 `configure` 里的 `mark_stopped` → 相位停在 idle，首个断言红；误启动则连接计数 > 0。
#[tokio::test]
async fn e2e_wiring_run_disabled_reports_stopped_without_connecting() {
    struct CountConnector(Arc<AtomicUsize>);
    impl Connector for CountConnector {
        fn connect(
            &mut self,
            _now_ms: u64,
        ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                std::future::pending::<Result<Box<dyn Transport>, LinkFailure>>().await
            })
        }
    }
    let connects = Arc::new(AtomicUsize::new(0));
    let maker: ConnectorMaker = {
        let c = Arc::clone(&connects);
        Arc::new(move |_dir| Box::new(CountConnector(Arc::clone(&c))) as Box<dyn Connector>)
    };
    let r = rig(Opts {
        patch: json!({
            "run": {"enabled": false},
            "listen": {"enabled": true},
            "link": {
                "listen": {"scheme": "cloud"},
                "cloud": {"consent": {"gemini": true}, "gemini": {"project": "ptt-test"}}
            }
        }),
        cloud_connector: Some(maker),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配云腿");

    assert_eq!(leg.link_state().scheme, Scheme::Cloud);
    assert_eq!(
        leg.link_state().phase,
        LinkPhase::Stopped,
        "运行总闸关闭时云端相位初始即 stopped（spec/state-machine/05）"
    );
    assert!(!leg.active() && !leg.suspended());
    assert_eq!(
        connects.load(Ordering::SeqCst),
        0,
        "run.enabled=false 不得先建连再丢弃"
    );
}

/// P1-A：`listen.voice` 开 → 出声；播放期间登记回声门控，云腿采音被置零（真实 compose，不 mock 端口）。
///
/// 能变红的点：
/// - 回退「voice 关闭仍出声」的正例反置：本用例 voice=true 必出声，`samples == 0` 即红。
/// - 去掉 `voice_loop` 的 `begin_listen_playback`：`is_listen_playing` 恒 false → 红。
/// - 去掉 `feed_cloud` 的 `gate_samples`：播放期间采音不被置零 → `muted_counts().1` 不涨 → 红。
#[tokio::test]
async fn e2e_wiring_cloud_voice_respects_listen_voice_and_echo_gate() {
    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": true, "voice": true},
            "link": {
                "listen": {"scheme": "cloud"},
                "cloud": {"fallback_local": true, "consent": {"gemini": true}, "gemini": {"project": "ptt-test"}}
            }
        }),
        cloud_connector: Some(cloud_maker(long_voice_script())),
        ..Opts::default()
    })
    .await;
    // 采集不能排除本进程声音 = 自环风险：云译音播放期间系统声音路径必须进门控。须在采集启动前设置。
    r.mock.capture.set_exclude_supported(false);
    let leg = r.root.cloud.current().expect("应装配云腿");
    let gate = Arc::clone(&r.root.state.services().echo_gate);

    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    assert!(wait_until(5, || leg.active()).await, "cloud 应接管采音");

    // voice=true：译音写入耳机（正例）。
    assert!(
        wait_until(8, || r.hp_writer.samples.load(Ordering::SeqCst) > 0).await,
        "listen.voice=true 时云译音应写入耳机 sink"
    );
    // 播放期间已登记旁听播放门控（与本地听译文同一套 EchoGate）。
    assert!(
        wait_until(3, || gate.is_listen_playing()).await,
        "云译音播放期间应登记 EchoGate 的 listen_playback"
    );

    // 播放期间推会议音频（真实 compose 路径）：系统声音路径的样本被门控置零。
    let muted_before = gate.muted_counts().1;
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        wait_until(3, || gate.muted_counts().1 > muted_before).await,
        "云译音播放期间采音应被回声门控置零"
    );
}

/// 票 11（2026-11-29 裁定）：一键全停后云腿连接保留，但全停期间到达的云端字幕一律不上屏（在途句作废）；
/// 用户恢复后新句照常——不是把整条云腿 stop 掉。
#[tokio::test]
async fn e2e_wiring_cloud_panic_stop_drops_cloud_subtitles_until_resume() {
    let feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": true, "voice": true},
            "link": {
                "listen": {"scheme": "cloud"},
                "cloud": {"fallback_local": true, "consent": {"gemini": true}, "gemini": {"project": "ptt-test"}}
            }
        }),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&feed))),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配云腿");

    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || leg.active()).await, "cloud 应接管采音");

    // 一句带 3s 译音 → 播放中。
    feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "First"}}}),
    ));
    feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "第一"}}}),
    ));
    feed.push(audio_step(&vec![1_000_i16; 72_000]));
    feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    assert!(
        wait_until(8, || r.hp_writer.samples.load(Ordering::SeqCst) > 0).await,
        "全停前译音应先出声"
    );

    r.root.state.panic_stop();
    assert!(
        wait_until(5, || r.has(|o| matches!(
            o,
            Outbound::OutputLock(e) if e.data.locked
        )))
        .await,
        "发言 actor 应宣告输出锁定"
    );
    // 给播放线程 20ms 节拍看到 `voice_muted`：之后样本数不得再涨（已缓冲的部分被清掉）。
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let after = r.hp_writer.samples.load(Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(
        r.hp_writer.samples.load(Ordering::SeqCst),
        after,
        "一键全停后译音不得继续写入耳机"
    );

    // 全停期间：云端随后到达的定稿不得上屏（2026-11-29 裁定：在途句作废、不再出字幕）。
    feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Second"}}}),
    ));
    feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "第二"}}}),
    ));
    feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert!(
        !r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Listen && e.data.raw == "Second"
        )),
        "全停期间云端字幕不得上屏"
    );
    assert_eq!(
        leg.link_state().phase,
        LinkPhase::Live,
        "一键全停不得关云端会话"
    );
    assert!(leg.active(), "一键全停不得把采音交还本地");

    // 用户恢复（⌃⌥X 再按）：解锁后新句照常出字幕，云腿仍连着。
    let (resumed, _) = r.root.state.panic_resume();
    assert!(resumed.resumed, "全停后应能恢复");
    assert!(
        wait_until(5, || r
            .has(|o| matches!(o, Outbound::OutputLock(e) if !e.data.locked)))
        .await,
        "恢复后应宣告解锁"
    );
    feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Third"}}}),
    ));
    feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "第三"}}}),
    ));
    feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Listen
                    && e.data.scheme.as_deref() == Some("cloud")
                    && e.data.raw == "Third"
        ))
        .await,
        "恢复后云端字幕应继续"
    );
    assert_eq!(leg.link_state().phase, LinkPhase::Live);
}

/// 票 11（NEW-B4）：发言运行时缺席（`SpeakRuntime::start` 失败，C-03 形态）时，全停必须当场解除
/// 旁听锁定：云译音与云端字幕都要恢复，不需要重启应用。
#[tokio::test]
async fn e2e_wiring_cloud_panic_stop_without_speak_runtime_resumes_listen_voice() {
    let feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": true, "voice": true},
            "link": {
                "listen": {"scheme": "cloud"},
                "cloud": {"fallback_local": true, "consent": {"gemini": true}, "gemini": {"project": "ptt-test"}}
            },
            // 确认键不可解析 → `SpeakRuntime::start` 失败 → 发言运行时缺席（生产同形态：热键配置非法）。
            "hotkeys": {"confirm_send": "NotACombo"}
        }),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&feed))),
        ..Opts::default()
    })
    .await;
    assert!(
        r.root.speak.is_none() && r.root.state.services().speak.get().is_none(),
        "本用例需要发言运行时缺席"
    );
    let leg = r.root.cloud.current().expect("应装配云腿");

    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || leg.active()).await, "cloud 应接管采音");
    feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "First"}}}),
    ));
    feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "第一"}}}),
    ));
    feed.push(audio_step(&vec![1_000_i16; 24_000])); // 1s：等它放完再全停，避免把上一句的尾音算进恢复证据
    feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    assert!(
        wait_until(8, || r.hp_writer.samples.load(Ordering::SeqCst) > 0).await,
        "全停前云译音应先出声"
    );
    tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;
    // 没有发言运行时 = 没有 PTT 可解锁：全停后必须自己解锁（gate_closed / voice_muted 清掉）。
    r.root.state.panic_stop();
    // 让播放线程看到 `voice_muted` 并清掉缓冲，再取“全停后”基线。
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let before = r.hp_writer.samples.load(Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    // issue #34：不比较某个墙钟时刻的精确样本数（在飞的一块可能因调度晚到），只要求全停后的
    // 尾音泄漏不超过 150 ms 的音频时长——真的没停会随等待时间线性增长并超限。
    let after = r.hp_writer.samples.load(Ordering::SeqCst);
    assert!(
        after <= before + CollectWriter::TAIL_LEAK_SAMPLES,
        "全停后云译音应停写（150 ms 内）：基线 {before}，当前 {after}，多写 {} ms",
        (after.saturating_sub(before)) / 24
    );
    feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Second"}}}),
    ));
    feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "第二"}}}),
    ));
    feed.push(audio_step(&vec![1_000_i16; 24_000]));
    feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    assert!(
        wait_until(8, || r.hp_writer.samples.load(Ordering::SeqCst)
            > before + 8_000)
        .await,
        "无发言运行时的全停应立即解除旁听静音（云译音恢复）"
    );
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Listen
                    && e.data.scheme.as_deref() == Some("cloud")
                    && e.data.raw == "Second"
        ))
        .await,
        "无发言运行时的全停恢复后云端字幕应继续"
    );
}

/// P2-D 本地方案侧：`scheme=local` 时云腿根本不装配，传输层一帧音频都收不到。
#[tokio::test]
async fn e2e_wiring_local_scheme_sends_no_cloud_audio() {
    let probe = Arc::new(AudioProbe::default());
    let r = rig_listening(Opts {
        cloud_connector: Some(cloud_maker_probed(success_script(), Arc::clone(&probe))),
        ..Opts::default()
    })
    .await;
    assert!(r.root.cloud.current().is_none(), "本地方案不得装配云腿");

    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    // 输出侧：本地字幕照常
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.chain == ChainTag::Listen
        ))
        .await,
        "本地方案应产出本地字幕"
    );
    // 输入侧：零云音频帧（成对断言，P-75 口径）
    assert_eq!(
        probe.frames.load(Ordering::SeqCst),
        0,
        "本地方案不得向云端发送音频"
    );
    assert_eq!(probe.bytes.load(Ordering::SeqCst), 0);
}

// ── 15b：发言方向云端 + 虚拟麦路由 ────────────────────────────────────────────

/// 发言=云端、旁听=本地：旁听云腿不装配，发言云腿独立反向会话。
fn cloud_speak_patch() -> serde_json::Value {
    json!({
        "listen": {"enabled": false},
        "speak": {"mode": "hold", "passthrough": "auto", "confirm": false, "cue_sound": false},
        "link": {
            "listen": {"scheme": "local"},
            "speak": {"scheme": "cloud"},
            "cloud": {
                "fallback_local": true,
                "consent": {"gemini": true},
                "gemini": {"project": "ptt-test"}
            }
        }
    })
}

/// 两个方向都走云端（独立性用例）。
fn cloud_both_patch() -> serde_json::Value {
    json!({
        "listen": {"enabled": true},
        "speak": {"mode": "hold", "passthrough": "auto", "confirm": false, "cue_sound": false},
        "link": {
            "listen": {"scheme": "cloud"},
            "speak": {"scheme": "cloud"},
            "cloud": {
                "fallback_local": true,
                "consent": {"gemini": true},
                "gemini": {"project": "ptt-test"}
            }
        }
    })
}

/// 云端发言的按住：不产生本地 `Capturing` 状态（本地 TTS/ASR 已让位），只断言麦克风开合。
async fn hold_cloud(r: &Rig, levels: &[f32]) {
    assert!(r.mock.hotkey.press(HK_HOLD, 0), "⌃⌥Return 必须已注册");
    assert!(
        wait_until(5, || r.mock.mic.is_active()).await,
        "云端发言按下后应打开麦克风"
    );
    for level in levels {
        assert!(
            r.mock.mic.push_samples(vec![*level; 1_600]),
            "采集开着才有帧"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    // 直通默认开时麦克风本就常开，不能再用“麦关闭”判断云端采集结束；各用例按自己的可观测点断言。
}

#[tokio::test]
async fn e2e_wiring_speak_cloud_mic_to_cloud_and_voice_to_vmic() {
    let probe = Arc::new(AudioProbe::default());
    let r = rig(Opts {
        patch: cloud_speak_patch(),
        cloud_connector: Some(cloud_maker_probed(success_script(), Arc::clone(&probe))),
        ..Opts::default()
    })
    .await;
    let leg = r
        .root
        .cloud_speak
        .current()
        .expect("link.speak.scheme=cloud 应装配发言云腿");
    assert!(
        r.root.cloud.current().is_none(),
        "旁听=local 时不得装配旁听云腿（两方向独立）"
    );

    r.root.state.session_start().unwrap();

    // 入口环：link.speak.scheme=cloud + 告知 → 独立云腿 live（IPC 方向必须是 speak）。
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "speak" && e.data.scheme == "cloud" && e.data.phase == "live"
        ))
        .await,
        "发言方向云端应发 direction=speak / cloud / live 的 link_state"
    );
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Live).await,
        "发言云腿应进入 live"
    );

    // 输入侧（P-75）：真实 compose 的发言 actor 把麦克风 16k 帧送进传输层；本地方案不跑。
    hold_cloud(&r, &[0.3; 6]).await;
    assert!(
        wait_until(5, || probe.frames.load(Ordering::SeqCst) > 0).await,
        "云端发言应把麦克风音频送进传输层（输入侧）"
    );
    assert!(
        probe.bytes.load(Ordering::SeqCst) >= 3_200,
        "至少应有一帧 100ms/16k 音频（3200 字节），实际 {}",
        probe.bytes.load(Ordering::SeqCst)
    );
    // 本地状态机不得介入：没有发言链路 Capturing（否则会走本地 ASR/TTS）。
    assert!(
        r.events().iter().all(|o| !matches!(
            o,
            Outbound::State(e)
                if e.chain == ChainTag::Speak && e.data.state == PhaseDto::Capturing
        )),
        "云端发言不得触发本地录音相位（本地 TTS/ASR 必须让位）"
    );

    // 输出侧：云端双轨字幕走 speak 链、scheme=cloud。
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Speak
                    && e.data.scheme.as_deref() == Some("cloud")
                    && e.data.raw == "Hello"
                    && e.data.translated.as_deref() == Some("你好")
        ))
        .await,
        "发言方向云端定稿应走 speak 链 + scheme=cloud"
    );

    // 输出侧（P-75）：译音进**同一个**虚拟麦 sink，不进耳机。
    assert!(
        wait_until(5, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "云端发言译音应写入虚拟麦 sink"
    );
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        r.hp_writer.samples.load(Ordering::SeqCst),
        0,
        "云端发言译音绝不能进耳机 sink"
    );

    // 记录环：定稿按句落库，链路为 speak（不冒充旁听）。
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::Relaxed);
    assert_ne!(sid, 0, "记录中应有当前会话");
    let sid = i64::try_from(sid).unwrap();
    assert!(
        wait_until(5, || {
            r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid)
                .iter()
                .any(|u| {
                    u.raw == "Hello"
                        && u.chain == ptt_store::ChainKind::Speak
                        && u.scheme == UtteranceScheme::Cloud
                })
        })
        .await,
        "发言云腿定稿应按 ChainKind::Speak + scheme=cloud 落库"
    );
}

/// 独立性：两条云腿各自会话；停一条不影响另一条的输入与输出。
#[tokio::test]
async fn e2e_wiring_speak_and_listen_cloud_sessions_are_independent() {
    let listen_feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let speak_feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let listen_probe = Arc::new(AudioProbe::default());
    let speak_probe = Arc::new(AudioProbe::default());
    let r = rig(Opts {
        patch: cloud_both_patch(),
        cloud_connector: Some(dir_cloud_maker(
            (Arc::clone(&listen_feed), Arc::clone(&listen_probe)),
            (Arc::clone(&speak_feed), Arc::clone(&speak_probe)),
        )),
        ..Opts::default()
    })
    .await;
    let listen = r.root.cloud.current().expect("应装配旁听云腿");
    let speak = r.root.cloud_speak.current().expect("应装配发言云腿");

    r.root.state.session_start().unwrap();
    assert!(
        wait_until(8, || listen.link_state().phase == LinkPhase::Live
            && speak.link_state().phase == LinkPhase::Live)
        .await,
        "两个方向的云腿应各自进入 live"
    );

    // 停旁听 → 发言仍可工作（输入音频仍上行，字幕/译音仍产出）。
    listen.stop();
    assert!(
        wait_until(5, || listen.link_state().phase == LinkPhase::Stopped).await,
        "旁听云腿应停止"
    );
    assert_eq!(
        speak.link_state().phase,
        LinkPhase::Live,
        "停旁听不得影响发言云腿"
    );
    for step in success_script().into_iter().skip(1) {
        speak_feed.push(step);
    }
    hold_cloud(&r, &[0.3; 6]).await;
    assert!(
        wait_until(5, || speak_probe.frames.load(Ordering::SeqCst) > 0).await,
        "停旁听后发言仍应把麦克风音频送进自己的传输层"
    );
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Speak
                    && e.data.scheme.as_deref() == Some("cloud")
                    && e.data.raw == "Hello"
        ))
        .await,
        "停旁听后发言仍应产出云端字幕"
    );

    // 停发言 → 重启旁听，旁听仍可工作（新连接需要自己的 setupComplete）。
    speak.stop();
    assert!(
        wait_until(5, || speak.link_state().phase == LinkPhase::Stopped).await,
        "发言云腿应停止"
    );
    listen_feed.push(line(json!({"setupComplete": {}})));
    listen.start();
    assert!(
        wait_until(8, || listen.link_state().phase == LinkPhase::Live).await,
        "重启旁听云腿应回到 live"
    );
    for step in success_script().into_iter().skip(1) {
        listen_feed.push(step);
    }
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        wait_until(5, || listen_probe.frames.load(Ordering::SeqCst) > 0).await,
        "重启旁听后系统声音仍应送进旁听传输层"
    );
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Listen
                    && e.data.scheme.as_deref() == Some("cloud")
                    && e.data.raw == "Hello"
        ))
        .await,
        "停发言后旁听仍应产出云端字幕"
    );
}

// ── 票 79：云端发言接入本地用户闸门 ──────────────────────────────────────────

/// 发言=云端 + `speak.confirm` 生效（默认 true）：译音先暂存，确认才进虚拟麦。
/// 直通关掉，`writer` 的样本就只可能来自云端译音（确认为 0 即证明一帧都没写）。
fn cloud_speak_confirm_patch() -> serde_json::Value {
    json!({
        "listen": {"enabled": false},
        "speak": {"mode": "hold", "passthrough": "off", "confirm": true, "cue_sound": false},
        "link": {
            "listen": {"scheme": "local"},
            "speak": {"scheme": "cloud"},
            "cloud": {
                "fallback_local": true,
                "consent": {"gemini": true},
                "gemini": {"project": "ptt-test"}
            }
        }
    })
}

#[tokio::test]
async fn e2e_ticket79_cloud_confirm_holds_voice_until_send() {
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(cloud_maker_probed(
            success_script(),
            Arc::new(AudioProbe::default()),
        )),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await,
        "发言云腿应进入 live"
    );

    hold_cloud(&r, &[0.3; 6]).await;
    // 确认面板出现（P1-1）：面板之前不能有任何译音进虚拟麦。
    assert!(
        wait_until(8, || r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::ConfirmRequest(e)) if e.data.raw == "Hello"
        )))
        .await,
        "云端发言定稿后应弹确认面板"
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "确认前译音一帧都不得写入虚拟麦"
    );
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::Relaxed);
    let sid = i64::try_from(sid).unwrap();
    assert!(
        !r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .iter()
            .any(|u| u.raw == "Hello"),
        "确认前不得落库"
    );

    // 用户点发送：译音放行、落库。
    let rt = r.root.speak.as_ref().expect("发言运行时");
    cmds::confirm_send(rt, None, None);
    assert!(
        wait_until(5, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "确认后译音应写入虚拟麦"
    );
    assert!(
        wait_until(5, || {
            r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid)
                .iter()
                .any(|u| {
                    u.raw == "Hello"
                        && u.chain == ptt_store::ChainKind::Speak
                        && u.scheme == UtteranceScheme::Cloud
                        && u.provider.as_deref() == Some("gemini")
                        && u.mode.as_deref() == Some("translate")
                })
        })
        .await,
        "确认发送后按 speak 落库，且 source 必须标注 scheme=cloud + provider + mode（M8）"
    );
}

#[tokio::test]
async fn e2e_ticket79_cloud_discard_keeps_vmic_silent_and_unpersisted() {
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(cloud_maker_probed(
            success_script(),
            Arc::new(AudioProbe::default()),
        )),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await
    );

    hold_cloud(&r, &[0.3; 6]).await;
    assert!(
        wait_until(8, || r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::ConfirmRequest(e)) if e.data.raw == "Hello"
        )))
        .await,
        "应先弹确认面板"
    );
    let rt = r.root.speak.as_ref().expect("发言运行时");
    cmds::confirm_discard(rt, None);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "放弃后该句不得有任何音频进虚拟麦"
    );
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::Relaxed);
    if sid != 0 {
        let sid = i64::try_from(sid).unwrap();
        assert!(
            !r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid)
                .iter()
                .any(|u| u.raw == "Hello"),
            "放弃的句子不得落库"
        );
    }
}

#[tokio::test]
async fn e2e_ticket79_cloud_hold_pauses_passthrough_past_key_guard() {
    // P1-2：直通默认开；云端按住期间原声必须让路，且在 `KEY_GUARD_MS` 过期后仍保持。
    let r = rig(Opts {
        patch: cloud_speak_patch(),
        cloud_connector: Some(cloud_maker_probed(
            success_script(),
            Arc::new(AudioProbe::default()),
        )),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(8, || r.root.passthrough.passing()).await,
        "未按键时直通应生效（auto + 会话中）"
    );
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        wait_until(5, || r.mock.mic.is_active()).await,
        "云端发言按下后应开麦"
    );
    assert!(
        wait_until(2, || !r.root.passthrough.passing()).await,
        "云端按住一开始就必须暂停原声直通"
    );
    // 破坏性自检：去掉 PassController 的 cloud_busy 判定 / actor 的 set_capture(true)，
    // 1s 后按键守卫过期，这里会变红（原声与云端译音混写）。
    tokio::time::sleep(std::time::Duration::from_millis(1_300)).await;
    assert!(
        !r.root.passthrough.passing(),
        "按键守卫过期后，云端发言仍须保持直通暂停"
    );
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    assert!(
        wait_until(5, || r.root.passthrough.passing()).await,
        "本句结束后直通恢复"
    );
}

#[tokio::test]
async fn e2e_ticket79_cloud_mute_and_panic_stop_upload() {
    let probe = Arc::new(AudioProbe::default());
    let r = rig(Opts {
        patch: cloud_speak_patch(),
        cloud_connector: Some(cloud_maker_probed(success_script(), Arc::clone(&probe))),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await
    );
    let rt = r.root.speak.as_ref().expect("发言运行时");

    // 静音：正在采集的云端会话立即停上行。
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    cmds::speak_mute(rt, true);
    assert!(
        wait_until(2, || !r.mock.mic.is_active()).await,
        "静音应立即停止云端上行并关麦"
    );
    let bytes = probe.bytes.load(Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(
        probe.bytes.load(Ordering::SeqCst),
        bytes,
        "静音后不得继续上传音频"
    );
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    cmds::speak_mute(rt, false);

    // 全停：停上行、锁定输出；之后不得自动恢复上传，只有再按发言键才重新采集。
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    r.root.state.panic_stop();
    assert!(
        wait_until(2, || !r.mock.mic.is_active()).await,
        "全停应立即停止云端上行"
    );
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!r.mock.mic.is_active(), "全停后不得自动恢复上传");
    // 输出锁定期间再按发言键也不得采集。
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!r.mock.mic.is_active(), "全停锁定期间按发言键不得开始上传");
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
}

#[tokio::test]
async fn e2e_ticket79_cloud_voice_respects_rehearsal_gate() {
    let r = rig(Opts {
        patch: cloud_speak_patch(),
        cloud_connector: Some(cloud_maker_probed(
            success_script(),
            Arc::new(AudioProbe::default()),
        )),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await
    );
    r.root
        .state
        .services()
        .rehearsal
        .store(true, Ordering::SeqCst);
    // 等直通让路后的基线：试讲中虚拟麦只可能被云端译音写（这里断言它不写）。
    assert!(
        wait_until(5, || !r.root.passthrough.passing()).await,
        "试讲中直通应暂停"
    );
    let before = r.writer.samples.load(Ordering::SeqCst);

    hold_cloud(&r, &[0.3; 6]).await;
    assert!(
        wait_until(8, || r.events().iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Speak && e.data.raw == "Hello"
        )))
        .await,
        "试讲中也应有云端字幕"
    );
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        before,
        "试讲中云端译音不得写入虚拟麦"
    );
    assert!(
        r.hp_writer.samples.load(Ordering::SeqCst) > 0,
        "试讲中云端译音应只进自己耳机"
    );
}

/// M8（真实 `compose()`）：
/// 1) 云端确认句在 `CloudFinal` 到来后即使发言云腿因 `fallback_local` 降级切回本地，
///    用户点发送时落库 `utterances.source` 仍必须如实记录为 `scheme=cloud` + `provider=gemini` + `mode=translate`；
/// 2) 紧接着同一会话内说一句本地发言（本地 `utt_id=1` 与云端 `utt_id=1` 同号），两条都必须各自落库、不得因 `(sid, utt_id)` 撞键丢失。
#[tokio::test]
async fn m8_cloud_confirm_persists_cloud_source_after_fallback_and_separates_local_utt_id() {
    let feed = Arc::new(LiveFeed::new(success_script()));
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&feed))),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    let speak_leg = r.root.cloud_speak.current().expect("应装配发言云腿");
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || speak_leg.link_state().phase == LinkPhase::Live).await,
        "发言云腿应先进入 live"
    );

    // 第 1 句（云端 `utt_id=1`）：定稿进入确认面板。
    hold_cloud(&r, &[0.3; 6]).await;
    assert!(
        wait_until(8, || r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::ConfirmRequest(e)) if e.data.raw == "Hello"
        )))
        .await,
        "云端发言定稿应弹确认面板"
    );

    // 确认前故意让发言云腿降级并回退到本地（`link_state()` 变成 `local/degraded`）。
    feed.push(Step::Fail(LinkFailure::Auth(AuthReason::Rejected)));
    assert!(
        wait_until(5, || speak_leg.link_state().scheme == Scheme::Local).await,
        "发言云腿应回退到 local"
    );

    // 此时才点确认发送：落库必须保留 `CloudFinal` 快照的 `scheme=cloud + gemini + translate`。
    let rt = r.root.speak.as_ref().expect("发言运行时");
    cmds::confirm_send(rt, None, None);
    let sid = i64::try_from(
        r.root
            .state
            .services()
            .session_marker
            .load(Ordering::Relaxed),
    )
    .unwrap();
    assert!(
        wait_until(5, || {
            r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid)
                .iter()
                .any(|u| {
                    u.raw == "Hello"
                        && u.chain == ptt_store::ChainKind::Speak
                        && u.scheme == UtteranceScheme::Cloud
                        && u.provider.as_deref() == Some("gemini")
                        && u.mode.as_deref() == Some("translate")
                })
        })
        .await,
        "fallback_local 后确认发送的云端句仍应落库为 scheme=cloud"
    );

    // 第 2 句（本地 `utt_id=1`，与云端 `utt_id=1` 同号）：确认发送后也必须落库，不得撞键被吞。
    r.hold_and_speak(600).await;
    assert!(
        wait_until(8, || r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::ConfirmRequest(e)) if e.data.raw != "Hello"
        )))
        .await,
        "回落本地后的发言句应弹出确认面板"
    );
    cmds::confirm_send(rt, None, None);
    assert!(
        wait_until(5, || {
            let rows = r
                .root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid);
            rows.iter()
                .any(|u| u.raw == "Hello" && u.scheme == UtteranceScheme::Cloud)
                && rows
                    .iter()
                    .any(|u| u.raw != "Hello" && u.scheme == UtteranceScheme::Local)
        })
        .await,
        "同会话同 utt_id 的云端句与本地句必须各自独立落库"
    );
}

/// M10-A（真实 `compose()`）：云端发言腿挂起（待首次告知 / `fallback_local=false` 降级）时，
/// 按热键必须发 `hotkey_busy{reason: cloud_consent | cloud_degraded}`，绝不开麦也不滑进本地 TTS。
#[tokio::test]
async fn e2e_m10a_suspended_cloud_speak_blocks_capture_and_never_falls_back_local() {
    // 1) 待首次告知（consent=false）→ `cloud_consent`
    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": false},
            "speak": {"mode": "hold", "passthrough": "off", "confirm": true, "cue_sound": false},
            "link": {
                "listen": {"scheme": "local"},
                "speak": {"scheme": "cloud"},
                "cloud": {
                    "fallback_local": true,
                    "consent": {"gemini": false},
                    "gemini": {"project": "ptt-test"}
                }
            }
        }),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    let speak_leg = r.root.cloud_speak.current().expect("应装配发言云腿");
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || speak_leg.suspended()).await,
        "未告知时发言云腿应处于挂起态"
    );

    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::HotkeyBusy(e)) if e.data.reason == "cloud_consent"
        ))
        .await,
        "未告知挂起按发言键应提示 cloud_consent"
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!r.mock.mic.is_active(), "云端挂起期间绝不得打开麦克风");
    assert_eq!(r.writer.samples.load(Ordering::SeqCst), 0);
    assert!(r.mock.hotkey.release(HK_HOLD, 0));

    // 2) `fallback_local=false` 降级挂起 → `cloud_degraded`
    struct FailConnector;
    impl Connector for FailConnector {
        fn connect(
            &mut self,
            _now_ms: u64,
        ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
            Box::pin(async { Err(LinkFailure::Auth(AuthReason::Missing)) })
        }
    }
    let maker: ConnectorMaker = Arc::new(|_dir| Box::new(FailConnector) as Box<dyn Connector>);
    let r2 = rig(Opts {
        patch: json!({
            "listen": {"enabled": false},
            "speak": {"mode": "hold", "passthrough": "off", "confirm": true, "cue_sound": false},
            "link": {
                "listen": {"scheme": "local"},
                "speak": {"scheme": "cloud"},
                "cloud": {
                    "fallback_local": false,
                    "consent": {"gemini": true},
                    "gemini": {"project": "ptt-test"}
                }
            }
        }),
        cloud_connector: Some(maker),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    let speak_leg2 = r2.root.cloud_speak.current().expect("应装配发言云腿");
    r2.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || speak_leg2.link_state().phase == LinkPhase::Degraded
            && speak_leg2.suspended())
        .await,
        "fallback_local=false 降级后发言云腿应处于挂起态"
    );

    assert!(r2.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        r2.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::HotkeyBusy(e)) if e.data.reason == "cloud_degraded"
        ))
        .await,
        "无回退降级挂起按发言键应提示 cloud_degraded"
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!r2.mock.mic.is_active(), "降级挂起期间绝不得打开麦克风");
    assert_eq!(r2.writer.samples.load(Ordering::SeqCst), 0);
    assert!(r2.mock.hotkey.release(HK_HOLD, 0));
}

// ── 双方案复盘批 B：M6（both 房间腿互斥）与 M7（云端无本地模型延迟加载 + run.enabled 总闸）──

struct SwitchVad {
    present: Arc<std::sync::atomic::AtomicBool>,
}

impl ptt_app::listen::ports::VadFactory for SwitchVad {
    fn create(&self) -> Result<Box<dyn ptt_audio::VadEngine + Send>, ptt_audio::VadError> {
        if self.present.load(Ordering::SeqCst) {
            ptt_app::listen::fakes::EnergyVadFactory.create()
        } else {
            Err(ptt_audio::VadError::Engine("missing vad model".into()))
        }
    }
}

fn cloud_both_source_patch(uid: Option<&str>, fallback: bool, consent: bool) -> serde_json::Value {
    let listen_link = match uid {
        Some(uid) => json!({"scheme": "cloud", "source": "both", "room_mic": uid}),
        None => json!({"scheme": "cloud", "source": "both"}),
    };
    json!({
        "listen": {"enabled": true},
        "link": {
            "listen": listen_link,
            "cloud": {
                "fallback_local": fallback,
                "consent": {"gemini": consent},
                "gemini": {"project": "ptt-test"}
            }
        }
    })
}

#[tokio::test]
async fn e2e_wiring_m6_both_with_cloud_blocks_room_leg_and_local_output() {
    let probe = Arc::new(AudioProbe::default());
    let feed = Arc::new(LiveFeed::new(vec![
        line(json!({"setupComplete": {}})),
        line(json!({"serverContent": {"inputTranscription": {"text": "CloudLine"}}})),
        line(json!({"serverContent": {"outputTranscription": {"text": "云句"}}})),
        line(json!({"serverContent": {"turnComplete": true}})),
        Step::Pending,
    ]));
    let maker: ConnectorMaker = {
        let (feed, probe) = (Arc::clone(&feed), Arc::clone(&probe));
        Arc::new(move |_dir| {
            Box::new(DirProbeConnector {
                feed: Arc::clone(&feed),
                audio: Arc::clone(&probe),
            }) as Box<dyn Connector>
        })
    };
    let r = rig(Opts {
        patch: cloud_both_source_patch(Some("uid-room"), true, true),
        cloud_connector: Some(maker),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配旁听云腿");
    r.root.state.session_start().unwrap();

    assert!(
        wait_until(5, || r.mock.capture.is_active()
            && leg.link_state().phase == LinkPhase::Live)
        .await,
        "both + cloud 应正常打开系统采集并进 live"
    );
    assert!(leg.active(), "cloud live 期间应由云端接管");
    assert_eq!(
        r.mock.room_mic.start_count(),
        0,
        "cloud 接管期间不得启动 both 房间麦"
    );
    assert!(!r.mock.room_mic.is_active());

    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        wait_until(5, || probe.frames.load(Ordering::SeqCst) > 0).await,
        "系统声音应送上云端"
    );
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Listen
                    && e.data.scheme.as_deref() == Some("cloud")
                    && e.data.raw == "CloudLine"
        ))
        .await,
        "cloud 字幕应正常产出"
    );
    let finals = r.listen_finals();
    assert!(
        finals.iter().all(|f| f.scheme.as_deref() == Some("cloud")),
        "both + cloud 期间不得产出本地字幕: {finals:?}"
    );
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::Relaxed);
    let sid = i64::try_from(sid).unwrap();
    let rows = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid);
    assert!(
        rows.iter().all(|u| u.scheme == UtteranceScheme::Cloud),
        "both + cloud 期间不得落库本地句: {rows:?}"
    );

    // 未选房间麦的 both + cloud：同样不得弹 E_LISTEN_ROOM_UNSET。
    let r_unset = rig(Opts {
        patch: cloud_both_source_patch(None, true, true),
        cloud_connector: Some(cloud_maker(success_script())),
        ..Opts::default()
    })
    .await;
    r_unset.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r_unset.mock.capture.is_active()).await,
        "both(无 room_mic) + cloud 应正常打开采集"
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !r_unset.events().iter().any(|o| matches!(
            o,
            Outbound::Error(e) if e.data.code == "E_LISTEN_ROOM_UNSET"
        )),
        "cloud 接管期间 both 未选房间麦不得报 E_LISTEN_ROOM_UNSET"
    );
}

#[tokio::test]
async fn e2e_wiring_m6_both_with_cloud_suspended_blocks_room_leg_and_local() {
    struct FailConnector;
    impl Connector for FailConnector {
        fn connect(
            &mut self,
            _now_ms: u64,
        ) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
            Box::pin(async { Err(LinkFailure::Auth(AuthReason::Missing)) })
        }
    }
    let maker: ConnectorMaker = Arc::new(|_dir| Box::new(FailConnector) as Box<dyn Connector>);
    let r = rig(Opts {
        patch: cloud_both_source_patch(Some("uid-room"), false, true),
        cloud_connector: Some(maker),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配旁听云腿");
    r.root.state.session_start().unwrap();

    assert!(
        wait_until(5, || leg.suspended()).await,
        "fallback_local=false 降级后应处于 suspended"
    );
    assert_eq!(
        r.mock.room_mic.start_count(),
        0,
        "云端挂起期间不得启动 both 房间麦"
    );
    assert!(!r.mock.room_mic.is_active());

    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(
        r.listen_finals().is_empty(),
        "云端挂起期间不得产出本地字幕: {:?}",
        r.listen_finals()
    );
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::Relaxed);
    let sid = i64::try_from(sid).unwrap();
    let rows = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid);
    assert!(rows.is_empty(), "云端挂起期间不得落库任何本地句: {rows:?}");
}

#[tokio::test]
async fn e2e_wiring_m7_cloud_starts_without_local_models_and_checks_on_fallback() {
    let asr_present = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let vad_present = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let probe = Arc::new(AudioProbe::default());
    let feed = Arc::new(LiveFeed::new(vec![
        line(json!({"setupComplete": {}})),
        line(json!({"serverContent": {"inputTranscription": {"text": "CloudReady"}}})),
        line(json!({"serverContent": {"outputTranscription": {"text": "云就绪"}}})),
        line(json!({"serverContent": {"turnComplete": true}})),
    ]));
    let maker: ConnectorMaker = {
        let (feed, probe) = (Arc::clone(&feed), Arc::clone(&probe));
        Arc::new(move |_dir| {
            Box::new(DirProbeConnector {
                feed: Arc::clone(&feed),
                audio: Arc::clone(&probe),
            }) as Box<dyn Connector>
        })
    };

    let r = rig(Opts {
        patch: cloud_patch(true),
        asr: Some(Arc::new(SwitchAsr {
            present: Arc::clone(&asr_present),
        })),
        vad: Some(Arc::new(SwitchVad {
            present: Arc::clone(&vad_present),
        })),
        cloud_connector: Some(maker),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配旁听云腿");
    let from = r.events().len();
    r.root.state.session_start().unwrap();

    // 1) 无本地 ASR/VAD 模型：云端启动必须成功，采集打开、云相位到 Live、无 ModelMissing 错误。
    assert!(
        wait_until(5, || r.mock.capture.is_active()
            && leg.link_state().phase == LinkPhase::Live)
        .await,
        "无本地模型时云端旁听应顺利启动到 Live"
    );
    assert!(leg.active(), "Live 相位应由云端接管");
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        wait_until(5, || probe.frames.load(Ordering::SeqCst) > 0).await,
        "无本地模型时音频应正常送往云端"
    );
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Listen
                    && e.data.scheme.as_deref() == Some("cloud")
                    && e.data.raw == "CloudReady"
        ))
        .await,
        "无本地模型时云端字幕应正常产出"
    );
    assert!(
        r.errors_since(from).is_empty(),
        "云端接管期间不得因缺少本地模型报错: {:?}",
        r.errors_since(from)
    );

    // 2) 降级回本地（fallback_local=true）且本地仍缺模型：在回落时刻按 ModelMissing 报错并停采集。
    let before_fallback = r.events().len();
    feed.push(Step::Fail(LinkFailure::Auth(AuthReason::Missing)));
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::Degraded(e))
                if e.data.direction == "listen" && e.data.from == "cloud" && e.data.to == "local"
        ))
        .await,
        "应先收到 degraded(cloud→local)"
    );
    assert!(
        wait_until(5, || r.errors_since(before_fallback).iter().any(|e| {
            e.code == "E_MODEL_MISSING" && e.detail.as_deref() != Some("tts_model_missing")
        }))
        .await,
        "回本地且缺模型时必须按 E_MODEL_MISSING 报错导流: {:?}",
        r.errors_since(before_fallback)
    );
    assert!(
        wait_until(5, || !r.mock.capture.is_active()).await,
        "ModelMissing 报错后应停止采集"
    );

    // 3) 正例：本地模型齐备时，降级回本地能延迟加载并正常产出本地字幕。
    asr_present.store(true, Ordering::SeqCst);
    vad_present.store(true, Ordering::SeqCst);
    let feed_ok = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let r_ok = rig(Opts {
        patch: cloud_patch(true),
        asr: Some(Arc::new(SwitchAsr {
            present: Arc::clone(&asr_present),
        })),
        vad: Some(Arc::new(SwitchVad {
            present: Arc::clone(&vad_present),
        })),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&feed_ok))),
        ..Opts::default()
    })
    .await;
    let leg_ok = r_ok.root.cloud.current().expect("应装配旁听云腿");
    r_ok.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r_ok.mock.capture.is_active()
            && leg_ok.link_state().phase == LinkPhase::Live)
        .await
    );
    feed_ok.push(Step::Fail(LinkFailure::Auth(AuthReason::Missing)));
    assert!(
        r_ok.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::Degraded(e))
                if e.data.direction == "listen" && e.data.to == "local"
        ))
        .await
    );
    assert!(wait_until(5, || !leg_ok.active()).await);
    r_ok.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        wait_until(8, || {
            r_ok.listen_finals()
                .iter()
                .any(|f| f.scheme.is_none() || f.scheme.as_deref() == Some("local"))
        })
        .await,
        "模型齐备时回落本地应按需装载并正常出本地字幕: {:?}",
        r_ok.listen_finals()
    );
}

#[tokio::test]
async fn e2e_wiring_m7_run_enabled_false_blocks_cloud_and_local() {
    let asr_present = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let vad_present = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let probe = Arc::new(AudioProbe::default());
    let mut patch = cloud_patch(true);
    patch["run"] = json!({"enabled": false});
    let r = rig(Opts {
        patch,
        asr: Some(Arc::new(SwitchAsr {
            present: Arc::clone(&asr_present),
        })),
        vad: Some(Arc::new(SwitchVad {
            present: Arc::clone(&vad_present),
        })),
        cloud_connector: Some(cloud_maker_probed(success_script(), Arc::clone(&probe))),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配旁听云腿");
    let from = r.events().len();
    r.root.state.session_start().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    assert!(
        !r.mock.capture.is_active(),
        "run.enabled=false 不得启动采集"
    );
    assert_eq!(
        probe.frames.load(Ordering::SeqCst),
        0,
        "run.enabled=false 不得上行云端"
    );
    assert!(!leg.active(), "run.enabled=false 时云端不得接管");
    assert!(!leg.suspended(), "run.enabled=false 时不得误置挂起");
    assert!(
        r.errors_since(from).is_empty(),
        "run.enabled=false 时不得触发本地或云端错误: {:?}",
        r.errors_since(from)
    );

    // 运行中把 run.enabled 从 true 关成 false：云腿与采集同时停，且不误触发回落本地加载模型。
    let feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let r_run = rig(Opts {
        patch: cloud_patch(true),
        asr: Some(Arc::new(SwitchAsr {
            present: Arc::clone(&asr_present),
        })),
        vad: Some(Arc::new(SwitchVad {
            present: Arc::clone(&vad_present),
        })),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&feed))),
        ..Opts::default()
    })
    .await;
    let leg_run = r_run.root.cloud.current().expect("应装配旁听云腿");
    let from_run = r_run.events().len();
    r_run.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r_run.mock.capture.is_active()
            && leg_run.link_state().phase == LinkPhase::Live)
        .await
    );
    r_run
        .root
        .state
        .services()
        .config
        .set_patch(&json!({"run": {"enabled": false}}))
        .unwrap();
    let applied = r_run.root.state.config_changed(vec!["run.enabled".into()]);
    r_run.emit_applied(&applied);
    assert!(
        wait_until(5, || !r_run.mock.capture.is_active()
            && leg_run.link_state().phase == LinkPhase::Stopped)
        .await,
        "关闭 run.enabled 后采集应停止、云端应进 Stopped"
    );
    assert!(!leg_run.active());
    assert!(!leg_run.suspended());
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert!(
        r_run.errors_since(from_run).is_empty(),
        "关闭 run.enabled 不得触发回落加载 ModelMissing: {:?}",
        r_run.errors_since(from_run)
    );
}

// ── 组合矩阵：确认态 × 杀手闸门 ─────────────
//
// 契约出处：`spec/state-machine/05-link-phases.md`「云端发言与本地用户闸门」第 3 条
// （静音/全停时云端不开始采集、已开始的立即停止上行、在途确认句按丢弃处理）与
// `spec/state-machine/01a-speak-table-confirm.md`「删除/清空」（Cancel/PanicStop/SessionEnd 清空确认）。
// 这三条此前只有「不采集/不上传」的断言，没有「暂存译音在确认态被丢弃后不得复活」的断言。

/// 云端确认态 × 全停：暂存译音不进虚拟麦、不落库；解锁后旧句的 `confirm_send` 也不得把它放出来。
#[tokio::test]
async fn e2e_wiring_cloud_confirm_discarded_by_panic() {
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(cloud_maker_probed(
            success_script(),
            Arc::new(AudioProbe::default()),
        )),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await,
        "发言云腿应进入 live"
    );
    let rt = r.root.speak.as_ref().expect("发言运行时").clone();
    let sid = i64::try_from(
        r.root
            .state
            .services()
            .session_marker
            .load(Ordering::SeqCst),
    )
    .unwrap();
    let hello_rows = || {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .into_iter()
            .filter(|u| u.raw == "Hello")
            .count()
    };

    hold_cloud(&r, &[0.3; 6]).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "云端定稿后应弹确认"
    );
    let utt = r.confirm_requests().last().unwrap().data.utt_id;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "确认前译音一帧都不得写入虚拟麦"
    );
    assert_eq!(hello_rows(), 0, "确认前不得落库");

    r.root.state.panic_stop();
    assert!(
        wait_until(5, || r.last_speak_phase() == Some(PhaseDto::Idle)).await,
        "全停后确认态应立即结束（确认行撤回）"
    );
    assert!(r.root.state.output_unlock(), "全停锁定应可显式解除");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "全停丢弃的暂存译音不得在解锁时自行出声"
    );

    // 解锁后拿旧句的确认键再发一次：已丢弃的句子不得复活。
    cmds::confirm_send(&rt, Some(utt), None);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "全停丢弃的云端译音不得被迟到的 confirm_send 放行"
    );
    assert_eq!(hello_rows(), 0, "全停丢弃的句子不得落库");
}

/// 云端确认态 × 静音：同全停（丢弃暂存、不落库），解除静音后旧确认键同样无效。
#[tokio::test]
async fn e2e_wiring_cloud_confirm_discarded_by_mute() {
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(cloud_maker_probed(
            success_script(),
            Arc::new(AudioProbe::default()),
        )),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await
    );
    let rt = r.root.speak.as_ref().expect("发言运行时").clone();
    let sid = i64::try_from(
        r.root
            .state
            .services()
            .session_marker
            .load(Ordering::SeqCst),
    )
    .unwrap();
    let hello_rows = || {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .into_iter()
            .filter(|u| u.raw == "Hello")
            .count()
    };

    hold_cloud(&r, &[0.3; 6]).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "云端定稿后应弹确认"
    );
    let utt = r.confirm_requests().last().unwrap().data.utt_id;

    cmds::speak_mute(&rt, true);
    assert!(
        wait_until(5, || r.last_speak_phase() == Some(PhaseDto::Idle)).await,
        "静音后确认态应立即结束（确认行撤回）"
    );
    cmds::speak_mute(&rt, false);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "静音丢弃的暂存译音不得在解除静音后自行出声"
    );
    cmds::confirm_send(&rt, Some(utt), None);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "静音丢弃的云端译音不得被迟到的 confirm_send 放行"
    );
    assert_eq!(hello_rows(), 0, "静音丢弃的句子不得落库");
}

/// 云端确认态 × 会话结束（常开模式）：结束记录**不打断**确认态（`SpeakPipeline::session_ended`
/// 在 `live` 时有意不下发 `Input::SessionEnd`，见「会话只管记录，不卡功能」）；
/// 用户此时点发送仍会把译音送进虚拟麦，但**没有会话就不落库**。
/// 契约漂移登记见 git 历史（P2：05-link-phases/01a 的 SessionEnd 口径）。
#[tokio::test]
async fn e2e_wiring_cloud_confirm_survives_session_end_and_sends_unrecorded() {
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(cloud_maker_probed(
            success_script(),
            Arc::new(AudioProbe::default()),
        )),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    // 生产路径：应用启动即常开旁听（`listen_boot`）——此后记录起止不启停发言链路。
    let boot = r.root.state.listen_boot();
    r.emit_applied(&boot);
    let (sid, start) = r.root.state.session_start().unwrap();
    r.emit_applied(&start);
    let sid = i64::try_from(sid).unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await
    );
    let rt = r.root.speak.as_ref().expect("发言运行时").clone();

    hold_cloud(&r, &[0.3; 6]).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "云端定稿后应弹确认"
    );
    let utt = r.confirm_requests().last().unwrap().data.utt_id;

    let end = r.root.state.session_end();
    r.emit_applied(&end);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        r.last_speak_phase(),
        Some(PhaseDto::AwaitConfirm),
        "常开模式下结束记录不得打断确认态（会话只管记录，不卡功能）"
    );
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "会话结束不会自行放行暂存译音"
    );
    // 用户仍点发送：译音照常进虚拟麦（功能不依赖会话），但没有记录就不落库。
    cmds::confirm_send(&rt, Some(utt), None);
    assert!(
        wait_until(8, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "结束记录后确认发送仍应正常出声（不卡功能）"
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let rows = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid)
        .into_iter()
        .filter(|u| u.raw == "Hello")
        .count();
    assert_eq!(rows, 0, "没有记录区间（会话已结束）就不落库");
}

/// 云端确认态 × 试讲（发送放行与试讲出口的交叉）：确认发送后译音只进自己耳机、
/// 虚拟麦一帧不写，但落库照常（试讲只改出口，不改“已发送”事实）。
#[tokio::test]
async fn e2e_wiring_cloud_confirm_send_in_rehearsal_only_reaches_headphones() {
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(cloud_maker_probed(
            success_script(),
            Arc::new(AudioProbe::default()),
        )),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await
    );
    r.root
        .state
        .services()
        .rehearsal
        .store(true, Ordering::SeqCst);
    let rt = r.root.speak.as_ref().expect("发言运行时").clone();
    let sid = i64::try_from(
        r.root
            .state
            .services()
            .session_marker
            .load(Ordering::SeqCst),
    )
    .unwrap();

    hold_cloud(&r, &[0.3; 6]).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "云端定稿后应弹确认"
    );
    cmds::confirm_send(&rt, None, None);
    assert!(
        wait_until(8, || r.hp_writer.samples.load(Ordering::SeqCst) > 0).await,
        "试讲中确认发送后译音应进自己耳机"
    );
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "试讲中确认发送也不得写虚拟麦"
    );
    assert!(
        wait_until(5, || {
            r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid)
                .iter()
                .any(|u| u.raw == "Hello" && u.scheme == UtteranceScheme::Cloud)
        })
        .await,
        "试讲只改出口，确认发送仍应按真实云端来源落库"
    );
}

/// 缺陷回归（2026-12-01 真实 ADC 探针）：Gemini 下行里译文文本会先按句末标点定稿并推进 origin，
/// 译音帧随后才到（之后原文定稿再推进一次，尾音继续到）。确认发送必须仍能按译文句放行译音；
/// 旧实现按音频到达时的 origin 打标签，`release_utt(译文 utt)` 永远匹配不到 → 确认后虚拟麦无声。
#[tokio::test]
async fn e2e_wiring_cloud_confirm_releases_voice_arriving_after_text_final() {
    let feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&feed))),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await,
        "发言云腿应进入 live"
    );

    // 按住并上行一小段：本回合的定稿须被认作“真正送出过音频”（cloud_fed）。
    assert!(r.mock.hotkey.press(HK_HOLD, 0), "⌃⌥Return 必须已注册");
    assert!(
        wait_until(5, || r.mock.mic.is_active()).await,
        "云端发言按下后应打开麦克风"
    );
    for _ in 0..6 {
        assert!(r.mock.mic.push_samples(vec![0.3; 1_600]));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // 真实顺序：译文定稿（origin 0→1）→ 译音 → 原文定稿（origin 1→2）→ 尾音继续 → 回合结束。
    let voice = vec![1_000_i16; 7_200];
    feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "你好。"}}}),
    ));
    feed.push(audio_step(&voice));
    feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Hello."}}}),
    ));
    feed.push(audio_step(&voice));
    feed.push(audio_step(&voice));
    feed.push(line(json!({"serverContent": {"generationComplete": true}})));
    feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(r.mock.hotkey.release(HK_HOLD, 0));

    // 确认面板内容就是该译文句；确认前译音一帧都不得写入虚拟麦。
    assert!(
        wait_until(8, || r
            .confirm_requests()
            .iter()
            .any(|e| e.data.translated == "你好。"))
        .await,
        "云端定稿后应弹确认面板（译文句）"
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "确认前译音不得写入虚拟麦"
    );

    let rt = r.root.speak.as_ref().expect("发言运行时");
    cmds::confirm_send(rt, None, None);
    assert!(
        wait_until(8, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "确认发送后，晚到且 origin 已推进的译音仍须写入虚拟麦"
    );
}

/// 组合矩阵 N-1319 前半（原登记见 git 历史）：云端 live 后断链 →
/// `reconnecting` 期间仍由云端方案承接（不静默跑本地），不出新字幕/不落新句；重连成功回到 `live` 后新句照常。
/// 真实 `compose()` + 可追加脚本传输（同一 feed 跨两次建连执行）。
/// 能变红的点：把 `Reconnecting` 映射到 `LEG_LOCAL`/`LEG_SUSPENDED` → 断链窗口出本地字幕或断流，红；
/// 重连成功后不恢复 `live` / 不接新句 → 恢复断言红。
#[tokio::test]
async fn e2e_wiring_cloud_reconnects_after_drop_without_local_subtitles_and_resumes() {
    let feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let r = rig(Opts {
        patch: cloud_patch(true),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&feed))),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配云腿");
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Live).await,
        "云腿应先进入 live"
    );

    // 第一句正常出定稿（建立“恢复后新句照常”的基线）。
    feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Hello"}}}),
    ));
    feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "你好"}}}),
    ));
    feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    assert!(
        wait_until(8, || r.listen_finals().iter().any(|f| f.raw == "Hello")).await,
        "live 期间应正常出云端定稿"
    );
    let finals_before = r.listen_finals().len();
    let sid = i64::try_from(
        r.root
            .state
            .services()
            .session_marker
            .load(Ordering::Relaxed),
    )
    .unwrap();
    let listen_rows = || {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .into_iter()
            .filter(|u| u.chain == ptt_store::ChainKind::Listen)
            .count()
    };

    // 主动断链：进入重连阶梯（可重试），不是降级。
    let mark = r.events().len();
    feed.push(Step::Fail(LinkFailure::Drop(DropReason::Closed)));
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Reconnecting).await,
        "断链后应进入 reconnecting：{:?}",
        leg.link_state()
    );
    assert!(
        wait_until(5, || r.events().iter().skip(mark).any(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen"
                    && e.data.scheme == "cloud"
                    && e.data.phase == "reconnecting"
        )))
        .await,
        "应发 link_state{{cloud, reconnecting}}"
    );
    assert!(
        leg.active(),
        "reconnecting 仍由云端方案承接（采音不静默换本地）"
    );

    // 断链窗口：继续送会议音频，不得跑本地识别/上屏/落库。
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert_eq!(
        r.listen_finals().len(),
        finals_before,
        "重连窗口不得产出新字幕（含本地）: {:?}",
        r.listen_finals()
    );
    assert_eq!(listen_rows(), 1, "重连窗口不得落库新句");

    // 新连接上的 setupComplete → 重连完成，回到 live。
    feed.push(line(json!({"setupComplete": {}})));
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Live).await,
        "重连完成后应回到 live：{:?}",
        leg.link_state()
    );
    let phases: Vec<String> = r
        .events()
        .iter()
        .skip(mark)
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen" && e.data.scheme == "cloud" =>
            {
                Some(e.data.phase.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        phases.first().map(String::as_str),
        Some("reconnecting"),
        "断链后第一拍应报 reconnecting：{phases:?}"
    );
    assert_eq!(
        phases.last().map(String::as_str),
        Some("live"),
        "重连成功应报 live：{phases:?}"
    );
    // fix-04：重连成功发 `link_recovered`（字幕窗「已重启，本场继续」的唯一触发），
    // 且同一次断线不得误报 `degraded`（与降级提示互斥）。
    assert!(
        r.events().iter().skip(mark).any(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkRecovered(e))
                if e.data.direction == "listen" && e.data.attempts == 0
        )),
        "重连成功应发 link_recovered{{listen, attempts:0}}"
    );
    assert!(
        !r.events()
            .iter()
            .skip(mark)
            .any(|o| matches!(o, Outbound::Ui(UiOut::Degraded(_)))),
        "重启成功不得误报 degraded"
    );

    // 恢复后新句照常：定稿 + 按云端来源落库。
    feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "World"}}}),
    ));
    feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "世界"}}}),
    ));
    feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    assert!(
        wait_until(8, || r.listen_finals().iter().any(
            |f| f.raw == "World" && f.translated.as_deref() == Some("世界")
        ))
        .await,
        "重连后新句应正常出定稿"
    );
    assert!(
        wait_until(5, || r
            .root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .iter()
            .any(|u| u.raw == "World" && u.scheme == UtteranceScheme::Cloud))
        .await,
        "重连后新句应按云端来源落库"
    );
}

/// 组合矩阵 N-1319 后半（§2.11）：重连预算耗尽 → `degraded{E_LINK_DROP, reason=exhausted}`，
/// `fallback_local=false` 时采音挂起、不静默换源（不出本地字幕、不落库），菜单栏报“有问题”。
/// 真实时间约 31s（重连阶梯 30s 预算）；nextest 默认没有单测超时。
/// 能变红的点：曾 live 时 `give_up_degrade` 误报 `E_LINK_OFFLINE` → code 断言红；
/// `degraded_to` 把 fallback=false 写成 `local` / 驱动层挂起分支被删 → `to`、`suspended`、无本地字幕断言红。
struct FirstLiveThenFailConnector {
    feed: Arc<LiveFeed>,
    connects: Arc<AtomicUsize>,
}

impl Connector for FirstLiveThenFailConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        let n = self.connects.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            let feed = Arc::clone(&self.feed);
            Box::pin(
                async move { Ok(Box::new(LiveScriptTransport { feed }) as Box<dyn Transport>) },
            )
        } else {
            // 阶梯内每次建连立即失败：把 30s 重连预算烧到耗尽。
            Box::pin(async { Err(LinkFailure::Drop(DropReason::Closed)) })
        }
    }
}

#[tokio::test]
async fn e2e_wiring_cloud_reconnect_budget_exhausted_degrades_without_local_fallback() {
    let feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let connects = Arc::new(AtomicUsize::new(0));
    let maker: ConnectorMaker = {
        let (feed, connects) = (Arc::clone(&feed), Arc::clone(&connects));
        Arc::new(move |_dir| {
            Box::new(FirstLiveThenFailConnector {
                feed: Arc::clone(&feed),
                connects: Arc::clone(&connects),
            }) as Box<dyn Connector>
        })
    };
    let r = rig(Opts {
        patch: cloud_patch(false),
        cloud_connector: Some(maker),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配云腿");
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Live).await,
        "云腿应先进入 live"
    );

    // 断链：进入重连阶梯；期间继续送会议音频（不跑本地）。
    feed.push(Step::Fail(LinkFailure::Drop(DropReason::Closed)));
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Reconnecting).await,
        "断链后应进入 reconnecting：{:?}",
        leg.link_state()
    );
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;

    // 预算耗尽（约 30s）→ degraded{E_LINK_DROP, reason=exhausted}。
    assert!(
        wait_until(45, || r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::Degraded(e))
                if e.data.direction == "listen"
                    && e.data.code == "E_LINK_DROP"
                    && e.data.detail.as_deref() == Some("reason=exhausted")
        )))
        .await,
        "重连预算耗尽应报 degraded{{E_LINK_DROP, reason=exhausted}}：{:?}",
        leg.link_state()
    );
    let degraded = r
        .events()
        .into_iter()
        .find_map(|o| match o {
            Outbound::Ui(UiOut::Degraded(e))
                if e.data.direction == "listen" && e.data.code == "E_LINK_DROP" =>
            {
                Some(e.data)
            }
            _ => None,
        })
        .expect("应有 E_LINK_DROP degraded");
    assert_eq!(degraded.from, "cloud");
    assert_eq!(degraded.to, "cloud", "fallback_local=false 不得宣称回本地");
    // fix-04 互斥的另一半：重建失败只走降级，不得发「已重启」。
    assert!(
        !r.events()
            .iter()
            .any(|o| matches!(o, Outbound::Ui(UiOut::LinkRecovered(_)))),
        "重连阶梯耗尽不得发 link_recovered"
    );

    // 不静默换源：采音挂起，云腿停在 cloud/degraded，从未出现 local。
    assert!(
        wait_until(5, || leg.suspended()).await,
        "降级后采音应挂起（fallback_local=false）"
    );
    assert!(!leg.active());
    let link_states: Vec<(String, String)> = r
        .events()
        .iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::LinkState(e)) if e.data.direction == "listen" => {
                Some((e.data.scheme.clone(), e.data.phase.clone()))
            }
            _ => None,
        })
        .collect();
    assert!(
        link_states
            .iter()
            .any(|(s, p)| s == "cloud" && p == "degraded"),
        "云腿应停在 cloud/degraded: {link_states:?}"
    );
    assert!(
        !link_states.iter().any(|(s, _)| s == "local"),
        "fallback_local=false 不得回本地: {link_states:?}"
    );
    assert!(
        r.root.state.tray_inputs().degraded,
        "降级期间菜单栏应显示有问题"
    );
    assert_eq!(
        r.root.state.tray_inputs().degraded_reason,
        Some("cloud_link"),
        "降级原因应指向云端同传"
    );

    // 挂起期间不得跑本地识别/上屏/落库。
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert!(
        r.listen_finals().is_empty(),
        "重连失败后不得产出本地字幕: {:?}",
        r.listen_finals()
    );
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::Relaxed);
    if sid != 0 {
        let sid = i64::try_from(sid).unwrap();
        assert!(
            r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid)
                .iter()
                .filter(|u| u.chain == ptt_store::ChainKind::Listen)
                .count()
                == 0,
            "挂起期间不得落库"
        );
    }
}

/// 组合矩阵 N-1320（§2.7）：云端来源句必须能进纪要——条目 `src_seg_ids` 指向该句，
/// `at_ms`/`speaker_id` 取该句的 `ts`/说话人（`earliest_source`）。此前只有本地句的纪要断言。
/// 造法：直接种一条 `scheme=cloud` 的 Listen 句（逐句落库路径由 M8 等用例覆盖），再走真实
/// `MinutesHub` → 假 LLM 轮次 → 落库 → `history_svc::minutes_view`。
/// 能变红的点：轮次不挂 `src`（`apply_ops` 传空）→ `src_seg_ids` 红；
/// `earliest_source` 取错句/丢说话人 → `at_ms`/`speaker_id` 红。
#[tokio::test]
async fn e2e_wiring_cloud_sentence_feeds_minutes_with_source_and_speaker() {
    use ptt_app::composition::history_svc;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::Mock;

    let r = rig(Opts {
        patch: json!({"llm": {"tasks": {"minutes": {"enabled": true, "primary": "mock"}}}}),
        ..Opts::default()
    })
    .await;
    // 纪要请求的提示词里带 <transcript>：优先级更高的假回复；其余（翻译）走默认回复。
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_string_contains("<transcript>"))
        .respond_with(ok_json_reply(
            r#"[{"op":"add","kind":"todo","text":"周五前发周报"}]"#,
        ))
        .with_priority(1)
        .mount(&r.srv)
        .await;

    let (sid, start) = r.root.state.session_start().unwrap();
    r.emit_applied(&start);
    let sid = i64::try_from(sid).unwrap();
    let (uid, sp, ts) = {
        let mut store = r.root.state.services().store.lock().unwrap();
        let sp = store.upsert_speaker(sid, "peer").unwrap();
        let ts = 1_700_000_000_000_i64;
        let mut u =
            ptt_store::NewUtterance::new(sid, ptt_store::ChainKind::Listen, "Cloud hello", ts);
        u.translated = Some("云端你好".into());
        u.speaker_id = Some(sp);
        u.source = ptt_store::SourceTag::cloud("gemini", Some("translate".into()));
        let uid = store.add_utterance(u).unwrap();
        (uid, sp, ts)
    };
    assert!(
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .iter()
            .any(|u| u.id == uid && u.scheme == UtteranceScheme::Cloud),
        "种下的是云端来源句"
    );

    // 手动“立即生成”→ 假 LLM 回复落库为一条待办。
    let hub = r
        .root
        .state
        .services()
        .minutes
        .get()
        .cloned()
        .expect("纪要运行时已装配");
    assert!(hub.enabled());
    assert_eq!(hub.live_session(), Some(sid));
    assert_eq!(
        hub.request_refresh(),
        ptt_app::composition::minutes_svc::RefreshResult::Sent
    );
    let items = || {
        let store = r.root.state.services().store.lock().unwrap();
        store
            .minutes_for_session(sid)
            .map(|m| store.list_items(m.id))
            .unwrap_or_default()
    };
    assert!(
        wait_until(12, || !items().is_empty()).await,
        "会议中生成的纪要应落库"
    );
    assert_eq!(items()[0].text, "周五前发周报");

    // 纪要页视图：出处指向那条云端句，时间与说话人取自该句。
    let store = r.root.state.services().store.lock().unwrap();
    let view = history_svc::minutes_view(&**store, sid, true, false, 0).unwrap();
    let item = view
        .items
        .iter()
        .find(|i| i.text == "周五前发周报")
        .expect("纪要条目应进视图");
    assert_eq!(item.src_seg_ids, vec![uid], "条目出处必须指向那条云端句");
    assert_eq!(item.at_ms, Some(ts), "出处时间取来源句 ts");
    assert_eq!(item.speaker_id, Some(sp), "出处说话人取来源句 speaker");
}

/// 票 12（真实装配）：云端按住说话/确认等待期间旁听云译音立即让路，松手/放弃后恢复。
///
/// 能变红的点：
/// - speak actor 不补 `ListenTtsPaused`（云端不派发本地 `PressStart`，状态机不产 `PauseListenTts`）→ 按住后样本继续涨；
/// - `CloudLifecycle::run_actions` 不认 `Pause/ResumeListenTts` → 同上；
/// - `voice_loop` 的静音判据漏 `tts_yield` → 同上。
#[tokio::test]
async fn e2e_wiring_cloud_ptt_pauses_and_resumes_listen_voice() {
    let listen_feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let speak_feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": true, "voice": true},
            "speak": {"mode": "hold", "passthrough": "auto", "confirm": true, "cue_sound": false},
            "link": {
                "listen": {"scheme": "cloud"},
                "speak": {"scheme": "cloud"},
                "cloud": {
                    "fallback_local": true,
                    "consent": {"gemini": true},
                    "gemini": {"project": "ptt-test"}
                }
            }
        }),
        cloud_connector: Some(dir_cloud_maker(
            (Arc::clone(&listen_feed), Arc::new(AudioProbe::default())),
            (Arc::clone(&speak_feed), Arc::new(AudioProbe::default())),
        )),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    let samples = || r.hp_writer.samples.load(Ordering::SeqCst);
    let listen = r.root.cloud.current().expect("应装配旁听云腿");
    let speak = r.root.cloud_speak.current().expect("应装配发言云腿");
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(8, || listen.link_state().phase == LinkPhase::Live
            && speak.link_state().phase == LinkPhase::Live)
        .await,
        "两条云腿应各自进入 live"
    );

    // 一句 3s 云译音 → 耳机在放（有原文/译文上下文，译音才归属到句）。
    listen_feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "First"}}}),
    ));
    listen_feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "第一"}}}),
    ));
    listen_feed.push(audio_step(&vec![1_000_i16; 72_000]));
    listen_feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    assert!(
        wait_until(8, || samples() > 0).await,
        "按住前云译音应先出声"
    );

    // 1) 按住 → 立即让路：队列与在途帧被丢弃，不再写耳机。
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let paused_at = samples();
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    // issue #34：按住后只允许 ≤150 ms 的尾音泄漏（在飞的一块可能晚到）；持续的写入会超限。
    assert!(
        samples() <= paused_at + CollectWriter::TAIL_LEAK_SAMPLES,
        "云端按住期间旁听译音不得继续写入耳机（多写 {} ms）",
        samples().saturating_sub(paused_at) / 24
    );

    // 2) 松手（无确认句）→ 恢复：新到达的译音重新出声。
    //    生产尾音宽限 250ms：采集真正停下之前译音仍按让路丢弃，等它过去再喂下一句。
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    listen_feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Second"}}}),
    ));
    listen_feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "第二"}}}),
    ));
    listen_feed.push(audio_step(&vec![1_000_i16; 24_000]));
    listen_feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    assert!(
        wait_until(8, || samples() > paused_at).await,
        "松手后旁听译音应恢复"
    );

    // 3) 再按 → 让路；按住期间到句定稿，松手进确认面板，等待期间保持让路。
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    for _ in 0..2 {
        assert!(r.mock.mic.push_samples(vec![0.3; 1_600]));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let held_at = samples();
    speak_feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Hello"}}}),
    ));
    speak_feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "你好"}}}),
    ));
    speak_feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        samples() <= held_at + CollectWriter::TAIL_LEAK_SAMPLES,
        "按住期间旁听译音必须保持让路（多写 {} ms）",
        samples().saturating_sub(held_at) / 24
    );

    // 松手 → 确认面板；等待期间继续让路。
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::ConfirmRequest(e)) if e.data.raw == "Hello"
        ))
        .await,
        "按住期间到句、松手后应弹确认面板"
    );
    listen_feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Third"}}}),
    ));
    listen_feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "第三"}}}),
    ));
    listen_feed.push(audio_step(&vec![1_000_i16; 24_000]));
    listen_feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(
        samples() <= held_at + CollectWriter::TAIL_LEAK_SAMPLES,
        "确认面板等待期间旁听译音必须保持让路（多写 {} ms）",
        samples().saturating_sub(held_at) / 24
    );

    // 放弃确认 → 恢复：新到达的译音重新出声。
    let rt = r.root.speak.as_ref().expect("发言运行时");
    cmds::confirm_discard(rt, None);
    listen_feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Fourth"}}}),
    ));
    listen_feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "第四"}}}),
    ));
    listen_feed.push(audio_step(&vec![1_000_i16; 24_000]));
    listen_feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    assert!(
        wait_until(8, || samples() > held_at).await,
        "放弃确认后旁听译音应恢复"
    );
}

/// 票 13（真实装配·时序一）：确认面板出现后发送门才翻转（虚拟麦变成不可用）——
/// 点发送必须不出声、不落库、句子留在确认态；修好虚拟麦后再点发送才放行并落库。
///
/// 能变红的点：`on_confirm` 先放行译音/投递落库再 dispatch `CloudSend`（旧顺序）——
/// 被拦时 `writer.samples > 0` 且已落库，重试无效。
#[tokio::test]
async fn e2e_wiring_cloud_confirm_send_gate_flip_keeps_sentence_retryable() {
    let speak_feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&speak_feed))),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await,
        "发言云腿应进入 live"
    );
    let rt = r.root.speak.as_ref().expect("发言运行时");
    let persisted = || {
        let sid = r
            .root
            .state
            .services()
            .session_marker
            .load(Ordering::Relaxed);
        sid != 0
            && r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(i64::try_from(sid).unwrap())
                .iter()
                .any(|u| u.raw == "Hello")
    };

    // 按住 → 到句 → 松手：面板出现（此刻门仍通过）。
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    for _ in 0..3 {
        assert!(r.mock.mic.push_samples(vec![0.3; 1_600]));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    speak_feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Hello"}}}),
    ));
    speak_feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "你好"}}}),
    ));
    // 300ms 译音（同 `success_script`）：门通过后必须有真实帧可写虚拟麦。
    speak_feed.push(audio_step(&vec![1_000_i16; 7_200]));
    speak_feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::ConfirmRequest(e)) if e.data.raw == "Hello"
        ))
        .await,
        "应弹确认面板"
    );
    assert_eq!(r.writer.samples.load(Ordering::SeqCst), 0);

    // 面板出现后虚拟麦不可用 → 点发送被门拦下：不出声、不落库、句子保留。
    rt.handle.send(ptt_app::speak::Input::External(Box::new(
        ptt_core::Event::VirtualMicReady { ready: false },
    )));
    cmds::confirm_send(rt, None, None);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "门未过不得放行译音"
    );
    assert_eq!(
        r.last_speak_phase(),
        Some(PhaseDto::AwaitConfirm),
        "被门拦下应留在确认态"
    );
    assert!(!persisted(), "门未过不得落库");

    // 修好虚拟麦后再点发送：这一次才放行 + 落库。
    rt.handle.send(ptt_app::speak::Input::External(Box::new(
        ptt_core::Event::VirtualMicReady { ready: true },
    )));
    cmds::confirm_send(rt, None, None);
    assert!(
        wait_until(5, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "门过后应写入虚拟麦"
    );
    assert!(wait_until(5, persisted).await, "门过后应按云端来源落库");
}

/// 票 13（真实装配·时序二）：发送门一直不过（虚拟麦缺失）——
/// 点发送始终不出声、不落库，句子不会被吞；放弃仍可正常结束。
#[tokio::test]
async fn e2e_wiring_cloud_confirm_send_gate_blocked_never_releases_or_persists() {
    let speak_feed = Arc::new(LiveFeed::new(vec![line(json!({"setupComplete": {}}))]));
    let r = rig(Opts {
        patch: cloud_speak_confirm_patch(),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&speak_feed))),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r
            .root
            .cloud_speak
            .current()
            .is_some_and(|l| l.link_state().phase == LinkPhase::Live))
        .await,
        "发言云腿应进入 live"
    );
    let rt = r.root.speak.as_ref().expect("发言运行时");
    let persisted = || {
        let sid = r
            .root
            .state
            .services()
            .session_marker
            .load(Ordering::Relaxed);
        sid != 0
            && r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(i64::try_from(sid).unwrap())
                .iter()
                .any(|u| u.raw == "Hello")
    };

    // 门从一开始就不通：面板照常出现（出安装卡），但点发送不得放行任何东西。
    rt.handle.send(ptt_app::speak::Input::External(Box::new(
        ptt_core::Event::VirtualMicReady { ready: false },
    )));
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    for _ in 0..3 {
        assert!(r.mock.mic.push_samples(vec![0.3; 1_600]));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    speak_feed.push(line(
        json!({"serverContent": {"inputTranscription": {"text": "Hello"}}}),
    ));
    speak_feed.push(line(
        json!({"serverContent": {"outputTranscription": {"text": "你好"}}}),
    ));
    // 300ms 译音（同 `success_script`）：有真实帧可写时「没放行」的断言才有意义。
    speak_feed.push(audio_step(&vec![1_000_i16; 7_200]));
    speak_feed.push(line(json!({"serverContent": {"turnComplete": true}})));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::ConfirmRequest(e)) if e.data.raw == "Hello"
        ))
        .await,
        "门未过也应保留句子并弹确认面板"
    );

    for attempt in 1..=2 {
        cmds::confirm_send(rt, None, None);
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        assert_eq!(
            r.writer.samples.load(Ordering::SeqCst),
            0,
            "第 {attempt} 次发送：门未过不得放行译音"
        );
        assert_eq!(
            r.last_speak_phase(),
            Some(PhaseDto::AwaitConfirm),
            "第 {attempt} 次发送：句子必须留在确认态"
        );
        assert!(!persisted(), "第 {attempt} 次发送：门未过不得落库");
    }

    // 句子没被吞：放弃仍能正常结束。
    cmds::confirm_discard(rt, None);
    assert!(
        wait_until(5, || r.last_speak_phase() == Some(PhaseDto::Idle)).await,
        "放弃后应回到空闲"
    );
}

// ───────────────────────── 豆包云腿真实装配（N-1264） ─────────────────────────
//
// 与上面 Gemini 用例同口径：真实 `compose()` + 假 `Connector`（只换传输，不 mock 端口），
// 完整走豆包 AST 2.0 的 protobuf 二进制线。零网络、零真实 Key：凭据是明显假的占位串，
// 响应帧由本地夹具手工编码（与 `crates/link/tests/doubao_runtime.rs` 同法，不新增依赖）。

fn put_pb_varint(out: &mut Vec<u8>, mut n: u64) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// protobuf varint 字段（wire type 0）。
fn pb_varint(tag: u32, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    put_pb_varint(&mut out, u64::from(tag) << 3);
    put_pb_varint(&mut out, value);
    out
}

/// protobuf 长度分隔字段（wire type 2）。
fn pb_bytes(tag: u32, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_pb_varint(&mut out, (u64::from(tag) << 3) | 2);
    put_pb_varint(&mut out, bytes.len() as u64);
    out.extend_from_slice(bytes);
    out
}

fn read_pb_varint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut shift = 0u32;
    let mut value = 0u64;
    loop {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

/// 取指定 tag 的 varint 字段（跳过其它字段；wire type 不符返回 None）。
fn pb_field_varint(bytes: &[u8], want: u32) -> Option<u64> {
    let mut pos = 0usize;
    while pos < bytes.len() {
        let key = read_pb_varint(bytes, &mut pos)?;
        let tag = u32::try_from(key >> 3).ok()?;
        match key & 7 {
            0 => {
                let value = read_pb_varint(bytes, &mut pos)?;
                if tag == want {
                    return Some(value);
                }
            }
            2 => {
                let len = usize::try_from(read_pb_varint(bytes, &mut pos)?).ok()?;
                pos = pos.checked_add(len)?;
                if pos > bytes.len() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    None
}

/// 取指定 tag 的长度分隔字段（跳过其它字段；wire type 不符返回 None）。
fn pb_field_bytes(bytes: &[u8], want: u32) -> Option<&[u8]> {
    let mut pos = 0usize;
    while pos < bytes.len() {
        let key = read_pb_varint(bytes, &mut pos)?;
        let tag = u32::try_from(key >> 3).ok()?;
        match key & 7 {
            0 => {
                read_pb_varint(bytes, &mut pos)?;
            }
            2 => {
                let len = usize::try_from(read_pb_varint(bytes, &mut pos)?).ok()?;
                let end = pos.checked_add(len)?;
                if end > bytes.len() {
                    return None;
                }
                if tag == want {
                    return Some(&bytes[pos..end]);
                }
                pos = end;
            }
            _ => return None,
        }
    }
    None
}

fn pb_string(bytes: &[u8], tag: u32) -> Option<String> {
    pb_field_bytes(bytes, tag).map(|b| String::from_utf8_lossy(b).into_owned())
}

/// 豆包 `TranslateResponse`：事件号 + 文本 + 句级时间（`doubao.rs` 的 tag 表）。
fn doubao_text_frame(event: u64, text: &str, start: u64, end: u64) -> Vec<u8> {
    let mut out = pb_varint(2, event);
    if !text.is_empty() {
        out.extend(pb_bytes(4, text.as_bytes()));
    }
    out.extend(pb_varint(5, start));
    out.extend(pb_varint(6, end));
    out
}

/// `SessionStarted`（150）：握手完成，可送音频。
fn doubao_started() -> Vec<u8> {
    pb_varint(2, 150)
}

/// `TTSResponse`（352）：`data` = 16kHz/16bit/mono PCM。
fn doubao_tts(samples: &[i16]) -> Vec<u8> {
    let pcm: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut out = pb_varint(2, 352);
    out.extend(pb_bytes(3, &pcm));
    out
}

/// `UsageResponse`（154）：`responseMeta.billing.duration_msec`。
fn doubao_usage(duration_ms: u64) -> Vec<u8> {
    let billing = pb_varint(2, duration_ms);
    let meta = pb_bytes(5, &billing);
    let mut out = pb_varint(2, 154);
    out.extend(pb_bytes(1, &meta));
    out
}

/// `SessionFailed`（153）：`responseMeta.StatusCode`。
fn doubao_failed(status: u64) -> Vec<u8> {
    let meta = pb_varint(3, status);
    let mut out = pb_varint(2, 153);
    out.extend(pb_bytes(1, &meta));
    out
}

/// 上行帧记录 + 建连次数（豆包二进制线，与 Gemini 的 `AudioProbe` 分开）。
#[derive(Default)]
struct WireProbe {
    connects: AtomicUsize,
    sent: Mutex<Vec<WireFrame>>,
}

impl WireProbe {
    fn sent(&self) -> Vec<WireFrame> {
        self.sent.lock().unwrap().clone()
    }

    fn binary_events(&self) -> Vec<u64> {
        self.sent()
            .iter()
            .filter_map(WireFrame::bytes)
            .filter_map(|b| pb_field_varint(b, 2))
            .collect()
    }

    fn count_event(&self, event: u64) -> usize {
        self.binary_events().iter().filter(|e| **e == event).count()
    }
}

struct DoubaoTransport {
    feed: Arc<LiveFeed>,
    probe: Arc<WireProbe>,
}

impl Transport for DoubaoTransport {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        self.probe.sent.lock().unwrap().push(frame);
        Box::pin(async { Ok(()) })
    }

    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        let feed = Arc::clone(&self.feed);
        Box::pin(async move {
            match feed.pop() {
                Some(Step::Binary(bytes)) => Ok(Some(WireFrame::Binary(bytes))),
                Some(Step::Line(text)) => Ok(Some(WireFrame::Text(text))),
                Some(Step::Fail(f)) => Err(f),
                Some(Step::Pending) | None => {
                    std::future::pending::<Result<Option<WireFrame>, LinkFailure>>().await
                }
            }
        })
    }
}

struct DoubaoConnector {
    feed: Arc<LiveFeed>,
    probe: Arc<WireProbe>,
}

impl Connector for DoubaoConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        self.probe.connects.fetch_add(1, Ordering::SeqCst);
        let feed = Arc::clone(&self.feed);
        let probe = Arc::clone(&self.probe);
        Box::pin(async move { Ok(Box::new(DoubaoTransport { feed, probe }) as Box<dyn Transport>) })
    }
}

fn doubao_maker(feed: Arc<LiveFeed>, probe: Arc<WireProbe>) -> ConnectorMaker {
    Arc::new(move |_dir| {
        Box::new(DoubaoConnector {
            feed: Arc::clone(&feed),
            probe: Arc::clone(&probe),
        }) as Box<dyn Connector>
    })
}

/// 建连即失败（鉴权/配置类），用于降级用例；`connects` 断言不重试。
struct CountingFailConnector {
    failure: LinkFailure,
    connects: Arc<AtomicUsize>,
}

impl Connector for CountingFailConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        let failure = self.failure;
        Box::pin(async move { Err(failure) })
    }
}

fn doubao_fail_maker(failure: LinkFailure, connects: Arc<AtomicUsize>) -> ConnectorMaker {
    Arc::new(move |_dir| {
        Box::new(CountingFailConnector {
            failure,
            connects: Arc::clone(&connects),
        }) as Box<dyn Connector>
    })
}

fn doubao_patch(fallback: bool, voice: bool) -> serde_json::Value {
    json!({
        "listen": {"enabled": true, "voice": voice},
        "lang": {"peer": "en", "mine": "zh"},
        "link": {
            "listen": {"scheme": "cloud"},
            "cloud": {
                "provider": "doubao",
                "fallback_local": fallback,
                "consent": {"doubao": true},
                "doubao": {
                    // 明显假的占位串：不联网、不是真实凭据。
                    "api_key": "e2e-fake-doubao-key",
                    "mode": "s2s"
                }
            }
        },
        "hotwords": {"peer": [
            {"term": "Zephyr", "target": "微风", "misheard": ["Zefir"], "on": true}
        ]}
    })
}

#[tokio::test]
async fn e2e_wiring_doubao_setup_subtitles_voice_and_usage() {
    let probe = Arc::new(WireProbe::default());
    // 握手后先给字幕/译音/用量，句末（两个 *End）等上行音频真的送出后再推。
    let feed = Arc::new(LiveFeed::new(vec![
        Step::Binary(doubao_started()),
        Step::Binary(doubao_text_frame(650, "", 0, 0)),
        Step::Binary(doubao_text_frame(651, "Hello", 200, 400)),
        Step::Binary(doubao_text_frame(653, "", 0, 0)),
        Step::Binary(doubao_text_frame(654, "你好", 200, 500)),
        // 500ms 译音：> 250ms 抖动缓冲，必有样本写进耳机 sink。
        Step::Binary(doubao_tts(&vec![1_000_i16; 8_000])),
        Step::Binary(doubao_usage(960)),
    ]));
    let r = rig(Opts {
        patch: doubao_patch(true, true),
        cloud_connector: Some(doubao_maker(Arc::clone(&feed), Arc::clone(&probe))),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("provider=doubao 应装配云腿");
    let port = leg.subscribe();

    let sid = r.start_meeting().await;
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Live).await,
        "SessionStarted 后应进入 cloud/live"
    );
    assert_eq!(leg.link_state().provider, Some(Provider::Doubao));
    assert_eq!(leg.link_state().mode, Some(LinkMode::S2s));
    assert!(leg.active(), "live 相位应把采音交给豆包云腿");

    // 入口/装配：provider=doubao 的 link_state 走既有 IPC，带 provider/mode。
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen"
                    && e.data.scheme == "cloud"
                    && e.data.provider.as_deref() == Some("doubao")
                    && e.data.mode.as_deref() == Some("s2s")
                    && e.data.phase == "live"
        ))
        .await,
        "豆包方向应发 cloud/live 且带 provider=doubao、mode=s2s"
    );

    // setup：假传输收到的豆包首帧是 StartSession（event=100，二进制 protobuf），
    // 且配置映射进了请求（s2s / en→zh / 词表）。
    assert!(
        wait_until(5, || !probe.sent().is_empty()).await,
        "建连应发出 setup 帧"
    );
    let setup = probe
        .sent()
        .into_iter()
        .find_map(|f| f.bytes().map(<[u8]>::to_vec))
        .expect("豆包 setup 必须是二进制帧");
    assert_eq!(
        pb_field_varint(&setup, 2),
        Some(100),
        "首帧必须是 StartSession(100)"
    );
    let request = pb_field_bytes(&setup, 6).expect("StartSession 应带请求参数");
    assert_eq!(pb_string(request, 1).as_deref(), Some("s2s"));
    assert_eq!(pb_string(request, 2).as_deref(), Some("en"));
    assert_eq!(pb_string(request, 3).as_deref(), Some("zh"));
    let corpus = pb_field_bytes(request, 100).expect("配置了词表就应带上 corpus");
    let corpus = String::from_utf8_lossy(corpus);
    assert!(corpus.contains("Zephyr"), "setup 应带热词：{corpus}");
    assert!(corpus.contains("微风"), "setup 应带目标译名：{corpus}");
    assert!(corpus.contains("Zefir"), "setup 应带「常被听成」：{corpus}");

    // 建连成功先记一行用量（provider/mode 来自真实快照）。
    assert!(
        wait_until(5, || {
            let rows = r
                .root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_cloud_usage();
            rows.len() == 1
                && rows[0].provider == "doubao"
                && rows[0].mode.as_deref() == Some("s2s")
                && rows[0].session_id.is_some()
        })
        .await,
        "建连成功应写一行 doubao/s2s 云用量"
    );

    // 上行音频：16k 采音编成 TaskRequest(200) 二进制帧。
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        wait_until(5, || probe.count_event(200) >= 8).await,
        "豆包方案应把采音上行（TaskRequest 帧）: {:?}",
        probe.binary_events()
    );

    // 句末：双路 End 合成一条定稿（raw/translated/engine/scheme 均按外部契约）。
    feed.push(Step::Binary(doubao_text_frame(652, "Hello", 200, 900)));
    feed.push(Step::Binary(doubao_text_frame(655, "你好，世界", 200, 900)));
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleFinal(e))
                if e.data.chain == ChainTag::Listen
                    && e.data.scheme.as_deref() == Some("cloud")
                    && e.data.engine.as_deref() == Some("doubao")
                    && e.data.raw == "Hello"
                    && e.data.translated.as_deref() == Some("你好，世界")
        ))
        .await,
        "豆包定稿应带 scheme=cloud / engine=doubao 走既有字幕 IPC"
    );

    // 译音在句边界收尾（豆包无 turnComplete）：`listen.voice=true` 时写进耳机 sink。
    assert!(
        wait_until(8, || r.hp_writer.samples.load(Ordering::SeqCst) > 0).await,
        "listen.voice=true 时豆包译音应写入耳机 sink"
    );

    // usage：句末把真实上行音频时长刷进同一行；豆包不回报 token（留 0）。
    assert!(
        wait_until(5, || {
            let rows = r
                .root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_cloud_usage();
            rows.len() == 1
                && rows[0].audio_ms >= 900
                && rows[0].in_tokens == 0
                && rows[0].out_tokens == 0
        })
        .await,
        "句末应刷新真实上行时长: {:?}",
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_cloud_usage()
    );

    // 逐句落库：方案/provider/mode 按真实快照写。
    let sid_db = i64::try_from(sid).unwrap();
    assert!(
        wait_until(5, || {
            r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid_db)
                .iter()
                .any(|u| {
                    u.raw == "Hello"
                        && u.scheme == UtteranceScheme::Cloud
                        && u.provider.as_deref() == Some("doubao")
                        && u.mode.as_deref() == Some("s2s")
                })
        })
        .await,
        "豆包定稿应按句落库并带 doubao/s2s"
    );

    // 装配环：端口与 IPC 同源；云腿接管期间不得混入本地字幕。
    let port_events: Vec<InterpreterEvent> = port.try_iter().collect();
    assert!(
        port_events.iter().any(|e| matches!(
            e,
            InterpreterEvent::SubtitleFinal(f) if f.scheme == Scheme::Cloud && f.engine.as_deref() == Some("doubao")
        )),
        "端口应收到豆包定稿"
    );
    assert!(
        port_events
            .iter()
            .any(|e| matches!(e, InterpreterEvent::VoiceFrame(v) if !v.samples.is_empty())),
        "端口应收到豆包译音帧"
    );
    let listen_finals = r.listen_finals();
    assert!(!listen_finals.is_empty());
    assert!(
        listen_finals
            .iter()
            .all(|f| f.scheme.as_deref() == Some("cloud")),
        "豆包接管期间不得产出本地字幕: {listen_finals:?}"
    );
}

#[tokio::test]
async fn e2e_wiring_doubao_degrade_auth_falls_back_to_local() {
    // 鉴权失败 → `E_LINK_AUTH`，fallback_local=true 时回本地；不重试、不写用量行。
    let connects = Arc::new(AtomicUsize::new(0));
    let r = rig(Opts {
        patch: doubao_patch(true, false),
        cloud_connector: Some(doubao_fail_maker(
            LinkFailure::Auth(AuthReason::Missing),
            Arc::clone(&connects),
        )),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配豆包云腿");
    let sid = r.start_meeting().await;

    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::Degraded(e))
                if e.data.direction == "listen"
                    && e.data.code == "E_LINK_AUTH"
                    && e.data.from == "cloud"
                    && e.data.to == "local"
        ))
        .await,
        "豆包鉴权失败应发 degraded{{E_LINK_AUTH, cloud→local}}"
    );
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen"
                    && e.data.scheme == "local"
                    && e.data.phase == "live"
        ))
        .await,
        "fallback_local=true 时应补 link_state{{local, live}}"
    );
    assert!(!leg.active(), "降级后采音应回到本地");
    assert_eq!(connects.load(Ordering::SeqCst), 1, "鉴权失败不得重试");
    assert!(
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_cloud_usage()
            .is_empty(),
        "从未建连成功，不得写用量行"
    );

    // 回本地后本场字幕来自真实承接方：本地 actor 出句，逐句落库 scheme=local。
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    assert!(
        wait_until(8, || {
            r.listen_finals()
                .iter()
                .any(|f| f.scheme.is_none() || f.scheme.as_deref() == Some("local"))
        })
        .await,
        "回本地后应产出本地方案的字幕: {:?}",
        r.listen_finals()
    );
    let sid_db = i64::try_from(sid).unwrap();
    assert!(
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid_db)
            .iter()
            .any(|u| u.scheme == UtteranceScheme::Local),
        "回本地后的字幕应逐句落库 scheme=local"
    );
}

#[tokio::test]
async fn e2e_wiring_doubao_session_failure_suspends_without_local() {
    // 会话中途失败帧（45000001 = 请求参数无效 → E_LINK_AUTH）：
    // fallback_local=false 时采音挂起，不静默换源；豆包无重连，不重试。
    let probe = Arc::new(WireProbe::default());
    let feed = Arc::new(LiveFeed::new(vec![Step::Binary(doubao_started())]));
    let r = rig(Opts {
        patch: doubao_patch(false, false),
        cloud_connector: Some(doubao_maker(Arc::clone(&feed), Arc::clone(&probe))),
        ..Opts::default()
    })
    .await;
    let leg = r.root.cloud.current().expect("应装配豆包云腿");
    r.start_meeting().await;
    assert!(
        wait_until(5, || leg.link_state().phase == LinkPhase::Live).await,
        "云腿应先进入 live"
    );

    feed.push(Step::Binary(doubao_failed(45_000_001)));
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::Degraded(e))
                if e.data.direction == "listen"
                    && e.data.code == "E_LINK_AUTH"
                    && e.data.to == "cloud"
                    && e.data.detail.is_none()
        ))
        .await,
        "失败帧应发 degraded{{E_LINK_AUTH, to=cloud}}（不换源）"
    );
    assert!(
        wait_until(5, || leg.suspended()).await,
        "降级后采音应挂起（fallback_local=false）"
    );
    assert!(!leg.active());
    assert_eq!(
        probe.connects.load(Ordering::SeqCst),
        1,
        "豆包配置类失败不得重试"
    );

    let link_states: Vec<(String, String)> = r
        .events()
        .iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::LinkState(e)) if e.data.direction == "listen" => {
                Some((e.data.scheme.clone(), e.data.phase.clone()))
            }
            _ => None,
        })
        .collect();
    assert!(
        link_states
            .iter()
            .any(|(s, p)| s == "cloud" && p == "degraded"),
        "云腿应停在 cloud/degraded: {link_states:?}"
    );
    assert!(
        !link_states.iter().any(|(s, _)| s == "local"),
        "fallback_local=false 不得回本地: {link_states:?}"
    );
    assert!(
        r.root.state.tray_inputs().degraded,
        "降级期间菜单栏应显示有问题"
    );

    // 挂起意味着没有本地识别/上屏/落库。
    r.play_meeting(&tone_stream(1, 1_000, 1_000)).await;
    tokio::time::sleep(std::time::Duration::from_millis(2_000)).await;
    assert!(
        r.listen_finals().is_empty(),
        "挂起期间不得产出任何字幕（含本地）: {:?}",
        r.listen_finals()
    );
}

/// 票 10：运行中 `link.*` 变化 → 热重建云腿（不重启进程）；未装配过的方向按需建腿。
/// 覆盖：本地方案启动 → 会话中切云端（listen）、provider 切换、凭据变更。
/// 多线程 runtime：热切换的「停稳确认」会在配置线程有界等待驱动任务收尾（评审 01b P1）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_hot_switch_builds_and_rebuilds_listen_leg_without_restart() {
    let r = rig_listening(Opts {
        cloud_connector: Some(cloud_maker(success_script())),
        ..Opts::default()
    })
    .await;
    assert!(
        r.root.cloud.current().is_none(),
        "本地方案启动时不得装配云腿"
    );

    // 会话中切换：旧腿不存在 → 按需建腿并开始连接，不要求重开应用。
    r.root.state.session_start().unwrap();
    r.root
        .state
        .services()
        .config
        .set_patch(&cloud_patch(true))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.listen.scheme".into()]);
    assert!(
        wait_until(8, || r.root.cloud.current().is_some()).await,
        "运行中切云端应按需建腿"
    );
    assert!(
        wait_until(8, || r.root.cloud.link_state().scheme == Scheme::Cloud).await,
        "新腿应如实进入云方案状态"
    );

    // provider 切到豆包但没填凭据：新配置无效 → 保持旧腿继续服务（spec/state-machine/05）。
    let before = r.root.cloud.current().expect("已有旧腿");
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"cloud": {"provider": "doubao"}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.cloud.provider".into()]);
    let after = r.root.cloud.current().expect("旧腿应继续服务");
    assert!(
        Arc::ptr_eq(&before, &after),
        "新配置无效且有旧腿时必须保持旧腿继续服务"
    );
    assert_eq!(after.cloud_profile().0, Provider::Gemini);

    // 补上豆包凭据 → 指纹变化，重建为新 provider 的腿。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"cloud": {"doubao": {
            "api_key": "test-api-key",
            "app_key": "test-app",
            "access_key": "test-access"
        }}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.cloud.doubao.api_key".into()]);
    assert!(
        wait_until(8, || r
            .root
            .cloud
            .current()
            .is_some_and(|l| l.cloud_profile().0 == Provider::Doubao))
        .await,
        "凭据变更后应按新 provider 重建腿"
    );
}

/// 评审 01b P1：热切换必须先让旧腿停稳（在途句 cancel / `stopped`）再让新腿 `connecting`，
/// 否则旧腿迟到事件与新腿 `utt_id` 串号（同号 cancel 取消失败新句、覆盖草稿）。
/// 能变红的点：`stop_and_unbind` 只投递命令就返回 → 新旧两腿事件交错。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_hot_switch_old_leg_stops_before_new_leg_connects() {
    let feed = Arc::new(LiveFeed::new(vec![
        line(json!({"setupComplete": {}})),
        line(json!({"serverContent": {"inputTranscription": {"text": "Half"}}})),
    ]));
    let r = rig(Opts {
        patch: cloud_patch(true),
        cloud_connector: Some(live_cloud_maker(Arc::clone(&feed))),
        ..Opts::default()
    })
    .await;
    assert!(r.root.cloud.current().is_some(), "应装配旧云腿");
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(8, || r.events().iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleDraft(e)) if e.data.raw.as_deref() == Some("Half")
        )))
        .await,
        "旧腿应有在途半句草稿"
    );
    let utt_id = r
        .events()
        .iter()
        .find_map(|o| match o {
            Outbound::Ui(UiOut::SubtitleDraft(e)) if e.data.raw.as_deref() == Some("Half") => {
                Some(e.data.utt_id)
            }
            _ => None,
        })
        .expect("应有半句草稿的 utt_id");

    // 会中改 provider（凭据齐全、已同意告知）：触发热重建。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"cloud": {
            "provider": "doubao",
            "consent": {"doubao": true},
            "doubao": {
                "api_key": "test-api-key",
                "app_key": "test-app",
                "access_key": "test-access"
            }
        }}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.cloud.provider".into()]);
    assert!(
        wait_until(8, || r.events().iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen"
                    && e.data.scheme == "cloud"
                    && e.data.provider.as_deref() == Some("doubao")
                    && e.data.phase == "connecting"
        )))
        .await,
        "新腿应按新配置进入 connecting"
    );
    // 给可能迟到的旧腿事件留出观察窗（若门控/停稳确认失效，这里会捕获串号事件）。
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let events = r.events();
    let cancel_at = events
        .iter()
        .position(|o| {
            matches!(
                o,
                Outbound::Ui(UiOut::SubtitleDraft(e))
                    if e.data.utt_id == utt_id && e.data.stage == "cancel"
            )
        })
        .expect("旧腿在途半句必须先发 cancel（不得静默丢句）");
    let old_stopped_at = events
        .iter()
        .position(|o| {
            matches!(
                o,
                Outbound::Ui(UiOut::LinkState(e))
                    if e.data.direction == "listen"
                        && e.data.provider.as_deref() == Some("gemini")
                        && e.data.phase == "stopped"
            )
        })
        .expect("旧腿应发出 stopped");
    let new_connecting_at = events
        .iter()
        .position(|o| {
            matches!(
                o,
                Outbound::Ui(UiOut::LinkState(e))
                    if e.data.direction == "listen"
                        && e.data.provider.as_deref() == Some("doubao")
                        && e.data.phase == "connecting"
            )
        })
        .expect("新腿 connecting");
    assert!(
        cancel_at < new_connecting_at,
        "旧腿在途句 cancel 必须先于新腿 connecting（实际 cancel={cancel_at}, connecting={new_connecting_at}）"
    );
    assert!(
        old_stopped_at < new_connecting_at,
        "旧腿 stopped 必须先于新腿 connecting（实际 stopped={old_stopped_at}, connecting={new_connecting_at}）"
    );
    // 新腿 connecting 之后：不得再出现旧腿（gemini）状态，也不得再有字幕（新腿尚未 live）。
    assert!(
        !events[new_connecting_at + 1..].iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen" && e.data.provider.as_deref() == Some("gemini")
        )),
        "新腿 connecting 后不得再收到旧腿 link_state"
    );
    assert!(
        !events[new_connecting_at + 1..].iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::SubtitleDraft(_))
                | Outbound::Ui(UiOut::SubtitleFinal(_))
                | Outbound::Ui(UiOut::SubtitlePatch(_))
        )),
        "新腿 connecting 后不得再有旧腿字幕事件（同 chain 不得两腿交错出字）"
    );
}

/// 评审 04 P2-3：配置是云端但**没有可用腿**（构建失败）时切回本地，也必须补发
/// `link_state{scheme:"local"}`；否则界面的方案标识一直停在云端。
#[tokio::test]
async fn e2e_local_switch_without_leg_publishes_local_state() {
    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": true},
            "link": {
                "listen": {"scheme": "cloud"},
                "cloud": {
                    "consent": {"gemini": true},
                    "gemini": {"project": ""}
                }
            }
        }),
        ..Opts::default()
    })
    .await;
    assert!(
        wait_until(8, || r.events().iter().any(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen"
                    && e.data.scheme == "cloud"
                    && e.data.phase == "idle"
                    && e.data.error.as_deref() == Some("E_LINK_AUTH")
        )))
        .await,
        "缺项目的云配置应如实停在 cloud/idle + E_LINK_AUTH（无腿）"
    );

    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"listen": {"scheme": "local"}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.listen.scheme".into()]);
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::LinkState(e))
                if e.data.direction == "listen" && e.data.scheme == "local"
        ))
        .await,
        "无腿时切回本地也必须补发 link_state{{scheme:local}}"
    );
}

/// 票 10：发言方向同样支持按需建腿与运行中切回本地；其它方向不受影响。
/// 多线程 runtime：切回本地会等旧腿停稳确认（评审 01b P1）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_hot_switch_builds_speak_leg_on_demand_and_stops_on_local() {
    let r = rig(Opts {
        cloud_connector: Some(cloud_maker(success_script())),
        ..Opts::default()
    })
    .await;
    assert!(r.root.cloud_speak.current().is_none());

    r.root
        .state
        .services()
        .config
        .set_patch(&cloud_speak_patch())
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.speak.scheme".into()]);
    assert!(
        wait_until(8, || r.root.cloud_speak.current().is_some()).await,
        "运行中切云端发言应按需建腿"
    );
    assert!(r.root.cloud.current().is_none(), "发言切换不得影响旁听方向");

    // 两方向都在云端后，只切发言不得重建旁听腿（票 10：另一方向不受影响）。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"listen": {"scheme": "cloud"}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.listen.scheme".into()]);
    assert!(
        wait_until(8, || r.root.cloud.current().is_some()).await,
        "运行中切云端旁听应按需建腿"
    );
    let listen_before = r.root.cloud.current().expect("旁听云腿应存在");

    // 会话中切回本地：旧腿停用、槽如实回本地。
    r.root.state.session_start().unwrap();
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"speak": {"scheme": "local"}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.speak.scheme".into()]);
    assert!(
        wait_until(8, || r.root.cloud_speak.current().is_none()).await,
        "切回本地后发言云腿应停用"
    );
    assert_eq!(r.root.cloud_speak.link_state().scheme, Scheme::Local);
    let listen_after = r.root.cloud.current().expect("旁听云腿应保留");
    assert!(
        std::sync::Arc::ptr_eq(&listen_before, &listen_after),
        "只切发言方向不得重建旁听云腿"
    );
}
