use super::*;

#[test]
fn speak_matrix_start_and_capture() {
    use Phase::*;
    let hold = d();
    let tap_lock = cfg_with(|c| c.tap_to_lock = true);
    let toggle = cfg_with(|c| c.trigger = Trigger::Toggle);
    let live = cfg_with(|c| c.trigger = Trigger::Live);
    let off = cfg_with(|c| c.trigger = Trigger::Off);
    let no_lock = cfg_with(|c| c.tap_to_lock = false);
    let vad = Event::VadSentenceEnd {
        utt_id: U,
        pcm_ref: PcmRef(1),
    };
    run(vec![
        row(
            "idle press(hold)",
            spk(Idle),
            Event::PressStart,
            &hold,
            Some(Capturing),
            vec![Action::StartCapture, Action::PauseListenTts],
        ),
        row(
            "idle press but trigger=toggle",
            spk(Idle),
            Event::PressStart,
            &toggle,
            None,
            vec![],
        ),
        row(
            "idle press but trigger=off",
            spk(Idle),
            Event::PressStart,
            &off,
            None,
            vec![],
        ),
        row(
            "idle toggle",
            spk(Idle),
            Event::Toggle { held_ms: 0 },
            &toggle,
            Some(Capturing),
            vec![Action::StartCapture],
        ),
        row(
            "idle toggle but hold",
            spk(Idle),
            Event::Toggle { held_ms: 0 },
            &hold,
            None,
            vec![],
        ),
        row(
            "idle live_start",
            spk(Idle),
            Event::LiveStart,
            &live,
            Some(Capturing),
            vec![Action::StartCapture],
        ),
        row(
            "idle live_start but hold",
            spk(Idle),
            Event::LiveStart,
            &hold,
            None,
            vec![],
        ),
        row(
            "capturing press repeat ignored",
            spk(Capturing),
            Event::PressStart,
            &hold,
            Some(Capturing),
            vec![],
        ),
        row(
            "capturing release >0.2s",
            spk(Capturing),
            Event::PressRelease { held_ms: 201 },
            &hold,
            Some(Recognizing),
            vec![
                Action::StopCapture,
                Action::StartAsr(U),
                Action::ResumeListenTts,
            ],
        ),
        row(
            "capturing release 200ms discards (boundary)",
            spk(Capturing),
            Event::PressRelease { held_ms: 200 },
            &no_lock,
            Some(Idle),
            vec![Action::StopCapture],
        ),
        row(
            "capturing release 201ms records (boundary)",
            spk(Capturing),
            Event::PressRelease { held_ms: 201 },
            &no_lock,
            Some(Recognizing),
            vec![
                Action::StopCapture,
                Action::StartAsr(U),
                Action::ResumeListenTts,
            ],
        ),
        row(
            "capturing release 100ms (no tap lock) discards",
            spk(Capturing),
            Event::PressRelease { held_ms: 100 },
            &no_lock,
            Some(Idle),
            vec![Action::StopCapture],
        ),
        row(
            "capturing release 100ms -> locked",
            spk(Capturing),
            Event::PressRelease { held_ms: 100 },
            &tap_lock,
            Some(Locked),
            vec![],
        ),
        row(
            "capturing release 249ms -> locked",
            spk(Capturing),
            Event::PressRelease { held_ms: 249 },
            &tap_lock,
            Some(Locked),
            vec![],
        ),
        row(
            "capturing release 200ms (tap lock on) still locks",
            spk(Capturing),
            Event::PressRelease { held_ms: 200 },
            &tap_lock,
            Some(Locked),
            vec![],
        ),
        row(
            "capturing release 250ms (tap lock threshold) records",
            spk(Capturing),
            Event::PressRelease { held_ms: 250 },
            &tap_lock,
            Some(Recognizing),
            vec![
                Action::StopCapture,
                Action::StartAsr(U),
                Action::ResumeListenTts,
            ],
        ),
        row(
            "release while idle is a no-op",
            spk(Idle),
            Event::PressRelease { held_ms: 500 },
            &hold,
            Some(Idle),
            vec![],
        ),
        row(
            "locked press ends",
            spk(Locked),
            Event::PressStart,
            &hold,
            Some(Recognizing),
            vec![Action::StartAsr(U)],
        ),
        row(
            "locked toggle ends",
            spk(Locked),
            Event::Toggle { held_ms: 2000 },
            &hold,
            Some(Recognizing),
            vec![Action::StartAsr(U)],
        ),
        row(
            "locked release noop",
            spk(Locked),
            Event::PressRelease { held_ms: 10 },
            &hold,
            Some(Locked),
            vec![],
        ),
        row(
            "toggle second press ends",
            spk(Capturing),
            Event::Toggle { held_ms: 1000 },
            &toggle,
            Some(Recognizing),
            vec![Action::StartAsr(U)],
        ),
        row(
            "toggle second press too short (200ms boundary)",
            spk(Capturing),
            Event::Toggle { held_ms: 200 },
            &toggle,
            Some(Idle),
            vec![Action::StopCapture],
        ),
        row(
            "toggle second press 201ms ends",
            spk(Capturing),
            Event::Toggle { held_ms: 201 },
            &toggle,
            Some(Recognizing),
            vec![Action::StartAsr(U)],
        ),
        row(
            "toggle event while hold-capturing",
            spk(Capturing),
            Event::Toggle { held_ms: 1000 },
            &hold,
            None,
            vec![],
        ),
        row(
            "live vad end (live active)",
            {
                let mut s = spk(Capturing);
                s.live_active = true;
                s
            },
            vad.clone(),
            &live,
            Some(Capturing),
            vec![Action::StartAsr(U)],
        ),
        row(
            "vad end w/o live illegal",
            spk(Capturing),
            vad,
            &hold,
            None,
            vec![],
        ),
        row(
            "hotkey_lost",
            spk(Capturing),
            Event::HotkeyLost,
            &hold,
            Some(Recognizing),
            vec![banner(ErrorCode::HotkeyLost)],
        ),
        row(
            "hotkey_lost idle illegal",
            spk(Idle),
            Event::HotkeyLost,
            &hold,
            None,
            vec![],
        ),
        row(
            "device_changed capturing",
            spk(Capturing),
            Event::DeviceChanged,
            &hold,
            Some(Capturing),
            vec![Action::RebuildDevices, banner(ErrorCode::DeviceLost)],
        ),
        row(
            "device_changed idle",
            spk(Idle),
            Event::DeviceChanged,
            &hold,
            Some(Idle),
            vec![],
        ),
        row(
            "capture failed",
            spk(Capturing),
            Event::CaptureFailed(AppError::new(ErrorCode::NoInputDevice)),
            &hold,
            Some(Idle),
            vec![banner(ErrorCode::NoInputDevice)],
        ),
        row(
            "capture failed idle illegal",
            spk(Idle),
            Event::CaptureFailed(AppError::new(ErrorCode::NoInputDevice)),
            &hold,
            None,
            vec![],
        ),
    ]);
}

