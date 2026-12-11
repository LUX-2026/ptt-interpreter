//! 常用语直发与未命中现翻的转移（T-0043，spec/state-machine.md「常用语」）。
//!
//! 只加两个入口事件，其余沿用既有转移：
//! - `PhraseLive`：常用语未命中预翻译缓存时现翻。Idle → `StartTranslate` → Translating，之后 `TrOk`（确认/撤回窗口/数字风险）、
//!   `TrErr`、`Cancel`、合成与播放全部走说话链路原有的行，不复制。
//! - `QuickPhraseSend`：Idle → 直接 `StartTts`（命中预翻译缓存，跳过翻译与 `speak.confirm`）→ Synthesizing；
//!   仅当缓存带数字风险且 `auto_send_guard` 开启时转 AwaitConfirm（强制确认出口，不倒计时）。
//!   之后合成/撤回窗口/播放同说话链路。

use super::*;

/// 常用语只在 Idle 且输出含语音时受理；其它阶段给忙提示，不排队、不打断（与 PTT 的“处理中忽略”一致）。
pub(super) fn on_phrase(
    s: &mut ChainState,
    a: &mut Vec<Action>,
    ev: &Event,
    cfg: &StepCfg,
) -> bool {
    if !cfg.speak_output.has_voice() || s.sleeping {
        return false;
    }
    // 一键全停后锁定输出：常用语一律拒绝（不翻译、不合成），重发 `OutputLocked` 让界面再提示
    // “已全停，按说话键解除”；PTT 再按解除后才恢复。
    if s.output_locked {
        a.push(Action::Emit(UiEvent::OutputLocked));
        return true;
    }
    match s.phase {
        Phase::Idle => {}
        // 票 11：说下一句 = 旧句按放弃处理（不发送、不落库），带「上一句已丢弃」的明确结局，新句开始。
        // 常用语现翻（PhraseLive）是「下一句」的一条入口；命中缓存的直发（QuickPhraseSend）仍等当前句处理完。
        Phase::AwaitConfirm => {
            if !matches!(ev, Event::PhraseLive { .. }) {
                return busy(a, BusyReason::AwaitConfirm);
            }
            if s.speak_muted {
                return busy(a, BusyReason::Muted);
            }
            a.push(Action::UnregisterConfirmKeys);
            if let Some(u) = s.utt {
                a.push(Action::Emit(UiEvent::DiscardedForRerecord { utt_id: u }));
            }
            s.reset_utt();
        }
        // 票 14：识别/翻译/合成中允许新一句（常用语现翻），当前句转后台槽按 utt_id 继续。
        Phase::Recognizing | Phase::Translating | Phase::Synthesizing => {
            if let Some(stage) = s.park_stage() {
                s.park_current(stage);
            }
        }
        _ => return busy(a, BusyReason::Processing),
    }
    match ev {
        Event::PhraseLive { text_src } => {
            if text_src.trim().is_empty() {
                return false;
            }
            let u = alloc_utt(s);
            if capped_untranslated(s, u, a) {
                // 预算封顶：不翻译、不朗读，状态保持 Idle。
                return true;
            }
            s.utt = Some(u);
            s.retry_n = 0;
            let prefix = cfg.correction_prefix && s.correction_pending;
            s.correction_pending = false;
            a.push(Action::StartTranslate {
                utt_id: u,
                text: text_src.clone(),
                correction_prefix: prefix,
            });
            s.phase = Phase::Translating;
            true
        }
        Event::QuickPhraseSend { text_dst, risk, .. } => {
            if text_dst.trim().is_empty() {
                return false;
            }
            let u = alloc_utt(s);
            s.utt = Some(u);
            s.retry_n = 0;
            let forced = cfg.guard_forced(*risk);
            if forced.is_some() {
                s.forced_confirm = forced;
                a.extend([
                    Action::EmitConfirmRequest { utt_id: u, forced },
                    Action::RegisterConfirmKeys,
                ]);
                s.phase = Phase::AwaitConfirm;
            } else if let Some(block) = gate_blocked(s, GateRoute::Send, cfg) {
                // 常用语一键直发也走同一道送出前置门（票 16）：保留在核对态，出安装卡。
                a.extend([
                    Action::EmitConfirmRequest {
                        utt_id: u,
                        forced: None,
                    },
                    Action::RegisterConfirmKeys,
                ]);
                s.phase = Phase::AwaitConfirm;
                emit_gate_block(a, block);
            } else {
                start_tts(s, a, u, text_dst.clone());
                // 与 TrOk（confirm=false）同一规则：撤回窗口与合成并行，此刻起计时、闸门关，
                // 合成完成且窗口到期才出声（T-0032 的 `begin_undo_window`）。
                begin_undo_window(s, a, cfg);
            }
            true
        }
        _ => false,
    }
}

