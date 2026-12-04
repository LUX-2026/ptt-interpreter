//! 发言链路：确认、取消、回声门控、打断、忙碌与短按。

use super::*;

/// 票 11：待确认没有倒计时——挂 60 秒仍在，不自动消失、不发送、不进记录。
#[tokio::test(start_paused = true)]
async fn await_confirm_stays_after_a_minute_with_no_timeout() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.wait_phase(Phase::AwaitConfirm).await;
    tokio::time::advance(Duration::from_secs(60)).await;
    h.settle().await;
    assert!(
        !h.saw(|n| matches!(n, Notice::Ui(UiEvent::Discarded { .. }))),
        "不得因时间自动丢弃"
    );
    // 60 秒后仍然接得住确认（已被丢弃的话这条输入会无处理、合成不会发生）。
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    assert_eq!(h.synth.calls(), 1, "60 秒后仍能按用户意愿发送");
    assert_eq!(h.sink.samples().len(), FULL_SAMPLES);
}

/// P1：自动发送被发送前置门拦下时，确认只用于保留句子/出安装卡，永远不丢。
#[tokio::test(start_paused = true)]
async fn gated_confirm_waits_forever_for_the_user() {
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.step.confirm = false; // 自动发送：TrOk 直接走发送前置门
    let mut h = Harness::new(
        cfg,
        vec![Ok("你好")],
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 500),
    );
    h.h.send(Input::External(Box::new(
        ptt_core::Event::VirtualMicReady { ready: false },
    )));
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::VirtualMicSetup)))
        .await;
    h.wait_phase(Phase::AwaitConfirm).await;
    tokio::time::advance(Duration::from_secs(60)).await;
    h.settle().await;
    assert!(
        !h.saw(|n| matches!(n, Notice::Ui(UiEvent::Discarded { .. }))),
        "被前置门拦下的句子不得被时间丢弃"
    );
    // 句子仍挂在那里：放弃能生效（自动丢掉的话这次放弃会无处理）。
    h.h.send(Input::Discard { utt_id: None });
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::Discarded { .. })))
        .await;
    assert_eq!(h.synth.calls(), 0, "门未过：不得合成/送出");
    assert!(h.sink.samples().is_empty());
}

/// P1（确认后再点发送被拦）：句子保留在待确认，等用户处理安装卡，不丢也不再重发确认请求。
#[tokio::test(start_paused = true)]
async fn send_blocked_by_gate_keeps_the_sentence_waiting() {
    let cfg = SpeakCfg::new("zh", "en"); // confirm=true（默认）
    let mut h = Harness::new(
        cfg,
        vec![Ok("你好")],
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 500),
    );
    h.h.send(Input::External(Box::new(
        ptt_core::Event::VirtualMicReady { ready: false },
    )));
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.wait_phase(Phase::AwaitConfirm).await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::VirtualMicSetup)))
        .await;
    tokio::time::advance(Duration::from_secs(60)).await;
    h.settle().await;
    assert!(
        !h.saw(|n| matches!(n, Notice::Ui(UiEvent::Discarded { .. }))),
        "用户点过发送但门未过：句子不能被时间丢弃"
    );
    h.h.send(Input::Discard { utt_id: None });
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::Discarded { .. })))
        .await;
    assert_eq!(h.synth.calls(), 0);
    assert!(h.sink.samples().is_empty());
}

#[tokio::test(start_paused = true)]
async fn no_auto_send_until_confirm() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.speak(500);
    let req = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(matches!(req, Notice::ConfirmRequest { forced: None, .. }));
    h.settle().await;
    // 未确认：不合成、不写虚拟麦
    assert_eq!(h.synth.calls(), 0);
    assert!(h.sink.samples().is_empty());
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    assert_eq!(h.synth.calls(), 1);
    assert_eq!(h.sink.samples().len(), FULL_SAMPLES);
}

