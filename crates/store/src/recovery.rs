//! 崩溃恢复：每句定稿即写库 + 会话心跳，启动时识别未完成会话并执行恢复计划（T-0037）。
//!
//! 判定逻辑在 `ptt_core::session::recovery`（纯函数）；本模块负责从 `Store` 读快照、落地计划。
//! 不含任何识别/翻译文本：快照只有计数与 id。

use ptt_core::session::recovery::{
    plan_all, HeartbeatTicker, RecoveryAction, RecoveryPlan, ResumeOffer, SessionSnapshot,
    SessionStatus as CoreStatus, StartupCtx,
};

use crate::model::{NewUtterance, SessionStatus, Stage};
use crate::store::{Store, StoreError, StoreResult};

/// 每句定稿：先写句子，再顺带写心跳（句子写失败则不写心跳，错误原样返回）。
pub fn persist_final(
    store: &mut dyn Store,
    ticker: &mut HeartbeatTicker,
    u: NewUtterance,
    now_ms: i64,
) -> StoreResult<i64> {
    let sid = u.session_id;
    let id = store.add_utterance(u)?;
    store.heartbeat(sid, now_ms)?;
    ticker.mark(now_ms);
    Ok(id)
}

/// 定时心跳：到期才写；返回是否写了。
pub fn tick_heartbeat(
    store: &mut dyn Store,
    ticker: &mut HeartbeatTicker,
    session_id: i64,
    now_ms: i64,
) -> StoreResult<bool> {
    if !ticker.due(now_ms) {
        return Ok(false);
    }
    store.heartbeat(session_id, now_ms)?;
    ticker.mark(now_ms);
    Ok(true)
}

fn map_status(s: SessionStatus) -> CoreStatus {
    match s {
        SessionStatus::Running => CoreStatus::Running,
        SessionStatus::Ended => CoreStatus::Ended,
        SessionStatus::Interrupted => CoreStatus::Interrupted,
    }
}

/// 把库里的会话读成恢复判定用的快照。
///
/// 启动时对每个 running 会话各读一遍全部句子（P3-v2-10-3，已确认无需改）：只在启动恢复里跑一次，
/// running 会话通常只有崩溃遗留的 0–1 个，且之后不再重复，不值得为它加专用聚合查询。
pub fn snapshot(store: &dyn Store, session_id: i64) -> StoreResult<SessionSnapshot> {
    let s = store.get_session(session_id)?;
    let utts = store.list_utterances(session_id);
    Ok(SessionSnapshot {
        id: s.id,
        status: map_status(s.status),
        started_at: s.started_at,
        heartbeat_at: s.heartbeat_at,
        no_save: s.no_save,
        utterances: utts.len(),
        pending_asr: utts
            .iter()
            .filter(|u| !u.cancelled && u.asr_status == Stage::Pending)
            .count(),
        pending_tr: utts
            .iter()
            .filter(|u| !u.cancelled && u.tr_status == Stage::Pending)
            .count(),
        last_utt_id: utts.iter().map(|u| u.id).max().unwrap_or(0),
        minutes_cursor: store
            .minutes_for_session(session_id)
            .map(|m| m.cursor_utt_id)
            .unwrap_or(0),
        has_minutes_draft: store.load_draft(session_id).is_some(),
    })
}

/// 启动恢复的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupReport {
    /// 本次被置为 interrupted 的会话。
    pub marked_interrupted: Vec<i64>,
    /// 需要弹“恢复上次会议”的会话。
    pub offers: Vec<ResumeOffer>,
    /// “不保存”会话：正文已清并已结束。
    pub purged: Vec<i64>,
    /// 空会话：已删除。
    pub discarded: Vec<i64>,
    /// 调用方负责删除这些音频文件。
    pub audio_paths: Vec<String>,
}

/// 启动恢复。**前置条件**：只在进程启动时、已持 single-instance 锁、创建本次新会话**之前**调用一次。
/// 持锁时所有 running 会话一律判为中断，故重复调用（或在新会话创建后调用）会把本进程刚建的会话误判为崩溃遗留。
/// 对“已处理过的库”再次调用不会再产生新动作，但不得当作运行期周期任务使用。
pub fn startup_recovery(store: &mut dyn Store, ctx: &StartupCtx) -> StartupReport {
    let mut rep = StartupReport::default();
    let snaps: Vec<SessionSnapshot> = store
        .list_sessions()
        .iter()
        .filter_map(|s| snapshot(store, s.id).ok())
        .collect();
    let plans: Vec<RecoveryPlan> = plan_all(&snaps, ctx);
    if plans.iter().any(|p| p.mark_interrupted) {
        // 与 ctx.is_stale 同一口径（持锁=全部 running；否则超 60s）。
        let marked = store.mark_interrupted(ctx.now_ms, ctx.effective_timeout_ms());
        rep.marked_interrupted = marked;
    }
    for p in plans {
        match p.action {
            RecoveryAction::Ignore => {}
            RecoveryAction::OfferResume(o) => rep.offers.push(o),
            RecoveryAction::PurgeNoSave => {
                if let Ok((_, paths)) = store.purge_session_body(p.session_id) {
                    rep.audio_paths.extend(paths);
                }
                if finish(store, p.session_id).is_ok() {
                    rep.purged.push(p.session_id);
                }
            }
            RecoveryAction::DiscardEmpty => {
                if store.delete_session(p.session_id).is_ok() {
                    rep.discarded.push(p.session_id);
                }
            }
        }
    }
    rep
}

