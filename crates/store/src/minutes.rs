//! 增量纪要游标：只处理游标之后的新句；解析失败不推进游标（纪要必须增量）。

use crate::model::*;
use crate::store::{MinutesCommit, Store, StoreError};

/// 模型输出解析后的增量。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MinutesDelta {
    pub topics: Option<String>,
    pub items: Vec<NewItem>,
}

/// 解析失败（不带原文，避免日志泄露）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("minutes parse failed")]
pub struct ParseFailed;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoundOutcome {
    /// 没有新句，未调用模型。
    NothingNew,
    /// 已提交，游标推进到该 utterance id。
    Advanced { cursor: i64, new_items: usize },
    /// 解析失败，游标不变，下一轮会重读同一批。
    ParseFailed { cursor: i64 },
}

/// 游标之后、已识别完成、未取消的新句（按 id 升序），最多 `max_batch` 条。
pub fn pending_batch(
    store: &dyn Store,
    session_id: i64,
    cursor: i64,
    max_batch: usize,
) -> Vec<Utterance> {
    let mut v: Vec<Utterance> = store
        .list_utterances(session_id)
        .into_iter()
        .filter(|u| u.id > cursor && !u.cancelled && u.asr_status == Stage::Done)
        .collect();
    v.sort_by_key(|u| u.id);
    v.truncate(max_batch);
    v
}

/// 跑一轮：`f` 接收新句，返回解析后的增量或失败。
pub fn run_round<F>(
    store: &mut dyn Store,
    session_id: i64,
    round: i64,
    now: i64,
    max_batch: usize,
    f: F,
) -> Result<RoundOutcome, StoreError>
where
    F: FnOnce(&[Utterance]) -> Result<MinutesDelta, ParseFailed>,
{
    let mid = store.ensure_minutes(session_id, now)?;
    let cursor = store.get_minutes(mid)?.cursor_utt_id;
    let batch = pending_batch(store, session_id, cursor, max_batch);
    let Some(last) = batch.last().map(|u| u.id) else {
        return Ok(RoundOutcome::NothingNew);
    };
    match f(&batch) {
        Err(ParseFailed) => Ok(RoundOutcome::ParseFailed { cursor }),
        Ok(delta) => {
            let n = delta.items.len();
            store.commit_minutes_round(MinutesCommit {
                minutes_id: mid,
                new_cursor: last,
                topics: delta.topics,
                items: delta.items,
                round,
                now,
                delete_item_ids: Vec::new(),
            })?;
            Ok(RoundOutcome::Advanced {
                cursor: last,
                new_items: n,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStore;

    fn setup() -> (MemoryStore, i64) {
        let mut s = MemoryStore::new();
        let a = s
            .create_session(NewSession {
                started_at: 0,
                preset: "careful".into(),
                tier: Tier::A,
                peer_lang: "en".into(),
                my_lang: "zh".into(),
                title: None,
                no_save: false,
            })
            .unwrap();
        for i in 0..3 {
            s.add_utterance(NewUtterance::new(a, ChainKind::Listen, "t", i))
                .unwrap();
        }
        (s, a)
    }

    fn item() -> NewItem {
        NewItem {
            kind: ItemKind::Todo,
            text: "do".into(),
            src_utt_ids: vec![1],
        }
    }

    #[test]
    fn parse_failure_keeps_cursor_and_retries_same_batch() {
        let (mut s, a) = setup();
        let r = run_round(&mut s, a, 1, 10, 50, |b| {
            assert_eq!(b.len(), 3);
            Err(ParseFailed)
        })
        .unwrap();
        assert_eq!(r, RoundOutcome::ParseFailed { cursor: 0 });
        let mut seen = 0;
        let r = run_round(&mut s, a, 2, 11, 50, |b| {
            seen = b.len();
            Ok(MinutesDelta {
                topics: Some("[\"x\"]".into()),
                items: vec![item()],
            })
        })
        .unwrap();
        assert_eq!(seen, 3);
        assert!(matches!(r, RoundOutcome::Advanced { new_items: 1, .. }));
    }

    #[test]
    fn incremental_only_new_utterances() {
        let (mut s, a) = setup();
        run_round(&mut s, a, 1, 10, 2, |b| {
            assert_eq!(b.len(), 2);
            Ok(MinutesDelta::default())
        })
        .unwrap();
        s.add_utterance(NewUtterance::new(a, ChainKind::Listen, "t", 9))
            .unwrap();
        run_round(&mut s, a, 2, 11, 50, |b| {
            assert_eq!(b.len(), 2); // 第 3 句与新加的第 4 句
            Ok(MinutesDelta::default())
        })
        .unwrap();
        assert_eq!(
            run_round(&mut s, a, 3, 12, 50, |_| Err(ParseFailed)).unwrap(),
            RoundOutcome::NothingNew
        );
    }

    #[test]
    fn skips_cancelled_and_pending_asr_and_cursor_never_regresses() {
        let (mut s, a) = setup();
        let mut n = NewUtterance::new(a, ChainKind::Listen, "t", 5);
        n.asr_status = Stage::Pending;
        s.add_utterance(n).unwrap();
        let c = s
            .add_utterance(NewUtterance::new(a, ChainKind::Speak, "t", 6))
            .unwrap();
        s.set_cancelled(c).unwrap();
        let mid = s.ensure_minutes(a, 0).unwrap();
        let b = pending_batch(&s, a, 0, 50);
        assert_eq!(b.len(), 3);
        s.commit_minutes_round(MinutesCommit {
            minutes_id: mid,
            new_cursor: 3,
            topics: None,
            items: vec![],
            round: 1,
            now: 1,
            delete_item_ids: Vec::new(),
        })
        .unwrap();
        let back = s.commit_minutes_round(MinutesCommit {
            minutes_id: mid,
            new_cursor: 1,
            topics: None,
            items: vec![],
            round: 2,
            now: 2,
            delete_item_ids: Vec::new(),
        });
        assert!(back.is_err());
        assert_eq!(s.get_minutes(mid).unwrap().cursor_utt_id, 3);
    }
}
