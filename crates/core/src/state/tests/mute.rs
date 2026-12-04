use super::*;

// ───────────── 发言静音（T-0048，state-machine.md「发言静音」） ─────────────

fn muted_idle() -> ChainState {
    let mut s = spk(Phase::Idle);
    s.speak_muted = true;
    s
}

fn emitted(t: &Transition) -> Vec<UiEvent> {
    t.actions
        .iter()
        .filter_map(|a| match a {
            Action::Emit(u) => Some(u.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn speak_mute_event_sets_and_clears_flag_only_on_speak_chain_and_is_idempotent() {
    let on = step(&spk(Phase::Idle), Event::SpeakMute { muted: true }, &d());
    assert!(on.handled && on.state.speak_muted);
    assert_eq!(
        emitted(&on),
        vec![UiEvent::SpeakMuteChanged { muted: true }]
    );
    // 重复置位：不重复发镜像事件
    let again = step(&on.state, Event::SpeakMute { muted: true }, &d());
    assert!(!again.handled);
    let off = step(&on.state, Event::SpeakMute { muted: false }, &d());
    assert!(off.handled && !off.state.speak_muted);
    assert_eq!(
        emitted(&off),
        vec![UiEvent::SpeakMuteChanged { muted: false }]
    );
    // 旁听链路不受理
    let l = step(&lst(Phase::Idle, 0), Event::SpeakMute { muted: true }, &d());
    assert!(!l.handled && !l.state.speak_muted);
    // 静音是运行态，不是配置：不产生任何配置/预设类动作
    assert!(on
        .actions
        .iter()
        .all(|a| matches!(a, Action::Emit(UiEvent::SpeakMuteChanged { .. }))));
}

#[test]
fn speak_muted_idle_ignores_every_start_event_and_emits_muted_busy() {
    let hold = d();
    let toggle = cfg_with(|c| c.trigger = Trigger::Toggle);
    let live = cfg_with(|c| c.trigger = Trigger::Live);
    let cases: Vec<(Event, &StepCfg)> = vec![
        (Event::PressStart, &hold),
        (Event::Toggle { held_ms: 0 }, &toggle),
        (Event::LiveStart, &live),
        (
            Event::PhraseLive {
                text_src: "你好".into(),
            },
            &hold,
        ),
        (
            Event::QuickPhraseSend {
                text_src: "好".into(),
                text_dst: "ok".into(),
                risk: None,
            },
            &hold,
        ),
        (Event::ReplayLast, &hold),
    ];
    for (ev, cfg) in cases {
        let t = step(&muted_idle(), ev.clone(), cfg);
        assert!(t.handled, "{ev:?}");
        assert_eq!(t.state.phase, Phase::Idle, "{ev:?}：不录音/不翻译/不出声");
        assert_eq!(t.actions, vec![busy_ev(BusyReason::Muted)], "{ev:?}");
        assert!(t.state.speak_muted, "静音状态不变");
    }
}

#[test]
fn speak_mute_while_live_active_stops_live_capture_like_live_stop() {
    // 回归：Live 模式持续采集中点“静音”必须真的停采集，而不是只改标记。
    let mut s = spk(Phase::Capturing);
    s.live_active = true;
    let t = step(&s, Event::SpeakMute { muted: true }, &live_cfg());
    assert!(t.handled && t.state.speak_muted);
    assert!(!t.state.live_active, "live 采集结束");
    assert!(t.actions.contains(&Action::StopCapture));
    // S7（票 15）：静音等同 LiveStop——未到 VAD 句尾的半句丢弃、不送识别；已进在途的句子照常走完。
    assert!(!t.actions.contains(&Action::StartAsr(U)), "半句不送识别");
    assert!(emitted(&t).contains(&UiEvent::MicStopped));
    assert_eq!(t.state.phase, Phase::Idle);
    assert!(emitted(&t).contains(&UiEvent::SpeakMuteChanged { muted: true }));
    assert!(emitted(&t).contains(&UiEvent::HotkeyBusy {
        reason: BusyReason::Muted
    }));
    // 之后再 LiveStart 被静音拦住（句子走完回 Idle 后）
    let mut idle = t.state.clone();
    idle.phase = Phase::Idle;
    idle.reset_utt();
    let again = step(&idle, Event::LiveStart, &live_cfg());
    assert_eq!(again.actions, vec![busy_ev(BusyReason::Muted)]);
    // 非 live 的静音不发 busy 提示
    let plain = step(&spk(Phase::Idle), Event::SpeakMute { muted: true }, &d());
    assert!(!emitted(&plain)
        .iter()
        .any(|e| matches!(e, UiEvent::HotkeyBusy { .. })));
}

#[test]
fn speak_muted_does_not_nag_for_events_that_would_be_ignored_anyway() {
    // hold 模式下的 Toggle、toggle 模式下的 PressStart 本来就无意义：静音时也不冒“已静音”
    let t = step(&muted_idle(), Event::Toggle { held_ms: 0 }, &d());
    assert!(!t.handled);
    let toggle = cfg_with(|c| c.trigger = Trigger::Toggle);
    let t = step(&muted_idle(), Event::PressStart, &toggle);
    assert!(!t.handled);
}

#[test]
fn speak_muted_lets_inflight_sentence_finish_and_keeps_existing_busy_rules() {
    for ph in [
        Phase::Capturing,
        Phase::Recognizing,
        Phase::Translating,
        Phase::AwaitConfirm,
        Phase::Synthesizing,
        Phase::Holding,
        Phase::Outputting,
    ] {
        let mut s = spk(ph);
        s.speak_muted = true;
        // 在途事件照常推进：播完/取消仍然有效
        let c = step(&s, Event::Cancel, &d());
        assert!(c.handled && c.state.phase == Phase::Idle, "{ph:?}");
        assert!(c.state.speak_muted, "取消不改变静音");
    }
    // 在途一句翻译完成仍进入既有流程（确认面板），不被静音打断
    let mut s = spk(Phase::Translating);
    s.speak_muted = true;
    let t = step(&s, tr_ok(), &d());
    assert!(t.handled);
    assert_eq!(t.state.phase, Phase::AwaitConfirm);
    // 非 Idle 时再按 PTT：票 06 起处理中一律忽略并提示，不覆盖、不排队
    let mut s = spk(Phase::Translating);
    s.speak_muted = true;
    let t = step(&s, Event::PressStart, &d());
    assert!(t.handled);
    assert_eq!(t.state.phase, Phase::Translating);
    assert!(t.state.slots.is_empty());
    assert!(t.actions.contains(&busy_ev(BusyReason::Processing)));
}

#[test]
fn speak_mute_independent_of_panic_stop_and_session_end_resets_it() {
    // 全停后输出锁定与静音相互独立
    let mut s = muted_idle();
    let t = step(&s, Event::PanicStop, &d());
    assert!(t.state.output_locked && t.state.speak_muted);
    // 锁定 + 静音时按说话键：照常解除锁定（独立），但不开始录音
    s = t.state;
    let t = step(&s, Event::PressStart, &d());
    assert!(t.handled);
    assert!(!t.state.output_locked && t.state.speak_muted);
    assert_eq!(t.state.phase, Phase::Idle);
    let em = emitted(&t);
    assert!(em.contains(&UiEvent::OutputUnlocked));
    assert!(em.contains(&UiEvent::HotkeyBusy {
        reason: BusyReason::Muted
    }));
    assert!(!t.actions.contains(&Action::StartCapture));
    // 会话结束复位静音并通知镜像
    let t = step(&muted_idle(), Event::SessionEnd, &d());
    assert!(!t.state.speak_muted);
    assert!(emitted(&t).contains(&UiEvent::SpeakMuteChanged { muted: false }));
    // 没静音时会话结束不多发事件
    let t = step(&spk(Phase::Idle), Event::SessionEnd, &d());
    assert!(emitted(&t).is_empty());
}

#[test]
fn speak_unmuted_behaves_exactly_as_before() {
    let t = step(&spk(Phase::Idle), Event::PressStart, &d());
    assert_eq!(t.state.phase, Phase::Capturing);
    assert!(t.actions.contains(&Action::StartCapture));
}
