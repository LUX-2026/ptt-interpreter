//! U2：live（连续发言）actor 级回归——翻译可重试错误重放（X-02）、写麦失败释放名额并出横幅（X-03）、
//! 串音句只留字幕、每句独立落库、`audio.target_dbfs` / `listen.vad.*` 跟随配置（X-17/X-19）。

use ptt_core::state::Trigger;
use ptt_core::{ErrorCode, Phase, UiEvent};
use ptt_translate::fake::Step;
use ptt_translate::{TrKind, TranslateError};

use ptt_translate::fake::FakeTranslator;

use super::super::fakes::{FakeAsr, FakeSynth};
use super::super::live::EnergyCutter;
use super::super::ports::SinkKind;
use super::super::testkit::Harness;
use super::super::{Input, Notice, SpeakCfg};

fn live_cfg(queue_max: usize) -> SpeakCfg {
    let mut c = SpeakCfg::new("zh", "en");
    c.step.trigger = Trigger::Live;
    c.step.confirm = false;
    c.step.undo_window_ms = 0;
    c.step.tts_queue_max = queue_max;
    c
}

fn tone(ms: u32) -> Input {
    Input::MicFrame {
        samples: vec![0.3; (16 * ms) as usize].into(),
        sample_rate: 16_000,
        channels: 1,
    }
}

fn quiet(ms: u32) -> Input {
    Input::MicFrame {
        samples: vec![0.0; (16 * ms) as usize].into(),
        sample_rate: 16_000,
        channels: 1,
    }
}

fn harness(queue_max: usize, asr: Vec<Result<&str, &str>>, tr: Vec<Step>) -> Harness {
    Harness::with_cutter(
        live_cfg(queue_max),
        asr,
        tr,
        FakeSynth::new(24_000, 500),
        Box::new(EnergyCutter::new(0.05, 400, 200)),
    )
}

/// 一句话 + 句末停顿（EnergyCutter 出句）。
fn say(h: &Harness) {
    h.h.send(tone(600));
    h.h.send(quiet(500));
}

/// 带指定幅度的语音帧（幅度参与 fake 识别的内容绑定，见 `FakeAsr::with_signal_script`）。
fn tone_amp(ms: u32, amp: f32) -> Input {
    Input::MicFrame {
        samples: vec![amp; (16 * ms) as usize].into(),
        sample_rate: 16_000,
        channels: 1,
    }
}

/// 一句话 + 句末停顿，语音幅度由调用方指定。
fn say_amp(h: &Harness, amp: f32) {
    h.h.send(tone_amp(600, amp));
    h.h.send(quiet(500));
}

#[tokio::test(start_paused = true)]
async fn live_retryable_translate_error_is_replayed_and_the_sentence_is_kept() {
    let mut h = harness(
        3,
        vec![Ok("你好世界")],
        vec![
            Step::err(TranslateError::new(TrKind::Net)),
            Step::ok("Hello world"),
        ],
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say(&h);
    let n = h
        .wait_for(|n| matches!(n, Notice::PersistText { .. }))
        .await;
    let Notice::PersistText { src, dst, .. } = n else {
        panic!("persist text");
    };
    assert_eq!(src.0, "你好世界");
    assert_eq!(
        dst.map(|d| d.0).as_deref(),
        Some("Hello world"),
        "重试后译文落库"
    );
    assert_eq!(h.tr.calls(), 2, "第一次失败后按退避重放，而不是丢句");
    // 票 01：live 落库同时发 SpeakFinal（「我说的」进字幕），译文随定稿带给字幕。
    assert!(
        h.saw(|n| matches!(n, Notice::SpeakFinal { src, dst, .. }
            if src.0 == "你好世界" && dst.as_ref().is_some_and(|d| d.0 == "Hello world"))),
        "live 落库必须同时发 SpeakFinal：{:?}",
        h.seen
    );
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 1, "重试成功的句照常朗读");
    assert!(!h.saw(|n| matches!(n, Notice::Banner(_))));
}

