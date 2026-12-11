use super::*;

// ───────────── ⑥ 串音 ─────────────

#[test]
fn ptt_ux_crosstalk_forces_confirm_and_hints_headphones() {
    let t = run(
        &spk(Phase::Translating),
        tr_ok(Some(RiskReason::CrossTalk)),
        &auto_cfg(),
    );
    assert_eq!(t.state.phase, Phase::AwaitConfirm);
    assert!(t.actions.contains(&Action::EmitConfirmRequest {
        utt_id: U,
        forced: Some(RiskReason::CrossTalk),
    }));
    assert!(t
        .actions
        .contains(&Action::ShowBanner(ErrorCode::DeviceSame)));
    // 其它强制原因不带戴耳机提示。
    let t = run(
        &spk(Phase::Translating),
        tr_ok(Some(RiskReason::Number)),
        &auto_cfg(),
    );
    assert!(!t
        .actions
        .contains(&Action::ShowBanner(ErrorCode::DeviceSame)));
}

#[test]
fn ptt_ux_crosstalk_text_similarity_hits_peer_echo() {
    let mut w = PeerTextWindow::new();
    w.record(
        1_000,
        "Let's move on to the budget review for next quarter.",
    );
    // 外放漏进麦、识别略有出入。
    let hit = w.check(3_000, "lets move on to the budget review for next quarter");
    let hit = hit.expect("应命中");
    assert!(hit.similarity >= SIMILARITY_THRESHOLD);
    assert_eq!(hit.age_ms, 2_000);
    // 只拾到半句（包含关系）。
    assert!(w.check(3_500, "the budget review for next").is_some());
}

#[test]
fn ptt_ux_crosstalk_unrelated_text_not_flagged() {
    let mut w = PeerTextWindow::new();
    w.record(
        1_000,
        "Let's move on to the budget review for next quarter.",
    );
    assert!(w.check(2_000, "我想补充一下上周的测试结果").is_none());
    assert!(w.check(2_000, "ok").is_none(), "过短文本不参与");
    assert!(similarity("hello world again", "completely different text") < SIMILARITY_THRESHOLD);
}

#[test]
fn ptt_ux_crosstalk_window_is_five_seconds_and_clearable() {
    let mut w = PeerTextWindow::new();
    w.record(0, "this is what the other side just said");
    assert!(w
        .check(WINDOW_MS, "this is what the other side just said")
        .is_some());
    assert!(
        w.check(WINDOW_MS + 1, "this is what the other side just said")
            .is_none(),
        "超过 5s 的对方文本不再参与"
    );
    w.record(10_000, "another sentence from the peer");
    w.clear();
    assert!(w.check(10_100, "another sentence from the peer").is_none());
}

#[test]
fn ptt_ux_crosstalk_debug_never_prints_text() {
    let mut w = PeerTextWindow::new();
    w.record(0, "secret meeting words here");
    let s = format!("{w:?}");
    assert!(!s.contains("secret") && s.contains("1 entries"));
}

// ───────────── ⑤ 预告语 ─────────────

#[test]
fn ptt_ux_disclosure_default_ask_never_auto_plays() {
    let mut st = DisclosureState::new();
    assert_eq!(
        st.before_speak(Disclosure::Ask, VoiceKind::Cloned),
        DisclosureAction::Ask
    );
    // P1-2：询问发出 ≠ 已问。没得到答复前 `is_resolved()` 必须仍为 false。
    assert!(!st.is_resolved(), "未答复不得记“已问”");
    assert!(!st.answer(DisclosureAnswer::Skip));
    assert!(st.is_resolved());
    assert_eq!(
        st.before_speak(Disclosure::Ask, VoiceKind::Cloned),
        DisclosureAction::Skip,
        "答复之后本场不再问"
    );
}

#[test]
fn ptt_ux_disclosure_unanswered_ask_is_repeated_but_throttled_and_never_plays() {
    // 用户没看到/忽略：不播预告语也不当作已问；之后每 ASK_REPEAT_EVERY 句克隆声再询问一次（间隔内静默，避免句句打扰）。
    let mut st = DisclosureState::new();
    let mut acts = Vec::new();
    for _ in 0..(ASK_REPEAT_EVERY * 2) {
        acts.push(st.before_speak(Disclosure::Ask, VoiceKind::Cloned));
    }
    assert_eq!(
        acts.iter().filter(|a| **a == DisclosureAction::Ask).count(),
        2
    );
    assert_eq!(acts[0], DisclosureAction::Ask);
    assert_eq!(acts[ASK_REPEAT_EVERY as usize], DisclosureAction::Ask);
    assert!(acts.iter().all(|a| *a != DisclosureAction::AutoPlay));
    assert!(!st.is_resolved());
    // 新会话重置。
    st.reset();
    assert_eq!(
        st.before_speak(Disclosure::Ask, VoiceKind::Cloned),
        DisclosureAction::Ask
    );
}

#[test]
fn ptt_ux_disclosure_auto_plays_once_and_off_never() {
    let mut st = DisclosureState::new();
    assert_eq!(
        st.before_speak(Disclosure::Auto, VoiceKind::Cloned),
        DisclosureAction::AutoPlay
    );
    assert_eq!(
        st.before_speak(Disclosure::Auto, VoiceKind::Cloned),
        DisclosureAction::Skip
    );
    st.reset();
    assert_eq!(
        st.before_speak(Disclosure::Off, VoiceKind::Cloned),
        DisclosureAction::Skip
    );
}

#[test]
fn ptt_ux_disclosure_only_for_cloned_voice() {
    let mut st = DisclosureState::new();
    for v in [VoiceKind::Fixed, VoiceKind::System] {
        assert_eq!(st.before_speak(Disclosure::Auto, v), DisclosureAction::Skip);
    }
    assert!(!st.is_resolved(), "固定音色不消耗本场的披露机会");
    assert!(st.answer(DisclosureAnswer::Play));
}

#[test]
fn ptt_ux_disclosure_text_template_and_custom() {
    assert!(disclosure_text("", "zh").contains("AI"));
    assert_eq!(disclosure_text("  自定义说明  ", "zh"), "自定义说明");
    // 未登记语言回落英文。
    assert_eq!(disclosure_text("", "xx"), disclosure_text("", "en"));
    assert!(TEMPLATES.iter().all(|(_, t)| !t.is_empty()));
}
