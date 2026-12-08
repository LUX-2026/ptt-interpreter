//! R1 修复批：发言链路回归（R-A5 整句译音不留、R-A6 live 在途句取消仍落原文）。
//! 后两项直接驱动 `Actor`（子模块可访问私有字段），不起任务。

use std::sync::{Arc, Mutex};

use ptt_core::state::Trigger;
use ptt_core::UtteranceId;
use ptt_platform::OutFormat;
use ptt_translate::fake::FakeTranslator;
use tokio::sync::mpsc;

use super::super::fakes::{FakeAsr, FakeSynth, WavSink};
use super::super::gate::{EchoGate, GateCfg};
use super::super::{Actor, Input, LiveSent, MonotonicClock, Msg, Notice, SpeakCfg, SpeakDeps, Tag};

fn live_cfg() -> SpeakCfg {
    let mut c = SpeakCfg::new("zh", "en");
    c.step.trigger = Trigger::Live;
    c.step.confirm = false;
    c.step.undo_window_ms = 0;
    c.step.tts_queue_max = 3;
    c
}

fn actor() -> (Actor, mpsc::UnboundedReceiver<Notice>) {
    let sink = Arc::new(WavSink::new(OutFormat {
        sample_rate: 48_000,
        channels: 2,
    }));
    let deps = SpeakDeps {
        asr: Arc::new(Mutex::new(FakeAsr::new(vec![]))),
        translator: Arc::new(FakeTranslator::new(vec![])),
        tts: Arc::new(FakeSynth::new(24_000, 500)),
        sink: sink.clone(),
        preview: sink,
        clock: Arc::new(MonotonicClock::new()),
        gate: Arc::new(EchoGate::new(GateCfg::default())),
        cutter: None,
        cloud: None,
        cloud_gate: None,
    };
    let (tx, _rx) = mpsc::unbounded_channel();
    let (ntx, nrx) = mpsc::unbounded_channel();
    (
        Actor::new(
            deps,
            live_cfg(),
            tx,
            ntx,
            Arc::new(super::super::MicFrameQueue::new()),
            Arc::new(Mutex::new(None)),
            Arc::new(Mutex::new(None)),
        ),
        nrx,
    )
}

/// R-A5：正常播完（PlayDone）与会话结束都不留整句译音。
#[tokio::test]
async fn whole_utterance_audio_is_dropped_after_play_done_and_session_end() {
    let (mut a, _n) = actor();
    let ctx = || {
        Some(super::super::PlayCtx {
            buf: Arc::new(Mutex::new(vec![0.1_f32; 100])),
            started: tokio::time::Instant::now(),
            played_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            played_at_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            written_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pipeline_utt: None,
            wrote: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        })
    };
    a.play_ctx = ctx();
    a.play_seq = 7;
    let tag = Tag {
        gen: a.st.gen,
        utt: UtteranceId(1),
    };
    a.handle(Msg::PlayDone {
        tag,
        seq: 7,
        res: Ok(()),
    });
    assert!(a.play_ctx.is_none(), "PlayDone 后清掉整句译音");
    a.play_ctx = ctx();
    a.handle(Msg::In(Input::SessionEnd));
    assert!(a.play_ctx.is_none(), "SessionEnd 后不留整句译音");
}

/// R-A6：live 在途句（翻译未完成）被取消时，原文仍落库（译文缺失为 None）；已落库的不重复。
#[tokio::test]
async fn cancelling_live_inflight_sentences_still_persists_their_source() {
    let (mut a, mut n) = actor();
    for (id, src) in [(2_u64, "第二句"), (1, "第一句")] {
        a.live_sent.insert(
            UtteranceId(id),
            LiveSent {
                src: src.into(),
                dst: None,
                attempts: 0,
            },
        );
    }
    a.act(ptt_core::Action::CancelInflight);
    let mut persisted = Vec::new();
    while let Ok(x) = n.try_recv() {
        if let Notice::PersistText { utt_id, dst, .. } = x {
            assert!(dst.is_none());
            persisted.push(utt_id.0);
        }
    }
    assert_eq!(persisted, vec![1, 2]);
    assert!(a.live_sent.is_empty());
    // 再取消一次不重复落库。
    a.act(ptt_core::Action::CancelInflight);
    assert!(n.try_recv().is_err());
}
