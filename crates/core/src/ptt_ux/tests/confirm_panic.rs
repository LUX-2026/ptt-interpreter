use super::*;

// ───────────── ② 确认期临时键 ─────────────

#[test]
fn ptt_ux_confirm_keys_register_on_enter_and_unregister_on_every_exit() {
    let cfg = StepCfg::default();
    let enter = run(&spk(Phase::Translating), tr_ok(None), &cfg);
    assert_eq!(enter.state.phase, Phase::AwaitConfirm);
    assert!(enter.actions.contains(&Action::RegisterConfirmKeys));

    let exits = [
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
        Event::Cancel,
        Event::PanicStop,
        Event::SessionEnd,
        Event::SystemSleep,
    ];
    for ev in exits {
        let t = run(&enter.state, ev.clone(), &cfg);
        assert!(t.handled, "{ev:?}");
        assert_ne!(t.state.phase, Phase::AwaitConfirm, "{ev:?}");
        assert!(
            t.actions.contains(&Action::UnregisterConfirmKeys),
            "{ev:?} 离开确认态必须立即注销临时键"
        );
    }
}

#[test]
fn ptt_ux_confirm_keys_not_registered_outside_confirm() {
    let t = after_tr_ok_auto();
    assert!(!t.actions.contains(&Action::RegisterConfirmKeys));
}

#[test]
fn ptt_ux_confirm_busy_does_not_touch_keys() {
    // live/off 触发方式下，确认期按发言键仍只提示（不碰确认键）。
    let cfg = StepCfg {
        trigger: crate::state::Trigger::Live,
        ..StepCfg::default()
    };
    let enter = run(&spk(Phase::Translating), tr_ok(None), &cfg);
    let t = run(&enter.state, Event::PressStart, &cfg);
    assert_eq!(t.state.phase, Phase::AwaitConfirm);
    assert!(!t.actions.contains(&Action::UnregisterConfirmKeys));
    assert!(t.actions.contains(&Action::Emit(UiEvent::HotkeyBusy {
        reason: BusyReason::AwaitConfirm
    })));
}

/// N-862：hold 下确认期再按发言键 = 重录——旧稿丢弃、确认键注销、立即开始录音（不是“请先发送或丢弃”）。
#[test]
fn ptt_ux_confirm_press_rerecords_and_unregisters_keys() {
    let cfg = StepCfg::default();
    let enter = run(&spk(Phase::Translating), tr_ok(None), &cfg);
    let t = run(&enter.state, Event::PressStart, &cfg);
    assert_eq!(t.state.phase, Phase::Capturing);
    assert!(t.actions.contains(&Action::UnregisterConfirmKeys));
    assert!(t.actions.contains(&Action::StartCapture));
    assert!(!t.actions.contains(&Action::Emit(UiEvent::HotkeyBusy {
        reason: BusyReason::AwaitConfirm
    })));
}

// ───────────── ③ 一键全停 ─────────────

#[test]
fn ptt_ux_panic_cancels_both_chains_and_locks_output() {
    let cfg = StepCfg::default();
    for ph in Phase::ALL {
        let t = run(&spk(ph), Event::PanicStop, &cfg);
        assert!(t.handled);
        assert_eq!(t.state.phase, Phase::Idle, "{ph:?}");
        assert!(t.state.output_locked, "{ph:?}");
        for need in [
            Action::StopPlayback,
            Action::ClearTtsQueue,
            Action::CancelInflight,
            Action::CloseGate,
        ] {
            assert!(t.actions.contains(&need), "{ph:?} 缺 {need:?}");
        }
    }
    let l = ChainState::new(Chain::Listen);
    let t = run(&l, Event::PanicStop, &cfg);
    assert!(t.state.output_locked, "旁听链路同样锁定");
    assert!(t.actions.contains(&Action::ClearTtsQueue));
}

#[test]
fn ptt_ux_panic_stops_listen_inflight_and_restarts_after_unlock() {
    // 2026-11-29 裁定：全停时旁听停采集、在途句作废、不再出字幕；解锁后（ListenResume）重新开始。
    let cfg = StepCfg {
        listen_output: crate::state::OutputMode::Both,
        ..StepCfg::default()
    };
    let mut l = ChainState::new(Chain::Listen);
    l.phase = Phase::Capturing;
    l.inflight_ids = vec![U];
    l.inflight = 1;
    let stopped = run(&l, Event::PanicStop, &cfg);
    assert!(stopped.actions.contains(&Action::StopCapture));
    assert_eq!(stopped.state.phase, Phase::Idle);
    assert_eq!(stopped.state.inflight, 0);
    let locked = stopped.state;
    // 在途句的识别/翻译结果到达：已作废，不出字幕、不朗读
    let tr = Event::TrOk {
        utt_id: U,
        text: "x".into(),
        risk: None,
    };
    let t = run(&locked, tr.clone(), &cfg);
    assert!(!t.handled, "全停后在途句结果必须作废");
    assert!(t.actions.is_empty());
    // 全停期间不得拉起采集
    let t = run(&locked, Event::ListenResume, &cfg);
    assert!(!t.handled && t.state.phase == Phase::Idle);
    // 解锁后旁听重新开始，新句正常处理
    let unlocked = run(&locked, Event::OutputUnlock, &cfg).state;
    assert!(!unlocked.output_locked);
    let t = run(&unlocked, Event::ListenResume, &cfg);
    assert_eq!(t.state.phase, Phase::Capturing);
    assert!(t.actions.contains(&Action::StartCapture));
    let vad = Event::VadSentenceEnd {
        utt_id: U,
        pcm_ref: crate::types::PcmRef(0),
    };
    let t = run(&t.state, vad, &cfg);
    assert!(t.actions.contains(&Action::StartAsr(U)));
    let t = run(&t.state, tr, &cfg);
    assert!(t
        .actions
        .contains(&Action::Emit(UiEvent::SubtitleFinal { utt_id: U })));
}

