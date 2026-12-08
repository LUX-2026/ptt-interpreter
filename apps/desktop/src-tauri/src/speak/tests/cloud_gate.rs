//! M10-A（云端发言挂起禁开麦禁回落本地）+ M10-C（按句丢弃第 2 句、确认放行第 1 句）。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::Duration;

use ptt_asr::AsrEngine;
use ptt_core::interpreter::{
    Direction, Interpreter, InterpreterEvent, LinkMode, LinkPhase, LinkState, Provider, Scheme,
    SpeakSource,
};
use ptt_core::state::{BusyReason, Trigger};
use ptt_core::{Phase, UiEvent, UtteranceId};
use ptt_translate::fake::{FakeTranslator, Step};
use tokio::sync::mpsc;

use super::super::fakes::{FakeAsr, FakeSynth, TokioSleeper, WavSink};
use super::super::gate::{EchoGate, GateCfg};
use super::super::{
    Actor, CloudVoiceGate, Input, MonotonicClock, Msg, Notice, SpeakCfg, SpeakDeps,
};

struct SuspendedCloudLeg {
    state: Mutex<LinkState>,
    suspended: AtomicBool,
    fed_frames: AtomicUsize,
}

impl SuspendedCloudLeg {
    fn new(phase: LinkPhase, suspended: bool) -> Self {
        let mut st = LinkState::local(Direction::Speak);
        st.scheme = Scheme::Cloud;
        st.phase = phase;
        Self {
            state: Mutex::new(st),
            suspended: AtomicBool::new(suspended),
            fed_frames: AtomicUsize::new(0),
        }
    }

    fn set_state(&self, phase: LinkPhase, suspended: bool) {
        let mut st = self.state.lock().unwrap();
        st.scheme = Scheme::Cloud;
        st.phase = phase;
        self.suspended.store(suspended, Ordering::SeqCst);
    }
}

