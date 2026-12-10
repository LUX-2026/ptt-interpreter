use super::*;

#[test]
fn listen_matrix() {
    use Phase::*;
    let h = d();
    let v = cfg_with(|c| c.listen_output = OutputMode::Both);
    let vad = |id| Event::VadSentenceEnd {
        utt_id: UtteranceId(id),
        pcm_ref: PcmRef(0),
    };
    let mut denied = lst(Idle, 0);
    denied.perm_ok = false;
    let mut guard = lst(Capturing, 1);
    guard.self_loop_guard = true;
    let mut guard_ack = guard.clone();
    guard_ack.headphones_ack = true;
    let mut l5 = lst(Capturing, 1);
    l5.backlog = L5;
    let fixed = Action::StartTts {
        utt_id: U,
        text: "hola".into(),
        voice: VoiceKind::Fixed,
    };
    let sys_off = Event::PermChanged {
        kind: PermKind::SysAudio,
        granted: false,
    };
    run(vec![
        row(
            "resume",
            lst(Idle, 0),
            Event::ListenResume,
            &h,
            Some(Capturing),
            vec![Action::StartCapture],
        ),
        row(
            "session_start",
            lst(Idle, 0),
            Event::SessionStart,
            &h,
            Some(Capturing),
            vec![Action::StartCapture],
        ),
        row(
            "start w/o permission",
            denied,
            Event::SessionStart,
            &h,
            Some(Idle),
            vec![banner(ErrorCode::PermSysaudio)],
        ),
        row(
            "second session_start -> E_INTERNAL",
            lst(Capturing, 0),
            Event::SessionStart,
            &h,
            Some(Capturing),
            vec![banner(ErrorCode::Internal)],
        ),
        row(
            "resume while capturing illegal",
            lst(Capturing, 0),
            Event::ListenResume,
            &h,
            None,
            vec![],
        ),
        row(
            "vad end",
            lst(Capturing, 0),
            vad(7),
            &h,
            Some(Capturing),
            vec![Action::StartAsr(UtteranceId(7))],
        ),
        row(
            "vad end while idle illegal",
            lst(Idle, 0),
            vad(7),
            &h,
            None,
            vec![],
        ),
        row(
            "asr_ok",
            lst(Capturing, 1),
            asr_ok("hi"),
            &h,
            Some(Capturing),
            vec![Action::StartTranslate {
                utt_id: U,
                text: "hi".into(),
                correction_prefix: false,
            }],
        ),
        row(
            "asr_ok with nothing in flight illegal",
            lst(Capturing, 0),
            asr_ok("hi"),
            &h,
            None,
            vec![],
        ),
        row(
            "asr_ok continues after perm revoked (idle)",
            lst(Idle, 1),
            asr_ok("hi"),
            &h,
            Some(Idle),
            vec![],
        ),
        row(
            "asr_empty",
            lst(Capturing, 1),
            Event::AsrEmpty { utt_id: U },
            &h,
            Some(Capturing),
            vec![],
        ),
        row(
            "tr_ok subtitle only",
            lst(Capturing, 1),
            tr_ok(),
            &h,
            Some(Capturing),
            vec![
                Action::Emit(UiEvent::SubtitleFinal { utt_id: U }),
                Action::PersistUtterance(U),
            ],
        ),
        row(
            "tr_ok with tts",
            lst(Capturing, 1),
            tr_ok(),
            &v,
            Some(Capturing),
            vec![fixed.clone()],
        ),
        row(
            "tr_ok L5 still tts (未念句数口径唯一)",
            l5,
            tr_ok(),
            &v,
            Some(Capturing),
            vec![fixed.clone()],
        ),
        row(
            "tr_ok self loop guard w/o ack no tts",
            guard,
            tr_ok(),
            &v,
            Some(Capturing),
            vec![Action::PersistUtterance(U)],
        ),
        row(
            "tr_ok self loop guard acked -> tts",
            guard_ack,
            tr_ok(),
            &v,
            Some(Capturing),
            vec![fixed],
        ),
        row(
            "tr_err retry",
            lst(Capturing, 1),
            tr_err(ErrorCode::TrNet, true),
            &h,
            Some(Capturing),
            vec![Action::ScheduleRetry {
                utt_id: U,
                after_ms: 400,
            }],
        ),
        row(
            "tr_err exhausted -> pending",
            lst(Capturing, 1),
            tr_err(ErrorCode::TrTimeout, false),
            &h,
            Some(Capturing),
            vec![
                Action::Emit(UiEvent::TranslationPending { utt_id: U }),
                Action::QueueBackfill { utt_id: U },
            ],
        ),
        row(
            "tr_err auth shows banner",
            lst(Capturing, 1),
            tr_err(ErrorCode::TrAuth, false),
            &h,
            Some(Capturing),
            vec![banner(ErrorCode::TrAuth)],
        ),
        row(
            "pause",
            lst(Capturing, 2),
            Event::ListenPause,
            &h,
            Some(Idle),
            vec![
                Action::StopCapture,
                Action::ClearTtsQueue,
                Action::BumpGen(Chain::Listen),
            ],
        ),
        row(
            "pause when idle illegal",
            lst(Idle, 0),
            Event::ListenPause,
            &h,
            None,
            vec![],
        ),
        row(
            "session end",
            lst(Capturing, 0),
            Event::SessionEnd,
            &h,
            Some(Idle),
            vec![Action::StopCapture],
        ),
        row(
            "session end idle",
            lst(Idle, 0),
            Event::SessionEnd,
            &h,
            Some(Idle),
            vec![],
        ),
        row(
            "perm sysaudio revoked",
            lst(Capturing, 1),
            sys_off.clone(),
            &h,
            Some(Idle),
            vec![Action::StopCapture, banner(ErrorCode::PermRevoked)],
        ),
        row(
            "perm sysaudio revoked idle",
            lst(Idle, 0),
            sys_off,
            &h,
            Some(Idle),
            vec![],
        ),
        row(
            "perm mic irrelevant for listen",
            lst(Capturing, 0),
            Event::PermChanged {
                kind: PermKind::Mic,
                granted: false,
            },
            &h,
            None,
            vec![],
        ),
        row(
            "device lost capturing",
            lst(Capturing, 0),
            Event::DeviceChanged,
            &h,
            Some(Capturing),
            vec![Action::RebuildDevices, banner(ErrorCode::DeviceLost)],
        ),
        row(
            "capture failed -> idle",
            lst(Capturing, 0),
            Event::CaptureFailed(AppError::new(ErrorCode::DeviceLost)),
            &h,
            Some(Idle),
            vec![Action::StopCapture, banner(ErrorCode::DeviceLost)],
        ),
        row(
            "self check fail -> degrade (no guard, no banner)",
            lst(Capturing, 0),
            Event::SelfCheckDone { excluded: false },
            &h,
            Some(Capturing),
            vec![],
        ),
        row(
            "self check ok",
            lst(Capturing, 0),
            Event::SelfCheckDone { excluded: true },
            &h,
            Some(Capturing),
            vec![],
        ),
        row(
            "headphones without guard illegal",
            lst(Capturing, 0),
            Event::HeadphonesConfirmed,
            &h,
            None,
            vec![],
        ),
        row(
            "sleep capturing",
            lst(Capturing, 1),
            Event::SystemSleep,
            &h,
            Some(Idle),
            vec![
                Action::StopCapture,
                Action::ClearTtsQueue,
                Action::CancelInflight,
                Action::BumpGen(Chain::Listen),
                Action::SaveCursor,
            ],
        ),
        row(
            "sleep idle",
            lst(Idle, 0),
            Event::SystemSleep,
            &h,
            Some(Idle),
            vec![
                Action::ClearTtsQueue,
                Action::CancelInflight,
                Action::BumpGen(Chain::Listen),
                Action::SaveCursor,
            ],
        ),
        row(
            "tts_err first",
            lst(Capturing, 0),
            Event::TtsErr(AppError::new(ErrorCode::TtsFail)),
            &h,
            Some(Capturing),
            vec![Action::DegradeTts],
        ),
        // role 透传：合成模型加载失败只降级朗读，识别模型失败才弹「模型不完整」。
        row(
            "model fail tts",
            lst(Capturing, 0),
            Event::ModelLoadFailed {
                model_id: "tts_melo".into(),
                role: ModelRole::Tts,
            },
            &h,
            Some(Capturing),
            vec![Action::DegradeTts],
        ),
        row(
            "model fail asr",
            lst(Capturing, 0),
            Event::ModelLoadFailed {
                model_id: "asr".into(),
                role: ModelRole::Asr,
            },
            &h,
            Some(Capturing),
            vec![Action::ShowBanner(ErrorCode::ModelMissing)],
        ),
        row(
            "cancel is speak-only",
            lst(Capturing, 0),
            Event::Cancel,
            &h,
            None,
            vec![],
        ),
        row(
            "press is speak-only",
            lst(Idle, 0),
            Event::PressStart,
            &h,
            None,
            vec![],
        ),
        row(
            "panic stops capturing and in-flight work",
            lst(Capturing, 0),
            Event::PanicStop,
            &h,
            Some(Idle),
            vec![
                Action::StopPlayback,
                Action::ClearTtsQueue,
                Action::StopCapture,
            ],
        ),
        row(
            "speak events illegal on listen",
            lst(Capturing, 0),
            Event::UndoExpired,
            &h,
            None,
            vec![],
        ),
    ]);
}