#[test]
fn speak_matrix_busy_and_cancel() {
    use Phase::*;
    let h = d();
    let toggle = cfg_with(|c| c.trigger = Trigger::Toggle);
    let mut rows = vec![];
    for p in [Recognizing, Translating, Synthesizing, Outputting] {
        rows.push(row(
            "press while processing is ignored with a busy hint",
            spk(p),
            Event::PressStart,
            &h,
            Some(p),
            vec![busy_ev(BusyReason::Processing)],
        ));
    }
    // N-862：确认期间再按住说话 = 丢弃旧稿 + 立即按住录音（不是锁定，松开才结束）。
    rows.push(row(
        "press while await_confirm re-records (hold, not locked)",
        spk(AwaitConfirm),
        Event::PressStart,
        &h,
        Some(Capturing),
        vec![
            Action::UnregisterConfirmKeys,
            Action::Emit(UiEvent::DiscardedForRerecord { utt_id: U }),
            Action::StartCapture,
        ],
    ));
    // N-940：按发言键“顶替”只在真的能开始新录音时才丢弃旧稿；静音/睡眠/无麦克风权限时旧稿保留（不丢用户已确认过内容的稿）。
    for (name, muted, sleeping, perm_ok, expect) in [
        (
            "press while await_confirm and muted keeps the draft",
            true,
            false,
            true,
            vec![busy_ev(BusyReason::Muted)],
        ),
        (
            "press while await_confirm and sleeping keeps the draft",
            false,
            true,
            true,
            vec![busy_ev(BusyReason::AwaitConfirm)],
        ),
        (
            "press while await_confirm without mic permission keeps the draft",
            false,
            false,
            false,
            vec![Action::ShowBanner(ErrorCode::PermMic)],
        ),
    ] {
        let mut s = spk(AwaitConfirm);
        s.speak_muted = muted;
        s.sleeping = sleeping;
        s.perm_ok = perm_ok;
        rows.push(row(
            name,
            s,
            Event::PressStart,
            &h,
            Some(AwaitConfirm),
            expect,
        ));
    }
    rows.push(row(
        "press while await_confirm with live trigger stays busy",
        spk(AwaitConfirm),
        Event::PressStart,
        &cfg_with(|c| c.trigger = Trigger::Live),
        Some(AwaitConfirm),
        vec![busy_ev(BusyReason::AwaitConfirm)],
    ));
    rows.push(row(
        "toggle while translating is ignored with a busy hint",
        spk(Translating),
        Event::Toggle { held_ms: 0 },
        &toggle,
        Some(Translating),
        vec![busy_ev(BusyReason::Processing)],
    ));
    rows.push(row(
        "toggle while await_confirm re-records",
        spk(AwaitConfirm),
        Event::Toggle { held_ms: 0 },
        &toggle,
        Some(Capturing),
        vec![
            Action::Emit(UiEvent::DiscardedForRerecord { utt_id: U }),
            Action::StartCapture,
        ],
    ));
    rows.push(row(
        "press during holding discards",
        spk(Holding),
        Event::PressStart,
        &h,
        Some(Idle),
        vec![Action::CloseGate, Action::PersistUtterance(U)],
    ));
    for p in [
        Capturing,
        Locked,
        Recognizing,
        Translating,
        AwaitConfirm,
        Synthesizing,
        Holding,
        Outputting,
    ] {
        rows.push(row(
            "cancel",
            spk(p),
            Event::Cancel,
            &h,
            Some(Idle),
            vec![Action::BumpGen(Chain::Speak), Action::CancelInflight],
        ));
    }
    rows.push(row(
        "cancel idle illegal",
        spk(Idle),
        Event::Cancel,
        &h,
        None,
        vec![],
    ));
    for p in Phase::ALL {
        rows.push(row(
            "panic always",
            spk(p),
            Event::PanicStop,
            &h,
            Some(Idle),
            vec![
                Action::StopPlayback,
                Action::ClearTtsQueue,
                Action::CancelInflight,
                Action::CloseGate,
            ],
        ));
    }
    run(rows);
}

