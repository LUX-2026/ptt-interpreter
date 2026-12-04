//! V2-5 确认窗补完：真“重录”、预计时长/音色/语速填充、本句音色/语速覆盖、回译核对（真实发言 actor + Harness）。

use ptt_core::state::Trigger;
use ptt_core::{Phase, UiEvent};
use ptt_translate::fake::Step;
use ptt_translate::{TrKind, TranslateError};

use super::*;
use crate::speak::{SecretText, UttOverride, UttVoice};

fn two_sentences() -> Harness {
    Harness::new(
        cfg(),
        vec![Ok("第一句"), Ok("第二句")],
        vec![Step::ok("First"), Step::ok("Second")],
        FakeSynth::new(24_000, 500),
    )
}

#[tokio::test(start_paused = true)]
async fn confirm_request_carries_real_estimate_voice_label_and_rate() {
    let mut c = cfg();
    c.voice_speed = 1.2;
    let mut h = Harness::new(
        c,
        vec![Ok("我们明天下午三点开始开会")],
        vec![Step::ok("We will start the meeting at three tomorrow")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    let Notice::ConfirmRequest {
        est_seconds,
        voice,
        rate,
        ..
    } = n
    else {
        panic!("expected confirm request");
    };
    assert_eq!(voice.as_deref(), Some("固定音色"));
    assert_eq!(rate, Some(f64::from(1.2_f32)));
    // 8 个词 + 1 个数字字符 → 估算按语速 1.2 折算，且明显大于 0
    let est = est_seconds.expect("has estimate");
    assert!(est > 2.0 && est < 4.0, "{est}");
}

#[tokio::test(start_paused = true)]
async fn confirm_request_without_clone_says_fixed_voice_and_subtitle_only_has_no_extras() {
    let mut h = two_sentences();
    h.speak(500);
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    let Notice::ConfirmRequest { voice, rate, .. } = n else {
        panic!()
    };
    assert_eq!(voice.as_deref(), Some("固定音色"));
    assert_eq!(rate, Some(1.0));

    let mut sub = cfg();
    sub.step.speak_output = ptt_core::state::OutputMode::Subtitle;
    let mut h = Harness::new(
        sub,
        vec![Ok("第一句")],
        vec![Step::ok("First")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    let Notice::ConfirmRequest {
        est_seconds,
        voice,
        rate,
        ..
    } = n
    else {
        panic!()
    };
    assert_eq!((est_seconds, voice, rate), (None, None, None));
}

#[tokio::test(start_paused = true)]
async fn rerecord_discards_and_starts_a_hands_free_capture_in_hold_mode() {
    let mut c = cfg();
    c.step.trigger = Trigger::Hold;
    let mut h = Harness::new(
        c,
        vec![Ok("第一句"), Ok("第二句")],
        vec![Step::ok("First"), Step::ok("Second")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Rerecord { utt_id: None });
    // 丢弃本句：发 Discarded，开麦并进入免按住的锁定录音
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::DiscardedForRerecord { .. })))
        .await;
    h.wait_for(|n| *n == Notice::Capture(true)).await;
    h.wait_phase(Phase::Locked).await;
    // 说话后再按一次发言键结束 → 识别 → 第二句确认请求（没有人按住过键）
    h.h.send(Harness::tone_frame(1000));
    h.press();
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(matches!(n, Notice::ConfirmRequest { dst, .. } if dst.0 == "Second"));
    // 第一句没有被说出口
    assert_eq!(h.synth.calls(), 0);
}

#[tokio::test(start_paused = true)]
async fn rerecord_in_toggle_mode_starts_capturing_and_off_mode_only_discards() {
    let mut c = cfg();
    c.step.trigger = Trigger::Toggle;
    let mut h = Harness::new(
        c,
        vec![Ok("第一句")],
        vec![Step::ok("First")],
        FakeSynth::new(24_000, 500),
    );
    // toggle：按一次开始，再按一次结束
    h.press();
    h.release(0);
    h.h.send(Harness::tone_frame(1000));
    h.skip(500);
    h.press();
    h.release(0);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Rerecord { utt_id: None });
    h.wait_phase(Phase::Capturing).await;

    let mut c = cfg();
    c.step.trigger = Trigger::Off;
    let mut h = Harness::new(c, vec![], vec![], FakeSynth::new(24_000, 500));
    h.h.send(Input::Rerecord { utt_id: None }); // Idle + off：什么都不发生
    h.settle().await;
    assert!(!h.saw(|n| *n == Notice::Capture(true)));
}

#[tokio::test(start_paused = true)]
async fn utt_override_applies_to_that_sentence_only() {
    let mut h = two_sentences();
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::SetUttOverride(UttOverride {
        voice: Some(UttVoice::Fixed),
        rate: Some(0.9),
    }));
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    // 第二句不带覆盖：恢复按设置（先等回声门控放开）
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    h.skip(1_000);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;

    let ov = h.synth.overrides.lock().unwrap().clone();
    assert_eq!(ov, vec![Some(0.9), None]);
    let voices = h.synth.voices_used();
    assert_eq!(voices[0], ptt_core::VoiceKind::Fixed);
}

