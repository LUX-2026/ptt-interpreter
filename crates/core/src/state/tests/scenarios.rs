use super::*;

// ───────── 场景 ─────────

#[test]
fn scenario_hold_confirm_voice_happy_path() {
    let (s, acts) = drive(
        &ChainState::new(Chain::Speak),
        vec![
            Event::PressStart,
            Event::PressRelease { held_ms: 1500 },
            asr_ok("hello"),
            tr_ok(),
            Event::ConfirmSend {
                utt_id: U,
                text_src: "hello".into(),
                text_dst: "hola".into(),
            },
            Event::TtsChunkReady { utt_id: U },
            Event::PlaybackEnd { utt_id: U },
        ],
        &d(),
    );
    assert_eq!(s.phase, Phase::Idle);
    assert_eq!(s.utt, None);
    assert!(
        !acts
            .iter()
            .any(|a| matches!(a, Action::StartUndoTimer { .. })),
        "确认路径无撤回窗口"
    );
    let p = acts
        .iter()
        .filter(|a| **a == Action::PauseListenTts)
        .count();
    let r = acts
        .iter()
        .filter(|a| **a == Action::ResumeListenTts)
        .count();
    assert_eq!((p, r), (2, 2));
}

#[test]
fn scenario_auto_send_skips_confirm_without_undo_window() {
    // 票 06：自动发送勾选 = 跳过确认直接送出，不提供撤回窗口。
    let c = no_confirm();
    let (s, acts) = drive(
        &ChainState::new(Chain::Speak),
        vec![
            Event::PressStart,
            Event::PressRelease { held_ms: 900 },
            asr_ok("a"),
            tr_ok(),
            Event::TtsChunkReady { utt_id: U },
            Event::PlaybackEnd { utt_id: U },
        ],
        &c,
    );
    assert_eq!(s.phase, Phase::Idle);
    assert!(
        !acts.contains(&Action::StartUndoTimer { ms: 1200 }),
        "自动发送不起撤回窗口"
    );
    assert!(acts.contains(&Action::OpenGate), "合成就绪立即出声");
    let (s, acts) = drive(
        &ChainState::new(Chain::Speak),
        vec![
            Event::PressStart,
            Event::PressRelease { held_ms: 900 },
            asr_ok("a"),
            tr_ok(),
            Event::TtsChunkReady { utt_id: U },
            Event::Cancel,
        ],
        &c,
    );
    assert_eq!(s.phase, Phase::Idle);
    assert!(
        acts.contains(&Action::StopPlayback),
        "发送中取消 = 停止输出"
    );
    assert_eq!(s.gen, 1);
}

