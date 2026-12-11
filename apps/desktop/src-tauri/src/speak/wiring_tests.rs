//! 接线批（W3）的 actor 级测试：更正前缀、`tts_replay{utt_id}`、live 连续模式。

use ptt_core::state::Trigger;
use ptt_core::{ErrorCode, Phase};
use ptt_translate::fake::Step;

use super::fakes::FakeSynth;
use super::live::EnergyCutter;
use super::testkit::Harness;
use super::ux::correction_prefix_text;
use super::{Input, Notice, SpeakCfg};

async fn confirm_and_wait_idle(h: &mut Harness) -> ptt_core::UtteranceId {
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    let Notice::ConfirmRequest { utt_id, .. } = n else {
        panic!("expected confirm request");
    };
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    utt_id
}

#[tokio::test(start_paused = true)]
async fn correction_prefix_is_spoken_once_after_interrupted_sentence() {
    let mut h = Harness::new(
        SpeakCfg::new("zh", "en"),
        vec![Ok("第一句"), Ok("第二句"), Ok("第三句")],
        vec![Step::ok("First"), Step::ok("Second"), Step::ok("Third")],
        FakeSynth::new(24_000, 4_000),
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
    // 对方插话超过让出阈值 → 在下一个块边界淡出收尾，并记下“下一句要加更正前缀”
    h.h.send(Input::PeerSpeech { dur_ms: 3_000 });
    h.wait_phase(Phase::Idle).await;
    // 第二句：前缀 + 正文
    gap(&mut h).await;
    h.speak(500);
    confirm_and_wait_idle(&mut h).await;
    // 第三句：前缀只用一次
    gap(&mut h).await;
    h.speak(500);
    confirm_and_wait_idle(&mut h).await;

    let lens = h.synth.text_lens.lock().unwrap().clone();
    let prefix = correction_prefix_text("en").chars().count() + 1; // 前缀 + 空格
    assert_eq!(lens.len(), 3, "{lens:?}");
    assert_eq!(lens[0], "First".len());
    assert_eq!(lens[1], "Second".len() + prefix, "第二句应带更正前缀");
    assert_eq!(lens[2], "Third".len(), "前缀只用一次");
    // 字幕/确认面板里的译文不带前缀：Notice 里没有任何带前缀的文本
    assert!(
        !h.saw(|n| matches!(n, Notice::ConfirmRequest { dst, .. } if dst.0.contains("rephrase")))
    );
}

#[test]
fn correction_prefix_table_falls_back_to_english() {
    assert!(correction_prefix_text("en-US").starts_with("Sorry"));
    assert!(correction_prefix_text("zh-CN").contains("重新"));
    assert!(correction_prefix_text("xx").starts_with("Sorry"));
}

#[tokio::test(start_paused = true)]
async fn tts_replay_by_utt_id_replays_through_virtual_mic_and_unknown_id_is_not_ours() {
    let mut h = Harness::new(
        SpeakCfg::new("zh", "en"),
        vec![Ok("第一句"), Ok("第二句")],
        vec![Step::ok("First"), Step::ok("Second")],
        FakeSynth::new(24_000, 500).with_text_tone(),
    );
    h.speak(500);
    let first = confirm_and_wait_idle(&mut h).await;
    gap(&mut h).await;
    h.speak(500);
    let second = confirm_and_wait_idle(&mut h).await;
    assert!(h.h.can_replay(first.0) && h.h.can_replay(second.0));
    assert!(!h.h.can_replay(9_999), "不在发言缓存里：交给旁听链路");
    let one = h.sink.samples().len() / 2; // 两句等长
    let before = h.sink.samples().len();

    h.h.send(Input::ReplayUtt { utt_id: first.0 });
    h.wait_phase(Phase::Outputting).await;
    h.wait_phase(Phase::Idle).await;
    let after = h.sink.samples();
    assert_eq!(after.len(), before + one, "重播整句重新写进虚拟麦");
    // 内容就是第一句（文本绑定音高：First 与 Second 字数不同 → 音高不同）
    assert_eq!(after[before..], after[..one]);
    // 重播不把自己再记成新句：缓存仍只有两条
    assert!(h.h.can_replay(first.0) && h.h.can_replay(second.0));

    // 会话结束：私有译音清空
    h.h.send(Input::SessionEnd);
    h.settle().await;
    assert!(!h.h.can_replay(first.0));
    h.h.send(Input::ReplayUtt { utt_id: first.0 });
    h.settle().await;
    assert_eq!(h.sink.samples().len(), before + one, "清空后重播无效果");
}

#[tokio::test(start_paused = true)]
async fn replay_cache_keeps_only_last_n_sentences() {
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.replay_n = 2;
    let mut h = Harness::new(
        cfg,
        vec![Ok("一"), Ok("二"), Ok("三")],
        vec![Step::ok("One"), Step::ok("Two"), Step::ok("Three")],
        FakeSynth::new(24_000, 300),
    );
    let mut ids = Vec::new();
    for _ in 0..3 {
        h.speak(500);
        ids.push(confirm_and_wait_idle(&mut h).await);
        gap(&mut h).await;
    }
    assert!(
        !h.h.can_replay(ids[0].0),
        "超出 audio.replay_cache_n 的最旧句被淘汰"
    );
    assert!(h.h.can_replay(ids[1].0) && h.h.can_replay(ids[2].0));
}

fn live_cfg() -> SpeakCfg {
    let mut c = SpeakCfg::new("zh", "en");
    c.step.trigger = Trigger::Live;
    c.step.confirm = false;
    c.step.undo_window_ms = 0;
    c.step.tts_queue_max = 3;
    c
}

fn frame(amp: f32, ms: u32) -> Input {
    Input::MicFrame {
        samples: vec![amp; (16 * ms) as usize].into(),
        sample_rate: 16_000,
        channels: 1,
    }
}

#[tokio::test(start_paused = true)]
async fn live_mode_cuts_sentences_by_vad_and_plays_each_in_order() {
    let lead_in_ms = u64::from(live_cfg().lead_in_ms);
    let mut h = Harness::with_cutter(
        live_cfg(),
        vec![Ok("一"), Ok("二")],
        vec![Step::ok("One"), Step::ok("Two")],
        FakeSynth::new(24_000, 500),
        Box::new(EnergyCutter::new(0.05, 400, 200)),
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    // 两句话，中间有停顿；采集不中断
    for part in [
        frame(0.3, 600),
        frame(0.0, 500),
        frame(0.3, 700),
        frame(0.0, 500),
    ] {
        h.h.send(part);
    }
    // 两句都识别、翻译、合成并顺序播放到虚拟麦
    h.wait_for(|n| matches!(n, Notice::Persist(_))).await;
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    h.settle().await;
    assert_eq!(h.asr.lock().unwrap().calls, 2);
    assert_eq!(h.tr.calls(), 2);
    let frames_per_sentence = 48_000 * (lead_in_ms + 500) as usize / 1000;
    assert_eq!(
        h.sink.samples().len(),
        2 * 2 * frames_per_sentence,
        "两句各完整写入，不重叠不丢块"
    );
    assert_eq!(h.synth.calls(), 2);

    // 再按一次：结束 live（回到 Idle），不再有新句
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Idle).await;
}

#[tokio::test(start_paused = true)]
async fn live_toggle_without_cutter_gives_visible_banner_and_is_ignored_outside_live() {
    // 没有 VAD 切句器：不开始采集，但也绝不静默——出模型缺失横幅与「修复」入口（票 06）。
    let mut h = Harness::new(live_cfg(), vec![], vec![], FakeSynth::new(24_000, 500));
    h.h.send(Input::LiveToggle);
    h.settle().await;
    assert!(
        h.seen.contains(&Notice::Banner(ErrorCode::ModelMissing)),
        "点了一直说不能没反应：seen={:?}",
        h.seen
    );
    assert!(!h
        .seen
        .iter()
        .any(|n| matches!(n, Notice::Phase(Phase::Capturing))));
    // 触发模式不是 live：忽略
    let mut c = SpeakCfg::new("zh", "en");
    c.step.trigger = Trigger::Hold;
    let mut h = Harness::with_cutter(
        c,
        vec![],
        vec![],
        FakeSynth::new(24_000, 500),
        Box::new(EnergyCutter::new(0.05, 400, 200)),
    );
    h.h.send(Input::LiveToggle);
    h.settle().await;
    assert!(h.seen.is_empty());
}

fn quiet_harness(trigger: Trigger) -> Harness {
    let mut c = SpeakCfg::new("zh", "en");
    c.step.trigger = trigger;
    Harness::new(c, vec![], vec![], FakeSynth::new(24_000, 500))
}

#[tokio::test(start_paused = true)]
async fn panic_stop_announces_lock_and_gen_bump_and_input_unlock_releases_it() {
    use ptt_core::UiEvent;
    let mut h = quiet_harness(Trigger::Hold);
    h.h.send(Input::PanicStop);
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::OutputLocked)))
        .await;
    assert!(
        h.saw(|n| matches!(n, Notice::GenBumped)),
        "代际号 +1 要告知组合根"
    );
    assert!(
        !h.saw(|n| matches!(n, Notice::Ui(UiEvent::OutputUnlocked))),
        "hold 模式下锁定保持到 PTT 再按/显式解锁"
    );
    h.h.send(Input::OutputUnlock);
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::OutputUnlocked)))
        .await;
}

