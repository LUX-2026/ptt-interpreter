//! U2：live（连续发言）的静默失败与“未朗读”提示（X-02/X-03、P3-v1-02-2、P3-v2-02-2）。

use super::*;

fn live_inflight(ids: &[u64]) -> ChainState {
    let mut s = ChainState::new(Chain::Speak);
    s.phase = Phase::Capturing;
    s.live_active = true;
    s.inflight_ids = ids.iter().copied().map(UtteranceId).collect();
    s
}

fn tr_ok(id: u64, risk: Option<RiskReason>) -> Event {
    Event::TrOk {
        utt_id: UtteranceId(id),
        text: "x".into(),
        risk,
    }
}

#[test]
fn live_queue_full_emits_tts_skipped_instead_of_silent_drop() {
    let c = live_cfg();
    let mut s = live_inflight(&[1, 2, 3, 4]);
    let mut skipped = vec![];
    for id in 1..=4 {
        let t = step(&s, tr_ok(id, None), &c);
        for a in &t.actions {
            if let Action::Emit(UiEvent::TtsSkipped { utt_id, reason }) = a {
                skipped.push((utt_id.0, *reason));
            }
        }
        s = t.state;
    }
    assert_eq!(
        skipped,
        vec![(4, "skip_latest")],
        "第 4 句超出名额：字幕保留并告知未朗读"
    );
}

#[test]
fn live_crosstalk_sentence_keeps_subtitle_but_is_not_spoken() {
    let t = step(
        &live_inflight(&[1]),
        tr_ok(1, Some(RiskReason::CrossTalk)),
        &live_cfg(),
    );
    assert!(t.handled);
    assert!(!t
        .actions
        .iter()
        .any(|a| matches!(a, Action::StartTts { .. })));
    assert!(t.actions.contains(&Action::Emit(UiEvent::TtsSkipped {
        utt_id: UtteranceId(1),
        reason: "crosstalk"
    })));
    assert!(t
        .actions
        .contains(&Action::PersistUtterance(UtteranceId(1))));
    assert!(t.state.live_tts_ids.is_empty(), "不占朗读名额");
}

#[test]
fn live_number_risk_does_not_block_speech() {
    // live 没有确认窗口：数字不一致无法拦，照常朗读（口径见 spec/state-machine 01 live 节）。
    let t = step(
        &live_inflight(&[1]),
        tr_ok(1, Some(RiskReason::Number)),
        &live_cfg(),
    );
    assert!(t
        .actions
        .iter()
        .any(|a| matches!(a, Action::StartTts { .. })));
}

#[test]
fn live_virtual_mic_failure_no_longer_keeps_capturing() {
    // WC-5（2026-11-11 裁定，取代旧的“只出横幅、采集不中断”）：虚拟麦写不进去时原声同样出不去，
    // 必须停一直说进 `mic-failed`；详见下方 `virtual_mic_write_failure_stops_live_and_enters_mic_failed`。
    let mut s = live_inflight(&[]);
    s.live_tts_ids = vec![UtteranceId(1)];
    let t = step(
        &s,
        Event::VirtualMicUnavailable(ErrorCode::DeviceLost),
        &live_cfg(),
    );
    assert!(t.handled);
    assert!(t.state.mic_failed);
    assert!(!t.state.live_active);
    // 名额仍由 PlaybackEnd 释放。
    let t2 = step(
        &t.state,
        Event::PlaybackEnd {
            utt_id: UtteranceId(1),
        },
        &live_cfg(),
    );
    assert!(t2.state.live_tts_ids.is_empty());
}

#[test]
fn live_retryable_translate_error_schedules_retry_without_dropping_inflight() {
    let t = step(
        &live_inflight(&[1]),
        Event::TrErr {
            utt_id: UtteranceId(1),
            err: AppError::new(ErrorCode::TrTimeout),
            will_retry: true,
        },
        &live_cfg(),
    );
    assert!(t
        .actions
        .iter()
        .any(|a| matches!(a, Action::ScheduleRetry { utt_id, .. } if *utt_id == UtteranceId(1))));
    assert_eq!(
        t.state.inflight_ids,
        vec![UtteranceId(1)],
        "重试期间句仍在途"
    );
}

// ───────────── 票 15：发言侧失败、降级与告警（S5 / S7 / WC-5 / WD-1） ─────────────