#[tokio::test(start_paused = true)]
async fn live_non_retryable_translate_error_persists_source_and_shows_banner() {
    let mut h = harness(
        3,
        vec![Ok("你好世界")],
        vec![Step::err(TranslateError::new(TrKind::Auth))],
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say(&h);
    let n = h
        .wait_for(|n| matches!(n, Notice::PersistText { .. }))
        .await;
    let Notice::PersistText { dst, .. } = n else {
        panic!("persist text");
    };
    assert!(dst.is_none(), "译文缺失只落原文");
    assert!(
        !h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })),
        "一直说每句自动送出，不进确认窗：{:?}",
        h.seen
    );
    // 票 07：翻译最终失败也要发 `speak_failed`，字幕行据此出红点（可点重发）。
    assert!(
        h.saw(|n| matches!(
            n,
            Notice::Ui(UiEvent::SpeakFailed {
                retryable: true,
                stage: "translate",
                ..
            })
        )),
        "失败句要发 speak_failed：{:?}",
        h.seen
    );
    // 票 01：译文缺失也发定稿（translated=null），不把 live 句从字幕里丢掉。
    assert!(
        h.saw(|n| matches!(n, Notice::SpeakFinal { src, dst, .. }
            if src.0 == "你好世界" && dst.is_none())),
        "live 失败句也要定稿进字幕：{:?}",
        h.seen
    );
    h.wait_for(|n| matches!(n, Notice::Banner(_))).await;
}

#[tokio::test(start_paused = true)]
async fn live_translate_failure_retry_auto_sends_even_with_confirm_on() {
    // 默认配置（speak.confirm=true）下，单次路仍逐句确认；但一直说重发必须按该模式的
    // 自动送出语义走，不进确认窗、没有任何计时（票 11：待确认不倒数），结束后续回采集。
    let mut cfg = live_cfg(3);
    cfg.step.confirm = true;
    let mut h = Harness::with_cutter(
        cfg,
        vec![Ok("你好世界")],
        vec![
            Step::err(TranslateError::new(TrKind::Auth)),
            Step::ok("Hello world"),
        ],
        FakeSynth::new(24_000, 500),
        Box::new(EnergyCutter::new(0.05, 400, 200)),
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say(&h);
    let n = h
        .wait_for(|n| matches!(n, Notice::PersistText { .. }))
        .await;
    let Notice::PersistText { utt_id, dst, .. } = n else {
        panic!("persist text");
    };
    assert!(dst.is_none(), "翻译失败句没有译文，重发需要重翻");
    let ctx = h.h.retry_ctx(utt_id.0).expect("失败句要保留重发上下文");
    h.settle().await;
    let confirms = h.count(|n| matches!(n, Notice::ConfirmRequest { .. }));
    h.h.send(Input::RetryFailed(ctx));
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    h.settle().await;
    assert_eq!(
        h.count(|n| matches!(n, Notice::ConfirmRequest { .. })),
        confirms,
        "一直说重发不得进确认窗：{:?}",
        h.seen
    );
    assert!(h.synth.calls() >= 1, "重译成功后直接合成");
    assert!(!h.sink.samples().is_empty(), "重发必须写虚拟麦");
    assert_eq!(
        h.tr.calls(),
        2,
        "失败一次 + 重发重翻一次；没有额外确认导致的滞留"
    );
}

#[tokio::test(start_paused = true)]
async fn live_vmic_write_failure_stops_live_with_a_single_failure_fact() {
    // WC-5（票 15，取代旧的 X-03「只出横幅、采集继续」）：虚拟麦写不进去时原声同样出不去 →
    // 一直说自动停、只发一条 `MicFailed` 事实（通知/图标留痕都由它派生），不再继续收下一句。
    let mut h = harness(
        1,
        vec![Ok("第一句话"), Ok("第二句话")],
        vec![Step::ok("First"), Step::ok("Second")],
    );
    h.sink.set_fail_kind(SinkKind::DeviceLost);
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say(&h);
    // N-1128：失败句上下文随事实下发（红叹号走 speak_retry，而不是 confirm_send）。
    let failed = h
        .wait_for(|n| matches!(n, Notice::MicFailedSentence { .. }))
        .await;
    let Notice::MicFailedSentence { utt_id, src, dst } = failed else {
        unreachable!();
    };
    assert_eq!(src.0, "第一句话");
    assert_eq!(dst.as_ref().map(|d| d.0.as_str()), Some("First"));
    let ctx =
        h.h.retry_ctx(utt_id.0)
            .expect("一直说路失败句要保留重发上下文");
    assert_eq!(ctx.src.0, "第一句话");
    assert!(
        h.saw(|n| matches!(n, Notice::SendFailed { utt_id: u } if u.0 == utt_id.0)),
        "写麦失败要发 SendFailed（组合根据此标 send_failed）"
    );
    h.wait_for(|n| *n == Notice::Phase(Phase::Idle)).await;
    assert!(
        !h.saw(|n| matches!(n, Notice::Banner(_))),
        "不叠加第二条横幅/通知"
    );
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 1, "停一直说后不再合成下一句");
    // 自动恢复被禁止：再喂音频也不会重新开始识别/翻译。
    say(&h);
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    h.settle().await;
    assert_eq!(h.tr.calls(), 1, "降级后不自动恢复");
    // N-1128：红叹号重发走 `speak_retry` 受理这条失败句——设备恢复后应真的写出虚拟麦。
    h.sink.set_fail(false);
    h.h.send(Input::RetryFailed(ctx));
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 2, "重发只用原译文再合成一次");
    assert!(
        !h.sink.samples().is_empty(),
        "重发必须真的写虚拟麦（不再走 confirm_send）"
    );
    assert!(
        h.saw(|n| matches!(n, Notice::SendOk { utt_id: u } if u.0 == utt_id.0)),
        "重发成功要发 SendOk（组合根据此清 send_failed）"
    );
}

