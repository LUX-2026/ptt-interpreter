//! 会话心跳与崩溃恢复判定（spec/state-machine.md「崩溃恢复」、db.sql sessions）。
//!
//! core 不依赖 store：调用方（`ptt-store::recovery`）把库里的会话读成 [`SessionSnapshot`]，
//! 本模块只做“给定快照 → 恢复动作”的纯判定。

/// 心跳写入间隔（spec：每 10s）。
pub const HEARTBEAT_INTERVAL_MS: i64 = 10_000;
/// 心跳超时（spec：超 60s 未更新判为中断）。
pub const HEARTBEAT_TIMEOUT_MS: i64 = 60_000;

/// 与 `sessions.status` 对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStatus {
    Running,
    Ended,
    Interrupted,
}

/// 心跳节拍器：运行中每 [`HEARTBEAT_INTERVAL_MS`] 写一次；每句定稿写库时也顺带写一次（`mark`）。
#[derive(Debug, Clone, Copy, Default)]
pub struct HeartbeatTicker {
    last: Option<i64>,
}

impl HeartbeatTicker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 该不该写心跳。时钟回拨（now < last）视为到期，避免心跳长期不更新。
    pub fn due(&self, now_ms: i64) -> bool {
        match self.last {
            None => true,
            Some(l) => now_ms < l || now_ms - l >= HEARTBEAT_INTERVAL_MS,
        }
    }

    /// 记录一次已写入的心跳。
    pub fn mark(&mut self, now_ms: i64) {
        self.last = Some(now_ms);
    }
}

/// 库内会话在恢复判定时需要的最小事实（不含任何文本）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub id: i64,
    pub status: SessionStatus,
    pub started_at: i64,
    pub heartbeat_at: Option<i64>,
    pub no_save: bool,
    /// 已落库的句子数（含取消的，不含已清除正文）。
    pub utterances: usize,
    /// 识别未完成（asr_status=pending）的句子数：音频仍在落盘，可补识别。
    pub pending_asr: usize,
    /// 译文未完成（tr_status=pending）的句子数。
    pub pending_tr: usize,
    /// 最大 utterance id（无句子为 0）。
    pub last_utt_id: i64,
    /// 纪要游标（无纪要行为 0）。
    pub minutes_cursor: i64,
    /// 是否存在 minutes_draft（未定稿的纪要增量）。
    pub has_minutes_draft: bool,
}

/// 启动恢复上下文。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartupCtx {
    pub now_ms: i64,
    pub timeout_ms: i64,
    /// 是否已拿到 single-instance 锁。拿到锁说明没有别的进程在写库：
    /// 此时任何 running 会话必是上次崩溃遗留，不必再等 60s 超时（见 [`StartupCtx::effective_timeout_ms`]）。
    pub instance_lock_held: bool,
    /// 配置 `privacy.save_history`；false 时所有会话都按“不保存”处理。
    pub save_history: bool,
}

impl StartupCtx {
    pub fn new(now_ms: i64, instance_lock_held: bool, save_history: bool) -> Self {
        Self {
            now_ms,
            timeout_ms: HEARTBEAT_TIMEOUT_MS,
            instance_lock_held,
            save_history,
        }
    }

    /// 传给 `Store::mark_interrupted` 的超时：持锁时为 `None`（所有 running 一律算中断，含时钟回拨出现的
    /// 负年龄，且不做任何可能溢出的减法），否则 `Some(60s)`。
    pub fn effective_timeout_ms(&self) -> Option<i64> {
        if self.instance_lock_held {
            None
        } else {
            Some(self.timeout_ms)
        }
    }

    /// 该会话此刻是否应判为中断（仅对 running 有意义）。超时为严格大于（与 store 一致）。
    pub fn is_stale(&self, s: &SessionSnapshot) -> bool {
        if s.status != SessionStatus::Running {
            return false;
        }
        if self.instance_lock_held {
            return true;
        }
        let last = s.heartbeat_at.unwrap_or(s.started_at);
        self.now_ms.saturating_sub(last) > self.timeout_ms
    }
}

/// 未保存纪要的恢复方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinutesRecovery {
    /// 无需处理：游标已到最新且无草稿。
    Nothing,
    /// 有未定稿草稿：先尝试应用；解析失败则退回 `CatchUp`（游标不推进）。
    ReplayDraft { then_catch_up: bool },
    /// 游标之后有新句：从游标起增量补跑纪要。
    CatchUp { from_cursor: i64 },
}

