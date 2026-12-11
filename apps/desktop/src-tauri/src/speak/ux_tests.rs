//! T-0032 会中体验：Actor 层用例（撤回窗口、一键全停、串音、数字读法、预告语）。
//! 状态机本身的用例在 `ptt-core` 的 `ptt_ux` 测试里；这里验证 Actor 把它们接到 IO 上。

use std::time::Duration;

use ptt_core::flags::Disclosure;
use ptt_core::state::RiskReason;
use ptt_core::{ErrorCode, Phase, UiEvent};
use ptt_translate::fake::Step;

use super::fakes::FakeSynth;
use super::testkit::Harness;
use super::{Input, Notice, SecretText, SpeakCfg};

fn auto_cfg() -> SpeakCfg {
    let mut c = SpeakCfg::new("zh", "en");
    c.step.confirm = false;
    c
}

fn harness(c: SpeakCfg, asr: Vec<Result<&str, &str>>, tr: Vec<Step>) -> Harness {
    Harness::new(c, asr, tr, FakeSynth::new(24_000, 500))
}

#[tokio::test(start_paused = true)]
async fn ptt_ux_actor_panic_silences_output_within_150ms_and_ptt_unlocks() {
    let mut c = SpeakCfg::new("zh", "en");
    c.step.confirm = true;
    let mut h = harness(
        c,
        vec![Ok("你好"), Ok("再来")],
        vec![Step::ok("Hello"), Step::ok("Again")],
    );
    h.speak(500);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Outputting).await;
    h.settle().await;
    let before_panic = h.sink.samples().len();
    let clears = h.sink.clear_count();
    h.h.send(Input::PanicStop);
    h.wait_phase(Phase::Idle).await;
    h.settle().await;
    assert!(h.saw(|n| *n == Notice::Ui(UiEvent::OutputLocked)));
    assert!(h.sink.clear_count() > clears, "全停必须清空输出缓冲");
    let at_panic = h.sink.samples().len();
    assert!(at_panic >= before_panic);
    // 之后任何时刻（含 150ms 内与更久）输出都不再增长。
    tokio::time::advance(Duration::from_millis(150)).await;
    h.settle().await;
    assert_eq!(
        h.sink.samples().len(),
        at_panic,
        "150ms 内输出归零且不再写入"
    );
    tokio::time::advance(Duration::from_secs(5)).await;
    h.settle().await;
    assert_eq!(h.sink.samples().len(), at_panic);
    // PTT 再按：解除锁定并开始新一句。
    h.speak(500);
    h.wait_for(|n| *n == Notice::Ui(UiEvent::OutputUnlocked))
        .await;
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    assert!(h.sink.samples().len() > at_panic, "解除后可正常发声");
}

#[tokio::test(start_paused = true)]
async fn ptt_ux_actor_crosstalk_forces_confirm_and_hints_headphones() {
    let mut h = harness(
        auto_cfg(),
        vec![Ok("let us review the budget for next quarter")],
        vec![Step::ok("让我们回顾下个季度的预算")],
    );
    // 对方刚说过几乎同样的话（外放漏进麦）。
    h.h.send(Input::PeerText {
        text: SecretText("Let us review the budget for next quarter.".into()),
    });
    h.speak(500);
    let req = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(matches!(
        req,
        Notice::ConfirmRequest {
            forced: Some(RiskReason::CrossTalk),
            ..
        }
    ));
    h.wait_for(|n| *n == Notice::Banner(ErrorCode::DeviceSame))
        .await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 0, "强制确认前不得合成");
}