#[test]
fn listen_inflight_counter_balances() {
    let h = d();
    let (s, _) = drive(
        &lst(Phase::Capturing, 0),
        vec![
            Event::VadSentenceEnd {
                utt_id: UtteranceId(1),
                pcm_ref: PcmRef(0),
            },
            Event::VadSentenceEnd {
                utt_id: UtteranceId(2),
                pcm_ref: PcmRef(0),
            },
        ],
        &h,
    );
    assert_eq!(s.inflight, 2);
    let (s, _) = drive(
        &s,
        vec![
            tr_ok(),
            Event::AsrEmpty {
                utt_id: UtteranceId(2),
            },
        ],
        &h,
    );
    assert_eq!(s.inflight, 0);
}

/// #163 major 2(a)：`both` 下系统音频失权（`perm_ok=false`、`perm_stopped=false`）后休眠再唤醒，
/// 房间麦克风兜底腿必须恢复——系统音频权限不是 `both` 兜底恢复的前提。
/// 没有这条，唤醒后 `perm_ok=false` 让恢复整段跳过，兜底一直停到用户手动继续。
#[test]
fn listen_wake_resumes_both_fallback_without_system_audio_permission() {
    let h = cfg_with(|c| c.listen_source = ListenSource::Both);
    let mut s = lst(Phase::Capturing, 0);
    s.perm_ok = false;
    assert!(
        !s.perm_stopped,
        "both 下失权不停采集，也就不置 perm_stopped"
    );
    let t = step(&s, Event::SystemSleep, &h);
    assert!(t.state.resume_after_wake && t.state.sleeping);

    let w = step(&t.state, Event::SystemWake, &h);
    assert!(w.handled);
    assert_eq!(
        w.state.phase,
        Phase::Capturing,
        "both 兜底在睡眠前在收，唤醒后必须恢复"
    );
    assert!(
        w.actions.contains(&Action::ResumeSession) && w.actions.contains(&Action::StartCapture),
        "唤醒恢复必须重新拉起采集：{:?}",
        w.actions
    );
    assert!(!w.state.perm_ok, "失权事实不因唤醒被改写");
}