fn alloc_utt(s: &mut ChainState) -> UtteranceId {
    let u = UtteranceId(s.next_utt);
    s.next_utt += 1;
    u
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_direct() -> StepCfg {
        StepCfg {
            confirm: false,
            undo_window_ms: 0,
            ..StepCfg::default()
        }
    }

    fn idle() -> ChainState {
        ChainState::new(Chain::Speak)
    }

    fn phrase_live(t: &str) -> Event {
        Event::PhraseLive { text_src: t.into() }
    }

    fn phrase(risk: Option<RiskReason>) -> Event {
        Event::QuickPhraseSend {
            text_src: "请稍等".into(),
            text_dst: "One moment.".into(),
            risk,
        }
    }

    fn run(s: &ChainState, ev: Event, cfg: &StepCfg) -> Transition {
        step(s, ev, cfg)
    }

    fn tr_ok_for(u: UtteranceId, risk: Option<RiskReason>) -> Event {
        Event::TrOk {
            utt_id: u,
            text: "hola".into(),
            risk,
        }
    }

    // ───────────── 常用语未命中现翻 ─────────────

    #[test]
    fn phrase_live_starts_translation_from_idle() {
        let t = run(&idle(), phrase_live("你好"), &StepCfg::default());
        assert!(t.handled);
        assert_eq!(t.state.phase, Phase::Translating);
        assert_eq!(t.state.utt, Some(UtteranceId(1)));
        assert_eq!(
            t.actions,
            vec![Action::StartTranslate {
                utt_id: UtteranceId(1),
                text: "你好".into(),
                correction_prefix: false,
            }]
        );
    }

    #[test]
    fn phrase_live_in_await_confirm_while_muted_keeps_the_draft() {
        let mut s = idle();
        s.phase = Phase::AwaitConfirm;
        s.utt = Some(UtteranceId(1));
        s.next_utt = 2;
        s.speak_muted = true;
        let t = run(&s, phrase_live("hi"), &StepCfg::default());
        assert_eq!(t.state.phase, Phase::AwaitConfirm);
        assert_eq!(t.state.utt, Some(UtteranceId(1)), "静音时不丢旧稿");
        assert_eq!(
            t.actions,
            vec![Action::Emit(UiEvent::HotkeyBusy {
                reason: BusyReason::Muted
            })]
        );
    }

    #[test]
    fn phrase_live_goes_through_confirm_then_voice_like_ptt() {
        let cfg = StepCfg::default(); // confirm=true
        let t = run(&idle(), phrase_live("hi"), &cfg);
        let u = t.state.utt.unwrap();
        let t = run(&t.state, tr_ok_for(u, None), &cfg);
        assert_eq!(t.state.phase, Phase::AwaitConfirm);
        assert!(t.actions.contains(&Action::EmitConfirmRequest {
            utt_id: u,
            forced: None,
        }));
        let t = run(
            &t.state,
            Event::ConfirmSend {
                utt_id: u,
                text_src: "hi".into(),
                text_dst: "hola".into(),
            },
            &cfg,
        );
        assert_eq!(t.state.phase, Phase::Synthesizing);
        assert!(t.actions.iter().any(|x| matches!(
            x,
            Action::StartTts { text, voice: VoiceKind::Cloned, .. } if text == "hola"
        )));
    }

    #[test]
    fn phrase_live_without_confirm_synthesizes_directly_without_undo_window() {
        let cfg = StepCfg {
            confirm: false,
            ..StepCfg::default()
        };
        let t = run(&idle(), phrase_live("hi"), &cfg);
        let u = t.state.utt.unwrap();
        let t = run(&t.state, tr_ok_for(u, None), &cfg);
        assert_eq!(t.state.phase, Phase::Synthesizing);
        let t = run(&t.state, Event::TtsChunkReady { utt_id: u }, &cfg);
        assert_eq!(t.state.phase, Phase::Outputting, "自动发送不提供撤回");
    }

    #[test]
    fn phrase_live_number_risk_forces_confirm_even_without_confirm() {
        let cfg = cfg_direct();
        let t = run(&idle(), phrase_live("5 点开会"), &cfg);
        let u = t.state.utt.unwrap();
        let t = run(&t.state, tr_ok_for(u, Some(RiskReason::Number)), &cfg);
        assert_eq!(t.state.phase, Phase::AwaitConfirm);
        assert!(t.actions.contains(&Action::EmitConfirmRequest {
            utt_id: u,
            forced: Some(RiskReason::Number),
        }));
    }

    #[test]
    fn phrase_live_translation_failure_keeps_source_and_returns_idle() {
        let cfg = cfg_direct();
        let t = run(&idle(), phrase_live("hi"), &cfg);
        let u = t.state.utt.unwrap();
        let t = run(
            &t.state,
            Event::TrErr {
                utt_id: u,
                err: AppError::new(ErrorCode::TrTimeout),
                will_retry: false,
            },
            &cfg,
        );
        assert_eq!(t.state.phase, Phase::Idle);
        assert!(t.actions.contains(&Action::PersistUtterance(u)));
        assert!(
            !t.actions
                .iter()
                .any(|x| matches!(x, Action::StartTts { .. })),
            "翻译失败绝不发声"
        );
    }

    /// 票 14 不变量：任何时刻只面对一句 ready（`AwaitConfirm`）。
    /// 票 11：说下一句（`PhraseLive`）顶掉旧句——旧句按放弃处理（明确丢弃结局），新句开始；
    /// 不会在确认窗上叠加，也不会回忙提示。
    #[test]
    fn only_one_sentence_can_be_awaiting_confirmation_at_a_time() {
        let cfg = StepCfg::default(); // confirm=true
        let t = run(&idle(), phrase_live("first"), &cfg);
        let u = t.state.utt.unwrap();
        let ready = run(&t.state, tr_ok_for(u, None), &cfg);
        assert_eq!(ready.state.phase, Phase::AwaitConfirm);
        let second = run(&ready.state, phrase_live("second"), &cfg);
        assert!(second.handled);
        assert_eq!(second.state.phase, Phase::Translating);
        assert_eq!(second.state.utt, Some(UtteranceId(2)), "新句成为当前句");
        assert_eq!(
            second.actions,
            vec![
                Action::UnregisterConfirmKeys,
                Action::Emit(UiEvent::DiscardedForRerecord { utt_id: u }),
                Action::StartTranslate {
                    utt_id: UtteranceId(2),
                    text: "second".into(),
                    correction_prefix: false,
                },
                // 离开确认窗：恢复旁听朗读、确认队列深度归零（既有出口）。
                Action::ResumeListenTts,
                Action::Emit(UiEvent::ConfirmQueue {
                    depth: 0,
                    utt_id: None
                }),
            ],
            "旧句有明确丢弃结局（前端据此提示「上一句已丢弃」），新句开始"
        );
    }

    #[test]
    fn phrase_live_busy_in_capture_output_phases_and_state_unchanged() {
        for ph in [
            Phase::Capturing,
            Phase::Locked,
            Phase::Holding,
            Phase::Outputting,
        ] {
            let mut s = idle();
            s.phase = ph;
            s.utt = Some(UtteranceId(1));
            s.next_utt = 2;
            let t = run(&s, phrase_live("hi"), &StepCfg::default());
            assert!(t.handled, "{ph:?}");
            assert_eq!(t.state.phase, ph, "{ph:?}");
            assert_eq!(t.state.utt, Some(UtteranceId(1)), "{ph:?}");
            assert_eq!(t.state.next_utt, 2, "{ph:?}");
            assert_eq!(
                t.actions,
                vec![Action::Emit(UiEvent::HotkeyBusy {
                    reason: BusyReason::Processing
                })],
                "{ph:?}"
            );
        }
        // 确认窗上不能叠加第二句 ready：说下一句顶掉旧句（票 11），旧句有明确丢弃结局
        let mut s = idle();
        s.phase = Phase::AwaitConfirm;
        s.utt = Some(UtteranceId(1));
        s.next_utt = 2;
        let t = run(&s, phrase_live("hi"), &StepCfg::default());
        assert_eq!(t.state.phase, Phase::Translating);
        assert_eq!(t.state.utt, Some(UtteranceId(2)));
        assert_eq!(
            t.actions,
            vec![
                Action::UnregisterConfirmKeys,
                Action::Emit(UiEvent::DiscardedForRerecord {
                    utt_id: UtteranceId(1)
                }),
                Action::StartTranslate {
                    utt_id: UtteranceId(2),
                    text: "hi".into(),
                    correction_prefix: false,
                },
                // 离开确认窗：恢复旁听朗读、确认队列深度归零（既有出口）。
                Action::ResumeListenTts,
                Action::Emit(UiEvent::ConfirmQueue {
                    depth: 0,
                    utt_id: None
                }),
            ]
        );
    }

    #[test]
    fn phrase_live_parks_processing_sentence_like_ptt() {
        for ph in [Phase::Recognizing, Phase::Translating, Phase::Synthesizing] {
            let mut s = idle();
            s.phase = ph;
            s.utt = Some(UtteranceId(1));
            s.next_utt = 2;
            let t = run(&s, phrase_live("hi"), &StepCfg::default());
            assert!(t.handled, "{ph:?}");
            assert_eq!(t.state.phase, Phase::Translating, "{ph:?}");
            assert_eq!(t.state.utt, Some(UtteranceId(2)), "{ph:?}");
            assert_eq!(t.state.slots.len(), 1, "{ph:?}");
            assert_eq!(t.state.slots[0].utt, UtteranceId(1), "{ph:?}");
            assert!(t.actions.iter().any(
                |x| matches!(x, Action::StartTranslate { utt_id, .. } if *utt_id == UtteranceId(2))
            ));
        }
    }

    #[test]
    fn phrase_live_ignored_when_subtitle_only_sleeping_or_blank() {
        let sub = StepCfg {
            speak_output: OutputMode::Subtitle,
            ..StepCfg::default()
        };
        assert!(!run(&idle(), phrase_live("hi"), &sub).handled);
        let mut sleeping = idle();
        sleeping.sleeping = true;
        assert!(!run(&sleeping, phrase_live("hi"), &StepCfg::default()).handled);
        assert!(!run(&idle(), phrase_live("   "), &StepCfg::default()).handled);
    }

    #[test]
    fn phrase_live_budget_cap_source_only_emits_subtitle_without_translating() {
        let mut s = idle();
        s.cap_mode = Some(BudgetOnCap::SourceOnly);
        let t = run(&s, phrase_live("hi"), &StepCfg::default());
        assert!(t.handled);
        assert_eq!(t.state.phase, Phase::Idle);
        assert!(!t
            .actions
            .iter()
            .any(|x| matches!(x, Action::StartTranslate { .. })));
        assert!(t.actions.contains(&Action::Emit(UiEvent::SubtitleFinal {
            utt_id: UtteranceId(1)
        })));
    }

    #[test]
    fn phrase_live_uses_correction_prefix_once_after_interruption() {
        let mut s = idle();
        s.correction_pending = true;
        let t = run(&s, phrase_live("hi"), &StepCfg::default());
        assert!(matches!(
            t.actions[0],
            Action::StartTranslate {
                correction_prefix: true,
                ..
            }
        ));
        assert!(!t.state.correction_pending);
    }

    #[test]
    fn phrase_live_cancel_mid_translation_bumps_gen_and_drops_late_result() {
        let cfg = StepCfg::default();
        let t = run(&idle(), phrase_live("hi"), &cfg);
        let u = t.state.utt.unwrap();
        let t = run(&t.state, Event::Cancel, &cfg);
        assert_eq!(t.state.phase, Phase::Idle);
        assert_eq!(t.state.gen, 1);
        let late = run(&t.state, tr_ok_for(u, None), &cfg);
        assert!(!late.handled, "迟到译文不得发声");
    }

    // ───────────── 常用语直发 ─────────────

    #[test]
    fn quick_phrase_send_skips_translation_and_confirm() {
        // confirm=true 也不弹确认：用户自己维护并已校验过的常用语一键直发。
        let cfg = StepCfg {
            undo_window_ms: 0,
            ..StepCfg::default()
        };
        assert!(cfg.confirm);
        let t = run(&idle(), phrase(None), &cfg);
        assert!(t.handled);
        assert_eq!(t.state.phase, Phase::Synthesizing);
        assert_eq!(
            t.actions,
            vec![Action::StartTts {
                utt_id: UtteranceId(1),
                text: "One moment.".into(),
                voice: VoiceKind::Cloned,
            }]
        );
        assert!(!t
            .actions
            .iter()
            .any(|x| matches!(x, Action::StartTranslate { .. })));
    }

    #[test]
    fn quick_phrase_send_then_undo_window_then_playback() {
        let cfg = StepCfg::default(); // undo_window_ms=1200
        let t = run(&idle(), phrase(None), &cfg);
        // 撤回窗口与合成并行：此刻起计时、闸门关（与 TrOk 在 confirm=false 时同一规则）
        assert_eq!(
            t.actions[1..],
            [Action::CloseGate, Action::StartUndoTimer { ms: 1200 }]
        );
        let u = t.state.utt.unwrap();
        // 合成先完成：闸门保持关，等窗口到期
        let t1 = run(&t.state, Event::TtsChunkReady { utt_id: u }, &cfg);
        assert_eq!(t1.state.phase, Phase::Holding);
        let t1 = run(&t1.state, Event::UndoExpired, &cfg);
        assert_eq!(t1.state.phase, Phase::Outputting);
        assert!(t1.actions.contains(&Action::OpenGate));
        let t1 = run(&t1.state, Event::PlaybackEnd { utt_id: u }, &cfg);
        assert_eq!(t1.state.phase, Phase::Idle);
        // 窗口先到期：合成完成时直接开闸
        let t2 = run(&t.state, Event::UndoExpired, &cfg);
        assert_eq!(t2.state.phase, Phase::Synthesizing);
        let t2 = run(&t2.state, Event::TtsChunkReady { utt_id: u }, &cfg);
        assert_eq!(t2.state.phase, Phase::Outputting);
        // 窗口内按 PTT/Esc 撤回：丢弃，不发声
        let t3 = run(&t.state, Event::Cancel, &cfg);
        assert_eq!(t3.state.phase, Phase::Idle);
        assert!(!t3.state.undo_pending);
    }

    #[test]
    fn quick_phrase_send_number_risk_forces_confirm_unless_guard_off() {
        let cfg = StepCfg::default();
        let t = run(&idle(), phrase(Some(RiskReason::Number)), &cfg);
        assert_eq!(t.state.phase, Phase::AwaitConfirm);
        assert_eq!(
            t.actions[..2],
            [
                Action::EmitConfirmRequest {
                    utt_id: UtteranceId(1),
                    forced: Some(RiskReason::Number),
                },
                Action::RegisterConfirmKeys
            ]
        );
        let off = StepCfg {
            auto_send_guard: false,
            ..cfg
        };
        let t = run(&idle(), phrase(Some(RiskReason::Number)), &off);
        assert_eq!(t.state.phase, Phase::Synthesizing);
    }

    #[test]
    fn quick_phrase_send_busy_in_capture_output_phases_and_parks_processing() {
        for ph in [
            Phase::Capturing,
            Phase::Locked,
            Phase::Holding,
            Phase::Outputting,
            Phase::AwaitConfirm,
        ] {
            let mut s = idle();
            s.phase = ph;
            s.utt = Some(UtteranceId(1));
            s.next_utt = 2;
            let t = run(&s, phrase(None), &StepCfg::default());
            assert!(
                t.handled && t.state.phase == ph && t.state.next_utt == 2,
                "{ph:?}"
            );
            assert!(matches!(
                t.actions.as_slice(),
                [Action::Emit(UiEvent::HotkeyBusy { .. })]
            ));
        }
        for ph in [Phase::Recognizing, Phase::Translating, Phase::Synthesizing] {
            let mut s = idle();
            s.phase = ph;
            s.utt = Some(UtteranceId(1));
            s.next_utt = 2;
            let t = run(&s, phrase(None), &StepCfg::default());
            assert!(t.handled, "{ph:?}");
            assert_eq!(t.state.phase, Phase::Synthesizing, "{ph:?}");
            assert_eq!(t.state.utt, Some(UtteranceId(2)), "{ph:?}");
            assert_eq!(t.state.slots.len(), 1, "{ph:?}");
        }
        let sub = StepCfg {
            speak_output: OutputMode::Subtitle,
            ..StepCfg::default()
        };
        assert!(!run(&idle(), phrase(None), &sub).handled);
        let blank = Event::QuickPhraseSend {
            text_src: "x".into(),
            text_dst: " ".into(),
            risk: None,
        };
        assert!(!run(&idle(), blank, &StepCfg::default()).handled);
    }

    #[test]
    fn quick_phrase_send_cancel_during_synthesis_drops_late_audio() {
        let cfg = StepCfg::default();
        let t = run(&idle(), phrase(None), &cfg);
        let u = t.state.utt.unwrap();
        let t = run(&t.state, Event::Cancel, &cfg);
        assert_eq!(t.state.phase, Phase::Idle);
        assert!(!run(&t.state, Event::TtsChunkReady { utt_id: u }, &cfg).handled);
    }

    #[test]
    fn quick_phrase_send_does_not_touch_listen_chain() {
        let s = ChainState::new(Chain::Listen);
        assert!(!run(&s, phrase(None), &StepCfg::default()).handled);
        assert!(!run(&s, phrase_live("x"), &StepCfg::default()).handled);
    }

    // ───────────── 重播上一句（ReplayLast 已在 T-0010 实现，这里补行为回归） ─────────────

    #[test]
    fn replay_after_quick_phrase_cycle_reopens_gate_and_marks_replayed() {
        let cfg = cfg_direct();
        let t = run(&idle(), phrase(None), &cfg);
        let u = t.state.utt.unwrap();
        let t = run(&t.state, Event::TtsChunkReady { utt_id: u }, &cfg);
        let t = run(&t.state, Event::PlaybackEnd { utt_id: u }, &cfg);
        assert_eq!(t.state.phase, Phase::Idle);
        let r = run(&t.state, Event::ReplayLast, &cfg);
        assert!(r.handled);
        assert_eq!(r.state.phase, Phase::Outputting);
        let ru = r.state.utt.unwrap();
        assert_ne!(ru, u, "重播使用新句号，旧播放的迟到事件不会误结束它");
        assert_eq!(
            r.actions,
            vec![
                Action::ReplayLast,
                Action::Emit(UiEvent::Replayed { utt_id: ru }),
                Action::OpenGate,
            ]
        );
        // 旧句的迟到 PlaybackEnd 被丢弃；新句的结束回 Idle
        assert!(!run(&r.state, Event::PlaybackEnd { utt_id: u }, &cfg).handled);
        let done = run(&r.state, Event::PlaybackEnd { utt_id: ru }, &cfg);
        assert_eq!(done.state.phase, Phase::Idle);
    }

    #[test]
    fn replay_only_in_idle_with_voice_output() {
        for ph in Phase::ALL {
            if ph == Phase::Idle {
                continue;
            }
            let mut s = idle();
            s.phase = ph;
            s.utt = Some(UtteranceId(1));
            s.next_utt = 2;
            assert!(
                !run(&s, Event::ReplayLast, &StepCfg::default()).handled,
                "{ph:?}"
            );
        }
        let sub = StepCfg {
            speak_output: OutputMode::Subtitle,
            ..StepCfg::default()
        };
        assert!(!run(&idle(), Event::ReplayLast, &sub).handled);
    }

    #[test]
    fn replay_is_cut_by_cancel_and_panic_stop_which_clear_the_cache_in_app() {
        let cfg = cfg_direct();
        for ev in [Event::Cancel, Event::PanicStop, Event::StopPlayback] {
            let r = run(&idle(), Event::ReplayLast, &cfg);
            let t = run(&r.state, ev.clone(), &cfg);
            assert!(t.handled, "{ev:?}");
            assert_eq!(t.state.phase, Phase::Idle, "{ev:?}");
            assert!(t.actions.contains(&Action::StopPlayback), "{ev:?}");
            if !matches!(ev, Event::StopPlayback) {
                // Cancel/PanicStop 代际 +1：app 层据此清空 last_played（见 docs/pitfalls.md）。
                assert_eq!(t.state.gen, r.state.gen + 1, "{ev:?}");
            }
        }
    }

    #[test]
    fn replay_press_during_replay_is_ignored_like_sending() {
        let cfg = cfg_direct();
        let r = run(&idle(), Event::ReplayLast, &cfg);
        let t = run(&r.state, Event::PressStart, &cfg);
        assert_eq!(t.state.phase, Phase::Outputting, "发送/重播中按说话忽略");
        assert!(t.actions.contains(&Action::Emit(UiEvent::HotkeyBusy {
            reason: BusyReason::Processing
        })));
        assert!(!t.actions.contains(&Action::StopPlayback));
    }

    #[test]
    fn phrase_live_refused_while_output_locked_then_ptt_unlocks() {
        let cfg = StepCfg::default();
        let locked = run(&idle(), Event::PanicStop, &cfg).state;
        assert!(locked.output_locked);
        for ev in [
            phrase_live("你好"),
            phrase(None),
            phrase(Some(RiskReason::Number)),
        ] {
            let t = run(&locked, ev.clone(), &cfg);
            assert!(t.handled, "{ev:?}");
            assert_eq!(t.state.phase, Phase::Idle, "{ev:?}");
            assert!(t.state.output_locked, "{ev:?}");
            assert_eq!(
                t.actions,
                vec![Action::Emit(UiEvent::OutputLocked)],
                "{ev:?}"
            );
        }
        // PTT 再按解除锁定；之后常用语恢复可用。
        let unlocked = run(&locked, Event::PressStart, &cfg).state;
        assert!(!unlocked.output_locked);
        let back = run(&unlocked, Event::Cancel, &cfg).state;
        assert_eq!(back.phase, Phase::Idle);
        let t = run(&back, phrase_live("你好"), &cfg);
        assert_eq!(t.state.phase, Phase::Translating);
        let t = run(&back, phrase(None), &cfg);
        assert!(t
            .actions
            .iter()
            .any(|x| matches!(x, Action::StartTts { .. })));
    }

    #[test]
    fn replay_session_end_in_idle_is_handled_so_app_can_wipe_cache() {
        let t = run(&idle(), Event::SessionEnd, &StepCfg::default());
        assert!(t.handled);
    }
}