#[tokio::test(start_paused = true)]
async fn live_terminal_synth_failure_stops_live_and_enters_mic_failed() {
    // N-1135：引擎链耗尽（合成彻底失败）不能只标“未朗读”继续收音——这一句没送出去，
    // 与写麦失败同一条 `mic-failed` 事实（停一直说、带原文/译文供红叹号重发）。
    let synth = FakeSynth::new(24_000, 500).with_failures(vec![true]);
    let mut h = Harness::with_cutter(
        live_cfg(3),
        vec![Ok("第一句话")],
        vec![Step::ok("First")],
        synth,
        Box::new(EnergyCutter::new(0.05, 400, 200)),
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say(&h);
    let failed = h
        .wait_for(|n| matches!(n, Notice::MicFailedSentence { .. }))
        .await;
    let Notice::MicFailedSentence { utt_id, src, dst } = failed else {
        unreachable!();
    };
    assert_eq!(src.0, "第一句话");
    assert_eq!(dst.as_ref().map(|d| d.0.as_str()), Some("First"));
    assert!(h.h.retry_ctx(utt_id.0).is_some(), "失败句保留重发上下文");
    h.wait_for(|n| *n == Notice::Phase(Phase::Idle)).await;
    assert!(
        !h.saw(|n| matches!(n, Notice::Ui(UiEvent::TtsSkipped { .. }))),
        "彻底失败走 mic-failed，不再标“未朗读”"
    );
    assert!(
        !h.saw(|n| matches!(n, Notice::Banner(_))),
        "不叠加第二条横幅/通知"
    );
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 1, "停一直说后不再合成下一句");
    // 下一句开始（用户重新开一直说）能复位：清失败相位、重新采集。
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
}