/// #163 major 2(b)：唤醒后系统音频授权恢复（链上仍在 Capturing）不得把 `both` 兜底关掉，
/// 也不得重建一条没被中断的采集腿（`perm_stopped` 在 both 下从未置位）。
#[test]
fn listen_grant_after_both_wake_keeps_fallback_capturing() {
    let h = cfg_with(|c| c.listen_source = ListenSource::Both);
    let mut s = lst(Phase::Capturing, 0);
    s.perm_ok = false;
    let (woke, _) = drive(&s, vec![Event::SystemSleep, Event::SystemWake], &h);
    assert_eq!(woke.phase, Phase::Capturing);

    let g = step(
        &woke,
        Event::PermChanged {
            kind: PermKind::SysAudio,
            granted: true,
        },
        &h,
    );
    assert!(g.handled);
    assert_eq!(g.state.phase, Phase::Capturing, "授权恢复不得停下兜底");
    assert!(g.state.perm_ok);
    assert!(!g.state.perm_stopped);
    assert!(
        !g.actions.contains(&Action::StartCapture),
        "采集没被中断，授权恢复不得重建：{:?}",
        g.actions
    );
    assert!(!g.actions.contains(&Action::StopCapture));
}

#[test]
fn listen_sleep_wake_resumes_capture_once() {
    let t = step(&lst(Phase::Capturing, 0), Event::SystemSleep, &d());
    assert!(t.state.resume_after_wake && t.state.sleeping);
    let w = step(&t.state, Event::SystemWake, &d());
    assert_eq!(w.state.phase, Phase::Capturing);
    assert!(w.actions.contains(&Action::ResumeSession));
    assert!(!w.state.resume_after_wake && !w.state.sleeping);
    let w2 = step(&w.state, Event::SystemWake, &d());
    assert!(!w2.actions.contains(&Action::ResumeSession));
    let t = step(&lst(Phase::Idle, 0), Event::SystemSleep, &d());
    let w = step(&t.state, Event::SystemWake, &d());
    assert_eq!(w.state.phase, Phase::Idle);
}

