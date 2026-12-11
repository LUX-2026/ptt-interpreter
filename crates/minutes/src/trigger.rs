//! 触发策略（ADR-0009 §3；功能设计 §15）。纯函数，时间由调用方传入。

use crate::config::{
    MinutesConfig, RETRY_BASE_MS, RETRY_CAP_MS, RETRY_MAX, THROTTLED_INTERVAL_MIN,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerReason {
    /// 到点且新增字数够。
    Periodic,
    /// 静音超过阈值且新增字数够，提前触发。
    EarlySilence,
    /// 用户手动刷新（不看字数/间隔，仍受开关/忙碌限制由调用方处理）。
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitReason {
    Disabled,
    /// 用户正在发言，或翻译积压中（纪要优先级低于翻译）。
    Busy,
    /// 失败退避中。
    Backoff,
    /// 退避次数用尽，需手动刷新。
    GaveUp,
    NotEnoughText,
    NotDue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerDecision {
    Run(TriggerReason),
    Wait(WaitReason),
}

/// 调用方每次 tick 提供的环境。
#[derive(Debug, Clone, Copy, Default)]
pub struct TickCtx {
    /// 距最近一句语音结束的静音毫秒数。
    pub silence_ms: u64,
    pub user_speaking: bool,
    /// 翻译链路积压（BacklogLevel>0）时为真，暂停纪要。
    pub translation_backlog: bool,
}

pub(crate) struct TriggerState {
    pub now_ms: u64,
    pub last_run_ms: u64,
    pub new_chars: usize,
    pub tokens_used: u64,
    pub fail_streak: u32,
    pub next_retry_ms: u64,
}

/// 超过会话 token 上限后降频到 15 分钟（且不再提前触发）。
pub(crate) fn throttled(cfg: &MinutesConfig, tokens_used: u64) -> bool {
    tokens_used >= cfg.session_token_cap
}

pub(crate) fn effective_interval_ms(cfg: &MinutesConfig, tokens_used: u64) -> u64 {
    let min = if throttled(cfg, tokens_used) {
        u64::from(THROTTLED_INTERVAL_MIN).max(u64::from(cfg.interval_min))
    } else {
        u64::from(cfg.interval_min)
    };
    min * 60_000
}

/// 第 `streak` 次连续失败后的等待（30s 起翻倍，15 分钟封顶）。
pub fn backoff_ms(streak: u32) -> u64 {
    let shift = streak.saturating_sub(1).min(20);
    RETRY_BASE_MS
        .saturating_mul(1u64 << shift)
        .min(RETRY_CAP_MS)
}

pub(crate) fn decide(cfg: &MinutesConfig, s: &TriggerState, ctx: &TickCtx) -> TriggerDecision {
    use TriggerDecision::Wait;
    if !cfg.enabled {
        return Wait(WaitReason::Disabled);
    }
    if ctx.user_speaking || ctx.translation_backlog {
        return Wait(WaitReason::Busy);
    }
    if s.fail_streak >= RETRY_MAX {
        return Wait(WaitReason::GaveUp);
    }
    if s.fail_streak > 0 && s.now_ms < s.next_retry_ms {
        return Wait(WaitReason::Backoff);
    }
    let due = s.now_ms.saturating_sub(s.last_run_ms) >= effective_interval_ms(cfg, s.tokens_used);
    if due && s.new_chars >= cfg.min_new_chars {
        return TriggerDecision::Run(TriggerReason::Periodic);
    }
    if !throttled(cfg, s.tokens_used)
        && ctx.silence_ms > cfg.early_silence_s * 1000
        && s.new_chars >= cfg.early_min_chars
    {
        return TriggerDecision::Run(TriggerReason::EarlySilence);
    }
    if due {
        Wait(WaitReason::NotEnoughText)
    } else {
        Wait(WaitReason::NotDue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(now: u64, chars: usize) -> TriggerState {
        TriggerState {
            now_ms: now,
            last_run_ms: 0,
            new_chars: chars,
            tokens_used: 0,
            fail_streak: 0,
            next_retry_ms: 0,
        }
    }
    fn cfg() -> MinutesConfig {
        MinutesConfig {
            enabled: true,
            ..Default::default()
        }
    }
    const MIN: u64 = 60_000;

    #[test]
    fn periodic_needs_interval_and_300_chars() {
        let c = cfg();
        let d = |s: &TriggerState| decide(&c, s, &TickCtx::default());
        assert_eq!(
            d(&st(4 * MIN, 999)),
            TriggerDecision::Wait(WaitReason::NotDue)
        );
        assert_eq!(
            d(&st(5 * MIN, 299)),
            TriggerDecision::Wait(WaitReason::NotEnoughText)
        );
        assert_eq!(
            d(&st(5 * MIN, 300)),
            TriggerDecision::Run(TriggerReason::Periodic)
        );
    }

    #[test]
    fn early_on_silence_over_20s_and_150_chars() {
        let c = cfg();
        let at = |sil, chars| {
            decide(
                &c,
                &st(MIN, chars),
                &TickCtx {
                    silence_ms: sil,
                    ..Default::default()
                },
            )
        };
        assert_eq!(
            at(20_000, 400),
            TriggerDecision::Wait(WaitReason::NotDue),
            ">20s 才算"
        );
        assert_eq!(at(20_001, 149), TriggerDecision::Wait(WaitReason::NotDue));
        assert_eq!(
            at(20_001, 150),
            TriggerDecision::Run(TriggerReason::EarlySilence)
        );
    }

    #[test]
    fn disabled_busy_backoff_gaveup() {
        let mut c = cfg();
        let ok = TickCtx::default();
        let s = st(10 * MIN, 1000);
        c.enabled = false;
        assert_eq!(
            decide(&c, &s, &ok),
            TriggerDecision::Wait(WaitReason::Disabled)
        );
        let c = cfg();
        let busy = TickCtx {
            user_speaking: true,
            ..Default::default()
        };
        assert_eq!(
            decide(&c, &s, &busy),
            TriggerDecision::Wait(WaitReason::Busy)
        );
        let backlog = TickCtx {
            translation_backlog: true,
            ..Default::default()
        };
        assert_eq!(
            decide(&c, &s, &backlog),
            TriggerDecision::Wait(WaitReason::Busy)
        );
        let mut s2 = st(10 * MIN, 1000);
        s2.fail_streak = 1;
        s2.next_retry_ms = 10 * MIN + 1;
        assert_eq!(
            decide(&c, &s2, &ok),
            TriggerDecision::Wait(WaitReason::Backoff)
        );
        s2.next_retry_ms = 10 * MIN;
        assert_eq!(
            decide(&c, &s2, &ok),
            TriggerDecision::Run(TriggerReason::Periodic)
        );
        s2.fail_streak = RETRY_MAX;
        assert_eq!(
            decide(&c, &s2, &ok),
            TriggerDecision::Wait(WaitReason::GaveUp)
        );
    }

    #[test]
    fn token_cap_throttles_to_15_min_and_no_early() {
        let c = cfg();
        let mut s = st(10 * MIN, 1000);
        s.tokens_used = c.session_token_cap;
        let quiet = TickCtx {
            silence_ms: 60_000,
            ..Default::default()
        };
        assert_eq!(
            decide(&c, &s, &quiet),
            TriggerDecision::Wait(WaitReason::NotDue)
        );
        s.now_ms = 15 * MIN;
        assert_eq!(
            decide(&c, &s, &quiet),
            TriggerDecision::Run(TriggerReason::Periodic)
        );
    }

    #[test]
    fn backoff_sequence() {
        assert_eq!(backoff_ms(1), 30_000);
        assert_eq!(backoff_ms(2), 60_000);
        assert_eq!(backoff_ms(6), 15 * MIN);
        assert_eq!(backoff_ms(8), 15 * MIN);
        assert_eq!(backoff_ms(1000), 15 * MIN);
    }
}