/// T-0051：取消键丢弃**录音**时给一行反馈（`hotkey_busy{reason:"cancelled"}`）；其它阶段的取消不额外提示。
#[test]
fn cancel_during_recording_emits_cancelled_feedback_only_then() {
    for p in [Phase::Capturing, Phase::Locked] {
        let t = step(&spk(p), Event::Cancel, &d());
        assert_eq!(t.state.phase, Phase::Idle);
        assert!(t.actions.contains(&Action::StopCapture), "{p:?}");
        assert!(t.actions.contains(&busy_ev(BusyReason::Cancelled)), "{p:?}");
        // 不翻译、不发声
        assert!(!t
            .actions
            .iter()
            .any(|a| matches!(a, Action::StartTranslate { .. } | Action::StartTts { .. })));
    }
    for p in [Phase::Translating, Phase::AwaitConfirm, Phase::Outputting] {
        let t = step(&spk(p), Event::Cancel, &d());
        assert!(
            !t.actions.contains(&busy_ev(BusyReason::Cancelled)),
            "{p:?}"
        );
    }
}

#[test]
fn cancel_bumps_gen_and_drops_stale_events() {
    let t = step(&spk(Phase::Translating), Event::Cancel, &d());
    assert_eq!(t.state.gen, 1);
    assert_eq!(t.state.phase, Phase::Idle);
    assert!(!step(&t.state, tr_ok(), &d()).handled);
    let t2 = step(&t.state, Event::PressStart, &d());
    assert_eq!(t2.state.utt, Some(UtteranceId(2)));
    // 旧句 id 的结果在新一轮被丢弃
    assert!(
        !step(
            &spk(Phase::Recognizing),
            Event::AsrOk {
                utt_id: UtteranceId(9),
                text: "x".into(),
                lang: lang()
            },
            &d()
        )
        .handled
    );
    let stale = step(
        &t2.state,
        Event::AsrOk {
            utt_id: U,
            text: "x".into(),
            lang: lang(),
        },
        &d(),
    );
    assert!(!stale.handled);
}

