//! 保留期纯逻辑（时间为 UTC 毫秒，与夏令时无关）。默认不自动清理历史（`privacy.retention_days=null`）、音频 24 小时。

use ptt_core::Config;

use crate::model::{NewSession, SessionStatus};
use crate::store::{Store, StoreResult};

pub const MS_PER_HOUR: i64 = 3_600_000;
pub const MS_PER_DAY: i64 = 24 * MS_PER_HOUR;

/// 注入时钟。
pub trait Clock {
    fn now_ms(&self) -> i64;
}

#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub i64);
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// false：不保存历史（会话结束即清除正文）。
    pub save_history: bool,
    /// None=永久。
    pub history_days: Option<u32>,
    pub audio_hours: u32,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            save_history: true,
            history_days: None,
            audio_hours: 24,
        }
    }
}

impl RetentionPolicy {
    /// 取自 privacy.*；缺失/越界回落默认。`privacy.no_save_session` 是单场标志，
    /// 由会话创建时写入 `sessions.no_save`，不在此处。
    pub fn from_config(cfg: &Config) -> Self {
        let d = Self::default();
        let days = match cfg.get("privacy.retention_days") {
            Some(v) if v.is_null() => None,
            Some(v) => v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .or(d.history_days),
            None => d.history_days,
        };
        let hours = cfg
            .get_i64("privacy.audio_retention_hours")
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (1..=168).contains(n))
            .unwrap_or(d.audio_hours);
        Self {
            save_history: cfg
                .get_bool("privacy.save_history")
                .unwrap_or(d.save_history),
            history_days: days,
            audio_hours: hours,
        }
    }

    pub fn history_ttl_ms(&self) -> Option<i64> {
        self.history_days.map(|d| i64::from(d) * MS_PER_DAY)
    }

    pub fn audio_ttl_ms(&self) -> i64 {
        i64::from(self.audio_hours) * MS_PER_HOUR
    }
}

/// 年龄 >= ttl 即到期（恰好到期算到期）。
pub fn is_expired(ts: i64, now: i64, ttl_ms: i64) -> bool {
    now.saturating_sub(ts) >= ttl_ms
}

impl RetentionPolicy {
    /// 创建会话前应用策略：`save_history=false` 使该会话按 no_save 处理（结束即清正文）。
    pub fn apply_to_new_session(&self, mut s: NewSession) -> NewSession {
        s.no_save |= !self.save_history;
        s
    }
}

/// 按策略创建会话（应使用它而不是直接 `create_session`，否则 save_history=false 不生效）。
pub fn create_session_with_policy(
    store: &mut dyn Store,
    policy: &RetentionPolicy,
    s: NewSession,
) -> StoreResult<i64> {
    store.create_session(policy.apply_to_new_session(s))
}

/// 按策略创建一条来源为「总结」的会话（WB-2）：只为保存及时总结条目，不改变记录开关。
pub fn create_summary_session_with_policy(
    store: &mut dyn Store,
    policy: &RetentionPolicy,
    s: NewSession,
) -> StoreResult<i64> {
    store.create_summary_session(policy.apply_to_new_session(s))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub sessions_deleted: usize,
    /// 非运行中且应不保存正文（no_save 或策略 save_history=false）而被清正文的会话数。
    pub sessions_purged: usize,
    /// 调用方负责删除这些音频文件。
    pub audio_paths: Vec<String>,
}

/// 执行一次清理：历史（按结束时间，未结束则不动）与音频。
pub fn sweep(store: &mut dyn Store, clock: &dyn Clock, policy: &RetentionPolicy) -> SweepReport {
    let now = clock.now_ms();
    let mut rep = SweepReport::default();
    purge_unsaved(
        store,
        policy,
        &mut rep.sessions_purged,
        &mut rep.audio_paths,
    );
    if let Some(ttl) = policy.history_ttl_ms() {
        let expired: Vec<i64> = store
            .list_sessions()
            .into_iter()
            .filter(|s| s.status != SessionStatus::Running)
            .filter(|s| is_expired(s.ended_at.unwrap_or(s.started_at), now, ttl))
            .map(|s| s.id)
            .collect();
        for id in expired {
            if store.delete_session(id).is_ok() {
                rep.sessions_deleted += 1;
            }
        }
    }
    // 音频：cutoff = now - ttl（ts <= cutoff 即年龄 >= ttl）。
    // 到期清理是后台例行维护：失败下次启动再清（不影响正常使用），不向用户报错。
    rep.audio_paths.extend(
        store
            .clear_audio_up_to(now.saturating_sub(policy.audio_ttl_ms()))
            .unwrap_or_default(),
    );
    rep
}

