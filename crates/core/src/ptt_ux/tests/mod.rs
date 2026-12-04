//! T-0032 验收：`cargo test -p ptt-core ptt_ux`。
//! 覆盖：撤回窗口并行、确认热键注册/注销、一键全停与输出锁定、数字/串音强制确认、预告语、静噪与前导、
//! BlackHole 被读判断，以及 ux-principles §6 误操作保护清单逐项用例（见 `ptt_ux_protect_*`）。

use super::crosstalk::{similarity, PeerTextWindow, SIMILARITY_THRESHOLD, WINDOW_MS};
use super::disclosure::{
    disclosure_text, DisclosureAction, DisclosureAnswer, DisclosureState, ASK_REPEAT_EVERY,
    TEMPLATES,
};
use super::guards::{
    check_spoken_lang, validate_live_auto, ContextClearGuard, LangHintGate, LiveAutoBlocked,
    CONTEXT_UNDO_MS, LANG_AUTO_SWITCH, LANG_HINT_COOLDOWN_MS,
};
use super::panic::{
    fade_meets_deadline, zero_latency_ms, OutputGuard, PANIC_FADE_MS, PANIC_ZERO_DEADLINE_MS,
};
use super::squelch::{
    dbfs_to_amp, idle_block, prepare_utterance, NoiseSource, COMFORT_DBFS, FADE_IN_MS,
};
use super::vmic_watch::{VmicHint, VmicProbe, VmicWatcher, NOT_READ_GRACE_MS};
use crate::error::ErrorCode;
use crate::flags::Disclosure;
use crate::state::{
    step, Action, BusyReason, ChainState, Event, Phase, RiskReason, StepCfg, Transition, Trigger,
    UiEvent,
};
use crate::types::{Chain, Lang, UtteranceId, VoiceKind};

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

fn auto_cfg() -> StepCfg {
    StepCfg {
        confirm: false,
        ..StepCfg::default()
    }
}

fn tr_ok(risk: Option<RiskReason>) -> Event {
    Event::TrOk {
        utt_id: U,
        text: "hello".into(),
        risk,
    }
}

fn run(s: &ChainState, ev: Event, cfg: &StepCfg) -> Transition {
    step(s, ev, cfg)
}

/// 自动发送模式下译完一句：返回 TrOk 之后的状态。
fn after_tr_ok_auto() -> Transition {
    run(&spk(Phase::Translating), tr_ok(None), &auto_cfg())
}

mod confirm_panic;
mod crosstalk_disclosure;
mod squelch_vmic_misc;