/// live 采集中、一句在途、当前半句 id 比在途句大 1（`LiveStop` 会丢弃它）。
fn live_ready(id: u64) -> ChainState {
    let mut s = ChainState::new(Chain::Speak);
    s.phase = Phase::Capturing;
    s.live_active = true;
    s.inflight_ids = vec![UtteranceId(id)];
    s.inflight = 1;
    s.utt = Some(UtteranceId(id + 1));
    s.next_utt = id + 2;
    s
}

/// 把下一句换到在途集里（模拟 VAD 句尾后又说了新的一整句）。
fn next_live_sentence(mut s: ChainState, id: u64) -> ChainState {
    s.inflight_ids = vec![UtteranceId(id)];
    s.inflight = 1;
    s.utt = Some(UtteranceId(id + 1));
    s.next_utt = id + 2;
    s
}

fn tr_final(id: u64) -> Event {
    Event::TrErr {
        utt_id: UtteranceId(id),
        err: AppError::new(ErrorCode::TrNet),
        will_retry: false,
    }
}

fn has_ui(t: &Transition, want: UiEvent) -> bool {
    t.actions.iter().any(|a| *a == Action::Emit(want.clone()))
}

#[test]
fn live_two_final_translate_failures_enter_mic_fallback_and_stop_capture() {
    let c = live_cfg();
    let t1 = step(&live_ready(1), tr_final(1), &c);
    assert!(t1.handled);
    assert_eq!(t1.state.speak_fail_streak, 1, "只数最终失败");
    assert!(t1.state.live_active, "1 句失败还不到阈值");
    assert!(!has_ui(&t1, UiEvent::MicFallback));

    let t2 = step(&next_live_sentence(t1.state, 3), tr_final(3), &c);
    assert!(t2.state.mic_fallback, "连续 2 句最终失败 → MicFallback");
    assert!(!t2.state.live_active, "降级后连续翻译停");
    assert!(
        t2.actions.contains(&Action::StopCapture),
        "只停识别采集（不等于关麦克风）"
    );
    assert!(
        has_ui(&t2, UiEvent::MicFallback),
        "发 mic_fallback 事实事件"
    );
    assert_eq!(t2.state.phase, Phase::Idle);
}

#[test]
fn mic_fallback_does_not_auto_recover_only_live_start_does() {
    let c = live_cfg();
    let t1 = step(&live_ready(1), tr_final(1), &c);
    let t2 = step(&next_live_sentence(t1.state, 3), tr_final(3), &c);
    let s = t2.state;

    // 在途句完成等都不自动恢复（不自动开麦，避免不知情送声）。
    let done = step(
        &s,
        Event::TrOk {
            utt_id: UtteranceId(1),
            text: "x".into(),
            risk: None,
        },
        &c,
    );
    assert!(done.state.mic_fallback, "不自动恢复");
    assert!(!done.state.live_active);

    let re = step(&s, Event::LiveStart, &c);
    assert!(re.state.live_active, "用户重新开一直说才回 live");
    assert!(!re.state.mic_fallback);
    assert!(re.actions.contains(&Action::StartCapture));
    assert!(has_ui(&re, UiEvent::MicLive));
}

#[test]
fn live_reset_clears_stale_failure_state_without_starting_capture() {
    // 2026-12-03 用户裁定：切模式要清理上一模式无意义的运行态；清理本身不开始采集。
    let c = live_cfg();
    let t1 = step(&live_ready(1), tr_final(1), &c);
    let t2 = step(&next_live_sentence(t1.state, 3), tr_final(3), &c);
    assert!(t2.state.mic_fallback);
    let mut stale = t2.state;
    stale.mic_failed = true;
    let r = step(&stale, Event::LiveReset, &c);
    assert!(r.handled);
    assert!(!r.state.mic_fallback, "降级事实随模式切换清掉");
    assert!(!r.state.mic_failed, "送不出去事实随模式切换清掉");
    assert_eq!(r.state.speak_fail_streak, 0);
    assert!(!r.state.live_active, "清理不等于开始采集");
    assert!(!r.actions.contains(&Action::StartCapture));
    assert!(!has_ui(&r, UiEvent::MicLive));
    // 清理后用户重新开一直说（或切回 auto）：从干净状态进入 live。
    let re = step(&r.state, Event::LiveStart, &c);
    assert!(re.state.live_active);
    assert!(!re.state.mic_fallback && !re.state.mic_failed);
}

