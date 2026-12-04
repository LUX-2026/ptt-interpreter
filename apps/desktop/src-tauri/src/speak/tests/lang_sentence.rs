//! V2-15 / G38：`lang.per_sentence=true` 的逐句判方向（真实 actor 链路，语种统计模型 = lingua zh/en）。

use ptt_core::Phase;
use ptt_translate::fake::Step;

use super::super::fakes::FakeSynth;
use super::super::lang_dir::Uncertain;
use super::super::testkit::Harness;
use super::super::{Input, Notice, SecretText, SpeakCfg};
use ptt_core::{ErrorCode, UiEvent};

fn cfg(uncertain: Uncertain) -> SpeakCfg {
    let mut c = SpeakCfg::new("zh", "en");
    c.per_sentence = true;
    c.lang_uncertain = uncertain;
    c
}

fn is_confirm(n: &Notice) -> bool {
    matches!(n, Notice::ConfirmRequest { .. })
}

/// 用户直接说了目标语言（英文）：不调翻译，原文就是译文，不再强制“语种设反”确认。
#[tokio::test(start_paused = true)]
async fn target_language_sentence_is_sent_as_is_without_translation() {
    let mut h = Harness::new(
        cfg(Uncertain::Ask),
        vec![Ok("Let's start the meeting now.")],
        vec![Step::ok("SHOULD NOT BE USED")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    let n = h.wait_for(is_confirm).await;
    let Notice::ConfirmRequest {
        src, dst, forced, ..
    } = n
    else {
        unreachable!()
    };
    assert_eq!(dst.0, src.0, "原文即译文");
    assert_eq!(forced, None, "按句判方向后不再报“语种设反”");
    assert_eq!(h.tr.calls(), 0, "没有调用翻译");
}

/// 我的语言（中文）照常翻译；中文夹英文术语的混说也照常翻译。
#[tokio::test(start_paused = true)]
async fn my_language_and_mixed_sentences_are_translated() {
    for text in [
        "你好，我们现在开始开会吧",
        "我们把这个 service 部署到 Kubernetes 集群上然后看一下 latency 的情况",
    ] {
        let mut h = Harness::new(
            cfg(Uncertain::Ask),
            vec![Ok(text)],
            vec![Step::ok("Hello, let's begin.")],
            FakeSynth::new(24_000, 500),
        );
        h.speak(500);
        let n = h.wait_for(is_confirm).await;
        let Notice::ConfirmRequest { dst, .. } = n else {
            unreachable!()
        };
        assert_eq!(dst.0, "Hello, let's begin.", "{text}");
        assert_eq!(h.tr.calls(), 1);
    }
}

/// 打字发言同样判方向：键入英文原样发出。
#[tokio::test(start_paused = true)]
async fn typed_target_language_is_sent_as_is() {
    let mut h = Harness::new(
        cfg(Uncertain::Ask),
        vec![],
        vec![Step::ok("SHOULD NOT BE USED")],
        FakeSynth::new(24_000, 500),
    );
    h.h.send(Input::PhraseLive {
        text: SecretText("Hello everyone, shall we begin".into()),
    });
    let n = h.wait_for(is_confirm).await;
    let Notice::ConfirmRequest { dst, forced, .. } = n else {
        unreachable!()
    };
    assert_eq!(dst.0, "Hello everyone, shall we begin");
    assert_eq!(forced, None);
    assert_eq!(h.tr.calls(), 0);
}

/// 判不准（字母太少）：ask → 照常翻译 + 一次轻提示。
#[tokio::test(start_paused = true)]
async fn uncertain_ask_translates_and_hints_once() {
    let mut h = Harness::new(
        cfg(Uncertain::Ask),
        vec![Ok("好"), Ok("嗯")],
        vec![Step::ok("OK"), Step::ok("Mm")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_for(is_confirm).await;
    assert_eq!(h.tr.calls(), 1);
    assert_eq!(
        h.count(|n| matches!(n, Notice::LangHint { swap: false, .. })),
        1
    );
}

/// 判不准：keep_source → 原样发出。
#[tokio::test(start_paused = true)]
async fn uncertain_keep_source_sends_original() {
    let mut h = Harness::new(
        cfg(Uncertain::KeepSource),
        vec![Ok("好")],
        vec![Step::ok("OK")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    let n = h.wait_for(is_confirm).await;
    let Notice::ConfirmRequest { dst, .. } = n else {
        unreachable!()
    };
    assert_eq!(dst.0, "好");
    assert_eq!(h.tr.calls(), 0);
}

/// 判不准：drop → 丢弃本句（不上屏原文、不翻译、不确认），一条“没听清”横幅，回到 Idle。
#[tokio::test(start_paused = true)]
async fn uncertain_drop_discards_the_sentence() {
    let mut h = Harness::new(
        cfg(Uncertain::Drop),
        vec![Ok("好")],
        vec![Step::ok("OK")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_for(|n| *n == Notice::Banner(ErrorCode::AsrEmpty))
        .await;
    h.wait_phase(Phase::Idle).await;
    h.settle().await;
    assert_eq!(h.tr.calls(), 0);
    assert!(!h.saw(is_confirm), "不进确认窗");
    assert!(
        !h.saw(|n| matches!(n, Notice::SpeakSrc { .. })),
        "丢弃的句子不上屏原文"
    );
    // 提示：Ui 事件里没有字幕定稿
    assert!(!h.saw(|n| matches!(n, Notice::Ui(UiEvent::SubtitleFinal { .. }))));
}

/// 键盘打字的“判不准”句不丢（用户明确打的字）：drop 时照常翻译。
#[tokio::test(start_paused = true)]
async fn typed_uncertain_is_never_dropped() {
    let mut h = Harness::new(
        cfg(Uncertain::Drop),
        vec![],
        vec![Step::ok("OK")],
        FakeSynth::new(24_000, 500),
    );
    h.h.send(Input::PhraseLive {
        text: SecretText("好".into()),
    });
    let n = h.wait_for(is_confirm).await;
    let Notice::ConfirmRequest { dst, .. } = n else {
        unreachable!()
    };
    assert_eq!(dst.0, "OK");
}

/// 关闭 per_sentence：沿用旧行为——英文句强制确认“语种设反”（回归）。
#[tokio::test(start_paused = true)]
async fn per_sentence_off_keeps_the_old_mismatch_behaviour() {
    let mut c = SpeakCfg::new("zh", "en");
    c.per_sentence = false;
    let mut h = Harness::new(
        c,
        vec![Ok("Let's start the meeting now.")],
        vec![Step::ok("Let's start the meeting now.")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    let n = h.wait_for(is_confirm).await;
    assert!(
        matches!(
            n,
            Notice::ConfirmRequest {
                forced: Some(ptt_core::state::RiskReason::LangMismatch),
                ..
            }
        ),
        "{n:?}"
    );
}