/// 用户对恢复卡片的选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryChoice {
    /// 保留为历史记录（调用方应先按 `ResumeOffer.minutes` 跑完纪要补全）。
    KeepAsHistory,
    /// 丢弃该会话（含音频）。
    Discard,
}

fn finish(store: &mut dyn Store, id: i64) -> StoreResult<Vec<String>> {
    let s = store.get_session(id)?;
    store.end_session(id, s.heartbeat_at.unwrap_or(s.started_at))
}

/// 落实用户选择；只允许对 interrupted 会话操作。返回待删音频路径。
pub fn resolve(
    store: &mut dyn Store,
    session_id: i64,
    choice: RecoveryChoice,
) -> StoreResult<Vec<String>> {
    if store.get_session(session_id)?.status != SessionStatus::Interrupted {
        return Err(StoreError::Constraint("session not interrupted"));
    }
    match choice {
        RecoveryChoice::KeepAsHistory => {
            store.clear_draft(session_id);
            finish(store, session_id)
        }
        RecoveryChoice::Discard => {
            let paths: Vec<String> = store
                .list_utterances(session_id)
                .into_iter()
                .filter_map(|u| u.audio_path)
                .collect();
            store.delete_session(session_id)?;
            Ok(paths)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStore;
    use crate::model::{ChainKind, NewSession, Tier};
    use ptt_core::session::recovery::{MinutesRecovery, HEARTBEAT_INTERVAL_MS};

    fn new_sess(no_save: bool) -> NewSession {
        NewSession {
            started_at: 1_000,
            preset: "careful".into(),
            tier: Tier::B,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save,
        }
    }

    fn utt(sid: i64, ts: i64) -> NewUtterance {
        NewUtterance::new(sid, ChainKind::Listen, "x", ts)
    }

    #[test]
    fn recovery_persist_final_writes_row_and_heartbeat() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        let mut t = HeartbeatTicker::new();
        let id = persist_final(&mut s, &mut t, utt(a, 5_000), 5_000).unwrap();
        assert_eq!(s.get_utterance(id).unwrap().session_id, a);
        assert_eq!(s.get_session(a).unwrap().heartbeat_at, Some(5_000));
        // 刚写过心跳，定时器不重复写
        assert!(!tick_heartbeat(&mut s, &mut t, a, 5_000 + 1).unwrap());
        assert!(tick_heartbeat(&mut s, &mut t, a, 5_000 + HEARTBEAT_INTERVAL_MS).unwrap());
    }

    #[test]
    fn recovery_persist_final_failure_leaves_no_heartbeat() {
        let mut s = MemoryStore::new();
        let mut t = HeartbeatTicker::new();
        assert!(persist_final(&mut s, &mut t, utt(999, 1), 1).is_err());
        assert!(t.due(1)); // 失败不推进节拍
    }

    #[test]
    fn recovery_snapshot_counts_and_minutes_state() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        let u1 = s.add_utterance(utt(a, 1)).unwrap();
        let mut p = utt(a, 2);
        p.asr_status = Stage::Pending;
        p.tr_status = Stage::Pending;
        s.add_utterance(p).unwrap();
        let mid = s.ensure_minutes(a, 1).unwrap();
        s.commit_minutes_round(crate::store::MinutesCommit {
            minutes_id: mid,
            new_cursor: u1,
            topics: None,
            items: vec![],
            round: 1,
            now: 1,
            delete_item_ids: Vec::new(),
        })
        .unwrap();
        s.save_draft(a, "{}", 1).unwrap();
        let sn = snapshot(&s, a).unwrap();
        assert_eq!((sn.utterances, sn.pending_asr, sn.pending_tr), (2, 1, 1));
        assert_eq!((sn.minutes_cursor, sn.last_utt_id), (u1, u1 + 1));
        assert!(sn.has_minutes_draft);
    }

    #[test]
    fn recovery_crash_then_restart_offers_resume_with_unsaved_minutes() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        let mut t = HeartbeatTicker::new();
        persist_final(&mut s, &mut t, utt(a, 2_000), 2_000).unwrap();
        persist_final(&mut s, &mut t, utt(a, 3_000), 3_000).unwrap();
        // “崩溃”：不 end_session。重启后持锁。
        let rep = startup_recovery(&mut s, &StartupCtx::new(4_000, true, true));
        assert_eq!(rep.marked_interrupted, vec![a]);
        assert_eq!(rep.offers.len(), 1);
        let o = &rep.offers[0];
        assert_eq!((o.session_id, o.utterances), (a, 2));
        assert_eq!(o.minutes, MinutesRecovery::CatchUp { from_cursor: 0 });
        assert_eq!(s.get_session(a).unwrap().status, SessionStatus::Interrupted);
        // 幂等：再启动一次仍给出同一张卡，不重复标记
        let again = startup_recovery(&mut s, &StartupCtx::new(5_000, true, true));
        assert!(again.marked_interrupted.is_empty());
        assert_eq!(again.offers, rep.offers);
    }

    #[test]
    fn recovery_fresh_heartbeat_without_lock_is_not_touched() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        s.heartbeat(a, 100_000).unwrap();
        let rep = startup_recovery(&mut s, &StartupCtx::new(100_000 + 60_000, false, true));
        assert!(rep.marked_interrupted.is_empty() && rep.offers.is_empty());
        let rep = startup_recovery(&mut s, &StartupCtx::new(100_000 + 60_001, false, true));
        assert_eq!(rep.marked_interrupted, vec![a]);
    }

    #[test]
    fn recovery_no_save_session_is_purged_with_audio_and_finished() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(true)).unwrap();
        let mut u = utt(a, 2_000);
        u.audio_path = Some("a.wav".into());
        s.add_utterance(u).unwrap();
        s.save_draft(a, "{}", 1).unwrap();
        let rep = startup_recovery(&mut s, &StartupCtx::new(9_000, true, true));
        assert_eq!(rep.purged, vec![a]);
        assert_eq!(rep.audio_paths, vec!["a.wav".to_string()]);
        assert!(rep.offers.is_empty());
        assert!(s.list_utterances(a).is_empty() && s.load_draft(a).is_none());
        assert_eq!(s.get_session(a).unwrap().status, SessionStatus::Ended);
        // 再启动：已结束，什么也不做
        let again = startup_recovery(&mut s, &StartupCtx::new(9_001, true, true));
        assert_eq!(again, StartupReport::default());
    }

    #[test]
    fn recovery_save_history_false_purges_regular_sessions_too() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        s.add_utterance(utt(a, 1)).unwrap();
        let rep = startup_recovery(&mut s, &StartupCtx::new(9_000, true, false));
        assert_eq!(rep.purged, vec![a]);
        assert!(s.list_utterances(a).is_empty());
    }

    #[test]
    fn recovery_empty_session_is_deleted_silently() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        let rep = startup_recovery(&mut s, &StartupCtx::new(9_000, true, true));
        assert_eq!(rep.discarded, vec![a]);
        assert!(s.get_session(a).is_err());
    }

    #[test]
    fn recovery_draft_only_session_still_offered() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        s.save_draft(a, "{}", 1).unwrap();
        let rep = startup_recovery(&mut s, &StartupCtx::new(9_000, true, true));
        assert_eq!(rep.offers.len(), 1);
        assert_eq!(
            rep.offers[0].minutes,
            MinutesRecovery::ReplayDraft {
                then_catch_up: false
            }
        );
    }

    #[test]
    fn recovery_resolve_keep_ends_session_at_last_heartbeat_and_stops_reoffering() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        let mut t = HeartbeatTicker::new();
        persist_final(&mut s, &mut t, utt(a, 2_000), 2_500).unwrap();
        s.save_draft(a, "{}", 1).unwrap();
        startup_recovery(&mut s, &StartupCtx::new(9_000, true, true));
        assert!(resolve(&mut s, a, RecoveryChoice::KeepAsHistory)
            .unwrap()
            .is_empty());
        let sess = s.get_session(a).unwrap();
        assert_eq!(sess.status, SessionStatus::Ended);
        assert_eq!(sess.ended_at, Some(2_500));
        assert!(s.load_draft(a).is_none());
        assert_eq!(s.list_utterances(a).len(), 1); // 正文保留
        let again = startup_recovery(&mut s, &StartupCtx::new(9_001, true, true));
        assert!(again.offers.is_empty());
    }

    #[test]
    fn recovery_resolve_discard_returns_audio_and_deletes() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        let mut u = utt(a, 1);
        u.audio_path = Some("z.wav".into());
        s.add_utterance(u).unwrap();
        startup_recovery(&mut s, &StartupCtx::new(9_000, true, true));
        let paths = resolve(&mut s, a, RecoveryChoice::Discard).unwrap();
        assert_eq!(paths, vec!["z.wav".to_string()]);
        assert!(s.get_session(a).is_err());
    }

    #[test]
    fn recovery_resolve_rejects_non_interrupted_session() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(false)).unwrap();
        assert_eq!(
            resolve(&mut s, a, RecoveryChoice::Discard),
            Err(StoreError::Constraint("session not interrupted"))
        );
        assert!(resolve(&mut s, 12345, RecoveryChoice::Discard).is_err());
    }
}
