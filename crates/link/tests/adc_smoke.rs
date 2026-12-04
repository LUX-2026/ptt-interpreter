//! 真实 ADC 冒烟（**默认不跑**；本机可测，卡 03 acceptance）。
//!
//! 前置：
//! - `gcloud auth application-default login`（ADC 文件存在）；
//! - `PTT_GEMINI_PROJECT=<项目 ID>`；
//! - `PTT_GEMINI_PCM=<16kHz/mono/s16le 原始 PCM 路径>`（用本机 TTS 生成，不使用真实会议录音）；
//! - `PTT_GEMINI_LIVE_MODEL`（可选，`live` 模式模型名；默认 `gemini-live-2.5-flash`）；
//! - 国内需 `HTTPS_PROXY=http://127.0.0.1:7897`（Clash 等）。
//!
//! 运行：`cargo nextest run -p ptt-link --run-ignored ignored-only -E 'test(adc_smoke)'`。
//! 断言只看「是否出事件」与计数，**不打印识别/翻译文本**、不播放音频。

#![allow(clippy::expect_used, clippy::panic)] // 集成测试文件：前置缺失与断言失败即 panic

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_link::assembler::{Assembler, Update};
use ptt_link::auth::AdcTokenProvider;
use ptt_link::error::LinkFailure;
use ptt_link::protocol::{
    setup_message, GeminiMode, LiveConfig, ServerEvent, CHUNK_SAMPLES, TAIL_RECEIVE_MS,
};
use ptt_link::session::{BoxFuture, Session, Transport, WireFrame};
use ptt_link::ws::{connect, WsCredential, WsTransport};
use ptt_link::TokenProvider;

/// 只记录**结构**（JSON 键名）与「是否累积式转写」判定，绝不含文本/音频值。
struct ShapeProbe<T> {
    inner: T,
    shapes: Arc<Mutex<BTreeSet<String>>>,
    /// 每路（原文/译文）出现「累积快照」的次数；0 = 增量转写，拼装可直接追加。
    cumulative: Arc<Mutex<[u32; 2]>>,
    acc: Arc<Mutex<[String; 2]>>,
}

fn shape_of(text: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return "<not-json>".to_owned();
    };
    fn keys(v: &serde_json::Value) -> String {
        match v {
            serde_json::Value::Object(m) => {
                let mut parts: Vec<String> = m.keys().cloned().collect();
                parts.sort();
                parts.join(",")
            }
            _ => "-".to_owned(),
        }
    }
    let mut out = format!("root[{}]", keys(&v));
    if let Some(sc) = v.get("serverContent") {
        out.push_str(&format!(" serverContent[{}]", keys(sc)));
        if let Some(mt) = sc.get("modelTurn") {
            out.push_str(&format!(" modelTurn[{}]", keys(mt)));
            if let Some(parts) = mt.get("parts").and_then(|p| p.as_array()) {
                for p in parts {
                    out.push_str(&format!(" part[{}]", keys(p)));
                }
            }
        }
    }
    out
}