#[tokio::test(start_paused = true)]
async fn live_two_translate_failures_fall_back_to_passthrough_and_do_not_auto_resume() {
    // S5：连续 2 句翻译最终失败 → MicFallback（一直说停、原声直通、不自动恢复）。
    let mut h = harness(
        3,
        vec![Ok("第一句话"), Ok("第二句话")],
        vec![
            Step::err(TranslateError::new(TrKind::Auth)),
            Step::err(TranslateError::new(TrKind::Auth)),
        ],
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say(&h);
    h.wait_for(|n| *n == Notice::Banner(ErrorCode::TrAuth))
        .await;
    say(&h);
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::MicFallback)))
        .await;
    h.wait_for(|n| *n == Notice::Phase(Phase::Idle)).await;
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    h.settle().await;
    assert_eq!(h.tr.calls(), 2, "降级后不自动重开一直说");
    assert_eq!(
        h.count(|n| matches!(n, Notice::Ui(UiEvent::MicLive))),
        1,
        "只有用户最初那次开一直说；降级后没有自动重开"
    );
}

/// 票 06（2026-12-03）：降级后模式仍是 auto，用户点「一直说」（`LiveResume`）必须真正开始录音，
/// 不能因为 `mic_fallback` 残留被静默挡住。旧实现里同值早退 + `maybe_auto_live` 拒开 = 彻底无法恢复。
#[tokio::test(start_paused = true)]
async fn live_resume_after_fallback_really_starts_capture() {
    let mut h = harness(
        3,
        vec![Ok("第一句话"), Ok("第二句话")],
        vec![
            Step::err(TranslateError::new(TrKind::Auth)),
            Step::err(TranslateError::new(TrKind::Auth)),
        ],
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say(&h);
    h.wait_for(|n| *n == Notice::Banner(ErrorCode::TrAuth))
        .await;
    say(&h);
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::MicFallback)))
        .await;
    h.wait_for(|n| *n == Notice::Phase(Phase::Idle)).await;
    assert_eq!(h.count(|n| matches!(n, Notice::Ui(UiEvent::MicLive))), 1);
    // 用户在 UI 点已是选中态的「一直说」。
    h.h.send(Input::LiveResume);
    h.wait_phase(Phase::Capturing).await;
    assert_eq!(
        h.count(|n| matches!(n, Notice::Ui(UiEvent::MicLive))),
        2,
        "显式重开必须真正开始并报告 live"
    );
}

/// 票 06：按住说话 → 一直说 的模式切换要清掉上一模式的降级事实并真正开始（用户裁定「模式切换状态也要清理」）。
#[tokio::test(start_paused = true)]
async fn switching_back_to_auto_clears_stale_fallback_and_starts_live() {
    let mut auto = live_cfg(3);
    auto.mode = ptt_core::SpeakMode::Auto;
    let mut h = Harness::with_cutter(
        auto.clone(),
        vec![Ok("第一句话"), Ok("第二句话")],
        vec![
            Step::err(TranslateError::new(TrKind::Auth)),
            Step::err(TranslateError::new(TrKind::Auth)),
        ],
        FakeSynth::new(24_000, 500),
        Box::new(EnergyCutter::new(0.05, 400, 200)),
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say(&h);
    h.wait_for(|n| *n == Notice::Banner(ErrorCode::TrAuth))
        .await;
    say(&h);
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::MicFallback)))
        .await;
    h.wait_for(|n| *n == Notice::Phase(Phase::Idle)).await;
    // 用户在会中（切回 auto 的自动开始只在会话中进行；会话外保持既有语义）。
    h.h.send(Input::SessionStart);
    h.settle().await;

    // 切到按住说话：离开 auto，降级事实随模式切换清零。
    let mut hold = auto.clone();
    hold.mode = ptt_core::SpeakMode::Hold;
    hold.step.trigger = Trigger::Hold;
    h.h.send(Input::Configure(Box::new(hold)));
    tokio::task::yield_now().await;
    // 再切回一直说：必须真正开始，而不是被 `mic_fallback` 静默拦住。
    h.h.send(Input::Configure(Box::new(auto)));
    h.wait_phase(Phase::Capturing).await;
    assert_eq!(
        h.count(|n| matches!(n, Notice::Ui(UiEvent::MicLive))),
        2,
        "切回一直说要重新报告 live"
    );
}

