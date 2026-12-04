use super::*;
use crate::backlog::BacklogLevel::{L2, L3, L4, L5};

const U: UtteranceId = UtteranceId(1);

fn spk(phase: Phase) -> ChainState {
    let mut s = ChainState::new(Chain::Speak);
    s.phase = phase;
    if phase != Phase::Idle {
        s.utt = Some(U);
        s.next_utt = 2;
    }
    s
}

fn lst(phase: Phase, inflight: u32) -> ChainState {
    let mut s = ChainState::new(Chain::Listen);
    s.phase = phase;
    s.inflight = inflight;
    s.inflight_ids = (1..=u64::from(inflight)).map(UtteranceId).collect();
    s
}

fn lang() -> Lang {
    Lang::new("en")
}
fn asr_ok(t: &str) -> Event {
    Event::AsrOk {
        utt_id: U,
        text: t.into(),
        lang: lang(),
    }
}
fn tr_ok() -> Event {
    Event::TrOk {
        utt_id: U,
        text: "hola".into(),
        risk: None,
    }
}
fn tr_err(code: ErrorCode, retry: bool) -> Event {
    Event::TrErr {
        utt_id: U,
        err: AppError::new(code),
        will_retry: retry,
    }
}
fn banner(c: ErrorCode) -> Action {
    Action::ShowBanner(c)
}
fn busy_ev(r: BusyReason) -> Action {
    Action::Emit(UiEvent::HotkeyBusy { reason: r })
}
fn tts(t: &str) -> Action {
    Action::StartTts {
        utt_id: U,
        text: t.into(),
        voice: VoiceKind::Cloned,
    }
}
fn cfg_with(f: impl FnOnce(&mut StepCfg)) -> StepCfg {
    let mut c = StepCfg::default();
    f(&mut c);
    c
}
fn d() -> StepCfg {
    StepCfg::default()
}
fn no_confirm() -> StepCfg {
    cfg_with(|c| c.confirm = false)
}

struct Row {
    name: &'static str,
    from: ChainState,
    ev: Event,
    cfg: StepCfg,
    /// None = 非法/过期：handled=false、状态不变、无动作
    to: Option<Phase>,
    has: Vec<Action>,
}

fn row(
    name: &'static str,
    from: ChainState,
    ev: Event,
    cfg: &StepCfg,
    to: Option<Phase>,
    has: Vec<Action>,
) -> Row {
    Row {
        name,
        from,
        ev,
        cfg: cfg.clone(),
        to,
        has,
    }
}

fn run(rows: Vec<Row>) {
    for r in rows {
        let t = step(&r.from, r.ev.clone(), &r.cfg);
        match r.to {
            None => {
                assert!(!t.handled, "[{}] should be unhandled", r.name);
                assert_eq!(
                    t.state, r.from,
                    "[{}] unhandled must not change state",
                    r.name
                );
                assert!(t.actions.is_empty(), "[{}] unhandled must not emit", r.name);
            }
            Some(p) => {
                assert!(t.handled, "[{}] should be handled", r.name);
                assert_eq!(t.state.phase, p, "[{}] next phase", r.name);
                for h in &r.has {
                    assert!(
                        t.actions.contains(h),
                        "[{}] missing {:?} in {:?}",
                        r.name,
                        h,
                        t.actions
                    );
                }
            }
        }
    }
}

fn drive(s: &ChainState, evs: Vec<Event>, cfg: &StepCfg) -> (ChainState, Vec<Action>) {
    let mut st = s.clone();
    let mut all = vec![];
    for e in evs {
        let t = step(&st, e.clone(), cfg);
        assert!(t.handled, "event {e:?} unhandled in {:?}", st.phase);
        st = t.state;
        all.extend(t.actions);
    }
    (st, all)
}

fn live_cfg() -> StepCfg {
    cfg_with(|c| {
        c.trigger = Trigger::Live;
        c.confirm = false;
    })
}

fn vad(id: u64) -> Event {
    Event::VadSentenceEnd {
        utt_id: UtteranceId(id),
        pcm_ref: PcmRef(0),
    }
}

mod gate;
mod invariants_live;
mod listen;
mod live_failures;
mod mute;
mod scenarios;
mod shared_budget;
mod speak;
