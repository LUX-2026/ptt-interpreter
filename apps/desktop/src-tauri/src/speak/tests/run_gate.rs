//! 运行总闸在发言链路上的行为（票 10 / U-36、LC-1）：关着按热键只提示、不采集；显式打开设置项才自动开运行；
//! 关运行立即停在途句并给可见告知。

use std::sync::Arc;

use ptt_core::Phase;

use super::{cfg, Harness, Input, Notice, SpeakCfg};
use crate::speak::events::{RecordingEvents, SpeakEvents};
use crate::speak::fakes::FakeSynth;
use crate::speak::EventsHandle;

fn run_off() -> SpeakCfg {
    let mut c = cfg();
    c.run_enabled = false;
    c
}

#[tokio::test(start_paused = true)]
async fn run_off_hotkey_prompts_and_does_not_capture() {
    let mut h = Harness::new(run_off(), vec![], vec![], FakeSynth::new(24_000, 500));
    // 挂上真实事件口：若误走「自动开运行」路径，`enable_run` 会被调用且采集真的起来，本测试因此能红。
    let ev = Arc::new(RecordingEvents::default());
    h.h.send(Input::AttachEvents(EventsHandle(
        Arc::clone(&ev) as Arc<dyn SpeakEvents>
    )));
    h.press();
    h.settle().await;
    assert_eq!(
        *ev.run_enables.lock().unwrap(),
        0,
        "默认不写 run.enabled（只有显式打开「热键自动开运行」才写）"
    );
    assert!(
        h.saw(|n| *n == Notice::RunOffPrompt),
        "运行关着按热键要就地提示；seen={:?}",
        h.seen
    );
    assert!(
        !h.saw(|n| matches!(n, Notice::Capture(true))),
        "默认不自动开运行、不采集；seen={:?}",
        h.seen
    );
    assert!(!h.saw(|n| *n == Notice::Phase(Phase::Capturing)));
}

#[tokio::test(start_paused = true)]
async fn hotkey_auto_open_setting_enables_run_then_proceeds() {
    let mut c = run_off();
    c.auto_open_run = true;
    let mut h = Harness::new(c, vec![], vec![], FakeSynth::new(24_000, 500));
    let ev = Arc::new(RecordingEvents::default());
    h.h.send(Input::AttachEvents(EventsHandle(
        Arc::clone(&ev) as Arc<dyn SpeakEvents>
    )));
    h.press();
    h.settle().await;
    assert_eq!(
        *ev.run_enables.lock().unwrap(),
        1,
        "显式打开「热键自动开运行」才写 run.enabled"
    );
    assert!(h.saw(|n| matches!(n, Notice::Capture(true))));
}

#[tokio::test(start_paused = true)]
async fn run_off_immediately_stops_capture_and_reports_discard() {
    let mut h = Harness::new(cfg(), vec![], vec![], FakeSynth::new(24_000, 500));
    h.press();
    h.h.send(Harness::tone_frame(300));
    h.settle().await;
    assert!(h.saw(|n| matches!(n, Notice::Capture(true))));

    h.h.send(Input::RunChanged { enabled: false });
    h.settle().await;
    assert!(
        h.saw(|n| matches!(n, Notice::Capture(false))),
        "关运行立即停采集；seen={:?}",
        h.seen
    );
    assert!(
        h.saw(|n| *n == Notice::RunDiscarded),
        "在途句丢弃要按 WB-1 告知；seen={:?}",
        h.seen
    );
    assert!(h.saw(|n| *n == Notice::Phase(Phase::Idle)));
}
