use super::*;

// ───────── 全矩阵不变量 ─────────

fn all_events() -> Vec<Event> {
    let err = || AppError::new(ErrorCode::Internal);
    vec![
        Event::PressStart,
        Event::PressRelease { held_ms: 500 },
        Event::Toggle { held_ms: 500 },
        Event::LiveStart,
        Event::LiveStop,
        Event::HotkeyLost,
        Event::Cancel,
        Event::ConfirmSend {
            utt_id: U,
            text_src: "a".into(),
            text_dst: "b".into(),
        },
        Event::ConfirmDiscard { utt_id: U },
        Event::ConfirmRerecord { utt_id: U },
        Event::Retranslate {
            utt_id: U,
            text_src: "a".into(),
        },
        Event::StopPlayback,
        Event::UndoExpired,
        Event::ReplayLast,
        Event::PanicStop,
        Event::PeerSpeech { dur_ms: 5000 },
        Event::CorrectionExpired,
        Event::VirtualMicUnavailable(ErrorCode::DriverAbsent),
        Event::VadSentenceEnd {
            utt_id: U,
            pcm_ref: PcmRef(0),
        },
        asr_ok("x"),
        Event::AsrEmpty { utt_id: U },
        Event::AsrErr(err()),
        tr_ok(),
        tr_err(ErrorCode::TrBad, false),
        Event::TtsChunkReady { utt_id: U },
        Event::TtsErr(err()),
        Event::PlaybackEnd { utt_id: U },
        Event::ListenResume,
        Event::ListenPause,
        Event::SessionStart,
        Event::SessionEnd,
        Event::PreflightFailed(err()),
        Event::SelfCheckDone { excluded: false },
        Event::HeadphonesConfirmed,
        Event::PermChanged {
            kind: PermKind::Mic,
            granted: false,
        },
        Event::PermChanged {
            kind: PermKind::SysAudio,
            granted: false,
        },
        Event::DeviceChanged,
        Event::CaptureFailed(err()),
        Event::ConfigChanged {
            keys: vec!["devices.mic".into()],
        },
        Event::PresetChanged,
        Event::ModelLoadFailed {
            model_id: "m".into(),
            role: ModelRole::Asr,
        },
        Event::BreakerChanged { open: true },
        Event::SystemSleep,
        Event::SystemWake,
        Event::NetworkPath {
            online: false,
            kind: NetKind::Other,
        },
        Event::ThermalChanged { level: 2 },
        Event::BackendSwitched {
            task: "t".into(),
            from: "a".into(),
            to: "b".into(),
        },
        Event::BudgetExceeded {
            scope: BudgetScope::Daily,
        },
        Event::BacklogChanged { level: L4 },
    ]
}

#[test]
fn full_matrix_invariants() {
    let cfgs = [
        d(),
        cfg_with(|c| c.trigger = Trigger::Toggle),
        cfg_with(|c| c.trigger = Trigger::Live),
        no_confirm(),
    ];
    for cfg in &cfgs {
        for chain in [Chain::Speak, Chain::Listen] {
            for p in Phase::ALL {
                if chain == Chain::Listen && !matches!(p, Phase::Idle | Phase::Capturing) {
                    continue;
                }
                let mut s = if chain == Chain::Speak {
                    spk(p)
                } else {
                    lst(p, 2)
                };
                s.gen = 5;
                for ev in all_events() {
                    let t = step(&s, ev.clone(), cfg);
                    if !t.handled {
                        assert_eq!(
                            t.state, s,
                            "unhandled changed state: {ev:?} @ {chain:?}/{p:?}"
                        );
                        assert!(t.actions.is_empty(), "unhandled emitted: {ev:?}");
                    } else {
                        assert!(t.state.gen >= s.gen, "gen went backwards: {ev:?}");
                        assert_eq!(t.state.chain, chain);
                        if chain == Chain::Listen {
                            assert!(
                                matches!(t.state.phase, Phase::Idle | Phase::Capturing),
                                "listen left to {:?} on {ev:?}",
                                t.state.phase
                            );
                        }
                        if t.state.gen > s.gen {
                            assert!(
                                t.actions
                                    .iter()
                                    .any(|a| matches!(a, Action::BumpGen(c) if *c == chain)),
                                "gen bump without action: {ev:?}"
                            );
                        }
                    }
                    assert_eq!(step(&s, ev.clone(), cfg), t, "step must be pure");
                }
            }
        }
    }
}

#[test]
fn panic_from_every_speak_phase_reaches_idle_and_bumps_gen() {
    for p in Phase::ALL {
        let t = step(&spk(p), Event::PanicStop, &d());
        assert_eq!(t.state.phase, Phase::Idle);
        assert_eq!(t.state.gen, 1);
        assert!(!t.state.live_active);
    }
}

#[test]
fn step_cfg_defaults() {
    let c = StepCfg::default();
    assert_eq!(c.trigger, Trigger::Hold);
    assert!(c.confirm && !c.tap_to_lock && c.auto_send_guard && c.correction_prefix && c.adaptive);
    assert_eq!(c.speak_output, OutputMode::Voice);
    assert_eq!(c.listen_output, OutputMode::Subtitle);
    assert_eq!((c.undo_window_ms, c.yield_after_ms), (1200, 1200));
    assert_eq!(c.on_interrupt, OnInterrupt::StopAtChunk);
    assert_eq!(c.budget_on_cap, BudgetOnCap::Continue);
}