#[test]
fn speak_matrix_pipeline() {
    use Phase::*;
    let h = d();
    let nc = no_confirm();
    let nc_sub = cfg_with(|c| {
        c.confirm = false;
        c.speak_output = OutputMode::Subtitle;
    });
    let c_sub = cfg_with(|c| c.speak_output = OutputMode::Subtitle);
    let nc_noundo = cfg_with(|c| {
        c.confirm = false;
        c.undo_window_ms = 0;
    });
    let guard_off = cfg_with(|c| {
        c.confirm = false;
        c.auto_send_guard = false;
    });
    let risky = Event::TrOk {
        utt_id: U,
        text: "x".into(),
        risk: Some(RiskReason::Number),
    };
    let confirm_send = Event::ConfirmSend {
        utt_id: U,
        text_src: "a".into(),
        text_dst: "b".into(),
    };
    let mut via = spk(Synthesizing);
    via.via_confirm = true;
    let mut tried = spk(Synthesizing);
    tried.tts_degraded_tried = true;
    let mut retried = spk(Recognizing);
    retried.retry_n = 1;
    run(vec![
        row(
            "asr_ok",
            spk(Recognizing),
            asr_ok("hi"),
            &h,
            Some(Translating),
            vec![Action::StartTranslate {
                utt_id: U,
                text: "hi".into(),
                correction_prefix: false,
            }],
        ),
        row(
            "asr_ok blank = empty",
            spk(Recognizing),
            asr_ok("  "),
            &h,
            Some(Idle),
            vec![banner(ErrorCode::AsrEmpty)],
        ),
        row(
            "asr_ok stale utt",
            spk(Recognizing),
            Event::AsrOk {
                utt_id: UtteranceId(9),
                text: "x".into(),
                lang: lang(),
            },
            &h,
            None,
            vec![],
        ),
        row(
            "asr_ok wrong phase",
            spk(Idle),
            asr_ok("hi"),
            &h,
            None,
            vec![],
        ),
        row(
            "asr_empty",
            spk(Recognizing),
            Event::AsrEmpty { utt_id: U },
            &h,
            Some(Idle),
            vec![banner(ErrorCode::AsrEmpty)],
        ),
        row(
            "asr_err retryable -> retry once",
            spk(Recognizing),
            Event::AsrErr(AppError::new(ErrorCode::AsrFail)),
            &h,
            Some(Recognizing),
            vec![Action::ScheduleRetry {
                utt_id: U,
                after_ms: 400,
            }],
        ),
        row(
            "asr_err second time -> banner",
            retried,
            Event::AsrErr(AppError::new(ErrorCode::AsrFail)),
            &h,
            Some(Idle),
            vec![banner(ErrorCode::AsrFail)],
        ),
        row(
            "asr_err not retryable",
            spk(Recognizing),
            Event::AsrErr(AppError::new(ErrorCode::ModelMissing)),
            &h,
            Some(Idle),
            vec![banner(ErrorCode::ModelMissing)],
        ),
        row(
            "tr_ok confirm",
            spk(Translating),
            tr_ok(),
            &h,
            Some(AwaitConfirm),
            vec![
                Action::EmitConfirmRequest {
                    utt_id: U,
                    forced: None,
                },
                Action::RegisterConfirmKeys,
                Action::PauseListenTts,
            ],
        ),
        row(
            "tr_ok no-confirm voice",
            spk(Translating),
            tr_ok(),
            &nc,
            Some(Synthesizing),
            vec![tts("hola")],
        ),
        row(
            "tr_ok no-confirm subtitle",
            spk(Translating),
            tr_ok(),
            &nc_sub,
            Some(Idle),
            vec![Action::PersistUtterance(U)],
        ),
        row(
            "tr_ok confirm+subtitle still confirms",
            spk(Translating),
            tr_ok(),
            &c_sub,
            Some(AwaitConfirm),
            vec![],
        ),
        row(
            "tr_ok risky forces confirm",
            spk(Translating),
            risky.clone(),
            &nc,
            Some(AwaitConfirm),
            vec![Action::EmitConfirmRequest {
                utt_id: U,
                forced: Some(RiskReason::Number),
            }],
        ),
        row(
            "tr_ok risky ignored when guard off",
            spk(Translating),
            risky,
            &guard_off,
            Some(Synthesizing),
            vec![],
        ),
        row(
            "tr_err will_retry",
            spk(Translating),
            tr_err(ErrorCode::TrTimeout, true),
            &h,
            Some(Translating),
            vec![Action::ScheduleRetry {
                utt_id: U,
                after_ms: 400,
            }],
        ),
        row(
            "tr_err exhausted",
            spk(Translating),
            tr_err(ErrorCode::TrTimeout, false),
            &h,
            Some(Idle),
            vec![banner(ErrorCode::TrTimeout), Action::PersistUtterance(U)],
        ),
        row(
            "tr_err breaker",
            spk(Translating),
            tr_err(ErrorCode::TrBreaker, false),
            &h,
            Some(Idle),
            vec![banner(ErrorCode::TrBreaker)],
        ),
        row(
            "tr_ok wrong phase",
            spk(Recognizing),
            tr_ok(),
            &h,
            None,
            vec![],
        ),
        row(
            "confirm_send voice",
            spk(AwaitConfirm),
            confirm_send.clone(),
            &h,
            Some(Synthesizing),
            vec![
                Action::UnregisterConfirmKeys,
                tts("b"),
                Action::ResumeListenTts,
            ],
        ),
        row(
            "confirm_send subtitle",
            spk(AwaitConfirm),
            confirm_send.clone(),
            &c_sub,
            Some(Idle),
            vec![Action::UnregisterConfirmKeys],
        ),
        row(
            "confirm_send wrong phase",
            spk(Translating),
            confirm_send,
            &h,
            None,
            vec![],
        ),
        row(
            "discard",
            spk(AwaitConfirm),
            Event::ConfirmDiscard { utt_id: U },
            &h,
            Some(Idle),
            vec![
                Action::UnregisterConfirmKeys,
                Action::Emit(UiEvent::Discarded { utt_id: U }),
            ],
        ),
        row(
            "discard wrong phase",
            spk(Idle),
            Event::ConfirmDiscard { utt_id: U },
            &h,
            None,
            vec![],
        ),
        row(
            "rerecord (hold) discards then locks a hands-free capture",
            spk(AwaitConfirm),
            Event::ConfirmRerecord { utt_id: U },
            &cfg_with(|c| c.trigger = Trigger::Hold),
            Some(Locked),
            vec![
                Action::UnregisterConfirmKeys,
                Action::Emit(UiEvent::DiscardedForRerecord { utt_id: U }),
                Action::StartCapture,
            ],
        ),
        row(
            "rerecord (toggle) discards then starts capturing",
            spk(AwaitConfirm),
            Event::ConfirmRerecord { utt_id: U },
            &cfg_with(|c| c.trigger = Trigger::Toggle),
            Some(Capturing),
            vec![
                Action::Emit(UiEvent::DiscardedForRerecord { utt_id: U }),
                Action::StartCapture,
            ],
        ),
        row(
            "rerecord (off) only discards",
            spk(AwaitConfirm),
            Event::ConfirmRerecord { utt_id: U },
            &cfg_with(|c| c.trigger = Trigger::Off),
            Some(Idle),
            vec![Action::Emit(UiEvent::Discarded { utt_id: U })],
        ),
        row(
            "rerecord wrong phase",
            spk(Recognizing),
            Event::ConfirmRerecord { utt_id: U },
            &h,
            None,
            vec![],
        ),
        row(
            "rerecord from idle (empty-asr window) starts capture",
            spk(Idle),
            Event::ConfirmRerecord { utt_id: U },
            &cfg_with(|c| c.trigger = Trigger::Hold),
            Some(Locked),
            vec![Action::StartCapture],
        ),
        row(
            "rerecord while muted only discards and says muted",
            {
                let mut s = spk(AwaitConfirm);
                s.speak_muted = true;
                s
            },
            Event::ConfirmRerecord { utt_id: U },
            &cfg_with(|c| c.trigger = Trigger::Hold),
            Some(Idle),
            vec![Action::Emit(UiEvent::HotkeyBusy {
                reason: BusyReason::Muted,
            })],
        ),
        row(
            "retranslate",
            spk(AwaitConfirm),
            Event::Retranslate {
                utt_id: U,
                text_src: "z".into(),
            },
            &h,
            Some(Translating),
            vec![Action::StartTranslate {
                utt_id: U,
                text: "z".into(),
                correction_prefix: false,
            }],
        ),
        row(
            "tts ready with undo window",
            spk(Synthesizing),
            Event::TtsChunkReady { utt_id: U },
            &nc,
            Some(Holding),
            vec![Action::CloseGate, Action::StartUndoTimer { ms: 1200 }],
        ),
        row(
            "tts ready no undo window",
            spk(Synthesizing),
            Event::TtsChunkReady { utt_id: U },
            &nc_noundo,
            Some(Outputting),
            vec![Action::OpenGate],
        ),
        row(
            "tts ready after confirm: no hold",
            via,
            Event::TtsChunkReady { utt_id: U },
            &nc,
            Some(Outputting),
            vec![Action::OpenGate],
        ),
        row(
            "tts ready stale",
            spk(Synthesizing),
            Event::TtsChunkReady {
                utt_id: UtteranceId(5),
            },
            &nc,
            None,
            vec![],
        ),
        row(
            "tts_err first -> degrade+retry",
            spk(Synthesizing),
            Event::TtsErr(AppError::new(ErrorCode::TtsFail)),
            &h,
            Some(Synthesizing),
            vec![Action::DegradeTts, Action::RetryTtsFixed { utt_id: U }],
        ),
        row(
            "tts_err second -> subtitle only",
            tried,
            Event::TtsErr(AppError::new(ErrorCode::TtsFail)),
            &h,
            Some(Idle),
            vec![banner(ErrorCode::TtsFail)],
        ),
        row(
            "tts_err wrong phase",
            spk(Idle),
            Event::TtsErr(AppError::new(ErrorCode::TtsFail)),
            &h,
            None,
            vec![],
        ),
        row(
            "undo expired",
            spk(Holding),
            Event::UndoExpired,
            &h,
            Some(Outputting),
            vec![Action::OpenGate],
        ),
        row(
            "undo expired wrong phase",
            spk(Outputting),
            Event::UndoExpired,
            &h,
            None,
            vec![],
        ),
        row(
            "playback end",
            spk(Outputting),
            Event::PlaybackEnd { utt_id: U },
            &h,
            Some(Idle),
            vec![Action::PersistUtterance(U)],
        ),
        row(
            "playback end stale",
            spk(Outputting),
            Event::PlaybackEnd {
                utt_id: UtteranceId(3),
            },
            &h,
            None,
            vec![],
        ),
        row(
            "stop_playback",
            spk(Outputting),
            Event::StopPlayback,
            &h,
            Some(Idle),
            vec![Action::StopPlayback],
        ),
        row(
            "stop_playback idle illegal",
            spk(Idle),
            Event::StopPlayback,
            &h,
            None,
            vec![],
        ),
        row(
            "replay",
            spk(Idle),
            Event::ReplayLast,
            &h,
            Some(Outputting),
            vec![Action::ReplayLast, Action::OpenGate],
        ),
        row(
            "replay subtitle-only illegal",
            spk(Idle),
            Event::ReplayLast,
            &c_sub,
            None,
            vec![],
        ),
        row(
            "replay while busy illegal",
            spk(Translating),
            Event::ReplayLast,
            &h,
            None,
            vec![],
        ),
    ]);
}

