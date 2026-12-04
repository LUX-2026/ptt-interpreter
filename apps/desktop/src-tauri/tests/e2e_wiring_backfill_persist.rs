//! 说话人回填撤销日志跨重启（bl-09）：真实 `SqliteStore`（完整迁移链、文件库）+ 真实 `history_svc`。
//! 不 mock 存储——第一次运行里改名/合并，关掉库（模拟退出应用），重开同一文件后：
//! 库内已改的结果还在，且用回执里的 `op_id` 仍能撤销（证明日志落库而非只在内存）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_app::composition::history_svc as h;
use ptt_app::dto::{BackfillRecentOp, ReassignScope};
use ptt_store::{ChainKind, NewSession, NewUtterance, SqliteStore, Store, Tier, BACKFILL_MAX_OPS};

fn open_session(s: &mut SqliteStore) -> i64 {
    s.create_session(NewSession {
        started_at: 1_000,
        preset: "careful".into(),
        tier: Tier::B,
        peer_lang: "en".into(),
        my_lang: "zh".into(),
        title: Some("周会".into()),
        no_save: false,
    })
    .unwrap()
}

fn add_listen(s: &mut SqliteStore, sid: i64, speaker: Option<i64>, raw: &str, ts: i64) -> i64 {
    let mut u = NewUtterance::new(sid, ChainKind::Listen, raw, ts);
    u.speaker_id = speaker;
    s.add_utterance(u).unwrap()
}

/// 改名 → 退出 → 重开：名字仍在，且同一 `op_id` 在重开后仍可撤销。
#[test]
fn rename_undo_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");

    let (op_id, speaker_id, sid) = {
        let mut s = SqliteStore::open(&path).unwrap();
        let log = h::BackfillLog;
        let sid = open_session(&mut s);
        let spk = s.upsert_speaker(sid, "spk0").unwrap();
        add_listen(&mut s, sid, Some(spk), "hello", 2_000);
        s.end_session(sid, 9_000).unwrap();
        let r = h::rename_speaker(&mut s, &log, spk, Some(" 王  经理 ")).unwrap();
        assert_eq!(r.op, "rename");
        assert_eq!(
            s.get_speaker(spk).unwrap().display_name.as_deref(),
            Some("王 经理")
        );
        (r.op_id, spk, sid)
    }; // 库关闭 = 退出应用

    let mut s = SqliteStore::open(&path).unwrap();
    let log = h::BackfillLog;
    // 重开后库里的改名还在。
    assert_eq!(
        s.get_speaker(speaker_id).unwrap().display_name.as_deref(),
        Some("王 经理"),
        "改名已落库，重开仍在"
    );
    // N-1335：重开后的新进程能读回最近的 op_id（前端据此重建撤销栈）。
    let recent = h::backfill_recent(&s, Some(sid), None);
    assert_eq!(recent.len(), 1, "{recent:?}");
    match &recent[0] {
        BackfillRecentOp::Rename {
            op_id: got,
            speaker_id: id,
            prev: None,
            ..
        } => {
            assert_eq!(*got, op_id);
            assert_eq!(*id, speaker_id);
        }
        other => panic!("应读回改名操作：{other:?}"),
    }
    // 重开后的新进程用同一 op_id 撤销：证明回填日志也落库了。
    h::backfill_undo(&mut s, &log, op_id).unwrap();
    assert_eq!(s.get_speaker(speaker_id).unwrap().display_name, None);
    // 同一 op 不能撤两次。
    assert_eq!(
        h::backfill_undo(&mut s, &log, op_id).unwrap_err(),
        h::HistoryError::NotFound("backfill_op")
    );
}

/// 合并 → 退出 → 重开：撤销仍能拆回两行。
#[test]
fn merge_undo_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");

    let (op_id, from, into) = {
        let mut s = SqliteStore::open(&path).unwrap();
        let log = h::BackfillLog;
        let sid = open_session(&mut s);
        let a = s.upsert_speaker(sid, "spk0").unwrap();
        let b = s.upsert_speaker(sid, "spk1").unwrap();
        add_listen(&mut s, sid, Some(a), "one", 2_000);
        add_listen(&mut s, sid, Some(b), "two", 3_000);
        s.end_session(sid, 9_000).unwrap();
        let r = h::merge_speakers(&mut s, &log, b, a).unwrap();
        assert_eq!(s.get_speaker(b).unwrap().merged_into, Some(a));
        (r.op_id, b, a)
    };

    let mut s = SqliteStore::open(&path).unwrap();
    let log = h::BackfillLog;
    assert_eq!(s.get_speaker(from).unwrap().merged_into, Some(into));
    h::backfill_undo(&mut s, &log, op_id).unwrap();
    assert_eq!(s.get_speaker(from).unwrap().merged_into, None);
}