#[tokio::test(start_paused = true)]
async fn utt_override_fixed_and_system_pick_those_engines_and_discard_clears_it() {
    for (v, want) in [
        (UttVoice::Fixed, ptt_core::VoiceKind::Fixed),
        (UttVoice::System, ptt_core::VoiceKind::System),
    ] {
        let mut h = two_sentences();
        h.speak(500);
        h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        h.h.send(Input::SetUttOverride(UttOverride {
            voice: Some(v),
            rate: None,
        }));
        h.h.send(Input::Confirm {
            utt_id: None,
            text_dst: None,
        });
        h.wait_phase(Phase::Idle).await;
        assert_eq!(h.synth.voices_used(), vec![want]);
    }
    // 设了覆盖又丢弃：不会漏到下一句
    let mut h = two_sentences();
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::SetUttOverride(UttOverride {
        voice: Some(UttVoice::System),
        rate: Some(1.3),
    }));
    h.h.send(Input::Discard { utt_id: None });
    h.wait_phase(Phase::Idle).await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    h.skip(1_000);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    assert_eq!(h.synth.overrides.lock().unwrap().clone(), vec![None]);
}

#[test]
fn override_parsing_rejects_garbage() {
    assert_eq!(UttOverride::parse_voice(None), Ok(None));
    assert_eq!(UttOverride::parse_voice(Some("")), Ok(None));
    assert_eq!(
        UttOverride::parse_voice(Some("fixed")),
        Ok(Some(UttVoice::Fixed))
    );
    for bad in ["pack:", "pack:../x", "pack:A", "loud", "Fixed"] {
        assert!(UttOverride::parse_voice(Some(bad)).is_err(), "{bad}");
    }
    assert_eq!(UttOverride::parse_rate(Some(1.0)), Ok(Some(1.0)));
    for bad in [0.69, 1.51, f64::NAN, f64::INFINITY] {
        assert!(UttOverride::parse_rate(Some(bad)).is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn backtranslation_goes_peer_to_mine_and_returns_text_asynchronously() {
    let mut h = Harness::new(
        cfg(),
        vec![Ok("第一句")],
        vec![Step::ok("First"), Step::ok("第一句话")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Backtranslate {
        utt_id: 1,
        text: SecretText("First".into()),
    });
    let n = h
        .wait_for(|n| matches!(n, Notice::Backtranslation { .. }))
        .await;
    assert!(
        matches!(&n, Notice::Backtranslation { utt_id, text: Some(t) }
        if utt_id.0 == 1 && t.0 == "第一句话")
    );
    // 第二次翻译请求是 en→zh（译文从对方语言译回我的语言）
    assert_eq!(h.tr.lang_pairs()[1], ("en".to_string(), "zh".to_string()));
    // 回译不改变确认状态：窗口仍在等用户
    assert!(!h.saw(|n| *n == Notice::Phase(Phase::Idle)));
}

#[tokio::test(start_paused = true)]
async fn backtranslation_failure_is_silent_none_and_newer_request_supersedes_older() {
    let mut h = Harness::new(
        cfg(),
        vec![Ok("第一句")],
        vec![
            Step::ok("First"),
            Step::err(TranslateError::new(TrKind::Unconfigured)),
            Step::ok("旧的").delayed(500),
            Step::ok("新的"),
        ],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Backtranslate {
        utt_id: 1,
        text: SecretText("First".into()),
    });
    let n = h
        .wait_for(|n| matches!(n, Notice::Backtranslation { .. }))
        .await;
    assert!(matches!(n, Notice::Backtranslation { text: None, .. }));

    // 连发两次：只有最新一次的结果会通知
    h.h.send(Input::Backtranslate {
        utt_id: 1,
        text: SecretText("First".into()),
    });
    // 让第一次请求先开跑（脚本里它拿到“旧的”，延迟 500ms），再发第二次
    h.settle().await;
    h.h.send(Input::Backtranslate {
        utt_id: 1,
        text: SecretText("First!".into()),
    });
    let n = h
        .wait_for(|n| matches!(n, Notice::Backtranslation { .. }))
        .await;
    assert!(matches!(&n, Notice::Backtranslation { text: Some(t), .. } if t.0 == "新的"));
    h.settle().await;
    assert_eq!(
        h.count(|n| matches!(n, Notice::Backtranslation { .. })),
        2,
        "失败一次 + 最新一次，旧请求不通知"
    );
}

// ───────── N-862：确认期间再按住说话 = 重录（真实发言 actor） ─────────

fn two_sentences_with(c: crate::speak::SpeakCfg) -> Harness {
    Harness::new(
        c,
        vec![Ok("第一句"), Ok("第二句")],
        vec![Step::ok("First"), Step::ok("Second")],
        FakeSynth::new(24_000, 500),
    )
}

#[tokio::test(start_paused = true)]
async fn pressing_hold_key_while_confirm_open_discards_old_draft_and_records_again() {
    let mut c = cfg();
    c.step.trigger = Trigger::Hold;
    let mut h = two_sentences_with(c);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.wait_phase(Phase::AwaitConfirm).await;
    // 确认窗开着：再按住 → 旧稿丢弃 + 重新开麦 + 按住录音（Capturing，不是锁定）
    let opens_before = h.count(|n| *n == Notice::Capture(true));
    h.press();
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::DiscardedForRerecord { .. })))
        .await;
    h.wait_phase(Phase::Capturing).await;
    h.settle().await;
    assert_eq!(h.count(|n| *n == Notice::Capture(true)), opens_before + 1);
    // 松开 → 识别/翻译 → 第二稿的确认请求（旧稿 "First" 从未被说出口）
    h.h.send(Harness::tone_frame(1000));
    h.release(500);
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(matches!(n, Notice::ConfirmRequest { dst, .. } if dst.0 == "Second"));
    assert_eq!(h.synth.calls(), 0);
    h.settle().await;
    // 麦已再次释放：开了几次就关了几次
    assert_eq!(
        h.count(|n| *n == Notice::Capture(true)),
        h.count(|n| *n == Notice::Capture(false))
    );
    // 重复点“发送”幂等：第一击生效，第二击无副作用
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.settle().await;
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 1, "同一稿只合成一次");
}