#[tokio::test(start_paused = true)]
async fn ptt_ux_actor_number_mismatch_forces_confirm_with_highlights() {
    let mut h = harness(
        auto_cfg(),
        vec![Ok("现场有100个人，预算3.5万")],
        vec![Step::ok("There are 10 people, budget 3,500")],
    );
    h.speak(500);
    let req = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    let Notice::ConfirmRequest {
        forced, highlights, ..
    } = req
    else {
        panic!("not confirm");
    };
    assert_eq!(forced, Some(RiskReason::Number));
    let hl: Vec<String> = highlights.into_iter().map(|s| s.0).collect();
    for v in ["100", "35000", "10", "3500"] {
        assert!(hl.contains(&v.to_string()), "{v} 应被高亮：{hl:?}");
    }
    h.settle().await;
    assert_eq!(h.synth.calls(), 0, "强制确认前不得合成");
    assert!(
        format!("{:?}", h.seen).find("100").is_none(),
        "通知 Debug 不得带出文本/数值"
    );
}

#[tokio::test(start_paused = true)]
async fn ptt_ux_actor_unrelated_speech_is_not_flagged_as_crosstalk() {
    let mut c = auto_cfg();
    c.step.undo_window_ms = 0;
    let mut h = harness(
        c,
        vec![Ok("我想补充一点")],
        vec![Step::ok("I want to add one thing")],
    );
    h.h.send(Input::PeerText {
        text: SecretText("Let us review the budget for next quarter.".into()),
    });
    h.speak(500);
    h.wait_phase(Phase::Idle).await;
    assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
    assert_eq!(h.synth.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn ptt_ux_actor_numeric_norm_changes_spoken_text_only() {
    let text = "There are 100 people";
    let spoken = "There are one hundred people";
    let mut c = auto_cfg();
    c.step.undo_window_ms = 0;
    let mut h = harness(c.clone(), vec![Ok("现场有100个人")], vec![Step::ok(text)]);
    h.speak(500);
    h.wait_phase(Phase::Idle).await;
    assert_eq!(
        h.synth.text_lens.lock().unwrap().clone(),
        vec![spoken.chars().count()],
        "朗读用文本经数字归一化"
    );
    // 关闭 audio.normalize_numbers：原样合成。
    c.ux.normalize_numbers = false;
    let mut h2 = harness(c, vec![Ok("现场有100个人")], vec![Step::ok(text)]);
    h2.speak(500);
    h2.wait_phase(Phase::Idle).await;
    assert_eq!(
        h2.synth.text_lens.lock().unwrap().clone(),
        vec![text.chars().count()]
    );
}

#[tokio::test(start_paused = true)]
async fn ptt_ux_actor_disclosure_default_asks_and_never_auto_plays() {
    let mut c = auto_cfg();
    c.step.undo_window_ms = 0;
    assert_eq!(c.ux.disclosure, Disclosure::Ask, "默认询问");
    let mut h = harness(
        c,
        vec![Ok("第一句"), Ok("第二句")],
        vec![Step::ok("First"), Step::ok("Second")],
    );
    h.speak(500);
    h.wait_for(|n| *n == Notice::DisclosureAsk).await;
    h.wait_phase(Phase::Idle).await;
    assert_eq!(
        h.synth.text_lens.lock().unwrap().clone(),
        vec!["First".len()],
        "询问不等于自动播放：第一句不带预告语"
    );
    // 用户选择播放：下一句前置说明（询问只发一次）。
    h.h.send(Input::DisclosureAnswer { play: true });
    // 越过回声冷却再说下一句（冷却内的麦克风帧会被置零）。
    tokio::time::advance(Duration::from_secs(1)).await;
    h.settle().await;
    h.speak(500);
    h.wait_phase(Phase::Outputting).await;
    h.wait_phase(Phase::Idle).await;
    let lens = h.synth.text_lens.lock().unwrap().clone();
    assert_eq!(lens.len(), 2);
    assert!(lens[1] > "Second".len() + 20, "前置了预告语：{lens:?}");
    assert_eq!(h.count(|n| *n == Notice::DisclosureAsk), 1);
}

#[tokio::test(start_paused = true)]
async fn ptt_ux_actor_disclosure_auto_prefixes_first_cloned_sentence_once() {
    let mut c = auto_cfg();
    c.step.undo_window_ms = 0;
    c.ux.disclosure = Disclosure::Auto;
    let mut h = harness(
        c,
        vec![Ok("第一句"), Ok("第二句")],
        vec![Step::ok("First"), Step::ok("Second")],
    );
    h.speak(500);
    h.wait_phase(Phase::Idle).await;
    tokio::time::advance(Duration::from_secs(1)).await;
    h.settle().await;
    h.speak(500);
    h.wait_phase(Phase::Outputting).await;
    h.wait_phase(Phase::Idle).await;
    let lens = h.synth.text_lens.lock().unwrap().clone();
    assert!(lens[0] > "First".len() + 20, "自动模式：首句前置预告语");
    assert_eq!(lens[1], "Second".len(), "只播一次");
    assert!(!h.saw(|n| *n == Notice::DisclosureAsk));
}

#[tokio::test(start_paused = true)]
async fn ptt_ux_actor_disclosure_off_never_prefixes() {
    let mut c = auto_cfg();
    c.step.undo_window_ms = 0;
    c.ux.disclosure = Disclosure::Off;
    let mut h = harness(c, vec![Ok("第一句")], vec![Step::ok("First")]);
    h.speak(500);
    h.wait_phase(Phase::Idle).await;
    assert_eq!(
        h.synth.text_lens.lock().unwrap().clone(),
        vec!["First".len()]
    );
    assert!(!h.saw(|n| *n == Notice::DisclosureAsk));
}

/// P1-2：询问没得到答复 → 不播预告语（任何一句都不带前缀）、不记“已问”（`is_resolved` 仍 false）；
/// 答复之后才算处理完，本场不再问。用真实 `MeetingUx::prepare_tts`（actor 里 `StartTts` 调的就是它）。
#[test]
fn ptt_ux_unanswered_disclosure_ask_is_not_marked_asked_and_never_prefixes() {
    use ptt_core::ptt_ux::disclosure::ASK_REPEAT_EVERY;
    use ptt_core::VoiceKind;
    let cfg = super::ux::UxCfg::default();
    assert_eq!(cfg.disclosure, Disclosure::Ask);
    let mut ux = super::ux::MeetingUx::new(&ptt_core::Lang("en".into()));
    let mut asks = 0;
    for i in 0..(ASK_REPEAT_EVERY * 2) {
        let p = ux.prepare_tts(&cfg, "Hello", VoiceKind::Cloned, false);
        assert_eq!(p.text, "Hello", "第 {i} 句：没答复不得自动带预告语");
        asks += u32::from(p.ask_disclosure);
    }
    assert_eq!(asks, 2, "没答复：按节流重问，而不是只问一次后永不再问");
    // 答复“不播”：之后不再问。
    ux.answer_disclosure(false);
    assert!(
        !ux.prepare_tts(&cfg, "Hello", VoiceKind::Cloned, false)
            .ask_disclosure
    );
}

/// 试听的归一化按**这次试听语言**的读法风格，不按会话目标语言：中文试听在英文会话里
/// 也要把 “3” 读成 “三”，英文试听则读成 “three”。（票 46：固定样本含数字与英文缩写）
#[test]
fn preview_normalization_follows_preview_language_not_conversation_dst() {
    use ptt_core::Lang;
    let cfg = super::ux::UxCfg::default();
    let ux = super::ux::MeetingUx::new(&Lang("en".into()));
    let zh = ux.normalize_for_lang(
        &cfg,
        &Lang("zh".into()),
        "会议在 3 点开始，我们用 AI 记录重点。",
    );
    assert!(zh.contains('三'), "中文数字按 CJK 读法：{zh}");
    assert!(!zh.contains('3'), "中文归一化后不应再有裸数字：{zh}");
    assert!(zh.contains("人工智能"), "英文缩写按中文读法展开：{zh}");
    let en = ux.normalize_for_lang(&cfg, &Lang("en".into()), "We start at 3 o'clock.");
    assert!(en.contains("three"), "英文数字按 Western 读法：{en}");
}