#[tokio::test(start_paused = true)]
async fn panic_stop_with_trigger_off_stays_locked_until_explicit_unlock() {
    // V2（G08）：「不翻译」（trigger=off）下全停也保持到明确恢复（⌃⌥X 再按/按钮/打字发送），不再“立即解锁”。
    use ptt_core::UiEvent;
    let mut h = quiet_harness(Trigger::Off);
    h.h.send(Input::PanicStop);
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::OutputLocked)))
        .await;
    h.settle().await;
    assert!(
        !h.saw(|n| matches!(n, Notice::Ui(UiEvent::OutputUnlocked))),
        "全停后不得自动解锁"
    );
    h.h.send(Input::OutputUnlock);
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::OutputUnlocked)))
        .await;
}

#[tokio::test(start_paused = true)]
async fn configure_to_trigger_off_does_not_make_panic_unlock_itself() {
    use ptt_core::UiEvent;
    let mut h = quiet_harness(Trigger::Hold);
    let mut c = SpeakCfg::new("zh", "en");
    c.step.trigger = Trigger::Off;
    h.h.send(Input::Configure(Box::new(c)));
    h.h.send(Input::PanicStop);
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::OutputLocked)))
        .await;
    h.settle().await;
    assert!(!h.saw(|n| matches!(n, Notice::Ui(UiEvent::OutputUnlocked))));
}

#[tokio::test(start_paused = true)]
async fn external_events_reach_the_speak_state_machine() {
    use ptt_core::state::NetKind;
    use ptt_core::{Event, UiEvent};
    let mut h = quiet_harness(Trigger::Hold);
    h.h.send(Input::External(Box::new(Event::NetworkPath {
        online: false,
        kind: NetKind::Wifi,
    })));
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::NetworkStatus { online: false })))
        .await;
}

/// 两句之间的间隔：推进虚拟时间（越过回声门控冷却）与输入侧时钟。
async fn gap(h: &mut Harness) {
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    h.skip(1_000);
}