#[tokio::test(start_paused = true)]
async fn live_crosstalk_sentence_is_not_spoken_but_still_persisted() {
    let mut h = harness(
        3,
        vec![Ok("this is the peer talking")],
        vec![Step::ok("对方在说话")],
    );
    h.h.send(Input::PeerText {
        text: super::super::SecretText("this is the peer talking".into()),
    });
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say(&h);
    h.wait_for(|n| matches!(n, Notice::PersistText { .. }))
        .await;
    h.wait_for(|n| {
        matches!(
            n,
            Notice::Ui(UiEvent::TtsSkipped {
                reason: "crosstalk",
                ..
            })
        )
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 0, "串音句不合成给对方听");
}

#[tokio::test(start_paused = true)]
async fn live_concurrent_synth_completion_order_does_not_reorder_playback() {
    // 首句合成慢（300ms）、次句快：完成顺序与句序相反，播放仍须按 utt 升序。
    // 两句译文长度不同 → `text_tone` 音高不同（425 Hz / 675 Hz），据此从写麦样本判定先后。
    // live 句的识别、翻译是并发 spawn 的（调度顺序不定），脚本必须按音频/文本内容绑定；
    // 按调用顺序取脚本会把「文本/译文 ↔ 句 id」交换，看起来像播放乱序（N-1289）。
    let synth = FakeSynth::new(24_000, 500)
        .with_text_tone()
        .with_delay_for_text("First", 300);
    let mut h = Harness::with_cutter_parts(
        live_cfg(3),
        FakeAsr::new(vec![]).with_signal_script(vec![(0.3, Ok("第一句话")), (0.5, Ok("第二句话"))]),
        FakeTranslator::new(vec![]).with_map(vec![
            ("第一句话", Step::ok("First")),
            ("第二句话", Step::ok("Second sentence")),
        ]),
        synth,
        Box::new(EnergyCutter::new(0.05, 400, 200)),
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say_amp(&h, 0.3);
    say_amp(&h, 0.5);
    tokio::time::sleep(std::time::Duration::from_secs(12)).await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 2, "两句都进入合成");
    let tones = tone_frames(&h.sink.samples(), 48_000);
    assert!(tones.len() >= 4, "两句都应写入虚拟麦: {tones:?}");
    let (want_first, want_last) = (
        super::super::fakes::tone_hz_for_text("First"),
        super::super::fakes::tone_hz_for_text("Second sentence"),
    );
    let (first, last) = (tones[0], *tones.last().unwrap());
    assert!(
        (first - want_first).abs() < 40.0,
        "先播第一句（实测 {first} Hz，期望 {want_first} Hz）；完整音序 {tones:?}"
    );
    assert!(
        (last - want_last).abs() < 40.0,
        "最后播第二句（实测 {last} Hz，期望 {want_last} Hz）；完整音序 {tones:?}"
    );
}

/// A-05（审计轮复核）：某句合成**永久挂起**（引擎不返回）时，T-01 的句序屏障不能把它后面的句一起永久堵死。
/// 期望：deadline 到点后挂起句按 `synth_failed` 终局，后续句照常按句序播出。
#[tokio::test(start_paused = true)]
async fn live_hung_synth_is_released_by_deadline_and_later_sentences_play_in_order() {
    // 首句（文本 "First"）的合成挂 1 小时（远超 deadline）；
    // 第二、三句立即完成。挂起按文本绑定；识别/翻译也按内容绑定（见上一用例），
    // 避免并发句的调度顺序把「文本/译文 ↔ 句 id」交换。
    let synth = FakeSynth::new(24_000, 500)
        .with_text_tone()
        .with_hang_for_text("First", 3_600_000);
    let mut h = Harness::with_cutter_parts(
        live_cfg(3),
        FakeAsr::new(vec![]).with_signal_script(vec![
            (0.3, Ok("第一句话")),
            (0.5, Ok("第二句话")),
            (0.7, Ok("第三句话")),
        ]),
        FakeTranslator::new(vec![]).with_map(vec![
            ("第一句话", Step::ok("First")),
            ("第二句话", Step::ok("Second sentence")),
            ("第三句话", Step::ok("Third one")),
        ]),
        synth,
        Box::new(EnergyCutter::new(0.05, 400, 200)),
    );
    h.h.send(Input::LiveToggle);
    h.wait_phase(Phase::Capturing).await;
    say_amp(&h, 0.3);
    say_amp(&h, 0.5);
    say_amp(&h, 0.7);
    // deadline 90 s；200 s 足够让首句终局、后两句播出。
    tokio::time::sleep(std::time::Duration::from_secs(200)).await;
    h.settle().await;
    assert_eq!(h.synth.calls(), 3, "首句一次挂起，后两句各一次");
    assert!(
        h.saw(|n| matches!(
            n,
            Notice::Ui(UiEvent::TtsSkipped {
                reason: "synth_failed",
                ..
            })
        )),
        "挂起句按合成失败终局：{:?}",
        h.seen
    );
    let tones = tone_frames(&h.sink.samples(), 48_000);
    assert!(
        !tones.is_empty(),
        "后续句必须在 deadline 后被放出: {tones:?}"
    );
    let (want_second, want_third, want_first) = (
        super::super::fakes::tone_hz_for_text("Second sentence"),
        super::super::fakes::tone_hz_for_text("Third one"),
        super::super::fakes::tone_hz_for_text("First"),
    );
    assert!(
        (tones[0] - want_second).abs() < 40.0,
        "先播第二句（实测 {} Hz，期望 {want_second} Hz）；完整音序 {tones:?}",
        tones[0]
    );
    assert!(
        (tones.last().copied().unwrap_or_default() - want_third).abs() < 40.0,
        "最后播第三句（实测 {:?} Hz，期望 {want_third} Hz）；完整音序 {tones:?}",
        tones.last()
    );
    assert!(
        !tones.iter().any(|hz| (hz - want_first).abs() < 40.0),
        "挂起的首句不应出声；完整音序 {tones:?}"
    );
}

/// 把写麦样本按 50ms 切帧、估算乐音帧的过零频率（Hz），滤掉前导舒适噪声。
fn tone_frames(samples: &[f32], sample_rate: u32) -> Vec<f32> {
    let mono: Vec<f32> = samples.iter().step_by(2).copied().collect();
    let frame = (sample_rate as usize) / 20;
    if frame == 0 {
        return Vec::new();
    }
    mono.chunks_exact(frame)
        .map(|w| {
            let crossings = w
                .windows(2)
                .filter(|p| (p[0] >= 0.0) != (p[1] >= 0.0))
                .count();
            crossings as f32 * sample_rate as f32 / (2.0 * w.len() as f32)
        })
        .filter(|hz| (200.0..=900.0).contains(hz))
        .collect()
}

#[test]
fn speak_cfg_follows_audio_loudness_and_listen_vad_config() {
    let d = ptt_core::Config::default();
    assert_eq!(SpeakCfg::from_config(&d).loudness.target_dbfs, -20.0);
    let cfg = ptt_core::Config::from_value(serde_json::json!({
        "audio": {"target_dbfs": -24.0},
        "listen": {"vad": {"min_silence_s": 0.9, "threshold": 0.6}}
    }))
    .unwrap();
    let c = SpeakCfg::from_config(&cfg);
    assert_eq!(c.loudness.target_dbfs, -24.0);
    assert!((c.vad.min_silence_s - 0.9).abs() < 1e-6);
    assert!((c.vad.threshold - 0.6).abs() < 1e-6);
}