/// 票 16（path-review-1201）：睡眠与发言链同语义——取消在途翻译/识别、清空朗读队列，在途句作废；
/// 睡眠期间晚到的识别/翻译结果一律丢弃（不定稿、不朗读、不排补译、不弹横幅）。
#[test]
fn listen_sleep_cancels_inflight_and_drops_late_results() {
    let h = d();
    let s = lst(Phase::Capturing, 2);
    let t = step(&s, Event::SystemSleep, &h);
    assert!(t.handled);
    assert_eq!(t.state.phase, Phase::Idle);
    assert!(t.state.sleeping);
    assert_eq!(t.state.inflight, 0, "睡眠必须清空在途句");
    assert_eq!(t.state.gen, s.gen + 1, "取消在途即换代");
    for a in [
        Action::StopCapture,
        Action::ClearTtsQueue,
        Action::CancelInflight,
        Action::BumpGen(Chain::Listen),
        Action::SaveCursor,
    ] {
        assert!(t.actions.contains(&a), "睡眠批缺 {a:?}：{:?}", t.actions);
    }
    for ev in [
        tr_ok(),
        tr_err(ErrorCode::TrNet, false),
        tr_err(ErrorCode::TrNet, true),
        asr_ok("hi"),
        Event::AsrErrFor {
            utt_id: U,
            err: AppError::new(ErrorCode::AsrFail),
        },
    ] {
        let late = step(&t.state, ev.clone(), &h);
        assert!(!late.handled, "睡眠期间晚到 {ev:?} 应丢弃");
        assert!(
            late.actions.is_empty(),
            "睡眠期间晚到 {ev:?} 不得产生动作：{:?}",
            late.actions
        );
    }
}

#[test]
fn listen_backlog_levels() {
    let h = d();
    let s = lst(Phase::Capturing, 0);
    let t = step(&s, Event::BacklogChanged { level: L2 }, &h);
    assert_eq!(t.state.backlog, L2);
    assert!(t.actions.contains(&Action::Emit(UiEvent::BacklogLevel(L2))));
    assert!(t.actions.contains(&Action::ApplyBacklog(L2)));
    let t = step(&t.state, Event::BacklogChanged { level: L5 }, &h);
    assert!(
        !t.actions.contains(&Action::PauseListenTts),
        "L5 不再自动暂停朗读（LD-1：唯一口径是未念 >20 句）"
    );
    let t = step(&t.state, Event::BacklogChanged { level: L3 }, &h);
    assert!(!t.actions.contains(&Action::ResumeListenTts));
    let t = step(&t.state, Event::BacklogChanged { level: L4 }, &h);
    assert!(!t.actions.contains(&Action::ResumeListenTts));
}

#[test]
fn listen_headphones_ack_resumes_tts() {
    // GA-3 后 `SelfCheckDone` 不再进入 SelfLoopGuard（改为采集侧播报期暂停）；这里仍覆盖
    // 保留的兜底路径：已处于 guard 时，用户确认耳机后恢复朗读。
    let mut s = lst(Phase::Capturing, 0);
    s.self_loop_guard = true;
    let t = step(&s, Event::HeadphonesConfirmed, &d());
    assert!(t.state.headphones_ack);
    assert!(t.actions.contains(&Action::ResumeListenTts));
}