#[tokio::test(start_paused = true)]
async fn capture_notices_bracket_the_recording_and_persist_carries_text() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    // 录音期间开过一次麦、松开后已关（StopCapture）；确认前不再开
    assert_eq!(h.count(|n| *n == Notice::Capture(true)), 1);
    assert_eq!(h.count(|n| *n == Notice::Capture(false)), 1);
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    h.settle().await;
    // 落库通知带原文/译文（Debug 脱敏：只比字符数以外的内容用解构）
    let text = h.saw(|n| {
        matches!(n, Notice::PersistText { src, dst, .. }
            if src.0 == "你好" && dst.as_ref().is_some_and(|d| d.0 == "Hello"))
    });
    assert!(text, "Persist 前应有带文本的 PersistText");
    assert!(h.saw(|n| matches!(n, Notice::Persist(_))));
}

/// N-038/S1：`MicReady` 只在 StartCapture 之后的第一个采样块到达时发一次；采集前的帧不算；每次新采集重新计。
#[tokio::test(start_paused = true)]
async fn mic_ready_fires_once_on_the_first_frame_after_capture_starts() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    // 还没开始采集：帧不触发（麦克风可能因直通常开，但不是“本次录音”的就绪信号）
    h.h.send(Harness::tone_frame(100));
    h.settle().await;
    assert_eq!(h.count(|n| *n == Notice::MicReady), 0);
    h.press();
    h.wait_phase(Phase::Capturing).await;
    assert_eq!(
        h.count(|n| *n == Notice::MicReady),
        0,
        "按下后、第一个采样块之前是“准备中”"
    );
    h.h.send(Harness::tone_frame(100));
    h.h.send(Harness::tone_frame(100));
    h.wait_for(|n| *n == Notice::MicReady).await;
    h.settle().await;
    assert_eq!(h.count(|n| *n == Notice::MicReady), 1, "同一次采集只报一次");
    // 通知顺序：先 Capture(true)（准备中），后 MicReady（开始计时）
    let order: Vec<&Notice> = h
        .seen
        .iter()
        .filter(|n| matches!(n, Notice::Capture(true) | Notice::MicReady))
        .collect();
    assert_eq!(order, vec![&Notice::Capture(true), &Notice::MicReady]);
}

#[tokio::test(start_paused = true)]
async fn cancel_while_recording_closes_the_mic() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.press();
    h.wait_phase(Phase::Capturing).await;
    assert_eq!(h.count(|n| *n == Notice::Capture(true)), 1);
    h.h.send(Input::PanicStop);
    h.wait_for(|n| *n == Notice::Capture(false)).await;
}

#[tokio::test(start_paused = true)]
async fn edited_text_is_what_gets_synthesized() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: Some("Hi there".into()),
    });
    h.wait_phase(Phase::Idle).await;
    assert_eq!(h.synth.calls(), 1);
    assert_eq!(
        h.synth.text_lens.lock().unwrap().clone(),
        vec!["Hi there".len()]
    );
}

#[tokio::test(start_paused = true)]
async fn echo_gate_mutes_both_paths_during_playback_and_cooldown() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Outputting).await;
    let gate = h.h.gate();
    // 播放中：麦克风帧被置零计数，系统声音路径同样被门控
    h.h.send(Harness::tone_frame(20));
    h.settle().await;
    assert_eq!(gate.muted_counts().0, 1);
    let mut sys = [0.4_f32; 64];
    assert!(gate.gate_samples(GatePath::System, &mut sys, h.clock_ms()));
    assert!(sys.iter().all(|s| *s == 0.0));
    // 播放结束后仍在冷却内（麦克风 100ms / 系统 400ms）
    h.wait_phase(Phase::Idle).await;
    let now = h.clock_ms();
    assert!(gate.is_muted(GatePath::Mic, now));
    assert!(gate.is_muted(GatePath::System, now + 300));
    assert!(!gate.is_muted(GatePath::Mic, now + 100));
    assert!(!gate.is_muted(GatePath::System, now + 400));
}