/// 清除“不应保存”的非运行中会话正文（含崩溃遗留的 interrupted）。
fn purge_unsaved(
    store: &mut dyn Store,
    policy: &RetentionPolicy,
    purged: &mut usize,
    audio: &mut Vec<String>,
) {
    let ids: Vec<i64> = store
        .list_sessions()
        .into_iter()
        .filter(|s| s.status != SessionStatus::Running)
        .filter(|s| s.no_save || !policy.save_history)
        .map(|s| s.id)
        .collect();
    for id in ids {
        if let Ok((had, paths)) = store.purge_session_body(id) {
            if had {
                *purged += 1;
            }
            audio.extend(paths);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoverReport {
    pub interrupted: Vec<i64>,
    pub sessions_purged: usize,
    /// 调用方负责删除这些音频文件。
    pub audio_paths: Vec<String>,
}

/// 启动恢复：把心跳超时的 running 会话置 interrupted，并立即清除 no_save（或策略不保存）会话的正文。
/// 应在应用启动、开始新会话之前调用；幂等。
pub fn recover_interrupted(
    store: &mut dyn Store,
    clock: &dyn Clock,
    timeout_ms: i64,
    policy: &RetentionPolicy,
) -> RecoverReport {
    let mut rep = RecoverReport {
        interrupted: store.mark_interrupted(clock.now_ms(), Some(timeout_ms)),
        ..Default::default()
    };
    purge_unsaved(
        store,
        policy,
        &mut rep.sessions_purged,
        &mut rep.audio_paths,
    );
    rep
}

/// 一键清除全部历史，返回待删音频路径。
pub fn clear_everything(store: &mut dyn Store) -> crate::store::StoreResult<Vec<String>> {
    store.clear_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStore;
    use crate::model::*;

    fn new_sess(t: i64) -> NewSession {
        NewSession {
            started_at: t,
            preset: "careful".into(),
            tier: Tier::A,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save: false,
        }
    }

    #[test]
    fn defaults_from_config() {
        let p = RetentionPolicy::from_config(&Config::default());
        assert_eq!(p, RetentionPolicy::default());
        assert_eq!(p.history_ttl_ms(), None, "D5：默认不自动清理历史");
        assert_eq!(p.audio_ttl_ms(), 24 * MS_PER_HOUR);
    }

    #[test]
    fn config_null_means_forever() {
        let mut v = Config::default().as_value().clone();
        v["privacy"]["retention_days"] = serde_json::Value::Null;
        v["privacy"]["audio_retention_hours"] = serde_json::json!(48);
        let c = Config::from_value(v).unwrap();
        let p = RetentionPolicy::from_config(&c);
        assert_eq!((p.history_days, p.audio_hours), (None, 48));
    }

    #[test]
    fn expiry_boundary() {
        assert!(!is_expired(100, 100 + MS_PER_HOUR - 1, MS_PER_HOUR));
        assert!(is_expired(100, 100 + MS_PER_HOUR, MS_PER_HOUR));
        assert!(!is_expired(i64::MAX, i64::MIN, 1)); // 不溢出
    }

    #[test]
    fn sweep_history_and_audio() {
        let mut s = MemoryStore::new();
        let day = MS_PER_DAY;
        let now = 200 * day;
        let old = s.create_session(new_sess(0)).unwrap();
        s.end_session(old, 100 * day - 1).unwrap(); // 年龄 100d+1ms -> 过期
        let edge = s.create_session(new_sess(0)).unwrap();
        s.end_session(edge, now - 90 * day).unwrap(); // 恰好 90d -> 过期
        let keep = s.create_session(new_sess(0)).unwrap();
        s.end_session(keep, now - 90 * day + 1).unwrap();
        let running = s.create_session(new_sess(0)).unwrap(); // 未结束不动
        let mut n = NewUtterance::new(running, ChainKind::Listen, "k", now - 24 * MS_PER_HOUR);
        n.audio_path = Some("edge.wav".into());
        s.add_utterance(n).unwrap();
        let mut n = NewUtterance::new(running, ChainKind::Listen, "k", now - 24 * MS_PER_HOUR + 1);
        n.audio_path = Some("fresh.wav".into());
        s.add_utterance(n).unwrap();

        // D5：默认 retention_days=null 不清理历史；本用例显式给 90 天验证 sweep 本身。
        let policy = RetentionPolicy {
            history_days: Some(90),
            ..RetentionPolicy::default()
        };
        let rep = sweep(&mut s, &FixedClock(now), &policy);
        assert_eq!(rep.sessions_deleted, 2);
        assert_eq!(rep.audio_paths, vec!["edge.wav".to_string()]);
        let ids: Vec<i64> = s.list_sessions().iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![keep, running]);
    }

    fn crashed_no_save(s: &mut MemoryStore) -> i64 {
        let mut ns = new_sess(0);
        ns.no_save = true;
        let a = s.create_session(ns).unwrap();
        let mut n = NewUtterance::new(a, ChainKind::Listen, "secret", 1);
        n.audio_path = Some("a.wav".into());
        s.add_utterance(n).unwrap();
        s.save_draft(a, "{}", 1).unwrap();
        a
    }

    #[test]
    fn save_history_false_marks_new_sessions_no_save() {
        let mut s = MemoryStore::new();
        let p = RetentionPolicy {
            save_history: false,
            ..RetentionPolicy::default()
        };
        let a = create_session_with_policy(&mut s, &p, new_sess(0)).unwrap();
        assert!(s.get_session(a).unwrap().no_save);
        s.add_utterance(NewUtterance::new(a, ChainKind::Listen, "k", 1))
            .unwrap();
        s.end_session(a, 5).unwrap();
        assert!(s.list_utterances(a).is_empty());
        let q = RetentionPolicy::default();
        let b = create_session_with_policy(&mut s, &q, new_sess(0)).unwrap();
        assert!(!s.get_session(b).unwrap().no_save);
    }

    #[test]
    fn recover_purges_crashed_no_save_sessions() {
        let mut s = MemoryStore::new();
        let a = crashed_no_save(&mut s);
        let keep = s.create_session(new_sess(0)).unwrap();
        s.add_utterance(NewUtterance::new(keep, ChainKind::Listen, "k", 1))
            .unwrap();
        let rep = recover_interrupted(
            &mut s,
            &FixedClock(1_000_000),
            60_000,
            &RetentionPolicy::default(),
        );
        assert_eq!(rep.interrupted, vec![a, keep]);
        assert_eq!(rep.sessions_purged, 1);
        assert_eq!(rep.audio_paths, vec!["a.wav".to_string()]);
        assert!(s.list_utterances(a).is_empty() && s.load_draft(a).is_none());
        assert_eq!(s.list_utterances(keep).len(), 1);
        // 幂等
        let again = recover_interrupted(
            &mut s,
            &FixedClock(1_000_000),
            60_000,
            &RetentionPolicy::default(),
        );
        assert_eq!(again.sessions_purged, 0);
    }

    #[test]
    fn sweep_purges_interrupted_no_save_and_respects_policy() {
        let mut s = MemoryStore::new();
        let a = crashed_no_save(&mut s);
        s.mark_interrupted(1_000_000, Some(10));
        let rep = sweep(&mut s, &FixedClock(1_000_000), &RetentionPolicy::default());
        assert_eq!(rep.sessions_purged, 1);
        assert!(s.list_utterances(a).is_empty());
        // 策略 save_history=false：已结束/中断的普通会话也被清正文
        let b = s.create_session(new_sess(0)).unwrap();
        s.add_utterance(NewUtterance::new(b, ChainKind::Listen, "k", 1))
            .unwrap();
        s.end_session(b, 2).unwrap();
        let p = RetentionPolicy {
            save_history: false,
            ..RetentionPolicy::default()
        };
        assert_eq!(sweep(&mut s, &FixedClock(10), &p).sessions_purged, 1);
        assert!(s.list_utterances(b).is_empty());
        // 运行中的会话不动
        let r = s.create_session(new_sess(0)).unwrap();
        s.add_utterance(NewUtterance::new(r, ChainKind::Listen, "k", 1))
            .unwrap();
        sweep(&mut s, &FixedClock(10), &p);
        assert_eq!(s.list_utterances(r).len(), 1);
    }

    #[test]
    fn forever_keeps_history() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(0)).unwrap();
        s.end_session(a, 1).unwrap();
        let p = RetentionPolicy {
            history_days: None,
            ..RetentionPolicy::default()
        };
        assert_eq!(
            sweep(&mut s, &FixedClock(10_000 * MS_PER_DAY), &p).sessions_deleted,
            0
        );
    }

    #[test]
    fn clear_everything_wipes() {
        let mut s = MemoryStore::new();
        let a = s.create_session(new_sess(0)).unwrap();
        let mut n = NewUtterance::new(a, ChainKind::Listen, "k", 1);
        n.audio_path = Some("a.wav".into());
        s.add_utterance(n).unwrap();
        assert_eq!(clear_everything(&mut s).unwrap(), vec!["a.wav".to_string()]);
        assert!(s.list_sessions().is_empty());
    }
}