#[test]
fn scenario_translation_retries_then_exhausts() {
    let (s, acts) = drive(
        &ChainState::new(Chain::Speak),
        vec![
            Event::PressStart,
            Event::PressRelease { held_ms: 900 },
            asr_ok("a"),
            tr_err(ErrorCode::TrTimeout, true),
            tr_err(ErrorCode::TrTimeout, true),
            tr_err(ErrorCode::TrTimeout, false),
        ],
        &d(),
    );
    assert_eq!(s.phase, Phase::Idle);
    let delays: Vec<u64> = acts
        .iter()
        .filter_map(|a| {
            if let Action::ScheduleRetry { after_ms, .. } = a {
                Some(*after_ms)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(delays, vec![400, 1200]);
    assert!(acts.contains(&banner(ErrorCode::TrTimeout)));
}

#[test]
fn scenario_live_loops_and_stops() {
    let c = cfg_with(|c| {
        c.trigger = Trigger::Live;
        c.confirm = false;
        c.speak_output = OutputMode::Subtitle;
    });
    let (s, _) = drive(
        &ChainState::new(Chain::Speak),
        vec![
            Event::LiveStart,
            Event::VadSentenceEnd {
                utt_id: U,
                pcm_ref: PcmRef(0),
            },
            asr_ok("a"),
            tr_ok(),
        ],
        &c,
    );
    assert_eq!(s.phase, Phase::Capturing);
    assert_eq!(s.utt, Some(UtteranceId(2)));
    let t = step(&s, Event::LiveStop, &c);
    assert!(t.handled);
    // 票 15 / S7：关闭一直说丢弃未进识别的半句（不送 ASR），相位回 Idle。
    assert_eq!(t.state.phase, Phase::Idle);
    assert!(!t.actions.iter().any(|a| matches!(a, Action::StartAsr(_))));
    assert!(!t.state.live_active);
    assert!(!step(&ChainState::new(Chain::Speak), Event::LiveStop, &c).handled);
}

#[test]
fn scenario_interrupt_then_correction_prefix() {
    let c = no_confirm();
    let (s, _) = drive(
        &ChainState::new(Chain::Speak),
        vec![
            Event::PressStart,
            Event::PressRelease { held_ms: 900 },
            asr_ok("a"),
            tr_ok(),
            Event::TtsChunkReady { utt_id: U },
            Event::PeerSpeech { dur_ms: 2000 },
            Event::PlaybackEnd { utt_id: U },
        ],
        &c,
    );
    assert!(s.correction_pending);
    let next = |cfg: &StepCfg| {
        drive(
            &s,
            vec![
                Event::PressStart,
                Event::PressRelease { held_ms: 900 },
                Event::AsrOk {
                    utt_id: UtteranceId(2),
                    text: "b".into(),
                    lang: lang(),
                },
            ],
            cfg,
        )
        .1
    };
    assert!(next(&c).iter().any(|a| matches!(
        a,
        Action::StartTranslate {
            correction_prefix: true,
            ..
        }
    )));
    let off = cfg_with(|c| {
        c.confirm = false;
        c.correction_prefix = false;
    });
    assert!(next(&off).iter().any(|a| matches!(
        a,
        Action::StartTranslate {
            correction_prefix: false,
            ..
        }
    )));
    let t = step(&s, Event::CorrectionExpired, &c);
    assert!(!t.state.correction_pending);
}

#[test]
fn peer_speech_policies() {
    let st = spk(Phase::Outputting);
    for (p, fade) in [
        (OnInterrupt::StopAtChunk, true),
        (OnInterrupt::FinishSentence, false),
        (OnInterrupt::Ignore, false),
    ] {
        let t = step(
            &st,
            Event::PeerSpeech { dur_ms: 3000 },
            &cfg_with(|c| c.on_interrupt = p),
        );
        assert_eq!(t.actions.contains(&Action::FadeOutAtChunk), fade, "{p:?}");
        assert_eq!(t.state.correction_pending, fade);
    }
}

#[test]
fn forced_confirm_ignores_timeout_and_skips_undo() {
    let c = cfg_with(|c| {
        c.confirm = false;
    });
    let (s, _) = drive(
        &ChainState::new(Chain::Speak),
        vec![
            Event::PressStart,
            Event::PressRelease { held_ms: 900 },
            asr_ok("a"),
            Event::TrOk {
                utt_id: U,
                text: "$5".into(),
                risk: Some(RiskReason::Number),
            },
        ],
        &c,
    );
    assert_eq!(s.phase, Phase::AwaitConfirm);
    let t = step(
        &s,
        Event::ConfirmSend {
            utt_id: U,
            text_src: "a".into(),
            text_dst: "b".into(),
        },
        &c,
    );
    let t = step(&t.state, Event::TtsChunkReady { utt_id: U }, &c);
    assert_eq!(t.state.phase, Phase::Outputting);
}

#[test]
fn mic_permission_missing_blocks_start() {
    let mut s = ChainState::new(Chain::Speak);
    s.perm_ok = false;
    let t = step(&s, Event::PressStart, &d());
    assert!(t.handled);
    assert_eq!(t.state.phase, Phase::Idle);
    assert_eq!(t.actions, vec![banner(ErrorCode::PermMic)]);
    let t = step(
        &t.state,
        Event::PermChanged {
            kind: PermKind::Mic,
            granted: true,
        },
        &d(),
    );
    let t = step(&t.state, Event::PressStart, &d());
    assert_eq!(t.state.phase, Phase::Capturing);
}
