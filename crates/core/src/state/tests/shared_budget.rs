use super::*;

#[test]
fn shared_external_events_any_phase() {
    for chain in [Chain::Speak, Chain::Listen] {
        let s = ChainState::new(chain);
        let h = d();
        let t = step(&s, Event::BreakerChanged { open: true }, &h);
        assert!(t.handled && t.state.breaker_open);
        let t = step(
            &s,
            Event::NetworkPath {
                online: false,
                kind: NetKind::Wifi,
            },
            &h,
        );
        assert!(t.handled && !t.state.online);
        assert!(t
            .actions
            .contains(&Action::Emit(UiEvent::NetworkStatus { online: false })));
        let t2 = step(
            &t.state,
            Event::NetworkPath {
                online: true,
                kind: NetKind::Wifi,
            },
            &h,
        );
        assert_eq!(
            t2.actions.contains(&Action::BackfillTranslations),
            chain == Chain::Listen
        );
        assert!(step(&s, Event::PresetChanged, &h).handled);
        let t = step(
            &s,
            Event::ConfigChanged {
                keys: vec!["subtitle.mode".into()],
            },
            &h,
        );
        assert!(!t.actions.contains(&Action::RebuildDevices));
        let t = step(
            &s,
            Event::BackendSwitched {
                task: "translate".into(),
                from: "a".into(),
                to: "b".into(),
            },
            &h,
        );
        assert!(t.handled);
        let t = step(&s, Event::PanicStop, &h);
        assert!(t.handled && t.actions.contains(&Action::StopPlayback));
    }
    let t = step(
        &spk(Phase::Capturing),
        Event::ConfigChanged {
            keys: vec!["devices.mic".into()],
        },
        &d(),
    );
    assert!(t.actions.contains(&Action::RebuildDevices));
    let t = step(
        &spk(Phase::Idle),
        Event::ConfigChanged {
            keys: vec!["devices.mic".into()],
        },
        &d(),
    );
    assert!(!t.actions.contains(&Action::RebuildDevices));
}

#[test]
fn thermal_ladder_is_monotonic() {
    let h = d();
    let s = ChainState::new(Chain::Speak);
    let t = step(&s, Event::ThermalChanged { level: 1 }, &h);
    assert_eq!(t.actions, vec![Action::Degrade(DegradeStep::DraftOff)]);
    let t2 = step(&t.state, Event::ThermalChanged { level: 0 }, &h);
    assert!(t2.actions.is_empty());
    assert_eq!(t2.state.degrade_step, DegradeStep::DraftOff);
    let t3 = step(&t2.state, Event::ThermalChanged { level: 9 }, &h);
    assert_eq!(t3.actions, vec![Action::Degrade(DegradeStep::AsrTierDown)]);
    let off = cfg_with(|c| c.adaptive = false);
    assert!(step(&s, Event::ThermalChanged { level: 3 }, &off)
        .actions
        .is_empty());
}

#[test]
fn budget_exceeded_ladder() {
    let mut c = d();
    let s = spk(Phase::Translating);
    let t = step(
        &s,
        Event::BudgetExceeded {
            scope: BudgetScope::Daily,
        },
        &c,
    );
    assert_eq!(t.state.phase, Phase::Translating);
    assert!(!t.actions.contains(&banner(ErrorCode::TrQuota)));
    c.budget_on_cap = BudgetOnCap::SourceOnly;
    let t = step(
        &s,
        Event::BudgetExceeded {
            scope: BudgetScope::Monthly,
        },
        &c,
    );
    assert!(t.actions.contains(&banner(ErrorCode::TrQuota)));
    assert_eq!(t.state.phase, Phase::Translating);
    c.budget_on_cap = BudgetOnCap::Stop;
    let t = step(
        &s,
        Event::BudgetExceeded {
            scope: BudgetScope::Monthly,
        },
        &c,
    );
    assert_eq!(t.state.phase, Phase::Idle);
    assert!(t.actions.contains(&Action::CancelInflight));
}

#[test]
fn budget_source_only_keeps_asr_and_shows_source_while_stop_does_not() {
    let l = lst(Phase::Capturing, 1);
    let has_tr = |t: &Transition| {
        t.actions
            .iter()
            .any(|x| matches!(x, Action::StartTranslate { .. }))
    };
    let ev = Event::BudgetExceeded {
        scope: BudgetScope::Daily,
    };
    // source_only：封顶后新句不再翻译，但出原文字幕并落库；识别链路不被取消
    let so = cfg_with(|c| c.budget_on_cap = BudgetOnCap::SourceOnly);
    let t = step(&l, ev.clone(), &so);
    assert_eq!(t.state.cap_mode, Some(BudgetOnCap::SourceOnly));
    assert!(!t.actions.contains(&Action::CancelInflight));
    let t = step(
        &t.state,
        Event::VadSentenceEnd {
            utt_id: UtteranceId(2),
            pcm_ref: PcmRef(0),
        },
        &so,
    );
    assert!(t.actions.contains(&Action::StartAsr(UtteranceId(2))));
    let t = step(
        &t.state,
        Event::AsrOk {
            utt_id: UtteranceId(2),
            text: "hi".into(),
            lang: lang(),
        },
        &so,
    );
    assert!(!has_tr(&t));
    assert!(t.actions.contains(&Action::Emit(UiEvent::SubtitleFinal {
        utt_id: UtteranceId(2)
    })));
    assert!(t
        .actions
        .contains(&Action::PersistUtterance(UtteranceId(2))));
    // stop：停翻，新句只落库，不出字幕
    let st = cfg_with(|c| c.budget_on_cap = BudgetOnCap::Stop);
    let t = step(&l, ev.clone(), &st);
    assert!(t.actions.contains(&Action::CancelInflight));
    let t = step(
        &t.state,
        Event::VadSentenceEnd {
            utt_id: UtteranceId(3),
            pcm_ref: PcmRef(0),
        },
        &st,
    );
    let t = step(
        &t.state,
        Event::AsrOk {
            utt_id: UtteranceId(3),
            text: "hi".into(),
            lang: lang(),
        },
        &st,
    );
    assert!(!has_tr(&t));
    assert!(t
        .actions
        .contains(&Action::PersistUtterance(UtteranceId(3))));
    assert!(!t
        .actions
        .iter()
        .any(|x| matches!(x, Action::Emit(UiEvent::SubtitleFinal { .. }))));
    // continue：不封顶，照常翻译
    let c = d();
    let t = step(&l, ev, &c);
    assert_eq!(t.state.cap_mode, None);
}
