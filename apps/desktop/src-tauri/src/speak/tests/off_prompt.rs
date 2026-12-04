//! 票 11：关闭态（`speak.mode=off`）按发言热键 → 一次性三选一面板。
//! 面板本身不采集、不请求翻译、不改 `speak.mode`；选「仅此一次」才开始一句锁定录音。

use super::*;
use crate::speak::events::{RecordingEvents, SpeakEvents};
use crate::speak::EventsHandle;
use crate::speak::OffPromptChoice;
use ptt_core::state::Trigger;
use ptt_core::SpeakMode;
use std::sync::Arc;

fn off_cfg() -> SpeakCfg {
    let mut c = SpeakCfg::new("zh", "en");
    c.mode = SpeakMode::Off;
    c.step.trigger = Trigger::Off;
    c
}

fn off_harness(asr: Vec<Result<&str, &str>>, tr: Vec<Step>) -> Harness {
    Harness::new(off_cfg(), asr, tr, FakeSynth::new(24_000, 500))
}

fn is_off_prompt(show: bool) -> impl Fn(&Notice) -> bool {
    move |n| matches!(n, Notice::SpeakOffPrompt { show: s } if *s == show)
}

#[tokio::test(start_paused = true)]
async fn off_hotkey_opens_the_one_time_panel_without_recording_or_translating() {
    let mut h = off_harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.h.send(Input::OffPromptOpen);
    h.wait_for(is_off_prompt(true)).await;
    h.settle().await;
    assert_eq!(h.asr.lock().unwrap().calls, 0, "面板不是录音");
    assert_eq!(h.tr.calls(), 0, "零 LLM 请求");
    assert_eq!(h.synth.calls(), 0);
    assert!(!h.saw(|n| *n == Notice::Capture(true)), "不得开麦");
}

#[tokio::test(start_paused = true)]
async fn keep_closes_the_panel_for_the_rest_of_the_session() {
    let mut h = off_harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    let ev = Arc::new(RecordingEvents::default());
    h.h.send(Input::AttachEvents(EventsHandle(
        Arc::clone(&ev) as Arc<dyn SpeakEvents>
    )));
    h.h.send(Input::OffPromptOpen);
    h.wait_for(is_off_prompt(true)).await;
    h.settle().await;
    assert!(
        ev.toasts.lock().unwrap().is_empty(),
        "未选「保持关闭」时只弹面板，不叠加 toast；toasts={:?}",
        ev.toasts
    );
    h.h.send(Input::OffPromptChoose(OffPromptChoice::Keep));
    h.wait_for(is_off_prompt(false)).await;
    h.h.send(Input::OffPromptOpen);
    h.settle().await;
    assert_eq!(h.count(is_off_prompt(true)), 1, "本会话不再弹");
    assert_eq!(
        *ev.toasts.lock().unwrap(),
        vec![("speak_off_hold", None)],
        "选「保持关闭」后再按发言键必须有一次可见反馈（不静默）"
    );
    assert!(!h.saw(|n| *n == Notice::Capture(true)));

    // 新会议重新问。
    h.h.send(Input::SessionEnd);
    h.h.send(Input::SessionStart);
    h.settle().await;
    h.h.send(Input::OffPromptOpen);
    h.wait_for(is_off_prompt(true)).await;
    assert_eq!(h.count(is_off_prompt(true)), 2);
}

#[tokio::test(start_paused = true)]
async fn once_choice_records_one_locked_sentence_then_finishes_on_next_press() {
    let mut h = off_harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.h.send(Input::OffPromptOpen);
    h.wait_for(is_off_prompt(true)).await;
    h.h.send(Input::OffPromptChoose(OffPromptChoice::Once));
    h.wait_for(is_off_prompt(false)).await;
    h.wait_phase(Phase::Locked).await;
    assert_eq!(h.count(|n| *n == Notice::Capture(true)), 1, "只开一次麦");
    h.h.send(Harness::tone_frame(1000));

    // 运行时把关闭态的按住说话键折成 OffPromptOpen；录音中再按 = 结束。
    h.h.send(Input::OffPromptOpen);
    h.wait_for(|n| *n == Notice::Capture(false)).await;
    let req = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    assert!(
        matches!(req, Notice::ConfirmRequest { forced: None, .. }),
        "仅此一句走完确认：{req:?}"
    );
    assert_eq!(h.tr.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn always_choice_starts_a_locked_sentence_too() {
    // IPC 侧先把 `speak.mode` 写成 hold；actor 只负责收起面板并开始这一句。
    let mut h = off_harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.h.send(Input::OffPromptOpen);
    h.wait_for(is_off_prompt(true)).await;
    h.h.send(Input::OffPromptChoose(OffPromptChoice::Always));
    h.wait_for(is_off_prompt(false)).await;
    h.wait_phase(Phase::Locked).await;
    assert_eq!(h.count(|n| *n == Notice::Capture(true)), 1);
}

#[tokio::test(start_paused = true)]
async fn run_off_wins_over_the_off_panel() {
    let mut c = off_cfg();
    c.run_enabled = false;
    c.auto_open_run = false;
    let mut h = Harness::new(
        c,
        vec![Ok("你好")],
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 500),
    );
    h.h.send(Input::OffPromptOpen);
    h.wait_for(|n| *n == Notice::RunOffPrompt).await;
    h.settle().await;
    assert!(!h.saw(is_off_prompt(true)), "运行关着时先提示运行");
    assert!(!h.saw(|n| *n == Notice::Capture(true)));
}

#[tokio::test(start_paused = true)]
async fn once_choice_respects_the_run_gate() {
    let mut c = off_cfg();
    c.run_enabled = false;
    c.auto_open_run = false;
    let mut h = Harness::new(
        c,
        vec![Ok("你好")],
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 500),
    );
    h.h.send(Input::OffPromptChoose(OffPromptChoice::Once));
    h.wait_for(|n| *n == Notice::RunOffPrompt).await;
    h.settle().await;
    assert!(!h.saw(|n| *n == Notice::Capture(true)));
}