#[test]
fn speak_matrix_external() {
    use Phase::*;
    let h = d();
    let mic_off = Event::PermChanged {
        kind: PermKind::Mic,
        granted: false,
    };
    let vm = Event::VirtualMicUnavailable(ErrorCode::DriverNotLoaded);
    let peer = |ms| Event::PeerSpeech { dur_ms: ms };
    let mut rows = vec![
        row(
            "perm mic revoked capturing",
            spk(Capturing),
            mic_off.clone(),
            &h,
            Some(Idle),
            vec![Action::StopCapture, banner(ErrorCode::PermRevoked)],
        ),
        row(
            "perm mic revoked locked",
            spk(Locked),
            mic_off.clone(),
            &h,
            Some(Idle),
            vec![banner(ErrorCode::PermRevoked)],
        ),
        row(
            "perm sysaudio irrelevant for speak",
            spk(Idle),
            Event::PermChanged {
                kind: PermKind::SysAudio,
                granted: false,
            },
            &h,
            None,
            vec![],
        ),
        row(
            "model fail recognizing",
            spk(Recognizing),
            Event::ModelLoadFailed {
                model_id: "sv".into(),
                role: ModelRole::Asr,
            },
            &h,
            Some(Idle),
            vec![banner(ErrorCode::ModelMissing)],
        ),
        row(
            "model fail tts",
            spk(Synthesizing),
            Event::ModelLoadFailed {
                model_id: "k".into(),
                role: ModelRole::Tts,
            },
            &h,
            Some(Synthesizing),
            vec![Action::DegradeTts],
        ),
        row(
            "model fail other",
            spk(Idle),
            Event::ModelLoadFailed {
                model_id: "x".into(),
                role: ModelRole::Other,
            },
            &h,
            Some(Idle),
            vec![banner(ErrorCode::ModelMissing)],
        ),
        row(
            "virtual mic lost while recognizing illegal",
            spk(Recognizing),
            vm.clone(),
            &h,
            None,
            vec![],
        ),
        row(
            "device outputting",
            spk(Outputting),
            Event::DeviceChanged,
            &h,
            Some(Outputting),
            vec![Action::RebuildDevices],
        ),
        row(
            "peer speech stop_at_chunk",
            spk(Outputting),
            peer(1200),
            &h,
            Some(Outputting),
            vec![
                Action::FadeOutAtChunk,
                Action::Emit(UiEvent::Interrupted { utt_id: U }),
            ],
        ),
        row(
            "peer speech below threshold",
            spk(Outputting),
            peer(1199),
            &h,
            Some(Outputting),
            vec![],
        ),
        row(
            "peer speech while idle illegal",
            spk(Idle),
            peer(5000),
            &h,
            None,
            vec![],
        ),
        row(
            "wake",
            spk(Idle),
            Event::SystemWake,
            &h,
            Some(Idle),
            vec![Action::ProbeEnvironment],
        ),
        row(
            "preflight failed",
            spk(Idle),
            Event::PreflightFailed(AppError::new(ErrorCode::ModelMissing)),
            &h,
            Some(Idle),
            vec![banner(ErrorCode::ModelMissing)],
        ),
        row(
            "preflight while busy illegal",
            spk(Capturing),
            Event::PreflightFailed(AppError::new(ErrorCode::ModelMissing)),
            &h,
            None,
            vec![],
        ),
        row(
            "listen-only: pause on speak idle illegal",
            spk(Idle),
            Event::ListenPause,
            &h,
            None,
            vec![],
        ),
        row(
            "listen-only: resume on speak idle illegal",
            spk(Idle),
            Event::ListenResume,
            &h,
            None,
            vec![],
        ),
        row(
            "listen-only: headphones on speak idle illegal",
            spk(Idle),
            Event::HeadphonesConfirmed,
            &h,
            None,
            vec![],
        ),
    ];
    for p in [
        Recognizing,
        Translating,
        AwaitConfirm,
        Synthesizing,
        Outputting,
    ] {
        rows.push(row(
            "perm mic revoked: in-flight continues",
            spk(p),
            mic_off.clone(),
            &h,
            Some(p),
            vec![],
        ));
    }
    for p in [Synthesizing, Holding, Outputting] {
        rows.push(row(
            "virtual mic lost",
            spk(p),
            vm.clone(),
            &h,
            Some(Idle),
            vec![banner(ErrorCode::DriverNotLoaded), Action::CloseGate],
        ));
    }
    for p in Phase::ALL {
        rows.push(row(
            "sleep",
            spk(p),
            Event::SystemSleep,
            &h,
            Some(Idle),
            vec![Action::SaveCursor],
        ));
    }
    run(rows);
}

