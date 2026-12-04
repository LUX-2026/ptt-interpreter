//! 发言链路：错误映射、过期回调丢弃、私有音频清理。

use super::*;

#[test]
fn speak_error_maps_to_real_error_code_and_app_error_has_no_text() {
    assert_eq!(
        SpeakError::Sink(SinkKind::DeviceLost, "x".into()).error_code(),
        ErrorCode::DeviceLost
    );
    assert_eq!(
        SpeakError::Sink(SinkKind::DriverAbsent, "x".into()).error_code(),
        ErrorCode::DriverAbsent
    );
    assert_eq!(SpeakError::Tts("x".into()).error_code(), ErrorCode::TtsFail);
}

#[tokio::test(start_paused = true)]
async fn tts_error_detail_never_carries_text() {
    let (mut a, mut rx) = mk_actor(cfg());
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 1_000 }));
    a.handle(Msg::In(tone(1000)));
    a.handle(Msg::In(Input::HotkeyReleased { now_ms: 2_000 }));
    pump(&mut a, &mut rx, |a| a.st.phase == Phase::AwaitConfirm).await;
    a.handle(Msg::In(Input::Confirm {
        utt_id: None,
        text_dst: None,
    }));
    let tag = a.tag(a.st.utt.unwrap());
    // 注入带“译文”的 TTS 错误：状态机收到的 AppError.detail 不得含该文本
    let secret = "TOP-SECRET-TRANSLATION";
    let err = SpeakError::Tts(secret.into());
    let ae = crate::speak::tts_error(&err);
    assert_eq!(ae.code, ErrorCode::TtsFail);
    assert!(!format!("{ae:?}").contains(secret));
    a.handle(Msg::TtsDone { tag, res: Err(err) });
    // 经 Actor 路径派发后，状态里也不留文本
    assert!(!format!("{:?}", a.st).contains(secret));
}

#[tokio::test(start_paused = true)]
async fn sink_failure_keeps_real_error_category() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.sink.set_fail_kind(SinkKind::DeviceLost);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_for(is_banner(ErrorCode::DeviceLost)).await;
    h.wait_phase(Phase::Idle).await;
    assert!(!h.saw(is_banner(ErrorCode::DriverNotLoaded)));
}

async fn to_outputting(a: &mut Actor, rx: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>) {
    to_outputting_at(a, rx, 1_000).await;
}

async fn to_outputting_at(
    a: &mut Actor,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
    t0: u64,
) {
    tokio::time::advance(Duration::from_secs(1)).await; // 越过回声冷却
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: t0 }));
    a.handle(Msg::In(tone(1000)));
    a.handle(Msg::In(Input::HotkeyReleased { now_ms: t0 + 1_000 }));
    pump(a, rx, |a| a.st.phase == Phase::AwaitConfirm).await;
    a.handle(Msg::In(Input::Confirm {
        utt_id: None,
        text_dst: None,
    }));
    pump(a, rx, |a| a.st.phase == Phase::Outputting).await;
}

#[tokio::test(start_paused = true)]
async fn stale_play_done_after_cancel_is_dropped() {
    let (mut a, mut rx) = mk_actor(cfg());
    to_outputting(&mut a, &mut rx).await;
    let old = a.play_seq;
    let tag = a.tag(a.st.utt.unwrap());
    // 发送中取消（票 06：此时按说话被忽略，取消仍照常打断）
    a.handle(Msg::In(Input::Cancel));
    assert_eq!(a.st.phase, Phase::Idle);
    assert!(a.play_seq > old);
    // 旧播放的迟到 PlayDone（Ok/Err 皆然）既不推进状态机，也不动回声门控
    a.handle(Msg::PlayDone {
        tag,
        seq: old,
        res: Ok(()),
    });
    a.handle(Msg::PlayDone {
        tag,
        seq: old,
        res: Err(SpeakError::Sink(SinkKind::DeviceLost, "x".into())),
    });
    assert_eq!(a.st.phase, Phase::Idle);
}

#[tokio::test(start_paused = true)]
async fn stale_play_done_after_replay_is_dropped() {
    let mut c = cfg();
    c.step.undo_window_ms = 0;
    let (mut a, mut rx) = mk_actor(c);
    to_outputting(&mut a, &mut rx).await;
    let first_seq = a.play_seq;
    pump(&mut a, &mut rx, |a| a.st.phase == Phase::Idle).await;
    assert!(a.last_played.is_some(), "Idle 后仍可 Replay");
    a.handle(Msg::In(Input::Replay));
    assert_eq!(a.st.phase, Phase::Outputting);
    assert!(a.play_seq > first_seq);
    let tag = a.tag(a.st.utt.unwrap());
    // 第一次播放的迟到 PlayDone 不得结束这次回放
    a.handle(Msg::PlayDone {
        tag,
        seq: first_seq,
        res: Ok(()),
    });
    assert_eq!(a.st.phase, Phase::Outputting);
    pump(&mut a, &mut rx, |a| a.st.phase == Phase::Idle).await;
}

#[tokio::test(start_paused = true)]
async fn private_audio_is_wiped_on_idle_cancel_and_session_end() {
    let (mut a, mut rx) = mk_actor(cfg());
    to_outputting(&mut a, &mut rx).await;
    assert!(!a.last_pcm.is_empty());
    assert!(a.last_played.is_some());
    pump(&mut a, &mut rx, |a| a.st.phase == Phase::Idle).await;
    // 回到 Idle：录音与句内缓存清空；上一句译音保留给 Replay
    assert!(a.last_pcm.is_empty() && a.buf.is_empty() && a.staged.is_none());
    assert!(a.pending.is_none());
    assert!(a.last_played.is_some());
    // Cancel：连 Replay 来源一并清空（先来一句进入 Outputting 再取消）
    to_outputting_at(&mut a, &mut rx, 100_000).await;
    a.handle(Msg::In(Input::Cancel));
    assert_eq!(a.st.phase, Phase::Idle);
    assert!(a.last_played.is_none() && a.last_pcm.is_empty());
    // 会话结束：Idle 下 SessionEnd 同样清空
    a.last_played = Some(vec![0.5; 8]);
    a.handle(Msg::In(Input::SessionEnd));
    assert!(a.last_played.is_none());
    // 清空后 Replay 不出声
    a.handle(Msg::In(Input::Replay));
    assert_eq!(a.st.phase, Phase::Idle);
}
