//! 票 16：发言送出的前置门（WC-17 / WC-18，说话条 §8.4）。
//!
//! 覆盖：一直说路在开始采集前判定；单次路在真正送出时判定；自动发送前判定；
//! 以及 WC-18 的「麦克风被拒时常用语仍可用」——这条用例就是破坏性自检的目标：
//! 谁把麦克风门改成全局拦，它必红。

use super::*;

fn cfg_live() -> StepCfg {
    StepCfg {
        trigger: Trigger::Live,
        ..StepCfg::default()
    }
}

fn vmic_missing() -> ChainState {
    let mut s = ChainState::new(Chain::Speak);
    s.virtual_mic_ready = false;
    s
}

#[test]
fn live_start_without_virtual_mic_shows_setup_and_does_not_capture() {
    let t = step(&vmic_missing(), Event::LiveStart, &cfg_live());
    assert!(t.handled);
    assert_eq!(t.state.phase, Phase::Idle, "被拦时不得进入采集");
    assert!(!t.state.live_active, "一直说不得算已开");
    assert!(
        t.actions.contains(&Action::Emit(UiEvent::VirtualMicSetup)),
        "应出安装卡事实；实际动作：{:?}",
        t.actions
    );
    assert!(!t.actions.contains(&Action::StartCapture), "不得开始采集");
    assert!(
        !t.actions.contains(&Action::Emit(UiEvent::MicLive)),
        "不得向界面宣告一直说已开"
    );
}

#[test]
fn live_start_with_virtual_mic_present_starts_capture() {
    let t = step(
        &ChainState::new(Chain::Speak),
        Event::LiveStart,
        &cfg_live(),
    );
    assert!(t.handled);
    assert_eq!(t.state.phase, Phase::Capturing);
    assert!(t.state.live_active);
    assert!(t.actions.contains(&Action::StartCapture));
    assert!(!t.actions.contains(&Action::Emit(UiEvent::VirtualMicSetup)));
}

#[test]
fn confirm_send_without_virtual_mic_keeps_sentence_in_await_confirm() {
    let mut s = vmic_missing();
    s.phase = Phase::AwaitConfirm;
    s.utt = Some(U);
    s.next_utt = 2;
    let ev = Event::ConfirmSend {
        utt_id: U,
        text_src: "你好".into(),
        text_dst: "hello".into(),
    };
    let t = step(&s, ev, &StepCfg::default());
    assert!(t.handled);
    assert_eq!(t.state.phase, Phase::AwaitConfirm, "句子保留在核对态");
    assert_eq!(t.state.utt, Some(U), "句子不丢");
    assert!(t.actions.contains(&Action::Emit(UiEvent::VirtualMicSetup)));
    assert!(
        !t.actions
            .iter()
            .any(|a| matches!(a, Action::StartTts { .. })),
        "不得假装送出"
    );
}

#[test]
fn auto_send_without_virtual_mic_falls_back_to_await_confirm() {
    let mut s = vmic_missing();
    s.phase = Phase::Translating;
    s.utt = Some(U);
    s.next_utt = 2;
    let cfg = StepCfg {
        confirm: false,
        ..StepCfg::default()
    };
    let t = step(
        &s,
        Event::TrOk {
            utt_id: U,
            text: "hello".into(),
            risk: None,
        },
        &cfg,
    );
    assert!(t.handled);
    assert_eq!(
        t.state.phase,
        Phase::AwaitConfirm,
        "自动发送前被拦：句子保留在核对态"
    );
    assert!(t.actions.contains(&Action::Emit(UiEvent::VirtualMicSetup)));
    assert!(
        !t.actions
            .iter()
            .any(|a| matches!(a, Action::StartTts { .. })),
        "不得开始合成/送出"
    );
    assert!(t.actions.contains(&Action::EmitConfirmRequest {
        utt_id: U,
        forced: None,
    }));
}

// WC-18：麦克风被拒时常用语现翻仍可用。破坏性自检把这道门改成全局拦，本用例必红。
#[test]
fn phrase_live_still_works_when_mic_is_denied() {
    let mut s = ChainState::new(Chain::Speak);
    s.perm_ok = false;
    let t = step(
        &s,
        Event::PhraseLive {
            text_src: "你好".into(),
        },
        &StepCfg::default(),
    );
    assert!(t.handled, "常用语现翻必须受理");
    assert_eq!(t.state.phase, Phase::Translating, "常用语现翻进入翻译");
    assert!(
        t.actions.iter().any(|a| matches!(
            a,
            Action::StartTranslate { text, .. } if text == "你好"
        )),
        "常用语应开始翻译；实际动作：{:?}",
        t.actions
    );
    assert!(
        !t.actions.contains(&Action::StartCapture),
        "常用语不需要麦克风，不得开始采集"
    );
    assert!(
        !t.actions.contains(&Action::Emit(UiEvent::VirtualMicSetup)),
        "常用语提交不等于送出，虚拟麦门在真正送出时再判"
    );
}

// WC-18：常用语那条“送出”也不判麦克风——只要有服务与同传箱麦克风就能发出去。
// 破坏性自检把麦克风门改成全局拦，本用例必红。
#[test]
fn phrase_send_still_works_when_mic_is_denied() {
    let mut s = ChainState::new(Chain::Speak);
    s.perm_ok = false;
    let t = step(
        &s,
        Event::QuickPhraseSend {
            text_src: "请稍等".into(),
            text_dst: "One moment.".into(),
            risk: None,
        },
        &StepCfg::default(),
    );
    assert!(t.handled);
    assert_eq!(
        t.state.phase,
        Phase::Synthesizing,
        "麦克风被拒不影响常用语送出"
    );
    assert!(
        t.actions
            .iter()
            .any(|a| matches!(a, Action::StartTts { .. })),
        "应开始合成；实际动作：{:?}",
        t.actions
    );
    assert!(!t.actions.contains(&Action::Emit(UiEvent::VirtualMicSetup)));
}

// 按住说话 / 一直说需要麦克风：被拒时被拦（与常用语形成对照）。
#[test]
fn press_recording_is_blocked_when_mic_is_denied() {
    let mut s = ChainState::new(Chain::Speak);
    s.perm_ok = false;
    let t = step(&s, Event::PressStart, &StepCfg::default());
    assert!(t.handled);
    assert_eq!(t.state.phase, Phase::Idle, "无麦克风权限不开始录音");
    assert!(!t.actions.contains(&Action::StartCapture));
}

#[test]
fn virtual_mic_ready_event_updates_the_fact_without_resending() {
    let mut s = vmic_missing();
    s.phase = Phase::AwaitConfirm;
    s.utt = Some(U);
    s.next_utt = 2;

    let t = step(
        &s,
        Event::VirtualMicReady { ready: true },
        &StepCfg::default(),
    );
    assert!(t.handled);
    assert!(t.state.virtual_mic_ready);
    assert_eq!(
        t.state.phase,
        Phase::AwaitConfirm,
        "装好后不自动补发，仍等用户再点发送"
    );
    assert!(
        !t.actions
            .iter()
            .any(|a| matches!(a, Action::StartTts { .. })),
        "不得自动补发"
    );
}