/// V2-02：带 utt_id 的识别失败只摘失败的那一句；最老句（正在翻译）不受影响，其 TrOk 照常定稿落库。
/// 对照：无 id 的 `AsrErr` 仍按最老在途句归属（speak 链与旧事件的既有语义）。
#[test]
fn listen_asr_err_for_removes_only_the_failed_utterance() {
    let h = d();
    // 句 1 已识别成功、正在翻译；句 2 识别失败。
    let (s, t) = drive(
        &lst(Phase::Capturing, 2),
        vec![Event::AsrErrFor {
            utt_id: UtteranceId(2),
            err: AppError::new(ErrorCode::AsrFail),
        }],
        &h,
    );
    assert_eq!(
        s.inflight_ids,
        vec![UtteranceId(1)],
        "只摘句 2，句 1 仍在途"
    );
    assert!(t
        .iter()
        .any(|a| matches!(a, Action::ShowBanner(ErrorCode::AsrFail))));
    let (s, t) = drive(
        &s,
        vec![Event::TrOk {
            utt_id: UtteranceId(1),
            text: "hola".into(),
            risk: None,
        }],
        &h,
    );
    assert_eq!(s.inflight, 0);
    assert!(
        t.contains(&Action::PersistUtterance(UtteranceId(1))),
        "句 1 的定稿与落库不丢：{t:?}"
    );
    // 已不在途的 id：不受理（迟到/重复），状态不变。
    let tr = step(
        &lst(Phase::Capturing, 0),
        Event::AsrErrFor {
            utt_id: UtteranceId(9),
            err: AppError::new(ErrorCode::AsrFail),
        },
        &h,
    );
    assert!(!tr.handled);
    // 无 id 的旧事件：仍摘最老句（句 1）。
    let (s, _) = drive(
        &lst(Phase::Capturing, 2),
        vec![Event::AsrErr(AppError::new(ErrorCode::AsrFail))],
        &h,
    );
    assert_eq!(s.inflight_ids, vec![UtteranceId(2)]);
}

/// 回归（用户真机：授权后“系统声音采集”仍没完成、要退出重开）：
/// 系统声音权限被判丢失（5 秒全零）→ 采集停；授权恢复后必须自动重建采集，而不是停在 Idle 等用户重启应用。
#[test]
fn sysaudio_regranted_restarts_capture_without_app_restart() {
    let h = d();
    let off = Event::PermChanged {
        kind: PermKind::SysAudio,
        granted: false,
    };
    let on = Event::PermChanged {
        kind: PermKind::SysAudio,
        granted: true,
    };
    let (s, acts) = drive(&lst(Phase::Capturing, 0), vec![off.clone()], &h);
    assert_eq!(s.phase, Phase::Idle);
    assert!(acts.contains(&Action::StopCapture));
    let (s, acts) = drive(&s, vec![on.clone()], &h);
    assert_eq!(s.phase, Phase::Capturing);
    assert_eq!(acts, vec![Action::StartCapture]);
    // 不是因权限而停的（用户自己暂停 / 从未开始）：授权事件不得偷偷开采集。
    let (s, acts) = drive(&lst(Phase::Idle, 0), vec![on.clone()], &h);
    assert_eq!((s.phase, acts), (Phase::Idle, vec![]));
    // 权限丢失后用户又点了暂停：授权不得把采集拉起来。
    let (s, _) = drive(&lst(Phase::Capturing, 0), vec![off.clone()], &h);
    let (s, _) = drive(&s, vec![Event::ListenPause, on], &h);
    assert_eq!(s.phase, Phase::Idle);
}

/// `both` 下系统腿失权不得切断房间影子腿（麦克风兜底）：只记权限，不停采集；
/// 权限缺失由听状态快照与受限行表达。
#[test]
fn sysaudio_loss_keeps_both_mic_fallback_running() {
    let h = cfg_with(|c| c.listen_source = ListenSource::Both);
    let off = Event::PermChanged {
        kind: PermKind::SysAudio,
        granted: false,
    };
    let (s, acts) = drive(&lst(Phase::Capturing, 0), vec![off], &h);
    assert_eq!(s.phase, Phase::Capturing);
    assert!(!acts.contains(&Action::StopCapture));
    assert!(!s.perm_ok);
    // 从未停过采集，恢复事件不需要也不再触发重建。
    let (s, acts) = drive(
        &s,
        vec![Event::PermChanged {
            kind: PermKind::SysAudio,
            granted: true,
        }],
        &h,
    );
    assert_eq!(s.phase, Phase::Capturing);
    assert!(acts.is_empty());
}