// N-1109：五条强制确认规则可分别开关；总开关关 → 全部不强制。
#[test]
fn speak_guard_rules_switch_independently() {
    fn tr(risk: RiskReason) -> Event {
        Event::TrOk {
            utt_id: U,
            text: "x".into(),
            risk: Some(risk),
        }
    }
    // confirm 关（否则每句都确认，看不出守卫）；只关「数字」：数字放行、串音仍强制。
    let num_off = cfg_with(|c| {
        c.confirm = false;
        c.guard_number = false;
    });
    let t = step(&spk(Phase::Translating), tr(RiskReason::Number), &num_off);
    assert_eq!(t.state.phase, Phase::Synthesizing);
    let t = step(
        &spk(Phase::Translating),
        tr(RiskReason::CrossTalk),
        &num_off,
    );
    assert_eq!(t.state.phase, Phase::AwaitConfirm);
    assert_eq!(t.state.forced_confirm, Some(RiskReason::CrossTalk));

    // 只关「串音」：串音放行、数字仍强制；其余三条同理。
    let cross_off = cfg_with(|c| {
        c.confirm = false;
        c.guard_cross_talk = false;
    });
    let t = step(
        &spk(Phase::Translating),
        tr(RiskReason::CrossTalk),
        &cross_off,
    );
    assert_eq!(t.state.phase, Phase::Synthesizing);
    let t = step(&spk(Phase::Translating), tr(RiskReason::Number), &cross_off);
    assert_eq!(t.state.phase, Phase::AwaitConfirm);

    for (risk, off) in [
        (
            RiskReason::LengthRatio,
            cfg_with(|c| c.guard_length_ratio = false),
        ),
        (
            RiskReason::LowConfidence,
            cfg_with(|c| c.guard_low_confidence = false),
        ),
        (
            RiskReason::LangMismatch,
            cfg_with(|c| c.guard_lang_mismatch = false),
        ),
    ] {
        let off = StepCfg {
            confirm: false,
            ..off
        };
        let t = step(&spk(Phase::Translating), tr(risk), &off);
        assert_eq!(
            t.state.phase,
            Phase::Synthesizing,
            "{risk:?} 单独关闭后应放行"
        );
        // 同一条规则关闭不影响其它规则：数字仍强制。
        let t = step(&spk(Phase::Translating), tr(RiskReason::Number), &off);
        assert_eq!(
            t.state.phase,
            Phase::AwaitConfirm,
            "{risk:?} 关闭不应影响数字"
        );
    }
}

