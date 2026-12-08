//! 发言链路单测：回声门控、打断、hotkey_busy、翻译失败降级、取消、数字不一致强制确认等。

use std::time::Duration;

use ptt_core::state::{BusyReason, RiskReason};
use ptt_core::{ErrorCode, Phase, UiEvent};
use ptt_translate::fake::Step;
use ptt_translate::{TrKind, TranslateError};

use super::fakes::FakeSynth;
use super::gate::GatePath;
use super::testkit::Harness;
use super::{Input, Notice, SpeakCfg};

/// 合成 500ms@24k → 48k 双声道，含 200ms 前导：(200+500)ms * 48 * 2。
const FULL_SAMPLES: usize = 67_200;

fn cfg() -> SpeakCfg {
    SpeakCfg::new("zh", "en")
}

fn harness(asr: Vec<Result<&str, &str>>, tr: Vec<Step>) -> Harness {
    Harness::new(cfg(), asr, tr, FakeSynth::new(24_000, 500))
}

fn is_busy(r: BusyReason) -> impl Fn(&Notice) -> bool {
    move |n| *n == Notice::Ui(UiEvent::HotkeyBusy { reason: r })
}

fn is_banner(c: ErrorCode) -> impl Fn(&Notice) -> bool {
    move |n| *n == Notice::Banner(c)
}

// ───────────── 评审修复（T-0010 第 2 轮）─────────────

use std::sync::{Arc, Mutex};

use ptt_asr::AsrEngine;
use ptt_core::state::Trigger;
use ptt_core::Config;
use ptt_translate::fake::FakeTranslator;

use super::fakes::{FakeAsr, TokioSleeper, WavSink};
use super::gate::{EchoGate, GateCfg};
use super::ports::{SinkKind, SpeakError};
use super::{ticker, Actor, MonotonicClock, Msg, SpeakDeps};

const WAIT: Duration = Duration::from_secs(30);

fn mk_actor(c: SpeakCfg) -> (Actor, tokio::sync::mpsc::UnboundedReceiver<Msg>) {
    let (a, rx, _sink) = mk_actor_sink(c);
    (a, rx)
}

/// 同 `mk_actor`，并返回出口（`WavSink`）以便断言写入量。
fn mk_actor_sink(
    c: SpeakCfg,
) -> (
    Actor,
    tokio::sync::mpsc::UnboundedReceiver<Msg>,
    Arc<WavSink>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (ntx, _nrx) = tokio::sync::mpsc::unbounded_channel();
    let asr: Arc<Mutex<dyn AsrEngine + Send>> =
        Arc::new(Mutex::new(FakeAsr::new(vec![Ok("你好"), Ok("你好")])));
    let sink = Arc::new(WavSink::new(ptt_platform::OutFormat {
        sample_rate: 48_000,
        channels: 2,
    }));
    let deps = SpeakDeps {
        asr,
        translator: Arc::new(
            FakeTranslator::new(vec![Step::ok("Hello"), Step::ok("Hello")])
                .with_sleeper(Box::new(TokioSleeper)),
        ),
        tts: Arc::new(FakeSynth::new(24_000, 500)),
        sink: sink.clone(),
        preview: sink.clone(),
        clock: Arc::new(MonotonicClock::new()),
        gate: Arc::new(EchoGate::new(GateCfg::default())),
        cutter: None,
        cloud: None,
        cloud_gate: None,
    };
    (
        Actor::new(
            deps,
            c,
            tx,
            ntx,
            Arc::new(super::MicFrameQueue::new()),
            Arc::new(Mutex::new(None)),
            Arc::new(Mutex::new(None)),
        ),
        rx,
        sink,
    )
}

/// 处理队列里的消息直到满足条件（带超时）。
async fn pump(
    a: &mut Actor,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
    done: impl Fn(&Actor) -> bool,
) {
    tokio::time::timeout(WAIT, async {
        while !done(a) {
            let m = rx.recv().await.expect("channel open");
            assert!(a.handle(m));
        }
    })
    .await
    .expect("pump timed out");
}

fn tone(ms: u32) -> Input {
    Harness::tone_frame(ms)
}

mod actor_timing;
mod asr_blocking;
mod cloud_gate;
mod confirm_v2;
mod errors_stale;
mod failures;
mod gate_input;
mod incremental;
mod lang_mismatch;
mod lang_sentence;
mod latency_stages;
mod live;
mod n1121;
mod off_prompt;
mod preroll;
mod r1_fixes;
mod run_gate;
mod stream_pipeline;