#[tokio::test(start_paused = true)]
async fn after_discarding_the_confirm_window_the_next_hold_press_records_again() {
    let mut c = cfg();
    c.step.trigger = Trigger::Hold;
    let mut h = two_sentences_with(c);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Discard { utt_id: None }); // 关闭/Esc/不说了
    h.wait_phase(Phase::Idle).await;
    h.speak(500);
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(matches!(n, Notice::ConfirmRequest { dst, .. } if dst.0 == "Second"));
}

#[tokio::test(start_paused = true)]
async fn toggle_press_while_confirm_open_also_rerecords() {
    let mut c = cfg();
    c.step.trigger = Trigger::Toggle;
    let mut h = two_sentences_with(c);
    h.press();
    h.release(0);
    h.h.send(Harness::tone_frame(1000));
    h.skip(500);
    h.press();
    h.release(0);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.skip(500);
    h.press();
    h.release(0);
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::DiscardedForRerecord { .. })))
        .await;
    h.wait_phase(Phase::Capturing).await;
}

// ───────── N-940：重录多轮循环 / 竞态（真实发言 actor） ─────────

/// 确认窗开着时反复“按住→太快松开（过短，丢弃）”20 轮：每条路径都回到可再说话的空闲，
/// 麦克风流开几次关几次（不泄漏），最后一句仍能正常出确认稿。
#[tokio::test(start_paused = true)]
async fn twenty_rerecord_rounds_with_short_taps_release_the_mic_every_time() {
    let mut c = cfg();
    c.step.trigger = Trigger::Hold;
    c.step.tap_to_lock = false; // 关掉“轻点锁定”，过短的按住就是被丢弃
    let mut asr = Vec::new();
    let mut tr = Vec::new();
    for _ in 0..21 {
        asr.push(Ok("一句"));
        tr.push(Step::ok("One"));
    }
    let mut h = Harness::new(c, asr, tr, FakeSynth::new(24_000, 500));
    for round in 0..20 {
        h.speak(500);
        h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        h.wait_phase(Phase::AwaitConfirm).await;
        // 确认期间再按住 → 顶替；太快松开（≤ 最短录音）→ 丢弃，回空闲
        h.press();
        h.wait_phase(Phase::Capturing).await;
        h.release(50);
        h.wait_phase(Phase::Idle).await;
        h.settle().await;
        assert_eq!(
            h.count(|n| *n == Notice::Capture(true)),
            h.count(|n| *n == Notice::Capture(false)),
            "第 {round} 轮后麦克风必须已释放"
        );
    }
    // 之后仍能正常说一句并拿到确认稿
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.wait_phase(Phase::AwaitConfirm).await;
}

/// 竞态：确认期间按下发言键的同一时刻，窗口里的“发送/不说了/重录”迟到——全部是无副作用的过期事件，
/// 不会把新开的录音打断或误发旧稿。
#[tokio::test(start_paused = true)]
async fn stale_confirm_events_after_press_rerecord_do_not_disturb_the_new_recording() {
    let mut c = cfg();
    c.step.trigger = Trigger::Hold;
    let mut h = two_sentences_with(c);
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.wait_phase(Phase::AwaitConfirm).await;
    h.press();
    h.wait_phase(Phase::Capturing).await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.h.send(Input::Discard { utt_id: None });
    h.h.send(Input::Rerecord { utt_id: None });
    h.settle().await;
    assert_eq!(h.synth.calls(), 0, "旧稿没有被误发");
    // 新录音正常结束 → 出新稿
    h.h.send(Harness::tone_frame(1000));
    h.release(500);
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(matches!(n, Notice::ConfirmRequest { dst, .. } if dst.0 == "Second"));
}