#[test]
fn ptt_ux_panic_ptt_press_again_unlocks_and_starts_capture() {
    let cfg = StepCfg::default();
    let locked = run(&spk(Phase::Outputting), Event::PanicStop, &cfg).state;
    let t = run(&locked, Event::PressStart, &cfg);
    assert!(!t.state.output_locked);
    assert_eq!(t.state.phase, Phase::Capturing);
    assert!(t.actions.contains(&Action::Emit(UiEvent::OutputUnlocked)));
    assert!(t.actions.contains(&Action::StartCapture));
}

#[test]
fn ptt_ux_panic_replay_refused_while_locked() {
    let cfg = StepCfg::default();
    let locked = run(&spk(Phase::Idle), Event::PanicStop, &cfg).state;
    let t = run(&locked, Event::ReplayLast, &cfg);
    assert!(!t.handled, "锁定期间重播也是输出，必须拒绝");
}

#[test]
fn ptt_ux_panic_announces_lock_once_from_speak_chain() {
    let cfg = StepCfg::default();
    let sp = run(&spk(Phase::Idle), Event::PanicStop, &cfg);
    assert!(sp.actions.contains(&Action::Emit(UiEvent::OutputLocked)));
    let ls = run(&ChainState::new(Chain::Listen), Event::PanicStop, &cfg);
    assert!(!ls.actions.contains(&Action::Emit(UiEvent::OutputLocked)));
}

#[test]
fn ptt_ux_panic_output_zero_within_150ms_injected_clock() {
    let sr = 48_000;
    let mut g = OutputGuard::new();
    assert!(!g.is_locked());
    let t0 = 10_000;
    let r = g.panic(t0);
    assert!(r.first);
    assert_eq!(r.fade_ms, PANIC_FADE_MS);
    assert_eq!(r.zero_by_ms, t0 + u64::from(PANIC_ZERO_DEADLINE_MS));
    // 触发后每 10ms 采样：淡出期内单调下降，20ms 起为 0，且不晚于 150ms。
    let mut prev = 1.0_f32;
    for dt in (0..=150).step_by(10) {
        let now = t0 + dt;
        let gain = g.gain_at(now as f64);
        assert!(gain <= prev + f32::EPSILON, "增益不得回升");
        prev = gain;
        if dt >= u64::from(PANIC_FADE_MS) {
            assert!(g.is_silent_at(now), "t0+{dt}ms 必须已归零");
        }
    }
    assert!(g.is_silent_at(r.zero_by_ms));
    // 实际样本：触发后 150ms 起的整块输出全为 0。
    let mut block = vec![0.5_f32; (sr / 10) * 2]; // 100ms 双声道
    g.apply(&mut block, 2, sr as u32, t0 + 150);
    assert!(block.iter().all(|s| *s == 0.0));
    // 触发瞬间的块：首帧近 1.0，淡出后全 0。
    let mut b2 = vec![1.0_f32; sr / 10];
    g.apply(&mut b2, 1, sr as u32, t0);
    assert!(b2[0] > 0.99);
    assert!(b2[sr / 50..].iter().all(|s| *s == 0.0), "20ms 后恒 0");
}

#[test]
fn ptt_ux_panic_repeat_does_not_restart_fade_and_ptt_unlocks() {
    let mut g = OutputGuard::new();
    let a = g.panic(1_000);
    let b = g.panic(1_100);
    assert!(a.first && !b.first);
    assert_eq!(a.zero_by_ms, b.zero_by_ms);
    assert!(g.is_silent_at(5_000), "锁定期间持续静音");
    assert!(g.on_ptt_press());
    assert!(!g.is_locked());
    assert_eq!(g.gain_at(6_000.0), 1.0);
    assert!(!g.on_ptt_press());
}

#[test]
fn ptt_ux_panic_deadline_budget_includes_device_buffer() {
    assert_eq!(zero_latency_ms(100), PANIC_FADE_MS + 100);
    assert!(fade_meets_deadline(100));
    assert!(fade_meets_deadline(130));
    assert!(!fade_meets_deadline(131), "设备缓冲过大时必须硬清缓冲");
}

// ───────────── ④ 数字强制确认（状态机侧；校验算法在 ptt-translate/ptt-tts） ─────────────

#[test]
fn ptt_ux_number_risk_forces_confirm_even_when_auto_send() {
    let t = run(
        &spk(Phase::Translating),
        tr_ok(Some(RiskReason::Number)),
        &auto_cfg(),
    );
    assert_eq!(t.state.phase, Phase::AwaitConfirm);
    assert!(t.actions.contains(&Action::EmitConfirmRequest {
        utt_id: U,
        forced: Some(RiskReason::Number),
    }));
    assert!(t.actions.contains(&Action::RegisterConfirmKeys));
}

#[test]
fn ptt_ux_number_risk_ignored_when_guard_disabled_by_user() {
    let cfg = StepCfg {
        auto_send_guard: false,
        ..auto_cfg()
    };
    let t = run(
        &spk(Phase::Translating),
        tr_ok(Some(RiskReason::Number)),
        &cfg,
    );
    assert_eq!(t.state.phase, Phase::Synthesizing);
}