/// 票 11（NEW-B4）：旁听链路的 `OutputUnlock` 也必须发 `UiEvent::OutputUnlocked`——
/// listen actor 的 `gate_closed` 与云腿 `voice_muted` 都只靠这个 UI 事件清除；没有发言运行时没人替旁听宣告。
#[test]
fn listen_output_unlock_emits_ui_event_once() {
    let h = d();
    let mut locked = lst(Phase::Idle, 0);
    locked.output_locked = true;
    let t = step(&locked, Event::OutputUnlock, &h);
    assert!(t.handled);
    assert!(!t.state.output_locked);
    assert!(
        t.actions
            .iter()
            .any(|a| matches!(a, Action::Emit(UiEvent::OutputUnlocked))),
        "旁听解锁必须发 OutputUnlocked"
    );
    // 已解锁：幂等，不重复宣告。
    let again = step(&t.state, Event::OutputUnlock, &h);
    assert!(!again.handled);
    assert!(again.actions.is_empty());
}

// ───────────── 票 19：系统翻译三类错误必须发横幅（默认 scheme=local 的无声失败） ─────────────

/// 无重试的 `TrErr` 在旁听链路：保留原文、给对应错误码的横幅。
/// `queued` = 是否还应进补译队列：句级终局错误（语言包缺失/语言对不支持/Bad 耗尽）不进队列，
/// 否则队头每轮重试会永远堵住后面的句子（评审 P2-8）。
fn assert_listen_sysmt_banner(code: ErrorCode, queued: bool) {
    let t = step(&lst(Phase::Capturing, 1), tr_err(code, false), &d());
    assert!(t.handled, "{code:?} 应被受理");
    assert!(
        t.actions.contains(&banner(code)),
        "{code:?} 必须发 ShowBanner，实际 {:?}",
        t.actions
    );
    assert!(t
        .actions
        .contains(&Action::Emit(UiEvent::TranslationPending { utt_id: U })));
    if queued {
        assert!(t.actions.contains(&Action::QueueBackfill { utt_id: U }));
    } else {
        assert!(
            !t.actions.contains(&Action::QueueBackfill { utt_id: U }),
            "{code:?} 是句级终局错误，补译重试也不会变好，不得入队"
        );
    }
    assert!(t.actions.contains(&Action::PersistUtterance(U)));
    assert!(t.state.inflight_ids.is_empty(), "该句不再在途");
}

#[test]
fn sysmt_pack_missing_shows_banner() {
    assert_listen_sysmt_banner(ErrorCode::TrSysmtPack, false);
}

#[test]
fn sysmt_unsupported_shows_banner() {
    assert_listen_sysmt_banner(ErrorCode::TrSysmtUnsupported, false);
}

/// Bad 重试已耗尽：同样是句级终局错误，不进补译队列（否则补译会再调 2 次付费 API）。
#[test]
fn bad_exhausted_is_not_queued_for_backfill() {
    let t = step(
        &lst(Phase::Capturing, 1),
        tr_err(ErrorCode::TrBad, false),
        &d(),
    );
    assert!(t.handled);
    assert!(t
        .actions
        .contains(&Action::Emit(UiEvent::TranslationPending { utt_id: U })));
    assert!(t.actions.contains(&Action::PersistUtterance(U)));
    assert!(!t.actions.contains(&Action::QueueBackfill { utt_id: U }));
}

#[test]
fn sysmt_unavailable_shows_banner_without_retry() {
    assert_listen_sysmt_banner(ErrorCode::TrSysmtUnavailable, true);
    // 既有语义不变：还有重试额度时只排重试，不提前弹横幅。
    let s = lst(Phase::Capturing, 1);
    let retry = step(&s, tr_err(ErrorCode::TrSysmtUnavailable, true), &d());
    assert!(retry
        .actions
        .iter()
        .any(|a| matches!(a, Action::ScheduleRetry { utt_id, .. } if *utt_id == U)));
    assert!(!retry
        .actions
        .contains(&banner(ErrorCode::TrSysmtUnavailable)));
    assert_eq!(retry.state.inflight_ids, vec![U], "重试期间句仍在途");
}

/// 用户点“重新检测”（ListenResume）：权限状态可能是陈旧的（系统其实已授权，轮询只报跳变），必须真的重试一次采集。
#[test]
fn listen_resume_retries_after_perm_loss_even_if_state_is_stale() {
    let h = d();
    let (s, _) = drive(
        &lst(Phase::Capturing, 0),
        vec![Event::PermChanged {
            kind: PermKind::SysAudio,
            granted: false,
        }],
        &h,
    );
    assert!(!s.perm_ok);
    let (s, acts) = drive(&s, vec![Event::ListenResume], &h);
    assert_eq!(s.phase, Phase::Capturing);
    assert_eq!(acts, vec![Action::StartCapture]);
}
