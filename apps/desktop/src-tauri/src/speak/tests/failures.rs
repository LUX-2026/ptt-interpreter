//! 发言链路：翻译/TTS/输出失败降级、撤销窗口、数字不一致。

use super::*;

#[tokio::test(start_paused = true)]
async fn non_retryable_translate_failure_degrades_to_banner_without_tts() {
    let mut h = harness(
        vec![Ok("你好")],
        vec![Step::err(TranslateError::new(TrKind::Auth))],
    );
    h.speak(500);
    h.wait_for(is_banner(ErrorCode::TrAuth)).await;
    h.wait_phase(Phase::Idle).await;
    assert_eq!(h.tr.calls(), 1);
    assert_eq!(h.synth.calls(), 0);
    assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
    assert!(h.sink.samples().is_empty());
}

#[tokio::test(start_paused = true)]
async fn retryable_translate_failure_degrades_once_then_gives_up_without_stacked_retries() {
    let net = || Step::err(TranslateError::new(TrKind::Net));
    let mut h = harness(vec![Ok("你好")], vec![net(), net(), net()]);
    h.speak(500);
    h.wait_for(is_banner(ErrorCode::TrNet)).await;
    h.wait_phase(Phase::Idle).await;
    // 性能包 E：流式尝试 1 次 + 非流式降级重试 1 次（`translate_speak`），状态机不再叠加退避重试（总预算 12 s）。
    assert_eq!(h.tr.calls(), 2, "流式尝试 + 非流式降级各 1 次");
    assert_eq!(h.synth.calls(), 0);
}

#[tokio::test(start_paused = true)]
async fn transient_translate_failure_recovers_after_retry() {
    let mut h = harness(
        vec![Ok("你好")],
        vec![
            Step::err(TranslateError::new(TrKind::Timeout)),
            Step::ok("Hello"),
        ],
    );
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert_eq!(h.tr.calls(), 2);
    assert!(!h.saw(|n| matches!(n, Notice::Banner(_))));
}

#[tokio::test(start_paused = true)]
async fn cancel_while_translating_drops_late_result() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello").delayed(5_000)]);
    h.speak(500);
    h.wait_phase(Phase::Translating).await;
    h.h.send(Input::Cancel);
    h.wait_phase(Phase::Idle).await;
    tokio::time::advance(Duration::from_secs(30)).await;
    h.settle().await;
    assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
    assert_eq!(h.synth.calls(), 0);
}

#[tokio::test(start_paused = true)]
async fn cancel_while_outputting_stops_playback() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Outputting).await;
    h.settle().await;
    h.h.send(Input::Cancel);
    h.wait_phase(Phase::Idle).await;
    let len = h.sink.samples().len();
    assert!(len < FULL_SAMPLES);
    assert!(h.sink.clear_count() >= 1);
    // N-029：播放中取消补 20ms 线性淡出尾，波形收在 0 而不是硬切。
    let tail = h.sink.samples();
    assert!(
        tail.last().is_some_and(|s| s.abs() < 1e-3),
        "尾样本应淡到 0"
    );
    assert!(!h.h.gate().is_muted(GatePath::Mic, h.clock_ms()));
    tokio::time::advance(Duration::from_secs(10)).await;
    h.settle().await;
    assert_eq!(h.sink.samples().len(), len, "取消后不得再写入");
}

#[tokio::test(start_paused = true)]
async fn auto_send_goes_straight_to_output_without_undo_window() {
    // 票 06：confirm=false（自动发送）跳过确认直接送出，不进入 Holding 撤回窗口。
    let mut c = cfg();
    c.step.confirm = false;
    let mut h = Harness::new(
        c.clone(),
        vec![Ok("你好"), Ok("再来")],
        vec![Step::ok("Hello"), Step::ok("Again")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_phase(Phase::Outputting).await;
    assert!(
        !h.saw(|n| matches!(n, Notice::Phase(Phase::Holding))),
        "自动发送不提供撤回"
    );
    h.wait_phase(Phase::Idle).await;
    assert_eq!(h.sink.samples().len(), FULL_SAMPLES, "自动发送完整播放");
}

#[tokio::test(start_paused = true)]
async fn number_mismatch_forces_confirm_even_when_auto_send() {
    let mut c = cfg();
    c.step.confirm = false;
    let mut h = Harness::new(
        c,
        vec![Ok("现场有100个人")],
        vec![Step::ok("There are 10 people")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(matches!(
        n,
        Notice::ConfirmRequest {
            forced: Some(RiskReason::Number),
            ..
        }
    ));
    h.settle().await;
    assert_eq!(h.synth.calls(), 0, "强制确认前不得合成");
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: Some("There are 100 people".into()),
    });
    h.wait_phase(Phase::Idle).await;
    assert_eq!(h.sink.samples().len(), FULL_SAMPLES);
}

#[tokio::test(start_paused = true)]
async fn consistent_numbers_auto_send_without_confirm() {
    let mut c = cfg();
    c.step.confirm = false;
    c.step.undo_window_ms = 0;
    let mut h = Harness::new(
        c,
        vec![Ok("现场有100个人")],
        vec![Step::ok("There are 100 people")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_phase(Phase::Idle).await;
    assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
    assert_eq!(h.sink.samples().len(), FULL_SAMPLES);
}

#[tokio::test(start_paused = true)]
async fn tts_failure_degrades_to_fixed_voice_then_plays() {
    use ptt_core::VoiceKind;
    let mut h = Harness::new(
        cfg(),
        vec![Ok("你好")],
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 500).with_failures(vec![true]),
    );
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    assert_eq!(
        h.synth.voices_used(),
        vec![VoiceKind::Cloned, VoiceKind::Fixed]
    );
    assert!(h.saw(|n| *n == Notice::TtsDegraded));
    assert_eq!(h.sink.samples().len(), FULL_SAMPLES);
}

#[tokio::test(start_paused = true)]
async fn tts_failing_twice_shows_banner_and_returns_to_idle() {
    let mut h = Harness::new(
        cfg(),
        vec![Ok("你好")],
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 500).with_failures(vec![true, true]),
    );
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_for(is_banner(ErrorCode::TtsFail)).await;
    h.wait_phase(Phase::Idle).await;
    assert!(h.sink.samples().is_empty());
}

#[tokio::test(start_paused = true)]
async fn sink_failure_reports_driver_and_releases_gate() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.sink.set_fail(true);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_for(is_banner(ErrorCode::DriverNotLoaded)).await;
    h.wait_phase(Phase::Idle).await;
    assert!(!h.h.gate().is_playing());
}

#[tokio::test(start_paused = true)]
async fn cancel_while_awaiting_confirm_reports_cancelled_outcome() {
    // G19：确认窗口里按取消 = 用户取消了这一句 → `cancelled`（不是撤回）。
    let mut h = Harness::new(
        cfg(),
        vec![Ok("你好")],
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Cancel);
    h.wait_phase(Phase::Idle).await;
    h.settle().await;
    assert!(h.saw(|n| matches!(
        n,
        Notice::Outcome {
            outcome: "cancelled",
            ..
        }
    )));
    assert!(!h.saw(|n| matches!(
        n,
        Notice::Outcome {
            outcome: "undone",
            ..
        }
    )));
}
