//! N-200：语言设反的当场提示——模式 A/键入发言强制确认（`forced=lang_mismatch`）、互换后立即按新方向、模式 B 的 [互换] 提示节流。

use ptt_core::state::{RiskReason, Trigger};
use ptt_core::Phase;
use ptt_translate::fake::Step;

use super::super::fakes::FakeSynth;
use super::super::live::EnergyCutter;
use super::super::testkit::Harness;
use super::super::{Input, Notice, SecretText, SpeakCfg};

fn is_mismatch(n: &Notice) -> bool {
    matches!(
        n,
        Notice::ConfirmRequest {
            forced: Some(RiskReason::LangMismatch),
            ..
        }
    )
}

#[tokio::test(start_paused = true)]
async fn mode_a_mic_in_peer_language_is_forced_to_confirm_with_lang_mismatch() {
    // 设置 mine=zh/peer=en，用户却说了英文：不能悄悄发出去，强制确认。
    let mut h = Harness::new(
        SpeakCfg::new("zh", "en"),
        vec![Ok("Let's start the meeting now.")],
        vec![Step::ok("Let's start the meeting now.")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_for(is_mismatch).await;
    h.settle().await;
    assert!(h.sink.samples().is_empty(), "确认前不出声");
}

#[tokio::test(start_paused = true)]
async fn swapping_langs_then_retranslate_uses_the_new_direction_immediately() {
    // 用户真实配置：mine=en/peer=zh，却说中文 → 命中 lang_mismatch；互换（Configure）后重译，同一句不再告警。
    let mut h = Harness::new(
        SpeakCfg::new("en", "zh"),
        vec![Ok("我们现在开始开会吧")],
        vec![
            Step::ok("我们现在开始开会吧"),
            Step::ok("Let's start the meeting."),
        ],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_for(is_mismatch).await;
    h.h.send(Input::Configure(Box::new(SpeakCfg::new("zh", "en"))));
    h.h.send(Input::Retranslate {
        utt_id: None,
        text_src: "我们现在开始开会吧".into(),
    });
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { dst, .. } if dst.0.starts_with("Let's")))
        .await;
    assert!(
        matches!(n, Notice::ConfirmRequest { forced: None, .. }),
        "互换后按新方向翻译，不再告警：{n:?}"
    );
    assert_eq!(h.count(is_mismatch), 1, "互换后不再强制");
}

#[tokio::test(start_paused = true)]
async fn typed_text_in_peer_language_also_gets_lang_mismatch() {
    let mut h = Harness::new(
        SpeakCfg::new("zh", "en"),
        vec![],
        vec![Step::ok("Hello everyone")],
        FakeSynth::new(24_000, 500),
    );
    h.h.send(Input::PhraseLive {
        text: SecretText("Hello everyone, shall we begin".into()),
    });
    h.wait_for(is_mismatch).await;
}

#[tokio::test(start_paused = true)]
async fn mode_a_normal_direction_is_not_flagged() {
    let mut h = Harness::new(
        SpeakCfg::new("zh", "en"),
        vec![Ok("你好，我们开始吧")],
        vec![Step::ok("Hello, shall we begin")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(
        matches!(n, Notice::ConfirmRequest { forced: None, .. }),
        "{n:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn mode_b_peer_language_sentences_hint_with_swap_only_once_per_cooldown() {
    let mut c = SpeakCfg::new("zh", "en");
    c.step.trigger = Trigger::Live;
    c.step.confirm = false;
    c.step.undo_window_ms = 0;
    c.mode = ptt_core::SpeakMode::Auto;
    let mut h = Harness::with_cutter(
        c,
        vec![
            Ok("Let's start the meeting now."),
            Ok("Please share your screen."),
        ],
        vec![],
        FakeSynth::new(24_000, 500),
        Box::new(EnergyCutter::new(0.05, 400, 200)),
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    for _ in 0..2 {
        h.h.send(Input::MicFrame {
            samples: vec![0.3; 16 * 600].into(),
            sample_rate: 16_000,
            channels: 1,
        });
        h.h.send(Input::MicFrame {
            samples: vec![0.0; 16 * 500].into(),
            sample_rate: 16_000,
            channels: 1,
        });
    }
    h.wait_for(|n| matches!(n, Notice::PersistText { .. }))
        .await;
    h.wait_for(|n| matches!(n, Notice::PersistText { .. }))
        .await;
    let swaps = h.count(|n| matches!(n, Notice::LangHint { swap: true, .. }));
    assert_eq!(swaps, 1, "两句同方向，30s 冷却内只提示一次");
    let leaked = h.saw(|n| {
        matches!(n, Notice::LangHint { expected, detected, .. } if expected.len() > 8 || detected.len() > 8)
    });
    assert!(!leaked, "提示只含语言代码，不含原文");
}