impl<T: Transport> Transport for ShapeProbe<T> {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        self.inner.send_frame(frame)
    }

    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        Box::pin(async {
            let Some(frame) = self.inner.recv_frame().await? else {
                return Ok(None);
            };
            let WireFrame::Text(text) = &frame else {
                return Ok(Some(frame));
            };
            {
                if let Ok(mut set) = self.shapes.lock() {
                    set.insert(shape_of(text));
                }
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
                    if let Some(sc) = v.get("serverContent") {
                        for (id, lane) in ["inputTranscription", "outputTranscription"]
                            .iter()
                            .enumerate()
                        {
                            if let Some(s) = sc
                                .get(*lane)
                                .and_then(|t| t.get("text"))
                                .and_then(|t| t.as_str())
                            {
                                let Ok(mut acc) = self.acc.lock() else {
                                    continue;
                                };
                                let prev = std::mem::take(&mut acc[id]);
                                // 只有上一段足够长时「以它为前缀」才有判别力；短前缀会误报。
                                let cumulative = prev.chars().count() >= 8 && s.starts_with(&prev);
                                acc[id] = if cumulative {
                                    s.to_owned()
                                } else {
                                    format!("{prev}{s}")
                                };
                                drop(acc);
                                if cumulative {
                                    if let Ok(mut n) = self.cumulative.lock() {
                                        n[id] = n[id].saturating_add(1);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(Some(frame))
        })
    }
}

#[derive(Debug, Default)]
struct Counts {
    setup: bool,
    input_transcriptions: u32,
    output_transcriptions: u32,
    audio_frames: u32,
    audio_samples: u64,
    turns: u32,
    generation_complete: u32,
    subtitle_finals: u32,
    interrupted: u32,
    go_away: bool,
    closed: bool,
}

#[tokio::test]
#[ignore = "real Gemini ADC smoke; needs PTT_GEMINI_PROJECT + PTT_GEMINI_PCM"]
async fn adc_smoke_translate_mode_end_to_end() {
    let cfg = LiveConfig::translate(require_var("PTT_GEMINI_PROJECT"), "en");
    let counts = run_smoke(cfg, &load_pcm()).await;
    assert_common(&counts);
}

#[tokio::test]
#[ignore = "real Gemini ADC smoke; needs PTT_GEMINI_PROJECT + PTT_GEMINI_PCM"]
async fn adc_smoke_live_mode_end_to_end() {
    let mut cfg = LiveConfig::translate(require_var("PTT_GEMINI_PROJECT"), "en");
    cfg.mode = GeminiMode::Live;
    cfg.model = std::env::var("PTT_GEMINI_LIVE_MODEL")
        .unwrap_or_else(|_| "gemini-live-2.5-flash".to_owned());
    let counts = run_smoke(cfg, &load_pcm()).await;
    assert_common(&counts);
}

fn assert_common(counts: &Counts) {
    assert!(counts.setup, "未收到 setupComplete");
    assert!(
        counts.subtitle_finals > 0,
        "真实会话没有产生字幕定稿（标点 + 静音判句未生效？）"
    );
    assert!(
        counts.output_transcriptions > 0 || counts.audio_samples > 0,
        "没有译文输出（既无转写也无译音）"
    );
}

fn require_var(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("需要 {key}"))
}

fn load_pcm() -> Vec<i16> {
    let bytes = std::fs::read(require_var("PTT_GEMINI_PCM")).expect("读取 PCM 失败");
    let samples: Vec<i16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| i16::from_le_bytes(*p))
        .collect();
    assert!(!samples.is_empty(), "PCM 为空");
    samples
}

async fn run_smoke(cfg: LiveConfig, samples: &[i16]) -> Counts {
    let project = cfg.project.clone();
    let provider = AdcTokenProvider::from_default_path().expect("ADC 路径");
    let token = provider.token().await.expect("ADC token");
    let transport = connect(&cfg.location, WsCredential::Bearer(&token))
        .await
        .expect("WebSocket 连接");
    let shapes = Arc::new(Mutex::new(BTreeSet::new()));
    let cumulative = Arc::new(Mutex::new([0u32; 2]));
    let transport = ShapeProbe {
        inner: transport,
        shapes: Arc::clone(&shapes),
        cumulative: Arc::clone(&cumulative),
        acc: Arc::new(Mutex::new([String::new(), String::new()])),
    };
    let mut session: Session<ShapeProbe<WsTransport>> =
        Session::new(transport, setup_message(&cfg).expect("setup"));
    session.handshake().await.expect("setupComplete");
    assert!(session.ready());

    for chunk in samples.chunks(CHUNK_SAMPLES) {
        session.send_audio(chunk).await.expect("送音频");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    session.send_audio_end().await.expect("audio_stream_end");

    let mut counts = Counts {
        setup: session.ready(),
        ..Counts::default()
    };
    let mut assembler = Assembler::with_identity();
    let mut last_text = tokio::time::Instant::now();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(TAIL_RECEIVE_MS + 12_000);
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining.min(Duration::from_secs(2)), session.next()).await {
            Ok(Ok(Some(events))) => {
                for e in events {
                    if matches!(
                        e,
                        ServerEvent::InputTranscription(_) | ServerEvent::OutputTranscription(_)
                    ) {
                        last_text = tokio::time::Instant::now();
                    }
                    for u in assembler.on_event(&e, 0) {
                        if matches!(u, Update::Final(_)) {
                            counts.subtitle_finals += 1;
                        }
                    }
                    record(&mut counts, e);
                }
            }
            Ok(Ok(None)) => {
                counts.closed = true;
                break;
            }
            Ok(Err(err)) => {
                // 服务端在尾部窗口内关流是正常现象；其余错误让用例红。
                assert!(
                    matches!(err, LinkFailure::Drop(_)),
                    "尾部接收窗内失败：{err:?}"
                );
                counts.closed = true;
                break;
            }
            Err(_) => {}
        }
        // 静音心跳：真实服务端不发回合结束事件，靠标点 + 静音定稿。
        let idle = u64::try_from(last_text.elapsed().as_millis()).unwrap_or(u64::MAX);
        counts.subtitle_finals +=
            u32::try_from(assembler.finalize_if_idle(idle).len()).unwrap_or(u32::MAX);
    }

    eprintln!("gemini smoke ({project}) counts: {counts:?}");
    if let Ok(set) = shapes.lock() {
        for s in set.iter() {
            eprintln!("gemini shape: {s}");
        }
    }
    if let Ok(stats) = cumulative.lock() {
        // 观察项：translate = 增量 delta（应为 0）；live 的 inputTranscription = 累积快照。
        // 装配器按「长前缀 → 整段替换」处理两者，因此这里只记录、不判红。
        eprintln!(
            "gemini transcription cumulative-snapshots: source={} translation={}",
            stats[0], stats[1]
        );
    }
    counts
}

fn record(c: &mut Counts, e: ServerEvent) {
    match e {
        ServerEvent::SetupComplete => c.setup = true,
        ServerEvent::InputTranscription(_) => c.input_transcriptions += 1,
        ServerEvent::OutputTranscription(_) => c.output_transcriptions += 1,
        ServerEvent::Audio { samples, .. } => {
            c.audio_frames += 1;
            c.audio_samples += samples.len() as u64;
        }
        ServerEvent::TurnComplete => c.turns += 1,
        ServerEvent::GenerationComplete => c.generation_complete += 1,
        ServerEvent::Interrupted => c.interrupted += 1,
        ServerEvent::GoAway { .. } => c.go_away = true,
        ServerEvent::SessionResumption { .. } => {}
        // 豆包事件不参与 Gemini 的夹具统计（本文件只跑 Gemini）。
        _ => {}
    }
}