#[test]
fn speak_guard_master_off_suppresses_every_rule() {
    let off = cfg_with(|c| {
        c.confirm = false;
        c.auto_send_guard = false;
    });
    for risk in [
        RiskReason::Number,
        RiskReason::LengthRatio,
        RiskReason::LowConfidence,
        RiskReason::CrossTalk,
        RiskReason::LangMismatch,
    ] {
        let t = step(
            &spk(Phase::Translating),
            Event::TrOk {
                utt_id: U,
                text: "x".into(),
                risk: Some(risk),
            },
            &off,
        );
        assert_eq!(
            t.state.phase,
            Phase::Synthesizing,
            "{risk:?} 应被总开关抑制"
        );
    }
}

/// LA-2（2026-11-11 裁定，票 48）：录音无时长上限。
/// 开始录音不产生任何「到时自动结束」动作；`Capturing` / `Locked` 只能由用户动作结束。
#[test]
fn la2_no_record_timeout() {
    use Phase::*;
    let hold = d();
    let tap = cfg_with(|c| c.tap_to_lock = true);

    // 按住说话：开始录音只有 StartCapture（+ 暂停朗读），没有任何计时/自动结束动作。
    let t = step(&spk(Idle), Event::PressStart, &hold);
    assert!(t.handled);
    assert_eq!(t.state.phase, Capturing);
    assert_eq!(
        t.actions,
        vec![Action::StartCapture, Action::PauseListenTts]
    );

    // 模拟「持续按住 60 秒」：状态机没有时间驱动入口，不会自己结束；松键才结束。
    let t = step(&t.state, Event::PressRelease { held_ms: 60_000 }, &hold);
    assert_eq!(t.state.phase, Recognizing);

    // 锁定录音：轻点松开进入 Locked；「60 秒后」仍无自动结束，再按一次才结束。
    let t = step(&spk(Idle), Event::PressStart, &tap);
    assert_eq!(t.state.phase, Capturing);
    let t = step(&t.state, Event::PressRelease { held_ms: 10 }, &tap);
    assert_eq!(t.state.phase, Locked);
    let t2 = step(&t.state, Event::PressRelease { held_ms: 60_000 }, &tap);
    assert_eq!(t2.state.phase, Locked, "Locked 不因时长或松开自行结束");
    let t = step(&t.state, Event::PressStart, &tap);
    assert_eq!(t.state.phase, Recognizing);

    // Esc / 取消仍是结束录音的合法路径。
    let t = step(&spk(Locked), Event::Cancel, &hold);
    assert_eq!(t.state.phase, Idle);
}

/// S1（spec/state-machine/01-states-chains.md:101）：短按丢弃统一 200ms，轻点锁定仍 250ms，
/// 两者互斥——`tap_to_lock=true` 时 200ms 松手先命中锁定，不会被丢弃。
#[test]
fn s1_short_press_thresholds_are_200_and_250_and_mutually_exclusive() {
    use Phase::*;
    assert_eq!(MIN_RECORD_MS, 200);
    assert_eq!(TAP_LOCK_MS, 250);
    const { assert!(MIN_RECORD_MS < TAP_LOCK_MS) };

    let tap = cfg_with(|c| c.tap_to_lock = true);
    let no_lock = cfg_with(|c| c.tap_to_lock = false);

    // 锁定口径：<250 锁定；>=250 不锁定。
    for held in [0, 100, 200, 249] {
        let t = step(&spk(Capturing), Event::PressRelease { held_ms: held }, &tap);
        assert_eq!(t.state.phase, Locked, "tap_to_lock 且 {held}ms 应锁定");
    }
    let t = step(&spk(Capturing), Event::PressRelease { held_ms: 250 }, &tap);
    assert_eq!(t.state.phase, Recognizing, "250ms 不锁定且超过丢弃阈值");

    // 丢弃口径（tap_to_lock=false）：<=200 丢弃；>=201 正常成句。
    for held in [0, 100, 200] {
        let t = step(
            &spk(Capturing),
            Event::PressRelease { held_ms: held },
            &no_lock,
        );
        assert_eq!(t.state.phase, Idle, "{held}ms 应丢弃");
        assert!(t.actions.contains(&Action::StopCapture));
    }
    let t = step(
        &spk(Capturing),
        Event::PressRelease { held_ms: 201 },
        &no_lock,
    );
    assert_eq!(t.state.phase, Recognizing, "201ms 应正常成句");
}

// ───────────── 票 11：关闭态按发言热键的一次性「仅此一次」 ─────────────