#[test]
fn retryable_translate_error_does_not_count_and_success_resets_streak() {
    let c = live_cfg();
    let retry = step(
        &live_ready(1),
        Event::TrErr {
            utt_id: UtteranceId(1),
            err: AppError::new(ErrorCode::TrTimeout),
            will_retry: true,
        },
        &c,
    );
    assert_eq!(retry.state.speak_fail_streak, 0, "可重试不算最终失败");

    let one = step(&live_ready(1), tr_final(1), &c);
    assert_eq!(one.state.speak_fail_streak, 1);
    let ok = step(
        &next_live_sentence(one.state, 3),
        Event::TrOk {
            utt_id: UtteranceId(3),
            text: "x".into(),
            risk: None,
        },
        &c,
    );
    assert_eq!(ok.state.speak_fail_streak, 0, "成功一句清零");
    // 只失败 1 句不会降级。
    let again = step(&next_live_sentence(ok.state, 5), tr_final(5), &c);
    assert_eq!(again.state.speak_fail_streak, 1);
    assert!(!again.state.mic_fallback);
}

#[test]
fn speak_failure_counter_is_independent_per_chain() {
    // 两侧各自一份计数：发言侧的失败不改变旁听链路的 ChainState（旁听侧 ListenFallback 归 T-0076）。
    let c = live_cfg();
    let listen = ChainState::new(Chain::Listen);
    let t = step(&live_ready(1), tr_final(1), &c);
    assert_eq!(t.state.speak_fail_streak, 1);
    assert_eq!(listen.speak_fail_streak, 0, "旁听链路不受发言失败影响");
}

#[test]
fn single_shot_translate_failure_does_not_enter_mic_fallback() {
    let mut s = ChainState::new(Chain::Speak);
    s.phase = Phase::Translating;
    s.utt = Some(UtteranceId(1));
    s.next_utt = 2;
    let t = step(&s, tr_final(1), &c_hold_cfg());
    assert!(!t.state.mic_fallback, "单次路没有持续原声通路，不走降级");
    assert_eq!(t.state.speak_fail_streak, 0);
}

fn c_hold_cfg() -> StepCfg {
    cfg_with(|c| c.trigger = Trigger::Hold)
}

#[test]
fn virtual_mic_write_failure_stops_live_and_enters_mic_failed() {
    let c = live_cfg();
    let mut s = live_ready(1);
    s.inflight_ids.clear();
    s.inflight = 0;
    s.utt = Some(UtteranceId(9));
    s.live_tts_ids = vec![UtteranceId(2)];
    let t = step(&s, Event::VirtualMicUnavailable(ErrorCode::DeviceLost), &c);
    assert!(t.handled);
    assert!(t.state.mic_failed, "送不出去 = mic-failed");
    assert!(!t.state.live_active, "一直说自动停（不是标一下就继续）");
    assert!(t.actions.contains(&Action::StopCapture));
    assert!(has_ui(&t, UiEvent::MicFailed));
    assert!(
        !t.actions
            .contains(&Action::ShowBanner(ErrorCode::DeviceLost)),
        "只留一条失败事实，避免叠加第二条系统通知"
    );
    assert_eq!(t.state.phase, Phase::Idle);
}

#[test]
fn mic_failed_stays_stopped_until_user_reopens_live() {
    let c = live_cfg();
    let mut s = live_ready(1);
    s.live_tts_ids = vec![UtteranceId(1)];
    let t = step(
        &s,
        Event::VirtualMicUnavailable(ErrorCode::DriverNotLoaded),
        &c,
    );
    let s = t.state;
    // 在途句收尾不自动重开采集。
    let pb = step(
        &s,
        Event::PlaybackEnd {
            utt_id: UtteranceId(1),
        },
        &c,
    );
    assert!(pb.state.mic_failed);
    assert!(!pb.state.live_active);
    assert!(!pb.actions.contains(&Action::StartCapture));
    // 重新开一直说：清除失败相位、重新采集。
    let re = step(&s, Event::LiveStart, &c);
    assert!(re.state.live_active);
    assert!(!re.state.mic_failed);
    assert!(re.actions.contains(&Action::StartCapture));
}