/// 纪要恢复判定。草稿与游标落后可同时存在：先重放草稿，再补跑。
pub fn minutes_recovery(s: &SessionSnapshot) -> MinutesRecovery {
    let behind = s.last_utt_id > s.minutes_cursor;
    match (s.has_minutes_draft, behind) {
        (false, false) => MinutesRecovery::Nothing,
        (false, true) => MinutesRecovery::CatchUp {
            from_cursor: s.minutes_cursor,
        },
        (true, b) => MinutesRecovery::ReplayDraft { then_catch_up: b },
    }
}

/// 启动时对一个会话的处置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    /// 不需要处理（已结束，或仍在运行且心跳新鲜——多开被 single-instance 拦住，正常不会出现）。
    Ignore,
    /// “本场不保存”或策略不保存：直接清正文与音频，不提示用户。
    PurgeNoSave,
    /// 没有任何可恢复内容：静默标记结束/丢弃。
    DiscardEmpty,
    /// 弹“恢复上次会议”（`session_resume`）。
    OfferResume(ResumeOffer),
}

/// 恢复卡片需要的计数与建议（不含文本）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeOffer {
    pub session_id: i64,
    pub utterances: usize,
    pub pending_asr: usize,
    pub pending_tr: usize,
    pub minutes: MinutesRecovery,
}

/// 单个会话的恢复计划。`mark_interrupted` 为真时，应先把该会话置 interrupted。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPlan {
    pub session_id: i64,
    pub mark_interrupted: bool,
    pub action: RecoveryAction,
}

/// 纯判定：快照 + 上下文 → 恢复计划。
pub fn plan_recovery(s: &SessionSnapshot, ctx: &StartupCtx) -> RecoveryPlan {
    let stale = ctx.is_stale(s);
    let effective = if stale {
        SessionStatus::Interrupted
    } else {
        s.status
    };
    let mk = |action| RecoveryPlan {
        session_id: s.id,
        mark_interrupted: stale,
        action,
    };
    match effective {
        SessionStatus::Ended => mk(RecoveryAction::Ignore),
        SessionStatus::Running => mk(RecoveryAction::Ignore),
        SessionStatus::Interrupted => {
            if s.no_save || !ctx.save_history {
                return mk(RecoveryAction::PurgeNoSave);
            }
            let minutes = minutes_recovery(s);
            if s.utterances == 0 && minutes == MinutesRecovery::Nothing {
                return mk(RecoveryAction::DiscardEmpty);
            }
            mk(RecoveryAction::OfferResume(ResumeOffer {
                session_id: s.id,
                utterances: s.utterances,
                pending_asr: s.pending_asr,
                pending_tr: s.pending_tr,
                minutes,
            }))
        }
    }
}