#[test]
fn once_start_locks_a_single_recording_without_changing_trigger() {
    let cfg = cfg_with(|c| c.trigger = Trigger::Off);
    let t = step(&ChainState::new(Chain::Speak), Event::OnceStart, &cfg);
    assert!(t.handled);
    assert_eq!(
        t.state.phase,
        Phase::Locked,
        "一次录音用锁定形态：再按一次结束"
    );
    assert!(t.actions.contains(&Action::StartCapture));
    // 再按一次发言键结束（Locked 下的 PressStart 不要求 hold 触发）。
    let t2 = step(&t.state, Event::PressStart, &cfg);
    assert!(t2.handled);
    assert_ne!(t2.state.phase, Phase::Locked);
    assert!(t2.actions.contains(&Action::StopCapture));
}

#[test]
fn once_start_replaces_a_pending_sentence() {
    let cfg = cfg_with(|c| c.trigger = Trigger::Off);
    let t = step(&spk(Phase::AwaitConfirm), Event::OnceStart, &cfg);
    assert_eq!(t.state.phase, Phase::Locked);
    assert!(t.actions.contains(&Action::UnregisterConfirmKeys));
    assert!(t
        .actions
        .contains(&Action::Emit(UiEvent::DiscardedForRerecord { utt_id: U })));
    assert!(t.actions.contains(&Action::StartCapture));
}

#[test]
fn once_start_ignored_while_processing() {
    let cfg = cfg_with(|c| c.trigger = Trigger::Off);
    let t = step(&spk(Phase::Translating), Event::OnceStart, &cfg);
    assert!(!t.handled, "在途一句时不开始第二次录音");
}

// ───────────── 同室收音互斥（ADR-0023，票 A1） ─────────────

fn room_cfg(source: ListenSource, mic: Option<&str>, trigger: Trigger) -> StepCfg {
    cfg_with(|c| {
        c.trigger = trigger;
        c.listen_source = source;
        c.listen_room_mic = mic.map(str::to_owned);
    })
}

#[test]
fn room_source_rejects_speak_starts_without_capturing() {
    use Phase::*;
    let room = room_cfg(ListenSource::Room, Some("uid-room"), Trigger::Hold);
    for (phase, ev) in [(Idle, Event::PressStart), (AwaitConfirm, Event::PressStart)] {
        let t = step(&spk(phase), ev, &room);
        assert!(t.handled, "{phase:?} 按下应被受理并给出原因");
        assert_eq!(t.state.phase, phase, "拒绝不得改变相位（旧稿保留）");
        assert_eq!(t.actions, vec![busy_ev(BusyReason::RoomMic)]);
    }
    // 未选房间麦：给“未选”原因，不回落系统默认输入。
    let unset = room_cfg(ListenSource::Room, None, Trigger::Hold);
    let t = step(&spk(Idle), Event::PressStart, &unset);
    assert_eq!(t.actions, vec![busy_ev(BusyReason::RoomMicUnset)]);
    // both 用同一判据。
    let both = room_cfg(ListenSource::Both, Some("uid-room"), Trigger::Hold);
    let t = step(&spk(Idle), Event::PressStart, &both);
    assert_eq!(t.actions, vec![busy_ev(BusyReason::RoomMic)]);
}

#[test]
fn room_source_rejects_toggle_live_and_once_starts() {
    use Phase::*;
    let toggle = room_cfg(ListenSource::Room, Some("uid-room"), Trigger::Toggle);
    let t = step(&spk(Idle), Event::Toggle { held_ms: 0 }, &toggle);
    assert_eq!(t.state.phase, Idle);
    assert_eq!(t.actions, vec![busy_ev(BusyReason::RoomMic)]);

    let live = room_cfg(ListenSource::Both, Some("uid-room"), Trigger::Live);
    let t = step(&spk(Idle), Event::LiveStart, &live);
    assert!(!t.state.live_active, "被拒时不得开连续监听");
    assert_eq!(t.actions, vec![busy_ev(BusyReason::RoomMic)]);

    let off = room_cfg(ListenSource::Room, Some("uid-room"), Trigger::Off);
    let t = step(&spk(Idle), Event::OnceStart, &off);
    assert_eq!(t.state.phase, Idle);
    assert_eq!(t.actions, vec![busy_ev(BusyReason::RoomMic)]);
}

#[test]
fn room_source_does_not_block_finishing_an_in_flight_capture_or_system() {
    use Phase::*;
    let room = room_cfg(ListenSource::Room, Some("uid-room"), Trigger::Hold);
    // 切听源前已锁定的录音：再按一次是“结束”，必须照常收尾，不能变成忙碌提示。
    let t = step(&spk(Locked), Event::PressStart, &room);
    assert!(t.handled);
    assert!(!t.actions.contains(&busy_ev(BusyReason::RoomMic)));
    assert!(!t.actions.contains(&busy_ev(BusyReason::RoomMicUnset)));
    assert_ne!(t.state.phase, Locked, "结束按键必须推进相位");

    // system 下的同一请求不受影响（默认行为不变）。
    let system = cfg_with(|c| c.trigger = Trigger::Hold);
    let t = step(&spk(Idle), Event::PressStart, &system);
    assert!(t.actions.contains(&Action::StartCapture));
    assert!(!t
        .actions
        .iter()
        .any(|a| matches!(a, Action::Emit(UiEvent::HotkeyBusy { .. }))));
}