#[tokio::test(start_paused = true)]
async fn recording_started_inside_cooldown_is_silenced_and_not_sent_to_asr() {
    let mut h = harness(vec![Ok("你好"), Ok("不应被调用")], vec![Step::ok("Hello")]);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    // 立即再说一句：帧落在冷却内，被置零 → 视为静音，引擎不被调用
    h.speak(500);
    h.wait_for(is_banner(ErrorCode::AsrEmpty)).await;
    assert_eq!(h.asr.lock().unwrap().calls, 1);
    assert_eq!(h.tr.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn press_during_playback_is_ignored_and_playback_completes() {
    let mut h = harness(vec![Ok("第一句")], vec![Step::ok("First")]);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Outputting).await;
    // 票 06：发送中再按说话 = 忽略并提示，不覆盖、不打断。
    h.press();
    h.wait_for(is_busy(BusyReason::Processing)).await;
    h.settle().await;
    h.wait_phase(Phase::Idle).await;
    assert_eq!(h.sink.samples().len(), FULL_SAMPLES, "旧播放完整送出");
    assert!(h.saw(|n| matches!(n, Notice::Persist(_))));
}

#[tokio::test(start_paused = true)]
async fn press_while_translating_is_ignored_and_the_sentence_still_reaches_confirm() {
    // 票 06：翻译中再按不再排队，忽略并提示；原句照常译完进入待确认。
    let mut h = harness(
        vec![Ok("你好"), Ok("第二句")],
        vec![Step::ok("Hello").delayed(2_000), Step::ok("Second")],
    );
    h.speak(500);
    h.wait_phase(Phase::Translating).await;
    h.press();
    h.wait_for(is_busy(BusyReason::Processing)).await;
    let req = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(
        matches!(&req, Notice::ConfirmRequest { src, .. } if src.0 == "你好"),
        "{req:?}"
    );
    assert_eq!(h.synth.calls(), 0);
}

#[tokio::test(start_paused = true)]
async fn mute_toggle_reads_actor_state_so_rapid_presses_alternate() {
    // 回归：静音切换以 actor 里的权威值为准，连点两次必须“开→关”，不能因镜像滞后两次都成“开”。
    let mut h = harness(vec![], vec![]);
    h.h.send(Input::SpeakMuteToggle);
    h.h.send(Input::SpeakMuteToggle);
    h.h.send(Input::SpeakMuteToggle);
    h.settle().await;
    let changes: Vec<bool> = h
        .seen
        .iter()
        .filter_map(|n| match n {
            Notice::Ui(UiEvent::SpeakMuteChanged { muted }) => Some(*muted),
            _ => None,
        })
        .collect();
    assert_eq!(changes, vec![true, false, true]);
}

#[tokio::test(start_paused = true)]
async fn empty_asr_result_stops_before_translation() {
    let mut h = harness(vec![Ok("  ")], vec![Step::ok("x")]);
    h.speak(500);
    h.wait_for(is_banner(ErrorCode::AsrEmpty)).await;
    assert_eq!(h.tr.calls(), 0);
}

#[tokio::test(start_paused = true)]
async fn too_short_press_is_not_sent_to_asr() {
    let mut c = cfg();
    c.step.tap_to_lock = false;
    let mut h = Harness::new(
        c,
        vec![Ok("你好")],
        vec![Step::ok("x")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(100);
    h.settle().await;
    tokio::time::advance(Duration::from_secs(5)).await;
    h.settle().await;
    assert_eq!(h.asr.lock().unwrap().calls, 0);
    assert_eq!(h.tr.calls(), 0);
}

#[tokio::test(start_paused = true)]
async fn discard_in_await_confirm_never_speaks() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Discard { utt_id: None });
    h.wait_phase(Phase::Idle).await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 0);
    assert!(h.saw(|n| matches!(n, Notice::Ui(UiEvent::Discarded { .. }))));
}