/// 批量：忽略 `Ignore`，并保持输入顺序。
pub fn plan_all(snaps: &[SessionSnapshot], ctx: &StartupCtx) -> Vec<RecoveryPlan> {
    snaps
        .iter()
        .map(|s| plan_recovery(s, ctx))
        .filter(|p| p.action != RecoveryAction::Ignore || p.mark_interrupted)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(id: i64) -> SessionSnapshot {
        SessionSnapshot {
            id,
            status: SessionStatus::Running,
            started_at: 0,
            heartbeat_at: Some(1_000),
            no_save: false,
            utterances: 3,
            pending_asr: 0,
            pending_tr: 0,
            last_utt_id: 30,
            minutes_cursor: 30,
            has_minutes_draft: false,
        }
    }

    #[test]
    fn ticker_interval_and_clock_rollback() {
        let mut t = HeartbeatTicker::new();
        assert!(t.due(0));
        t.mark(100_000);
        assert!(!t.due(100_000 + HEARTBEAT_INTERVAL_MS - 1));
        assert!(t.due(100_000 + HEARTBEAT_INTERVAL_MS));
        assert!(t.due(99_000)); // 回拨
    }

    #[test]
    fn stale_boundary_is_strictly_greater_than_timeout() {
        let s = snap(1);
        let ctx = |now| StartupCtx::new(now, false, true);
        assert!(!ctx(1_000 + HEARTBEAT_TIMEOUT_MS).is_stale(&s));
        assert!(ctx(1_000 + HEARTBEAT_TIMEOUT_MS + 1).is_stale(&s));
        // 无心跳记录时以 started_at 为准
        let mut n = snap(2);
        n.heartbeat_at = None;
        assert!(ctx(HEARTBEAT_TIMEOUT_MS + 1).is_stale(&n));
    }

    #[test]
    fn lock_held_makes_any_running_session_stale_immediately() {
        let ctx = StartupCtx::new(1_001, true, true);
        assert!(ctx.is_stale(&snap(1)));
        assert_eq!(ctx.effective_timeout_ms(), None);
        assert_eq!(
            StartupCtx::new(1, false, true).effective_timeout_ms(),
            Some(HEARTBEAT_TIMEOUT_MS)
        );
    }

    #[test]
    fn fresh_running_without_lock_is_left_alone() {
        let p = plan_recovery(&snap(1), &StartupCtx::new(5_000, false, true));
        assert!(!p.mark_interrupted);
        assert_eq!(p.action, RecoveryAction::Ignore);
    }

    #[test]
    fn crashed_session_offers_resume_with_counts() {
        let mut s = snap(7);
        s.pending_asr = 2;
        s.pending_tr = 1;
        let p = plan_recovery(&s, &StartupCtx::new(10_000, true, true));
        assert!(p.mark_interrupted);
        assert_eq!(
            p.action,
            RecoveryAction::OfferResume(ResumeOffer {
                session_id: 7,
                utterances: 3,
                pending_asr: 2,
                pending_tr: 1,
                minutes: MinutesRecovery::Nothing,
            })
        );
    }

    #[test]
    fn already_interrupted_is_not_marked_again_but_still_offered() {
        let mut s = snap(1);
        s.status = SessionStatus::Interrupted;
        let p = plan_recovery(&s, &StartupCtx::new(1, true, true));
        assert!(!p.mark_interrupted);
        assert!(matches!(p.action, RecoveryAction::OfferResume(_)));
    }

    #[test]
    fn ended_sessions_are_ignored() {
        let mut s = snap(1);
        s.status = SessionStatus::Ended;
        let p = plan_recovery(&s, &StartupCtx::new(u32::MAX as i64, true, true));
        assert_eq!(p.action, RecoveryAction::Ignore);
        assert!(!p.mark_interrupted);
    }

    #[test]
    fn no_save_or_policy_purges_instead_of_offering() {
        let mut s = snap(1);
        s.no_save = true;
        let p = plan_recovery(&s, &StartupCtx::new(10_000, true, true));
        assert_eq!(p.action, RecoveryAction::PurgeNoSave);
        let p = plan_recovery(&snap(2), &StartupCtx::new(10_000, true, false));
        assert_eq!(p.action, RecoveryAction::PurgeNoSave);
    }

    #[test]
    fn empty_session_is_discarded_silently() {
        let mut s = snap(1);
        s.utterances = 0;
        s.last_utt_id = 0;
        s.minutes_cursor = 0;
        let p = plan_recovery(&s, &StartupCtx::new(10_000, true, true));
        assert_eq!(p.action, RecoveryAction::DiscardEmpty);
    }

    #[test]
    fn minutes_recovery_matrix() {
        let mut s = snap(1);
        assert_eq!(minutes_recovery(&s), MinutesRecovery::Nothing);
        s.last_utt_id = 40;
        assert_eq!(
            minutes_recovery(&s),
            MinutesRecovery::CatchUp { from_cursor: 30 }
        );
        s.has_minutes_draft = true;
        assert_eq!(
            minutes_recovery(&s),
            MinutesRecovery::ReplayDraft {
                then_catch_up: true
            }
        );
        s.last_utt_id = 30;
        assert_eq!(
            minutes_recovery(&s),
            MinutesRecovery::ReplayDraft {
                then_catch_up: false
            }
        );
    }

    #[test]
    fn plan_all_skips_ignorable_but_keeps_marks() {
        let mut ended = snap(1);
        ended.status = SessionStatus::Ended;
        let crashed = snap(2);
        let plans = plan_all(&[ended, crashed], &StartupCtx::new(10_000, true, true));
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].session_id, 2);
    }
}