#[test]
fn live_new_sentence_while_processing_is_not_lost() {
    let c = live_cfg();
    let (s, acts) = drive(
        &ChainState::new(Chain::Speak),
        vec![Event::LiveStart, vad(1), vad(2)],
        &c,
    );
    assert_eq!(s.phase, Phase::Capturing);
    assert_eq!(s.utt, Some(UtteranceId(3)));
    assert_eq!(s.inflight_ids, vec![UtteranceId(1), UtteranceId(2)]);
    assert!(!acts.contains(&Action::StopCapture));
    assert!(acts.contains(&Action::StartAsr(UtteranceId(1))));
    assert!(acts.contains(&Action::StartAsr(UtteranceId(2))));
    // 第 2 句先于第 1 句出译文也不影响
    let (s, acts) = drive(
        &s,
        vec![
            Event::AsrOk {
                utt_id: UtteranceId(2),
                text: "b".into(),
                lang: lang(),
            },
            Event::TrOk {
                utt_id: UtteranceId(2),
                text: "B".into(),
                risk: None,
            },
        ],
        &c,
    );
    assert!(acts.contains(&Action::Emit(UiEvent::SubtitleFinal {
        utt_id: UtteranceId(2)
    })));
    assert_eq!(s.inflight_ids, vec![UtteranceId(1)]);
    assert_eq!(s.phase, Phase::Capturing);
}

#[test]
fn live_tts_queue_capped_but_subtitles_kept() {
    let c = live_cfg();
    let mut s = ChainState::new(Chain::Speak);
    s.phase = Phase::Capturing;
    s.live_active = true;
    let ids: Vec<u64> = (1..=5).collect();
    s.inflight_ids = ids.iter().copied().map(UtteranceId).collect();
    let mut tts_started = 0;
    for id in ids {
        let t = step(
            &s,
            Event::TrOk {
                utt_id: UtteranceId(id),
                text: "x".into(),
                risk: None,
            },
            &c,
        );
        assert!(t.handled);
        assert!(t.actions.contains(&Action::Emit(UiEvent::SubtitleFinal {
            utt_id: UtteranceId(id)
        })));
        tts_started += t
            .actions
            .iter()
            .filter(|a| matches!(a, Action::StartTts { .. }))
            .count();
        s = t.state;
    }
    assert_eq!(tts_started, TTS_QUEUE_MAX);
}

#[test]
fn listen_stale_events_after_pause_resume_dropped() {
    let h = d();
    let (s, _) = drive(
        &lst(Phase::Capturing, 0),
        vec![vad(1), Event::ListenPause, Event::ListenResume, vad(2)],
        &h,
    );
    assert_eq!(s.inflight_ids, vec![UtteranceId(2)]);
    // 旧会话的句 1 迟到：丢弃，不污染计数
    for ev in [
        asr_ok("old"),
        tr_ok(),
        Event::AsrEmpty { utt_id: U },
        tr_err(ErrorCode::TrTimeout, false),
    ] {
        let t = step(&s, ev, &h);
        assert!(!t.handled);
        assert_eq!(t.state, s);
    }
    let t = step(
        &s,
        Event::TrOk {
            utt_id: UtteranceId(2),
            text: "ok".into(),
            risk: None,
        },
        &h,
    );
    assert!(t.handled);
    assert_eq!(t.state.inflight, 0);
}

#[test]
fn sleeping_rejects_begin_capture() {
    let mut s = ChainState::new(Chain::Speak);
    s.sleeping = true;
    let t = step(&s, Event::PressStart, &d());
    assert_eq!(t.state.phase, Phase::Idle);
    assert!(!t.actions.contains(&Action::StartCapture));
}

#[test]
fn budget_stop_persists_source_and_covers_listen() {
    let c = cfg_with(|c| c.budget_on_cap = BudgetOnCap::Stop);
    let ev = Event::BudgetExceeded {
        scope: BudgetScope::Daily,
    };
    let t = step(&spk(Phase::Translating), ev.clone(), &c);
    let p = t
        .actions
        .iter()
        .position(|a| *a == Action::PersistUtterance(U))
        .expect("persist");
    let q = t
        .actions
        .iter()
        .position(|a| *a == Action::CancelInflight)
        .expect("cancel");
    assert!(p < q);
    let t = step(&lst(Phase::Capturing, 2), ev, &c);
    assert!(t
        .actions
        .contains(&Action::PersistUtterance(UtteranceId(1))));
    assert!(t
        .actions
        .contains(&Action::PersistUtterance(UtteranceId(2))));
    assert!(t.actions.contains(&Action::CancelInflight));
    assert_eq!(t.state.inflight, 0);
    assert_eq!(t.state.phase, Phase::Capturing);
}

#[test]
fn retranslate_with_breaker_open_shows_breaker() {
    let mut s = spk(Phase::AwaitConfirm);
    s.breaker_open = true;
    let t = step(
        &s,
        Event::Retranslate {
            utt_id: U,
            text_src: "z".into(),
        },
        &d(),
    );
    assert!(t.handled);
    assert_eq!(t.state.phase, Phase::AwaitConfirm);
    assert_eq!(t.actions, vec![banner(ErrorCode::TrBreaker)]);
}