impl Interpreter for SuspendedCloudLeg {
    fn direction(&self) -> Direction {
        Direction::Speak
    }
    fn scheme(&self) -> Scheme {
        self.state.lock().unwrap().scheme
    }
    fn start(&self) {}
    fn stop(&self) {}
    fn feed_audio(&self, _pcm_16k: &[i16]) {
        self.fed_frames.fetch_add(1, Ordering::SeqCst);
    }
    fn link_state(&self) -> LinkState {
        self.state.lock().unwrap().clone()
    }
    fn subscribe(&self) -> std_mpsc::Receiver<InterpreterEvent> {
        let (_tx, rx) = std_mpsc::channel();
        rx
    }
    fn suspended(&self) -> bool {
        self.suspended.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GateOp {
    Capture(bool),
    ReleaseAll,
    ReleaseUtt(u64),
    DiscardAll,
    DiscardUtt(u64),
}

#[derive(Default)]
struct RecordingGate {
    ops: Mutex<Vec<GateOp>>,
}

impl CloudVoiceGate for RecordingGate {
    fn release(&self) {
        self.ops.lock().unwrap().push(GateOp::ReleaseAll);
    }
    fn release_utt(&self, utt_id: u64) {
        self.ops.lock().unwrap().push(GateOp::ReleaseUtt(utt_id));
    }
    fn discard(&self) {
        self.ops.lock().unwrap().push(GateOp::DiscardAll);
    }
    fn discard_utt(&self, utt_id: u64) {
        self.ops.lock().unwrap().push(GateOp::DiscardUtt(utt_id));
    }
    fn active(&self) -> bool {
        false
    }
    fn set_capture(&self, on: bool) {
        self.ops.lock().unwrap().push(GateOp::Capture(on));
    }
}

fn spawn_actor_with_cloud(
    mut cfg: SpeakCfg,
    cloud: Arc<dyn Interpreter>,
    cloud_gate: Option<Arc<dyn CloudVoiceGate>>,
) -> (
    Actor,
    mpsc::UnboundedReceiver<Msg>,
    mpsc::UnboundedReceiver<Notice>,
    Arc<WavSink>,
) {
    cfg.cloud_speak = true;
    cfg.run_enabled = true;
    cfg.tail_grace_ms = 0;
    let (tx, rx) = mpsc::unbounded_channel();
    let (ntx, nrx) = mpsc::unbounded_channel();
    let asr: Arc<Mutex<dyn AsrEngine + Send>> =
        Arc::new(Mutex::new(FakeAsr::new(vec![Ok("你好")])));
    let sink = Arc::new(WavSink::new(ptt_platform::OutFormat {
        sample_rate: 48_000,
        channels: 2,
    }));
    let deps = SpeakDeps {
        asr,
        translator: Arc::new(
            FakeTranslator::new(vec![Step::ok("Hello")]).with_sleeper(Box::new(TokioSleeper)),
        ),
        tts: Arc::new(FakeSynth::new(24_000, 500)),
        sink: sink.clone(),
        preview: sink.clone(),
        clock: Arc::new(MonotonicClock::new()),
        gate: Arc::new(EchoGate::new(GateCfg::default())),
        cutter: None,
        cloud: Some(cloud),
        cloud_gate,
    };
    let actor = Actor::new(
        deps,
        cfg,
        tx,
        ntx,
        Arc::new(super::super::MicFrameQueue::new()),
        Arc::new(Mutex::new(None)),
        Arc::new(Mutex::new(None)),
    );
    (actor, rx, nrx, sink)
}

fn drain_notices(nrx: &mut mpsc::UnboundedReceiver<Notice>) -> Vec<Notice> {
    let mut out = Vec::new();
    while let Ok(n) = nrx.try_recv() {
        out.push(n);
    }
    out
}

#[tokio::test]
async fn m10a_suspended_cloud_speak_blocks_hold_toggle_live_and_never_falls_back_to_local() {
    // 1) 待首次告知（cloud/idle + suspended）：Hold 拦截，发 CloudConsent，不开麦，不进本地 TTS。
    let leg = Arc::new(SuspendedCloudLeg::new(LinkPhase::Idle, true));
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.step.trigger = Trigger::Hold;
    let (mut actor, _rx, mut nrx, sink) = spawn_actor_with_cloud(cfg, leg.clone(), None);

    actor.handle(Msg::In(Input::HotkeyPressed { now_ms: 100 }));
    actor.handle(Msg::In(Input::MicFrame {
        samples: vec![0.25; 1600].into(),
        sample_rate: 16_000,
        channels: 1,
    }));
    actor.handle(Msg::In(Input::HotkeyReleased { now_ms: 200 }));
    tokio::time::sleep(Duration::from_millis(20)).await;

    let notices = drain_notices(&mut nrx);
    assert!(notices.contains(&Notice::Ui(UiEvent::HotkeyBusy {
        reason: BusyReason::CloudConsent,
    })));
    assert!(!notices.contains(&Notice::Capture(true)));
    assert_eq!(actor.st.phase, Phase::Idle);
    assert_eq!(leg.fed_frames.load(Ordering::SeqCst), 0);
    assert!(sink.samples().is_empty());

    // 2) fallback_local=false 降级挂起（cloud/degraded + suspended）：Toggle 拦截，发 CloudDegraded。
    let leg = Arc::new(SuspendedCloudLeg::new(LinkPhase::Degraded, true));
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.step.trigger = Trigger::Toggle;
    let (mut actor, _rx, mut nrx, sink) = spawn_actor_with_cloud(cfg, leg.clone(), None);

    actor.handle(Msg::In(Input::HotkeyPressed { now_ms: 100 }));
    actor.handle(Msg::In(Input::MicFrame {
        samples: vec![0.25; 1600].into(),
        sample_rate: 16_000,
        channels: 1,
    }));
    let notices = drain_notices(&mut nrx);
    assert!(notices.contains(&Notice::Ui(UiEvent::HotkeyBusy {
        reason: BusyReason::CloudDegraded,
    })));
    assert!(!notices.contains(&Notice::Capture(true)));
    assert_eq!(actor.st.phase, Phase::Idle);
    assert_eq!(leg.fed_frames.load(Ordering::SeqCst), 0);
    assert!(sink.samples().is_empty());

    // 3) 一直说（Trigger::Live）挂起时按 LiveToggle：发 CloudConsent/CloudDegraded，不开麦不进本地 live。
    let leg = Arc::new(SuspendedCloudLeg::new(LinkPhase::Idle, true));
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.step.trigger = Trigger::Live;
    let (mut actor, _rx, mut nrx, _sink) = spawn_actor_with_cloud(cfg, leg.clone(), None);

    actor.handle(Msg::In(Input::LiveToggle));
    let notices = drain_notices(&mut nrx);
    assert!(notices.contains(&Notice::Ui(UiEvent::HotkeyBusy {
        reason: BusyReason::CloudConsent,
    })));
    assert!(!notices.contains(&Notice::Capture(true)));
    assert!(!actor.st.live_active);

    // 4) 一直说采集中途变成挂起（CloudDegraded）：下一帧 MicFrame 立即关麦停采集、不喂云腿、不滑进本地。
    leg.set_state(LinkPhase::Live, false);
    actor.handle(Msg::In(Input::LiveToggle));
    let notices = drain_notices(&mut nrx);
    assert!(notices.contains(&Notice::Capture(true)));
    leg.set_state(LinkPhase::Degraded, true);
    actor.handle(Msg::In(Input::MicFrame {
        samples: vec![0.25; 1600].into(),
        sample_rate: 16_000,
        channels: 1,
    }));
    let notices = drain_notices(&mut nrx);
    assert!(notices.contains(&Notice::Capture(false)));
    assert_eq!(leg.fed_frames.load(Ordering::SeqCst), 0);
    assert_eq!(actor.st.phase, Phase::Idle);
}

#[tokio::test]
async fn m10c_actor_second_cloud_final_discards_only_second_and_confirm_releases_first() {
    let leg = Arc::new(SuspendedCloudLeg::new(LinkPhase::Live, false));
    let gate = Arc::new(RecordingGate::default());
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.step.trigger = Trigger::Hold;
    cfg.step.confirm = true;
    let (mut actor, _rx, mut nrx, _sink) =
        spawn_actor_with_cloud(cfg, leg, Some(gate.clone() as Arc<dyn CloudVoiceGate>));

    let src_tag = SpeakSource {
        scheme: Scheme::Cloud,
        provider: Some(Provider::Gemini),
        mode: Some(LinkMode::Translate),
    };

    actor.handle(Msg::In(Input::HotkeyPressed { now_ms: 100 }));
    actor.handle(Msg::In(Input::MicFrame {
        samples: vec![0.3; 1600].into(),
        sample_rate: 16_000,
        channels: 1,
    }));
    // 按住期间依次到达第 1 句、第 2 句定稿：必须只按句丢弃第 2 句，绝不能调用全局 `discard()`。
    actor.handle(Msg::In(Input::CloudFinal {
        utt_id: 1,
        src: "句一".into(),
        dst: Some("One".into()),
        source: src_tag,
    }));
    actor.handle(Msg::In(Input::CloudFinal {
        utt_id: 2,
        src: "句二".into(),
        dst: Some("Two".into()),
        source: src_tag,
    }));
    actor.handle(Msg::In(Input::HotkeyReleased { now_ms: 250 }));
    assert_eq!(actor.st.phase, Phase::AwaitConfirm);

    actor.handle(Msg::In(Input::Confirm {
        utt_id: Some(UtteranceId(1)),
        text_dst: None,
    }));

    let ops = gate.ops.lock().unwrap().clone();
    assert!(
        ops.contains(&GateOp::DiscardUtt(2)),
        "第 2 句必须按句丢弃: {ops:?}"
    );
    assert!(
        !ops.contains(&GateOp::DiscardAll),
        "不得调用全局 discard() 误清第 1 句: {ops:?}"
    );
    assert!(
        ops.contains(&GateOp::ReleaseUtt(1)),
        "确认后必须按句放行第 1 句: {ops:?}"
    );

    let notices = drain_notices(&mut nrx);
    assert!(notices.iter().any(|n| matches!(
        n,
        Notice::PersistText {
            utt_id: UtteranceId(1),
            source: Some(s),
            ..
        } if *s == src_tag
    )));
}

/// 票 12：云端按住说话 = 本地 `PauseListenTts` 同语义——按下即让旁听朗读让路，松手恢复。
/// 能变红的点：`start_cloud_capture` 不补 `Notice::ListenTtsPaused(true)`（本地状态机保持 Idle）。
#[tokio::test]
async fn cloud_hold_pauses_listen_tts_until_release() {
    let leg = Arc::new(SuspendedCloudLeg::new(LinkPhase::Live, false));
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.step.trigger = Trigger::Hold;
    cfg.step.confirm = false;
    let (mut actor, _rx, mut nrx, _sink) = spawn_actor_with_cloud(cfg, leg, None);

    actor.handle(Msg::In(Input::HotkeyPressed { now_ms: 100 }));
    let notices = drain_notices(&mut nrx);
    assert!(
        notices.contains(&Notice::ListenTtsPaused(true)),
        "云端按住应立即让旁听朗读让路: {notices:?}"
    );
    assert!(!notices.contains(&Notice::ListenTtsPaused(false)));

    actor.handle(Msg::In(Input::HotkeyReleased { now_ms: 250 }));
    let notices = drain_notices(&mut nrx);
    assert!(
        notices.contains(&Notice::ListenTtsPaused(false)),
        "松手（无确认）后应恢复旁听朗读: {notices:?}"
    );
}

/// 票 12：确认面板等待期间旁听朗读保持让路；发送或放弃后才恢复。
/// 能变红的点：让路状态只看采集，不看 `cloud_pending`（确认等待被提前恢复）。
#[tokio::test]
async fn cloud_confirm_wait_keeps_listen_tts_paused_until_send_or_discard() {
    let leg = Arc::new(SuspendedCloudLeg::new(LinkPhase::Live, false));
    let gate = Arc::new(RecordingGate::default());
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.step.trigger = Trigger::Hold;
    cfg.step.confirm = true;
    let (mut actor, _rx, mut nrx, _sink) =
        spawn_actor_with_cloud(cfg, leg, Some(Arc::clone(&gate) as Arc<dyn CloudVoiceGate>));
    let src_tag = SpeakSource {
        scheme: Scheme::Cloud,
        provider: Some(Provider::Gemini),
        mode: Some(LinkMode::Translate),
    };
    let cloud_final = |utterance_id: u64, src: &str, dst: &str| Input::CloudFinal {
        utt_id: utterance_id,
        src: src.into(),
        dst: Some(dst.into()),
        source: src_tag,
    };

    // 第 1 轮：按住 → 定稿 → 松手进确认面板；等待期间不得恢复朗读，发送后恢复。
    actor.handle(Msg::In(Input::HotkeyPressed { now_ms: 100 }));
    actor.handle(Msg::In(Input::MicFrame {
        samples: vec![0.3; 1_600].into(),
        sample_rate: 16_000,
        channels: 1,
    }));
    actor.handle(Msg::In(cloud_final(1, "句一", "One")));
    actor.handle(Msg::In(Input::HotkeyReleased { now_ms: 250 }));
    assert_eq!(actor.st.phase, Phase::AwaitConfirm);
    let notices = drain_notices(&mut nrx);
    assert!(
        notices.contains(&Notice::ListenTtsPaused(true)),
        "确认等待期间应保持让路: {notices:?}"
    );
    assert!(
        !notices.contains(&Notice::ListenTtsPaused(false)),
        "确认面板还没处理完，不得恢复旁听朗读: {notices:?}"
    );

    actor.handle(Msg::In(Input::Confirm {
        utt_id: Some(UtteranceId(1)),
        text_dst: None,
    }));
    let notices = drain_notices(&mut nrx);
    assert!(
        notices.contains(&Notice::ListenTtsPaused(false)),
        "发送后应恢复旁听朗读: {notices:?}"
    );

    // 第 2 轮：放弃同样要恢复（不能一直静音到下一轮）。
    actor.handle(Msg::In(Input::HotkeyPressed { now_ms: 500 }));
    actor.handle(Msg::In(Input::MicFrame {
        samples: vec![0.3; 1_600].into(),
        sample_rate: 16_000,
        channels: 1,
    }));
    actor.handle(Msg::In(cloud_final(2, "句二", "Two")));
    actor.handle(Msg::In(Input::HotkeyReleased { now_ms: 650 }));
    assert_eq!(actor.st.phase, Phase::AwaitConfirm);
    actor.handle(Msg::In(Input::Discard {
        utt_id: Some(UtteranceId(2)),
    }));
    let notices = drain_notices(&mut nrx);
    assert!(
        notices.contains(&Notice::ListenTtsPaused(false)),
        "放弃确认后应恢复旁听朗读: {notices:?}"
    );
}

/// 票 13：云端确认发送先过发送前置门——被拦时不放行译音、不落库，句子留在确认态可重试；
/// 修好虚拟麦后再点发送才放行并落库。
/// 能变红的点：`on_confirm` 先 `release_utt` + `PersistText` 再 dispatch `CloudSend`（旧顺序）。
#[tokio::test]
async fn cloud_confirm_send_gate_blocks_release_and_persist_until_fixed() {
    let leg = Arc::new(SuspendedCloudLeg::new(LinkPhase::Live, false));
    let gate = Arc::new(RecordingGate::default());
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.step.trigger = Trigger::Hold;
    cfg.step.confirm = true;
    let (mut actor, _rx, mut nrx, _sink) =
        spawn_actor_with_cloud(cfg, leg, Some(Arc::clone(&gate) as Arc<dyn CloudVoiceGate>));
    let src_tag = SpeakSource {
        scheme: Scheme::Cloud,
        provider: Some(Provider::Gemini),
        mode: Some(LinkMode::Translate),
    };

    actor.handle(Msg::In(Input::HotkeyPressed { now_ms: 100 }));
    actor.handle(Msg::In(Input::MicFrame {
        samples: vec![0.3; 1_600].into(),
        sample_rate: 16_000,
        channels: 1,
    }));
    actor.handle(Msg::In(Input::CloudFinal {
        utt_id: 1,
        src: "句一".into(),
        dst: Some("One".into()),
        source: src_tag,
    }));
    actor.handle(Msg::In(Input::HotkeyReleased { now_ms: 250 }));
    assert_eq!(actor.st.phase, Phase::AwaitConfirm);
    drain_notices(&mut nrx);

    // 面板出现后门才翻转（虚拟麦不可用）：点发送必须被拦，且不得放行/落库。
    actor.handle(Msg::In(Input::External(Box::new(
        ptt_core::Event::VirtualMicReady { ready: false },
    ))));
    actor.handle(Msg::In(Input::Confirm {
        utt_id: Some(UtteranceId(1)),
        text_dst: None,
    }));
    let notices = drain_notices(&mut nrx);
    assert_eq!(actor.st.phase, Phase::AwaitConfirm, "被门拦下应留在确认态");
    assert!(
        actor.cloud_pending.is_some(),
        "被门拦下的句子必须保留，用户处理后才能重试"
    );
    assert!(
        !notices
            .iter()
            .any(|n| matches!(n, Notice::PersistText { .. })),
        "门未过不得落库: {notices:?}"
    );
    let ops = gate.ops.lock().unwrap().clone();
    assert!(
        !ops.contains(&GateOp::ReleaseUtt(1)),
        "门未过不得放行译音: {ops:?}"
    );

    // 修好虚拟麦后再点发送：这一次才放行 + 落库。
    actor.handle(Msg::In(Input::External(Box::new(
        ptt_core::Event::VirtualMicReady { ready: true },
    ))));
    actor.handle(Msg::In(Input::Confirm {
        utt_id: Some(UtteranceId(1)),
        text_dst: None,
    }));
    let notices = drain_notices(&mut nrx);
    assert_eq!(actor.st.phase, Phase::Idle, "门过后应完成发送");
    assert!(
        notices.iter().any(|n| matches!(
            n,
            Notice::PersistText {
                utt_id: UtteranceId(1),
                ..
            }
        )),
        "门过后应落库: {notices:?}"
    );
    let ops = gate.ops.lock().unwrap().clone();
    assert!(
        ops.contains(&GateOp::ReleaseUtt(1)),
        "门过后应放行译音: {ops:?}"
    );
}