#[test]
fn live_stop_discards_half_sentence_and_emits_mic_stopped() {
    let c = live_cfg();
    let t = step(&live_ready(7), Event::LiveStop, &c);
    assert!(t.handled);
    assert!(!t.state.live_active);
    assert_eq!(t.state.phase, Phase::Idle);
    assert!(
        !t.actions.iter().any(|a| matches!(a, Action::StartAsr(_))),
        "未进 VAD 句尾的半句不送识别（S7）"
    );
    assert!(t.actions.contains(&Action::StopCapture));
    assert!(has_ui(&t, UiEvent::MicStopped));
    // 已进在途的句子照常完成。
    let ok = step(
        &next_live_sentence(t.state, 7),
        Event::TrOk {
            utt_id: UtteranceId(7),
            text: "x".into(),
            risk: None,
        },
        &c,
    );
    assert!(ok
        .actions
        .contains(&Action::PersistUtterance(UtteranceId(7))));
}

#[test]
fn live_start_announces_mic_live() {
    let c = live_cfg();
    let t = step(&ChainState::new(Chain::Speak), Event::LiveStart, &c);
    assert!(t.state.live_active);
    assert!(t.actions.contains(&Action::StartCapture));
    assert!(has_ui(&t, UiEvent::MicLive));
}

// ───────────── N-1135：live 合成彻底失败 → mic-failed ─────────────

#[test]
fn live_terminal_synth_failure_enters_mic_failed_and_stops_live() {
    let c = live_cfg();
    let mut s = live_ready(1);
    s.inflight_ids.clear();
    s.inflight = 0;
    let t = step(&s, Event::TtsErr(AppError::new(ErrorCode::TtsFail)), &c);
    assert!(t.handled, "live 相位恒为 Capturing，也必须受理");
    assert!(t.state.mic_failed, "合成彻底失败 = 这一句没送出去");
    assert!(!t.state.live_active, "一直说自动停");
    assert!(t.actions.contains(&Action::StopCapture));
    assert!(has_ui(&t, UiEvent::MicFailed));
    assert_eq!(t.state.phase, Phase::Idle);
    assert!(
        !t.actions.contains(&Action::ShowBanner(ErrorCode::TtsFail)),
        "只留一条失败事实，不叠加横幅/第二次通知"
    );
    assert!(
        !t.actions.contains(&Action::DegradeTts),
        "引擎链已在合成层回退；核心不再降级重试"
    );
}

#[test]
fn single_shot_first_synth_failure_still_only_degrades() {
    // 可降级的单块/首次失败仍只降级重试，不进 mic-failed（单次路走 `Failed`，与 live 区分）。
    let c = cfg_with(|c| c.trigger = Trigger::Hold);
    let mut s = ChainState::new(Chain::Speak);
    s.phase = Phase::Synthesizing;
    s.utt = Some(UtteranceId(1));
    s.next_utt = 2;
    let t = step(&s, Event::TtsErr(AppError::new(ErrorCode::TtsFail)), &c);
    assert!(t.handled);
    assert!(!t.state.mic_failed);
    assert!(t.actions.contains(&Action::DegradeTts));
    assert!(t.actions.contains(&Action::RetryTtsFixed {
        utt_id: UtteranceId(1)
    }));
}

#[test]
fn mic_failed_from_synth_failure_resets_only_on_user_reopen() {
    let c = live_cfg();
    let mut s = live_ready(1);
    s.inflight_ids.clear();
    s.inflight = 0;
    let t = step(&s, Event::TtsErr(AppError::new(ErrorCode::TtsFail)), &c);
    let s = t.state;
    // 在途残留事件不自动重开。
    let pb = step(
        &s,
        Event::PlaybackEnd {
            utt_id: UtteranceId(1),
        },
        &c,
    );
    assert!(pb.state.mic_failed);
    assert!(!pb.state.live_active);
    assert!(!pb.actions.contains(&Action::StartCapture));
    // 用户重新开一直说：清失败相位、重新采集（「下一句开始能复位」）。
    let re = step(&s, Event::LiveStart, &c);
    assert!(re.state.live_active);
    assert!(!re.state.mic_failed);
    assert!(re.actions.contains(&Action::StartCapture));
}