/// 进行中的场次：改名 / 合并 / 改归属 / 拆分四个入口都由后端按运行态拒绝，且不留半条日志；
/// 停止记录后同一组操作全部成功（票 08，真实 `SqliteStore` + 会话状态行）。
#[test]
fn speaker_mutations_reject_running_session_then_succeed_after_stop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("running.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let log = h::BackfillLog;
    let sid = open_session(&mut s);
    let a = s.upsert_speaker(sid, "spk0").unwrap();
    let b = s.upsert_speaker(sid, "spk1").unwrap();
    let ua = add_listen(&mut s, sid, Some(a), "one", 2_000);
    let ub = add_listen(&mut s, sid, Some(b), "two", 3_000);

    assert_eq!(
        h::rename_speaker(&mut s, &log, a, Some("甲")).unwrap_err(),
        h::HistoryError::Invalid("running")
    );
    assert_eq!(
        h::merge_speakers(&mut s, &log, b, a).unwrap_err(),
        h::HistoryError::Invalid("running")
    );
    assert_eq!(
        h::reassign(&mut s, &log, &[ub], a, ReassignScope::One).unwrap_err(),
        h::HistoryError::Invalid("running")
    );
    assert_eq!(
        h::split_speaker(&mut s, &log, &[ub], None).unwrap_err(),
        h::HistoryError::Invalid("running")
    );
    assert_eq!(s.backfill_count(), 0, "被拒不留日志");
    assert_eq!(s.get_speaker(a).unwrap().display_name, None);
    assert_eq!(s.get_speaker(b).unwrap().merged_into, None);
    assert_eq!(s.get_utterance(ub).unwrap().speaker_id, Some(b));
    assert_eq!(s.list_speakers(sid).len(), 2, "没有新说话人冒出来");

    // 停止记录（会话结束）后，同一组操作全部成功并各留一条可撤销记录。
    s.end_session(sid, 10_000).unwrap();
    h::rename_speaker(&mut s, &log, a, Some("甲")).unwrap();
    h::merge_speakers(&mut s, &log, b, a).unwrap();
    h::reassign(&mut s, &log, &[ub], a, ReassignScope::One).unwrap();
    h::split_speaker(&mut s, &log, &[ub], None).unwrap();
    assert_eq!(s.backfill_count(), 4);
    assert_eq!(s.get_utterance(ua).unwrap().speaker_id, Some(a));
}

/// 日志上限与删除会话清理：101 条只留最新 100；删除该场后它的日志一并清掉。
#[test]
fn log_is_capped_and_cleared_with_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let log = h::BackfillLog;
    let sid = open_session(&mut s);
    let spk = s.upsert_speaker(sid, "spk0").unwrap();
    add_listen(&mut s, sid, Some(spk), "x", 2_000);
    s.end_session(sid, 9_000).unwrap();

    let mut first = 0;
    for i in 0..(BACKFILL_MAX_OPS + 1) {
        let name = format!("名{i}");
        let r = h::rename_speaker(&mut s, &log, spk, Some(&name)).unwrap();
        if i == 0 {
            first = r.op_id;
        }
    }
    assert_eq!(s.backfill_count(), u32::try_from(BACKFILL_MAX_OPS).unwrap());
    // 最旧的一条已被裁掉：撤销报找不到。
    assert_eq!(
        h::backfill_undo(&mut s, &log, first).unwrap_err(),
        h::HistoryError::NotFound("backfill_op")
    );

    // 删除会话 → 该场回填日志清空。
    assert!(s.backfill_count() > 0);
    s.delete_session(sid).unwrap();
    assert_eq!(s.backfill_count(), 0);
}
