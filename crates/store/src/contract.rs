//! `Store` trait 契约测试：同一套用例对所有后端（MemoryStore / SqliteStore）各跑一遍。
//! 用法：`contract_suite!(MemoryStore::new());` 展开为一组 #[test]。
//! 约定：只断言 trait 文档里写明的语义，不依赖 id 的具体取值（两后端 id 分配方式不同）。

use crate::model::*;
use crate::store::{MinutesCommit, Store, StoreError, BACKFILL_MAX_OPS};

pub(crate) fn sess(no_save: bool) -> NewSession {
    NewSession {
        started_at: 1000,
        preset: "careful".into(),
        tier: Tier::B,
        peer_lang: "en".into(),
        my_lang: "zh".into(),
        title: None,
        no_save,
    }
}

pub(crate) fn fk_and_unique(s: &mut dyn Store) {
    assert_eq!(
        s.add_utterance(NewUtterance::new(99, ChainKind::Listen, "x", 1)),
        Err(StoreError::NotFound("session"))
    );
    let a = s.create_session(sess(false)).unwrap();
    let b = s.create_session(sess(false)).unwrap();
    let sp1 = s.upsert_speaker(a, "spk0").unwrap();
    assert_eq!(s.upsert_speaker(a, "spk0").unwrap(), sp1);
    let sp_b = s.upsert_speaker(b, "spk0").unwrap();
    assert_ne!(sp1, sp_b);
    let mut u = NewUtterance::new(a, ChainKind::Listen, "x", 1);
    u.speaker_id = Some(sp_b);
    assert!(matches!(s.add_utterance(u), Err(StoreError::Constraint(_))));
    u = NewUtterance::new(a, ChainKind::Listen, "x", 1);
    u.speaker_id = Some(12345);
    assert!(matches!(s.add_utterance(u), Err(StoreError::Constraint(_))));
    assert_eq!(
        s.upsert_speaker(777, "spk0"),
        Err(StoreError::NotFound("session"))
    );
}

pub(crate) fn session_roundtrip(s: &mut dyn Store) {
    let mut n = sess(true);
    n.title = Some("周会".into());
    let a = s.create_session(n).unwrap();
    let g = s.get_session(a).unwrap();
    assert_eq!(g.id, a);
    assert_eq!(g.status, SessionStatus::Running);
    assert_eq!(g.heartbeat_at, Some(1000));
    assert_eq!((g.tier, g.no_save), (Tier::B, true));
    assert_eq!(g.title.as_deref(), Some("周会"));
    assert_eq!(g.source, SessionSource::Record, "普通记录来源恒为 record");
    assert_eq!(g.end_reason, None, "没有结束原因时保持 NULL");
    assert_eq!(s.get_session(999), Err(StoreError::NotFound("session")));
    let b = s.create_session(sess(false)).unwrap();
    let sum = s.create_summary_session(sess(false)).unwrap();
    assert_eq!(
        s.get_session(sum).unwrap().source,
        SessionSource::Summary,
        "总结记录标明来源（WB-2）"
    );
    let ids: Vec<i64> = s.list_sessions().iter().map(|x| x.id).collect();
    assert_eq!(ids, vec![a, b, sum]);
}

pub(crate) fn end_reason_roundtrip(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    assert_eq!(s.get_session(a).unwrap().end_reason, None);
    s.set_end_reason(a, EndReason::Sleep).unwrap();
    assert_eq!(s.get_session(a).unwrap().end_reason, Some(EndReason::Sleep));
    s.end_session(a, 2000).unwrap();
    let g = s.get_session(a).unwrap();
    assert_eq!(
        (g.end_reason, g.status, g.ended_at, "结束原因在收尾后仍保留",),
        (
            Some(EndReason::Sleep),
            SessionStatus::Ended,
            Some(2000),
            "结束原因在收尾后仍保留"
        )
    );
    assert_eq!(
        s.set_end_reason(999, EndReason::Sleep),
        Err(StoreError::NotFound("session"))
    );
}

pub(crate) fn rename_session_rules(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    s.rename_session(a, Some("  周会  ")).unwrap();
    assert_eq!(s.get_session(a).unwrap().title.as_deref(), Some("周会"));
    s.rename_session(a, Some("   ")).unwrap();
    assert_eq!(s.get_session(a).unwrap().title, None, "空白恢复默认名");
    s.rename_session(a, None).unwrap();
    assert_eq!(s.get_session(a).unwrap().title, None);
    let long = "会".repeat(101);
    s.rename_session(a, Some(&long)).unwrap();
    assert_eq!(
        s.get_session(a).unwrap().title.unwrap().chars().count(),
        100
    );
    assert_eq!(
        s.rename_session(999, Some("x")),
        Err(StoreError::NotFound("session"))
    );
}

pub(crate) fn session_summary_roundtrip_and_search(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let b = s.create_session(sess(false)).unwrap();
    s.set_session_summary(a, "产品发布计划已确认", "DeepSeek", "v1", 200, &[])
        .unwrap();
    let got = s.session_summary(a).unwrap();
    assert_eq!(got.text, "产品发布计划已确认");
    assert_eq!(
        (got.provider.as_str(), got.prompt.as_str()),
        ("DeepSeek", "v1")
    );
    assert_eq!(got.updated_at, 200);
    assert!(s.session_summary(b).is_none());
    // 覆盖写：同场只保留最新一篇。
    s.set_session_summary(a, "产品发布计划改到下周", "DeepSeek", "v1", 300, &[])
        .unwrap();
    assert_eq!(s.session_summary(a).unwrap().text, "产品发布计划改到下周");
    let hits = s.search_summaries("产品发布", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].session_id, a);
    s.set_session_summary(b, "客服培训安排", "DeepSeek", "v1", 100, &[])
        .unwrap();
    assert_eq!(s.search_summaries("培训", 10)[0].session_id, b);
    assert!(s.search_summaries("不存在的词", 10).is_empty());
    assert!(matches!(
        s.set_session_summary(999, "x", "p", "v", 1, &[]),
        Err(StoreError::NotFound("session"))
    ));
    // 删场连同总结一起消失。
    s.delete_session(b).unwrap();
    assert!(s.session_summary(b).is_none());
    assert!(s.search_summaries("培训", 10).is_empty());
}

pub(crate) fn seq_monotonic_and_ordering(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let u1 = s
        .add_utterance(NewUtterance::new(a, ChainKind::Listen, "1", 1))
        .unwrap();
    let u2 = s
        .add_utterance(NewUtterance::new(a, ChainKind::Listen, "2", 2))
        .unwrap();
    assert_eq!(s.get_utterance(u1).unwrap().seq, Some(1));
    assert_eq!(s.get_utterance(u2).unwrap().seq, Some(2));
    // 显式 seq 回填原位：排序按 seq，而非插入先后。
    let mut n = NewUtterance::new(a, ChainKind::Listen, "mid", 3);
    n.seq = Some(0);
    let u0 = s.add_utterance(n).unwrap();
    let ids: Vec<i64> = s.list_utterances(a).iter().map(|u| u.id).collect();
    assert_eq!(ids, vec![u0, u1, u2]);
}

pub(crate) fn utterance_fields_roundtrip(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let sp = s.upsert_speaker(a, "spk0").unwrap();
    let mut n = NewUtterance::new(a, ChainKind::Speak, "你好 hello", 42);
    n.speaker_id = Some(sp);
    n.translated = Some("Hi".into());
    n.asr_status = Stage::Pending;
    n.tr_status = Stage::Failed;
    n.audio_path = Some("/x/a.wav".into());
    let u = s.add_utterance(n).unwrap();
    let g = s.get_utterance(u).unwrap();
    assert_eq!(g.raw, "你好 hello");
    assert_eq!(g.translated.as_deref(), Some("Hi"));
    assert_eq!(
        (g.chain, g.speaker_id, g.ts),
        (ChainKind::Speak, Some(sp), 42)
    );
    assert_eq!((g.asr_status, g.tr_status), (Stage::Pending, Stage::Failed));
    assert_eq!(g.tts_status, TtsStatus::None);
    assert!(g.in_context && !g.edited && !g.sent && !g.cancelled);
    assert_eq!(g.audio_path.as_deref(), Some("/x/a.wav"));
    s.set_asr_result(u, "新的", Some(12)).unwrap();
    let g = s.get_utterance(u).unwrap();
    assert_eq!(
        (g.raw.as_str(), g.asr_ms, g.asr_status),
        ("新的", Some(12), Stage::Done)
    );
    assert_eq!(s.get_utterance(555), Err(StoreError::NotFound("utterance")));
    assert_eq!(
        s.set_tr_status(555, Stage::Done),
        Err(StoreError::NotFound("utterance"))
    );
}

pub(crate) fn backfill_translation_and_status(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let mut n = NewUtterance::new(a, ChainKind::Listen, "hello", 1);
    n.tr_status = Stage::Pending;
    let u = s.add_utterance(n).unwrap();
    s.set_translation(u, "你好", "deepseek", "m1", Some(80))
        .unwrap();
    let g = s.get_utterance(u).unwrap();
    assert_eq!(
        (
            g.tr_status,
            g.backend.as_deref(),
            g.model.as_deref(),
            g.translate_ms
        ),
        (Stage::Done, Some("deepseek"), Some("m1"), Some(80))
    );
    s.set_tts_status(u, TtsStatus::Played, true).unwrap();
    let g = s.get_utterance(u).unwrap();
    assert!(g.sent);
    assert_eq!(g.tts_status, TtsStatus::Played);
}

pub(crate) fn clear_context_keeps_history_and_cancel_excludes(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let u1 = s
        .add_utterance(NewUtterance::new(a, ChainKind::Speak, "a", 1))
        .unwrap();
    s.add_utterance(NewUtterance::new(a, ChainKind::Speak, "b", 2))
        .unwrap();
    s.set_cancelled(u1).unwrap();
    let g = s.get_utterance(u1).unwrap();
    assert!(g.cancelled && !g.undone && !g.in_context);
    // G19：撤回 = cancelled + undone，可与“取消”区分
    let u3 = s
        .add_utterance(NewUtterance::new(a, ChainKind::Speak, "c", 3))
        .unwrap();
    s.set_undone(u3).unwrap();
    let g = s.get_utterance(u3).unwrap();
    assert!(g.cancelled && g.undone && !g.in_context);
    s.clear_context(a).unwrap();
    s.clear_context(a).unwrap();
    let all = s.list_utterances(a);
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|u| !u.in_context));
    assert_eq!(s.clear_context(99), Err(StoreError::NotFound("session")));
}

pub(crate) fn edits_recorded(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let u = s
        .add_utterance(NewUtterance::new(a, ChainKind::Listen, "old", 1))
        .unwrap();
    s.edit_utterance(u, EditField::Raw, "new", 5).unwrap();
    s.edit_utterance(u, EditField::Translated, "译", 6).unwrap();
    let e = s.list_edits(u);
    assert_eq!(e.len(), 2);
    assert_eq!(
        (e[0].old_value.as_str(), e[0].new_value.as_str(), e[0].field),
        ("old", "new", EditField::Raw)
    );
    assert_eq!(
        (e[1].old_value.as_str(), e[1].new_value.as_str()),
        ("", "译")
    );
    let g = s.get_utterance(u).unwrap();
    assert!(g.edited);
    assert_eq!(
        (g.raw.as_str(), g.translated.as_deref()),
        ("new", Some("译"))
    );
    assert_eq!(
        s.edit_utterance(404, EditField::Raw, "x", 1),
        Err(StoreError::NotFound("utterance"))
    );
}

pub(crate) fn translation_edit_trace_and_alias_search(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let b = s.create_session(sess(false)).unwrap();
    let mut n = NewUtterance::new(a, ChainKind::Listen, "hello team", 10);
    n.translated = Some("季度预算评审".into());
    let u = s.add_utterance(n).unwrap();
    let other = s
        .add_utterance(NewUtterance::new(b, ChainKind::Listen, "unrelated", 20))
        .unwrap();

    // 第一次改译文：只改 translated，留痕 + edited。
    let eid = s
        .edit_utterance(u, EditField::Translated, "季度预算终审", 100)
        .unwrap();
    let g = s.get_utterance(u).unwrap();
    assert_eq!(g.raw, "hello team", "改译文不碰原文");
    assert_eq!(g.translated.as_deref(), Some("季度预算终审"));
    assert!(g.edited);
    let e = s.list_edits(u);
    assert_eq!(e.len(), 1);
    assert_eq!(
        (
            e[0].id,
            e[0].old_value.as_str(),
            e[0].new_value.as_str(),
            e[0].ts
        ),
        (eid, "季度预算评审", "季度预算终审", 100)
    );
    let all = s.list_translation_edits(a);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].utterance_id, u);
    assert!(s.list_translation_edits(b).is_empty(), "只含本场");

    // 第二次改：原译文仍是首条 old_value；raw 编辑不进译文留痕。
    s.edit_utterance(u, EditField::Translated, "季度预算终审通过", 200)
        .unwrap();
    let all = s.list_translation_edits(a);
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].old_value, "季度预算评审", "原译文取首条旧值");
    assert_eq!(all[1].ts, 200);
    s.edit_utterance(u, EditField::Raw, "hello all", 300)
        .unwrap();
    assert_eq!(s.list_translation_edits(a).len(), 2, "raw 编辑不计入");

    fn ids(s: &dyn Store, q: &str) -> Vec<i64> {
        s.search_utterances(q, 50)
            .into_iter()
            .map(|h| h.utterance_id)
            .collect()
    }
    // 搜索：新词命中；旧译文按别名命中，结果仍是当前值。
    assert_eq!(ids(s, "终审通过"), vec![u]);
    assert_eq!(ids(s, "季度预算评审"), vec![u], "旧译文别名可搜");
    let hit = s.search_utterances("季度预算评审", 10).pop().unwrap();
    assert_eq!(
        (hit.raw.as_str(), hit.translated.as_deref()),
        ("hello all", Some("季度预算终审通过")),
        "别名命中返回当前值"
    );
    assert!(ids(s, "team").is_empty(), "原文旧值不作别名");
    assert!(ids(s, "不存在的词").is_empty());
    assert!(!ids(s, "评审").contains(&other));

    // 1–2 字的旧译文别名走 LIKE 回退，同样可搜。
    let mut n2 = NewUtterance::new(a, ChainKind::Listen, "ok", 30);
    n2.translated = Some("确认".into());
    let u2 = s.add_utterance(n2).unwrap();
    s.edit_utterance(u2, EditField::Translated, "敲定", 400)
        .unwrap();
    assert_eq!(ids(s, "确认"), vec![u2], "短词别名走回退");
}

pub(crate) fn translation_edit_batch(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let b = s.create_session(sess(false)).unwrap();
    let mut n1 = NewUtterance::new(a, ChainKind::Listen, "hello 木娜", 10);
    n1.translated = Some("你好木娜".into());
    let u1 = s.add_utterance(n1).unwrap();
    let mut n2 = NewUtterance::new(a, ChainKind::Listen, "木娜 said hi", 20);
    n2.translated = Some("木娜说你好".into());
    let u2 = s.add_utterance(n2).unwrap();
    let mut n3 = NewUtterance::new(b, ChainKind::Listen, "other session", 30);
    n3.translated = Some("别的场次".into());
    let u3 = s.add_utterance(n3).unwrap();

    // 整批：共享 ts，每句各一条 translated 留痕；原文不动；返回顺序与入参一致。
    let ids = s
        .edit_translations_batch(
            &[(u1, "你好穆娜".to_string()), (u2, "穆娜说你好".to_string())],
            500,
        )
        .unwrap();
    assert_eq!(ids, vec![u1, u2]);
    assert_eq!(
        s.get_utterance(u1).unwrap().translated.as_deref(),
        Some("你好穆娜")
    );
    assert_eq!(s.get_utterance(u1).unwrap().raw, "hello 木娜", "原文不改");
    assert!(s.get_utterance(u1).unwrap().edited);
    assert_eq!(
        s.get_utterance(u3).unwrap().translated.as_deref(),
        Some("别的场次"),
        "未入批的句不动"
    );
    for u in [u1, u2] {
        let e = s.list_edits(u);
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].field, e[0].ts), (EditField::Translated, 500));
    }
    assert_eq!(s.list_edits(u1)[0].old_value, "你好木娜");
    assert_eq!(s.list_edits(u2)[0].old_value, "木娜说你好");
    assert_eq!(s.list_translation_edits(a).len(), 2, "留痕只含本场");

    // 缺一句 → 整批不写（先校验后写，不留半批）。
    assert_eq!(
        s.edit_translations_batch(
            &[(u1, "改成甲".to_string()), (99_999, "不存在".to_string())],
            600,
        ),
        Err(StoreError::NotFound("utterance"))
    );
    assert_eq!(
        s.get_utterance(u1).unwrap().translated.as_deref(),
        Some("你好穆娜"),
        "失败批次不落半批"
    );
    assert_eq!(s.list_edits(u1).len(), 1, "失败批次不追加留痕");
}

pub(crate) fn speaker_merge_rules(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let b = s.create_session(sess(false)).unwrap();
    let x = s.upsert_speaker(a, "spk0").unwrap();
    let y = s.upsert_speaker(a, "spk1").unwrap();
    let z = s.upsert_speaker(b, "spk0").unwrap();
    assert!(s.merge_speaker(x, x).is_err());
    assert!(s.merge_speaker(x, z).is_err());
    s.merge_speaker(x, y).unwrap();
    assert!(s.merge_speaker(y, x).is_err()); // 成环
    s.rename_speaker(y, "张三").unwrap();
    let list = s.list_speakers(a);
    assert_eq!(list.len(), 2);
    let sx = list.iter().find(|p| p.id == x).unwrap();
    let sy = list.iter().find(|p| p.id == y).unwrap();
    assert_eq!(sx.merged_into, Some(y));
    assert_eq!(sy.display_name.as_deref(), Some("张三"));
    assert_eq!(sy.name_source.as_deref(), Some("user"), "改名记来源 user");
    assert_eq!(
        s.rename_speaker(9999, "x"),
        Err(StoreError::NotFound("speaker"))
    );
}

pub(crate) fn heartbeat_interrupt_detection(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap(); // heartbeat=1000
    s.heartbeat(a, 5000).unwrap();
    assert!(s.mark_interrupted(65_000, Some(60_000)).is_empty()); // 恰好 60s 不算超
    assert_eq!(s.mark_interrupted(65_001, Some(60_000)), vec![a]);
    assert_eq!(s.get_session(a).unwrap().status, SessionStatus::Interrupted);
    // 已中断不再重复；心跳对非 running 不生效。
    assert!(s.mark_interrupted(999_999, Some(1)).is_empty());
    s.heartbeat(a, 70_000).unwrap();
    assert_eq!(s.get_session(a).unwrap().heartbeat_at, Some(5000));
    assert_eq!(s.heartbeat(404, 1), Err(StoreError::NotFound("session")));
}

pub(crate) fn interrupt_with_lock_ignores_timeout_and_overflow(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let b = s.create_session(sess(false)).unwrap();
    s.end_session(b, 2000).unwrap();
    // None：持锁，所有 running 立即中断，且 now 取极端值不得溢出。
    assert_eq!(s.mark_interrupted(i64::MIN, None), vec![a]);
    let c = s.create_session(sess(false)).unwrap();
    assert!(s.mark_interrupted(i64::MIN, Some(60_000)).is_empty());
    assert_eq!(s.get_session(c).unwrap().status, SessionStatus::Running);
}

/// 历史缺字段。`send_failed` 逐句可写可读；`mark_interrupted` 记下异常区间
/// （起点 = 最后心跳或开始时刻，终点 = 判定中断的当下），旧会话两项为 NULL。
pub(crate) fn interruption_fields_roundtrip(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let g = s.get_session(a).unwrap();
    assert_eq!(
        (g.abnormal_from, g.abnormal_to),
        (None, None),
        "新会话没有异常区间"
    );

    let mut n = NewUtterance::new(a, ChainKind::Speak, "没送出去", 42);
    n.send_failed = true;
    let u = s.add_utterance(n).unwrap();
    assert!(s.get_utterance(u).unwrap().send_failed, "发送失败如实落库");
    s.set_send_failed(u, false).unwrap();
    assert!(!s.get_utterance(u).unwrap().send_failed);
    s.set_send_failed(u, true).unwrap();
    assert!(s.get_utterance(u).unwrap().send_failed);
    assert_eq!(
        s.set_send_failed(9999, true),
        Err(StoreError::NotFound("utterance"))
    );

    s.heartbeat(a, 5000).unwrap();
    assert_eq!(s.mark_interrupted(65_001, Some(60_000)), vec![a]);
    let g = s.get_session(a).unwrap();
    assert_eq!(
        (g.abnormal_from, g.abnormal_to),
        (Some(5000), Some(65_001)),
        "异常区间 = [最后心跳, 判定中断的当下]"
    );

    // 没有心跳的会话从开始时刻算起（不得编造为空）。
    let b = s.create_session(sess(false)).unwrap();
    assert_eq!(s.mark_interrupted(2_000, None), vec![b]);
    let g = s.get_session(b).unwrap();
    assert_eq!((g.abnormal_from, g.abnormal_to), (Some(1000), Some(2_000)));
}

pub(crate) fn no_save_purges_text_on_end(s: &mut dyn Store) {
    let a = s.create_session(sess(true)).unwrap();
    let mut n = NewUtterance::new(a, ChainKind::Listen, "secret", 1);
    n.audio_path = Some("a.wav".into());
    let u = s.add_utterance(n).unwrap();
    s.edit_utterance(u, EditField::Raw, "x", 2).unwrap();
    s.ensure_minutes(a, 1).unwrap();
    s.save_draft(a, "{}", 1).unwrap();
    s.upsert_speaker(a, "spk0").unwrap();
    s.add_background(a, "f", "a", BgSource::User, 1).unwrap();
    // 评审 P2 #5：no_save 清除时的音频路径必须交还调用方（否则成为孤儿文件）。
    assert_eq!(s.end_session(a, 10).unwrap(), vec!["a.wav".to_string()]);
    assert!(s.list_utterances(a).is_empty());
    assert!(s.list_edits(u).is_empty());
    assert!(s.load_draft(a).is_none());
    assert!(s.minutes_for_session(a).is_none());
    assert!(s.list_speakers(a).is_empty());
    assert!(s.list_backgrounds(a).is_empty());
    let g = s.get_session(a).unwrap();
    assert_eq!(g.status, SessionStatus::Ended);
    assert_eq!(g.ended_at, Some(10));
    // 普通会话不清除
    let b = s.create_session(sess(false)).unwrap();
    s.add_utterance(NewUtterance::new(b, ChainKind::Listen, "k", 1))
        .unwrap();
    assert!(s.end_session(b, 10).unwrap().is_empty());
    assert_eq!(s.list_utterances(b).len(), 1);
}

/// R-B6：磁盘清理删文件后清掉库里对应引用；其余引用不动，未知路径无副作用。
pub(crate) fn clear_audio_paths_drops_only_named_references(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    for (i, p) in ["a.wav", "b.wav"].into_iter().enumerate() {
        let mut n = NewUtterance::new(a, ChainKind::Listen, "k", i as i64 + 1);
        n.audio_path = Some(p.into());
        s.add_utterance(n).unwrap();
    }
    assert_eq!(
        s.clear_audio_paths(&["a.wav".into(), "zzz.wav".into()])
            .unwrap(),
        1
    );
    let left: Vec<_> = s
        .list_utterances(a)
        .into_iter()
        .filter_map(|u| u.audio_path)
        .collect();
    assert_eq!(left, vec!["b.wav".to_string()]);
}

pub(crate) fn purge_session_body_is_idempotent(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    assert_eq!(s.purge_session_body(a), Ok((false, vec![])));
    let mut n = NewUtterance::new(a, ChainKind::Listen, "k", 1);
    n.audio_path = Some("a.wav".into());
    s.add_utterance(n).unwrap();
    assert_eq!(
        s.purge_session_body(a),
        Ok((true, vec!["a.wav".to_string()]))
    );
    assert_eq!(s.purge_session_body(a), Ok((false, vec![])));
    assert_eq!(s.get_session(a).unwrap().status, SessionStatus::Running);
    assert_eq!(
        s.purge_session_body(404),
        Err(StoreError::NotFound("session"))
    );
}

pub(crate) fn usage_rules_and_clear(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    s.add_usage(Some(a), 1, UsageTask::Translate, "b", 1, 1)
        .unwrap();
    s.add_usage(None, 2, UsageTask::Minutes, "b", 2, 2).unwrap();
    assert!(matches!(
        s.add_usage(Some(a), 3, UsageTask::Translate, "b", -1, 0),
        Err(StoreError::Constraint(_))
    ));
    assert_eq!(
        s.add_usage(Some(404), 3, UsageTask::Translate, "b", 1, 0),
        Err(StoreError::NotFound("session"))
    );
    let list = s.list_usage();
    assert_eq!(list.len(), 2);
    assert_eq!(
        (list[1].session_id, list[1].task, list[1].in_tokens),
        (None, UsageTask::Minutes, 2)
    );
    assert_eq!(s.clear_usage().unwrap(), 2);
    assert!(s.list_usage().is_empty());
    assert_eq!(s.list_sessions().len(), 1, "会话不受影响");
    assert_eq!(s.clear_usage().unwrap(), 0, "幂等");
}

pub(crate) fn delete_cascades_and_clear_all_returns_audio(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let mut n = NewUtterance::new(a, ChainKind::Listen, "k", 1);
    n.audio_path = Some("a.wav".into());
    let u = s.add_utterance(n).unwrap();
    s.edit_utterance(u, EditField::Raw, "k2", 2).unwrap();
    s.add_usage(Some(a), 1, UsageTask::Translate, "b", 1, 1)
        .unwrap();
    s.add_usage(None, 1, UsageTask::Translate, "b", 1, 1)
        .unwrap();
    let m = s.ensure_minutes(a, 1).unwrap();
    assert_eq!(s.ensure_minutes(a, 2).unwrap(), m);
    // 删除会话：级联清掉关联行（含 usage 中属于该会话的行）。
    let d = s.create_session(sess(false)).unwrap();
    s.add_usage(Some(d), 1, UsageTask::Translate, "b", 1, 1)
        .unwrap();
    s.delete_session(d).unwrap();
    assert_eq!(s.list_usage().len(), 2);
    let paths = s.clear_all().unwrap();
    assert_eq!(paths, vec!["a.wav".to_string()]);
    assert!(s.list_sessions().is_empty() && s.list_usage().is_empty());
    assert!(s.list_edits(u).is_empty());
    assert!(s.get_minutes(m).is_err());
    let c = s.create_session(sess(false)).unwrap();
    s.delete_session(c).unwrap();
    assert_eq!(s.delete_session(c), Err(StoreError::NotFound("session")));
}

pub(crate) fn background_keeps_three(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let other = s.create_session(sess(false)).unwrap();
    s.add_background(other, "o", "o", BgSource::User, 100)
        .unwrap();
    for i in 0..5 {
        s.add_background(a, "f", "a", BgSource::Minutes, i).unwrap();
    }
    let v = s.list_backgrounds(a);
    assert_eq!(v.iter().map(|b| b.ts).collect::<Vec<_>>(), vec![2, 3, 4]);
    assert_eq!(s.list_backgrounds(other).len(), 1);
}

pub(crate) fn clear_audio_boundary_inclusive(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    for ts in [10, 20] {
        let mut n = NewUtterance::new(a, ChainKind::Listen, "k", ts);
        n.audio_path = Some(format!("{ts}.wav"));
        s.add_utterance(n).unwrap();
    }
    assert_eq!(s.clear_audio_up_to(10).unwrap(), vec!["10.wav".to_string()]);
    assert_eq!(s.clear_audio_up_to(10).unwrap(), Vec::<String>::new());
    assert_eq!(s.clear_audio_up_to(20).unwrap(), vec!["20.wav".to_string()]);
}

pub(crate) fn minutes_rounds_cursor_and_items(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    assert!(s.minutes_for_session(a).is_none());
    let m = s.ensure_minutes(a, 7).unwrap();
    assert_eq!(s.minutes_for_session(a).unwrap().id, m);
    let g = s.get_minutes(m).unwrap();
    assert_eq!(
        (g.cursor_utt_id, g.topics.as_str(), g.updated_at),
        (0, "[]", 7)
    );
    let ids = s
        .commit_minutes_round(MinutesCommit {
            minutes_id: m,
            new_cursor: 5,
            topics: Some("[\"预算\"]".into()),
            items: vec![
                NewItem {
                    kind: ItemKind::Todo,
                    text: "发邮件".into(),
                    src_utt_ids: vec![1, 2],
                },
                NewItem {
                    kind: ItemKind::Decision,
                    text: "通过".into(),
                    src_utt_ids: vec![],
                },
            ],
            round: 1,
            now: 100,
            delete_item_ids: Vec::new(),
        })
        .unwrap();
    assert_eq!(ids.len(), 2);
    let g = s.get_minutes(m).unwrap();
    assert_eq!(
        (g.cursor_utt_id, g.topics.as_str(), g.updated_at),
        (5, "[\"预算\"]", 100)
    );
    let items = s.list_items(m);
    assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), ids);
    assert_eq!(items[0].src_utt_ids, vec![1, 2]);
    assert_eq!(
        (items[0].kind, items[0].state, items[0].last_ref_round),
        (ItemKind::Todo, ItemState::Open, 1)
    );
    // 游标不能后退，且失败时不写入任何条目。
    let bad = s.commit_minutes_round(MinutesCommit {
        minutes_id: m,
        new_cursor: 4,
        topics: None,
        items: vec![NewItem {
            kind: ItemKind::Point,
            text: "x".into(),
            src_utt_ids: vec![],
        }],
        round: 2,
        now: 200,
        delete_item_ids: Vec::new(),
    });
    assert!(matches!(bad, Err(StoreError::Constraint(_))));
    assert_eq!(s.list_items(m).len(), 2);
    // topics=None 保留原值。
    s.commit_minutes_round(MinutesCommit {
        minutes_id: m,
        new_cursor: 5,
        topics: None,
        items: vec![],
        round: 2,
        now: 300,
        delete_item_ids: Vec::new(),
    })
    .unwrap();
    assert_eq!(s.get_minutes(m).unwrap().topics, "[\"预算\"]");
    s.set_item_state(ids[0], ItemState::Closed, 3).unwrap();
    let it = &s.list_items(m)[0];
    assert_eq!((it.state, it.last_ref_round), (ItemState::Closed, 3));
    assert_eq!(
        s.set_item_state(9999, ItemState::Open, 1),
        Err(StoreError::NotFound("minutes_item"))
    );
    assert_eq!(s.get_minutes(9999), Err(StoreError::NotFound("minutes")));
    assert_eq!(
        s.ensure_minutes(404, 1),
        Err(StoreError::NotFound("session"))
    );
}

/// 用户删条目与话题摘除是同一个提交：一起成功；删除目标不存在时话题也不写（整体回滚）。
pub(crate) fn minutes_delete_item_with_topics_is_atomic(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let m = s.ensure_minutes(a, 7).unwrap();
    let ids = s
        .commit_minutes_round(MinutesCommit {
            minutes_id: m,
            new_cursor: 0,
            topics: Some("[]".into()),
            items: vec![
                NewItem {
                    kind: ItemKind::Todo,
                    text: "一".into(),
                    src_utt_ids: vec![],
                },
                NewItem {
                    kind: ItemKind::Point,
                    text: "二".into(),
                    src_utt_ids: vec![],
                },
            ],
            round: 1,
            now: 100,
            delete_item_ids: Vec::new(),
        })
        .unwrap();
    let two = format!(
        r#"[{{"id":1,"title":"t","status":"current","summary":"","item_ids":[{},{}],"started_at":1,"user_edited":false}}]"#,
        ids[0], ids[1]
    );
    s.commit_minutes_round(MinutesCommit {
        minutes_id: m,
        new_cursor: 0,
        topics: Some(two),
        items: vec![],
        round: 2,
        now: 200,
        delete_item_ids: Vec::new(),
    })
    .unwrap();
    // 删除 + 话题摘除一起提交。
    let one = format!(
        r#"[{{"id":1,"title":"t","status":"current","summary":"","item_ids":[{}],"started_at":1,"user_edited":false}}]"#,
        ids[1]
    );
    s.commit_minutes_round(MinutesCommit {
        minutes_id: m,
        new_cursor: 0,
        topics: Some(one),
        items: vec![],
        round: 3,
        now: 300,
        delete_item_ids: vec![ids[0]],
    })
    .unwrap();
    assert_eq!(
        s.list_items(m).iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![ids[1]]
    );
    let topics = s.get_minutes(m).unwrap().topics;
    assert!(
        topics.contains(&format!("\"item_ids\":[{}]", ids[1])),
        "幸存条目应留在话题里：{topics}"
    );
    assert!(
        !topics.contains(&format!("\"item_ids\":[{},", ids[0])),
        "删掉的条目应从话题 item_ids 摘除：{topics}"
    );
    // 删除不存在的条目 → 整次提交失败，话题保持原样。
    let before = s.get_minutes(m).unwrap().topics;
    let bad = s.commit_minutes_round(MinutesCommit {
        minutes_id: m,
        new_cursor: 0,
        topics: Some("[]".into()),
        items: vec![],
        round: 4,
        now: 400,
        delete_item_ids: vec![9999],
    });
    assert!(matches!(bad, Err(StoreError::NotFound("minutes_item"))));
    assert_eq!(
        s.get_minutes(m).unwrap().topics,
        before,
        "失败的提交不写话题"
    );
    assert_eq!(s.list_items(m).len(), 1);
}

pub(crate) fn draft_roundtrip(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    assert!(s.load_draft(a).is_none());
    s.save_draft(a, "{\"a\":1}", 5).unwrap();
    s.save_draft(a, "{\"a\":2}", 6).unwrap();
    assert_eq!(s.load_draft(a), Some(("{\"a\":2}".to_string(), 6)));
    s.clear_draft(a);
    assert!(s.load_draft(a).is_none());
    assert_eq!(
        s.save_draft(404, "x", 1),
        Err(StoreError::NotFound("session"))
    );
}

fn iw(text: &str, round: i64) -> ItemWrite {
    ItemWrite {
        kind: ItemKind::Todo,
        text: text.into(),
        state: ItemState::Open,
        last_ref_round: round,
        src_utt_ids: vec![1, 2],
    }
}

pub(crate) fn minutes_item_user_ops(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let m = s.ensure_minutes(a, 1).unwrap();
    let i = s.insert_item(m, &iw("发周报", 1)).unwrap();
    let it = s.get_item(i).unwrap();
    assert_eq!((it.pinned, it.user_edited), (false, false));
    assert_eq!(it.src_utt_ids, vec![1, 2]);
    // 引擎同步覆盖文本与状态，不动用户标记
    s.set_item_pinned(i, true).unwrap();
    let mut w = iw("发周报给王经理", 2);
    w.state = ItemState::Closed;
    s.update_item(i, &w).unwrap();
    let it = s.get_item(i).unwrap();
    assert_eq!(
        (it.text.as_str(), it.state, it.pinned, it.user_edited),
        ("发周报给王经理", ItemState::Closed, true, false)
    );
    // 用户改文本：置 user_edited
    s.edit_item_text(i, "我改的").unwrap();
    let it = s.get_item(i).unwrap();
    assert_eq!((it.text.as_str(), it.user_edited), ("我改的", true));
    s.set_item_pinned(i, false).unwrap();
    assert!(!s.get_item(i).unwrap().pinned);
    s.delete_item(i).unwrap();
    assert_eq!(s.get_item(i), Err(StoreError::NotFound("minutes_item")));
    assert!(s.list_items(m).is_empty());
    assert_eq!(s.delete_item(i), Err(StoreError::NotFound("minutes_item")));
    assert_eq!(
        s.edit_item_text(404, "x"),
        Err(StoreError::NotFound("minutes_item"))
    );
}

pub(crate) fn speaker_backfill_ops(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let s0 = s.upsert_speaker(a, "spk0").unwrap();
    let s1 = s.upsert_speaker(a, "spk1").unwrap();
    let mut n = NewUtterance::new(a, ChainKind::Listen, "你好", 1);
    n.speaker_id = Some(s0);
    let u = s.add_utterance(n).unwrap();
    s.rename_speaker(s0, "王经理").unwrap();
    assert_eq!(s.list_speakers(a)[0].name_source.as_deref(), Some("user"));
    s.set_speaker_name(s0, None).unwrap();
    assert_eq!(s.list_speakers(a)[0].display_name, None);
    assert_eq!(
        s.list_speakers(a)[0].name_source,
        None,
        "恢复默认称呼清来源"
    );
    s.set_utterance_speaker(u, Some(s1)).unwrap();
    assert_eq!(s.get_utterance(u).unwrap().speaker_id, Some(s1));
    s.set_utterance_speaker(u, None).unwrap();
    assert_eq!(s.get_utterance(u).unwrap().speaker_id, None);
    // 跨会话归属被拒
    let b = s.create_session(sess(false)).unwrap();
    let sb = s.upsert_speaker(b, "spk0").unwrap();
    assert!(matches!(
        s.set_utterance_speaker(u, Some(sb)),
        Err(StoreError::Constraint(_))
    ));
    s.merge_speaker(s1, s0).unwrap();
    s.unmerge_speaker(s1).unwrap();
    let sp = s.list_speakers(a);
    assert!(sp.iter().all(|x| x.merged_into.is_none()));
    assert_eq!(s.unmerge_speaker(999), Err(StoreError::NotFound("speaker")));
}

/// v14（bl-09）：回填撤销日志的存取、上限、按会话清理与级联。
pub(crate) fn backfill_op_log_rules(s: &mut dyn Store) {
    assert_eq!(
        s.backfill_push(999, "x"),
        Err(StoreError::NotFound("session"))
    );
    let a = s.create_session(sess(false)).unwrap();
    let b = s.create_session(sess(false)).unwrap();
    let op1 = s.backfill_push(a, "{\"kind\":\"rename\"}").unwrap();
    let op2 = s.backfill_push(b, "{\"kind\":\"merge\"}").unwrap();
    assert_ne!(op1, op2, "op_id 唯一");
    assert_eq!(s.backfill_count(), 2);
    // 取出即删除；再取返回 None；payload 原样带回。
    let taken = s.backfill_take(op1).unwrap().unwrap();
    assert_eq!(taken.id, op1);
    assert_eq!(taken.session_id, a);
    assert_eq!(taken.payload, "{\"kind\":\"rename\"}");
    assert_eq!(s.backfill_take(op1).unwrap(), None);
    // 最近日志（跨重启重建撤销栈）：按 id 倒序、不删除、可按会话过滤。
    s.backfill_push(a, "y").unwrap();
    let recent = s.backfill_recent(None, 10);
    assert_eq!(recent.len(), 2, "{recent:?}");
    assert!(recent.windows(2).all(|w| w[0].id > w[1].id), "id 倒序");
    assert_eq!(recent[0].payload, "y");
    let only_b = s.backfill_recent(Some(b), 10);
    assert_eq!(only_b.len(), 1);
    assert_eq!(only_b[0].id, op2);
    assert_eq!(s.backfill_recent(None, 1).len(), 1, "limit 生效");
    assert_eq!(s.backfill_count(), 2, "读取不消耗日志（与 take 不同）");
    s.backfill_forget_session(a).unwrap();
    s.backfill_clear().unwrap();
    s.backfill_put_back(taken).unwrap();
    assert_eq!(s.backfill_take(op1).unwrap().unwrap().id, op1);
    // 上限：只留最新 100 条。
    for _ in 0..(BACKFILL_MAX_OPS + 5) {
        s.backfill_push(a, "x").unwrap();
    }
    assert_eq!(s.backfill_count(), u32::try_from(BACKFILL_MAX_OPS).unwrap());
    // 按会话清理。
    s.backfill_forget_session(a).unwrap();
    assert_eq!(s.backfill_count(), 0);
    // 删除会话级联清日志。
    let c = s.create_session(sess(false)).unwrap();
    s.backfill_push(c, "x").unwrap();
    assert_eq!(s.backfill_count(), 1);
    s.delete_session(c).unwrap();
    assert_eq!(s.backfill_count(), 0);
    // 清空全部。
    s.backfill_push(a, "x").unwrap();
    s.backfill_clear().unwrap();
    assert_eq!(s.backfill_count(), 0);
}

pub(crate) fn search_utterances_rules(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let b = s.create_session(sess(true)).unwrap();
    let mut u1 = NewUtterance::new(a, ChainKind::Listen, "The quarterly Budget review", 10);
    u1.translated = Some("季度预算评审".into());
    let u1 = s.add_utterance(u1).unwrap();
    let u2 = s
        .add_utterance(NewUtterance::new(a, ChainKind::Listen, "Next steps", 20))
        .unwrap();
    s.add_utterance(NewUtterance::new(b, ChainKind::Listen, "budget secret", 30))
        .unwrap();
    fn ids(s: &dyn Store, q: &str) -> Vec<i64> {
        s.search_utterances(q, 50)
            .into_iter()
            .map(|h| h.utterance_id)
            .collect()
    }
    assert_eq!(ids(s, "budget").len(), 2, "大小写不敏感，含另一场");
    assert_eq!(ids(s, "预算评审"), vec![u1], "命中译文");
    assert_eq!(ids(s, "预算"), vec![u1], "两字词走回退");
    assert_eq!(ids(s, "quarterly review"), vec![u1], "多词全部命中");
    assert_eq!(ids(s, "next"), vec![u2]);
    assert!(ids(s, "   ").is_empty());
    assert!(ids(s, "不存在的词").is_empty());
    assert!(ids(s, "100%_").is_empty(), "通配符按字面");
    assert_eq!(s.search_utterances("budget", 1).len(), 1, "limit 生效");
    // 新到旧
    let both = s.search_utterances("budget", 50);
    assert!(both[0].ts >= both[1].ts);
    // 编辑后索引随之更新；删除/清除后查不到
    s.edit_utterance(u1, EditField::Raw, "Revised plan", 40)
        .unwrap();
    assert!(!ids(s, "quarterly").contains(&u1));
    assert!(ids(s, "revised").contains(&u1));
    s.end_session(b, 50).unwrap();
    assert!(ids(s, "secret").is_empty(), "不保存的会话结束后正文已清");
    s.delete_session(a).unwrap();
    assert!(ids(s, "revised").is_empty());
    assert!(ids(s, "next").is_empty());
}

/// 搜索把当前启用术语表的词与「常被听成」当同一组等价形式（两向）；
/// 整表/词条停用或没有术语表时只按字面命中，行为与旧口径一致。
pub(crate) fn search_misheard_forms_rules(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let right = s
        .add_utterance(NewUtterance::new(
            a,
            ChainKind::Listen,
            "李雷 approved the plan",
            10,
        ))
        .unwrap();
    let heard = s
        .add_utterance(NewUtterance::new(
            a,
            ChainKind::Listen,
            "李磊 said the budget",
            20,
        ))
        .unwrap();
    let sibling = s
        .add_utterance(NewUtterance::new(a, ChainKind::Listen, "李蕾 joined", 30))
        .unwrap();
    let _plain = s
        .add_utterance(NewUtterance::new(a, ChainKind::Listen, "unrelated", 40))
        .unwrap();
    let en = s
        .add_utterance(NewUtterance::new(a, ChainKind::Listen, "Zefir works", 50))
        .unwrap();

    fn ids(s: &dyn Store, q: &str) -> Vec<i64> {
        s.search_utterances(q, 50)
            .into_iter()
            .map(|h| h.utterance_id)
            .collect()
    }

    // 无术语表：行为与旧口径一致（只按字面）。
    assert_eq!(ids(s, "李磊"), vec![heard], "无术语表时不扩展");
    assert_eq!(ids(s, "李雷"), vec![right]);

    let names = s
        .create_glossary_table("人名", GlossaryDirection::Peer, 1)
        .unwrap();
    s.add_glossary_word(&names.id, "李雷").unwrap();
    s.set_glossary_word(
        &names.id,
        "李雷",
        "Li Lei",
        &["李磊".into(), "李蕾".into()],
        true,
    )
    .unwrap();
    let products = s
        .create_glossary_table("产品", GlossaryDirection::Mine, 2)
        .unwrap();
    s.add_glossary_word(&products.id, "Zephyr").unwrap();
    s.set_glossary_word(&products.id, "Zephyr", "", &["Zefir".into()], true)
        .unwrap();

    // 两向 + 同一词条的兄弟写法都等价；2 字走 LIKE。
    assert_eq!(ids(s, "李雷"), vec![sibling, heard, right], "词→形式");
    assert_eq!(ids(s, "李磊"), vec![sibling, heard, right], "形式→词");
    assert_eq!(ids(s, "李蕾"), vec![sibling, heard, right], "兄弟形式等价");
    // ≥3 字走 FTS，同样两向；大小写不敏感。
    assert_eq!(ids(s, "Zephyr"), vec![en], "≥3 字词→形式");
    assert_eq!(ids(s, "Zefir"), vec![en], "≥3 字形式→词");
    assert_eq!(ids(s, "zephyr"), vec![en], "大小写不敏感");
    // 组间仍全部命中。
    assert_eq!(ids(s, "李磊 budget"), vec![heard], "多词全部命中");
    // 无关词不因等价组扩出命中。
    assert_eq!(ids(s, "项目"), Vec::<i64>::new());

    // 词条停用：不参与扩展。
    s.set_glossary_word(
        &names.id,
        "李雷",
        "Li Lei",
        &["李磊".into(), "李蕾".into()],
        false,
    )
    .unwrap();
    assert_eq!(ids(s, "李磊"), vec![heard], "词条停用后回到字面");
    assert_eq!(ids(s, "李雷"), vec![right]);
    // 整表停用：同样不参与扩展；重新启用后恢复。
    s.set_glossary_word(
        &names.id,
        "李雷",
        "Li Lei",
        &["李磊".into(), "李蕾".into()],
        true,
    )
    .unwrap();
    s.set_glossary_enabled(&names.id, false).unwrap();
    assert_eq!(ids(s, "李磊"), vec![heard], "整表停用后回到字面");
    s.set_glossary_enabled(&names.id, true).unwrap();
    assert_eq!(ids(s, "李磊"), vec![sibling, heard, right]);

    // 总结正文同一套等价组与回退口径。
    s.set_session_summary(a, "结论：李雷负责发布，Zephyr 上线", "test", "v1", 60, &[])
        .unwrap();
    assert_eq!(
        s.search_summaries("李磊", 50).len(),
        1,
        "总结的 2 字形式走 LIKE 扩展"
    );
    assert_eq!(
        s.search_summaries("Zefir", 50).len(),
        1,
        "总结的 ≥3 字形式走 FTS 扩展"
    );
    s.set_glossary_enabled(&names.id, false).unwrap();
    assert!(
        s.search_summaries("李磊", 50).is_empty(),
        "停用后总结也不扩展"
    );
}

/// 等价扩展有界——每组只保留「查询词 + 前 N 个形式」（保序），整条查询另有总预算；
/// 超出部分丢弃，SQL 占位符数不随词表规模增长，不会触发 SQLite 变量上限。
/// 组容量 N=512（与 `search.rs` 的常量一致）；11,000 个 1–2 字形式在旧实现下每条查询
/// 有 33,003 个占位符，超过 SQLite 默认 `SQLITE_MAX_VARIABLE_NUMBER = 32766`。
pub(crate) fn search_equivalence_is_bounded_rules(s: &mut dyn Store) {
    const N: usize = 512;
    const TOTAL: usize = 11_000;
    let form = |i: usize| {
        // 每个形式由同一个 CJK 码点重复两次组成：两两不互为子串；2 字走 LIKE（每形式 3 个占位符）。
        let c = char::from_u32(0x4E00 + i as u32).expect("CJK 码点");
        format!("{c}{c}")
    };
    let a = s.create_session(sess(false)).unwrap();
    let literal = s
        .add_utterance(NewUtterance::new(a, ChainKind::Listen, "dd QQ ww", 40))
        .unwrap();
    let inside = s
        .add_utterance(NewUtterance::new(
            a,
            ChainKind::Listen,
            &format!("aa {} zz", form(N - 1)),
            10,
        ))
        .unwrap();
    let outside = s
        .add_utterance(NewUtterance::new(
            a,
            ChainKind::Listen,
            &format!("bb {} yy", form(N)),
            20,
        ))
        .unwrap();
    let tail = s
        .add_utterance(NewUtterance::new(
            a,
            ChainKind::Listen,
            &format!("cc {} xx", form(TOTAL - 1)),
            30,
        ))
        .unwrap();
    let t = s
        .create_glossary_table("大词表", GlossaryDirection::Peer, 1)
        .unwrap();
    s.add_glossary_word(&t.id, "QQ").unwrap();
    let misheard: Vec<String> = (0..TOTAL).map(form).collect();
    s.set_glossary_word(&t.id, "QQ", "", &misheard, true)
        .unwrap();

    let ids: Vec<i64> = s
        .search_utterances("QQ", 50)
        .into_iter()
        .map(|h| h.utterance_id)
        .collect();
    assert!(ids.contains(&literal), "查询词本身必须命中");
    assert!(ids.contains(&inside), "第 N 个形式（最后一个保留）必须命中");
    assert!(
        !ids.contains(&outside),
        "第 N+1 个形式（第一个丢弃）不应命中"
    );
    assert!(!ids.contains(&tail), "尾部形式不应命中");

    // 组容量与占位符上界：1 个查询词 + N 个形式，1–2 字每个 3 个占位符。
    let groups = crate::search::expand_search_terms("QQ", &s.list_glossary_tables());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0][0], "QQ");
    assert_eq!(groups[0].len(), 1 + N);
    let placeholders: usize = groups
        .iter()
        .flatten()
        .map(|t| if t.chars().count() >= 3 { 2 } else { 3 })
        .sum();
    assert!(
        placeholders < 32766,
        "占位符 {placeholders} 必须低于 SQLite 默认上限"
    );
}

pub(crate) fn search_after_clear_all_is_empty(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    s.add_utterance(NewUtterance::new(
        a,
        ChainKind::Listen,
        "confidential words",
        1,
    ))
    .unwrap();
    assert_eq!(s.search_utterances("confidential", 5).len(), 1);
    s.clear_all().unwrap();
    assert!(s.search_utterances("confidential", 5).is_empty());
}

/// 词条里的词串（`words` 是结构体）。
pub(crate) fn word_texts(t: &GlossaryTable) -> Vec<String> {
    t.words.iter().map(|w| w.word.clone()).collect()
}

pub(crate) fn glossary_tables_rules(s: &mut dyn Store) {
    let peer = s
        .create_glossary_table("产品术语", GlossaryDirection::Peer, 1)
        .unwrap();
    assert_eq!(peer.direction, GlossaryDirection::Peer);
    assert!(peer.enabled, "新建表默认激活");
    assert!(peer.words.is_empty());
    let mine = s
        .create_glossary_table("人名", GlossaryDirection::Mine, 2)
        .unwrap();
    assert_eq!(mine.direction, GlossaryDirection::Mine);
    // 名字 1–20 字、不重名
    assert!(matches!(
        s.create_glossary_table("产品术语", GlossaryDirection::Both, 3),
        Err(StoreError::Constraint(_))
    ));
    assert!(matches!(
        s.create_glossary_table("   ", GlossaryDirection::Peer, 3),
        Err(StoreError::Constraint(_))
    ));
    assert!(matches!(
        s.create_glossary_table(&"长".repeat(21), GlossaryDirection::Peer, 3),
        Err(StoreError::Constraint(_))
    ));
    // 两个方向互不混：各自的词只在自己的表里
    s.add_glossary_word(&peer.id, "Zephyr").unwrap();
    s.add_glossary_word(&mine.id, "同传箱").unwrap();
    assert_eq!(
        word_texts(&s.get_glossary_table(&peer.id).unwrap()),
        vec!["Zephyr".to_string()]
    );
    assert_eq!(
        word_texts(&s.get_glossary_table(&mine.id).unwrap()),
        vec!["同传箱".to_string()]
    );
    // 同表同词幂等；保留加入顺序；空/超长拒绝
    let t = s.add_glossary_word(&peer.id, " Zephyr ").unwrap();
    assert_eq!(t.words.len(), 1);
    s.add_glossary_word(&peer.id, "Kubernetes").unwrap();
    assert_eq!(
        word_texts(&s.get_glossary_table(&peer.id).unwrap()),
        vec!["Zephyr".to_string(), "Kubernetes".to_string()]
    );
    assert!(matches!(
        s.add_glossary_word(&peer.id, "   "),
        Err(StoreError::Constraint(_))
    ));
    assert!(matches!(
        s.add_glossary_word(&peer.id, &"长".repeat(41)),
        Err(StoreError::Constraint(_))
    ));
    // 整表开关可多张同时启用；改名
    let a = s.set_glossary_enabled(&peer.id, false).unwrap();
    assert!(!a.enabled);
    assert!(s.get_glossary_table(&mine.id).unwrap().enabled);
    let r = s.rename_glossary_table(&peer.id, "产品名").unwrap();
    assert_eq!(r.name, "产品名");
    assert!(
        matches!(
            s.rename_glossary_table(&peer.id, "人名"),
            Err(StoreError::Constraint(_))
        ),
        "重名拒绝"
    );
    // 删词幂等
    s.remove_glossary_word(&peer.id, "Zephyr").unwrap();
    s.remove_glossary_word(&peer.id, "Zephyr").unwrap();
    assert_eq!(
        word_texts(&s.get_glossary_table(&peer.id).unwrap()),
        vec!["Kubernetes".to_string()]
    );
    // 每表 200 条上限（拒绝点）：此处只验证边界可表达
    for i in 1..GLOSSARY_WORDS_PER_TABLE_MAX {
        s.add_glossary_word(&peer.id, &format!("词{i}")).unwrap();
    }
    assert_eq!(
        s.get_glossary_table(&peer.id).unwrap().words.len(),
        GLOSSARY_WORDS_PER_TABLE_MAX
    );
    assert!(matches!(
        s.add_glossary_word(&peer.id, "再来一个"),
        Err(StoreError::Constraint("glossary_full"))
    ));
    // 被拒绝后不部分写入；同词在满额时仍然幂等、不占额外额度
    assert_eq!(
        s.get_glossary_table(&peer.id).unwrap().words.len(),
        GLOSSARY_WORDS_PER_TABLE_MAX
    );
    let t = s.add_glossary_word(&peer.id, "词1").unwrap();
    assert_eq!(t.words.len(), GLOSSARY_WORDS_PER_TABLE_MAX);
    // 其他表不受这张表满额影响
    let other = s
        .create_glossary_table("另一张", GlossaryDirection::Mine, 9)
        .unwrap();
    s.add_glossary_word(&other.id, "别的词").unwrap();
    assert_eq!(s.get_glossary_table(&other.id).unwrap().words.len(), 1);
    // 删一个后计数回落，可立即再加
    s.remove_glossary_word(&peer.id, "词1").unwrap();
    assert_eq!(
        s.get_glossary_table(&peer.id).unwrap().words.len(),
        GLOSSARY_WORDS_PER_TABLE_MAX - 1
    );
    let t = s.add_glossary_word(&peer.id, "再来一个").unwrap();
    assert_eq!(t.words.len(), GLOSSARY_WORDS_PER_TABLE_MAX);
    assert_eq!(t.words.last().map(|w| w.word.as_str()), Some("再来一个"));

    // 满额表原地改词：不占新槽，计数不变；顺序保持；旧词消失、新词出现
    let t = s.update_glossary_word(&peer.id, "词2", " 词2改 ").unwrap();
    assert_eq!(t.words.len(), GLOSSARY_WORDS_PER_TABLE_MAX);
    assert!(t.words.iter().any(|w| w.word == "词2改"));
    assert!(!t.words.iter().any(|w| w.word == "词2"));
    assert_eq!(
        s.get_glossary_table(&peer.id).unwrap().words,
        t.words,
        "改名不改变词条顺序"
    );
    // 改成同表已有词：拒绝，原词条保持
    assert_eq!(
        s.update_glossary_word(&peer.id, "词2改", "词3"),
        Err(StoreError::Constraint("glossary_word"))
    );
    assert_eq!(
        s.get_glossary_table(&peer.id).unwrap().words.len(),
        GLOSSARY_WORDS_PER_TABLE_MAX
    );
    // 不存在的旧词：报错，库不变
    assert_eq!(
        s.update_glossary_word(&peer.id, "没有这个词", "新词"),
        Err(StoreError::NotFound("glossary_word"))
    );
    // 新词空/超长：与加词同一校验
    assert_eq!(
        s.update_glossary_word(&peer.id, "词3", "   "),
        Err(StoreError::Constraint("glossary_word"))
    );
    assert_eq!(
        s.update_glossary_word(&peer.id, "词3", &"长".repeat(41)),
        Err(StoreError::Constraint("glossary_word"))
    );
    // 表不存在
    assert_eq!(
        s.update_glossary_word("g999", "词3", "新词"),
        Err(StoreError::NotFound("glossary_table"))
    );
}

/// 词条的目标译名 / 「常被听成」/ 逐词开关往返；新词缺省为空译名、空误听、启用。
pub(crate) fn glossary_word_detail_fields_roundtrip(s: &mut dyn Store) {
    let t = s
        .create_glossary_table("产品术语", GlossaryDirection::Peer, 1)
        .unwrap();
    let t = s.add_glossary_word(&t.id, "Zephyr").unwrap();
    assert_eq!(
        t.words[0],
        GlossaryWord {
            word: "Zephyr".into(),
            target: String::new(),
            misheard: Vec::new(),
            enabled: true,
        },
        "新词缺省：缺译名、无误听、启用"
    );
    let t = s
        .set_glossary_word(
            &t.id,
            "Zephyr",
            " 微风 ",
            &["Zefir".into(), "  ".into(), "Zefir".into(), "Zephir".into()],
            false,
        )
        .unwrap();
    assert_eq!(t.words[0].target, "微风");
    assert_eq!(
        t.words[0].misheard,
        vec!["Zefir".to_string(), "Zephir".to_string()]
    );
    assert!(!t.words[0].enabled);
    // 重新读取（SQLite 走 JSON 编解码）后仍一致
    let read = s.get_glossary_table(&t.id).unwrap();
    assert_eq!(read.words[0].target, "微风");
    assert_eq!(
        read.words[0].misheard,
        vec!["Zefir".to_string(), "Zephir".to_string()]
    );
    assert!(!read.words[0].enabled);
    // 改词保留译名/误听/开关
    let renamed = s
        .update_glossary_word(&t.id, "Zephyr", "Zephyr Pro")
        .unwrap();
    assert_eq!(renamed.words[0].word, "Zephyr Pro");
    assert_eq!(renamed.words[0].target, "微风");
    assert_eq!(renamed.words[0].misheard.len(), 2);
    assert!(!renamed.words[0].enabled);
    // 空译名可显式写回（用户清空译名 = 该行不再发送）
    let cleared = s
        .set_glossary_word(&t.id, "Zephyr Pro", "", &[], true)
        .unwrap();
    assert_eq!(cleared.words[0].target, "");
    assert!(cleared.words[0].misheard.is_empty());
    assert!(cleared.words[0].enabled);
    // 词不存在：报错且库不变（不增删词条）
    assert_eq!(
        s.set_glossary_word(&t.id, "没有这个词", "x", &[], true),
        Err(StoreError::NotFound("glossary_word"))
    );
    assert_eq!(s.get_glossary_table(&t.id).unwrap().words.len(), 1);
    assert_eq!(
        s.set_glossary_word("g999", "Zephyr Pro", "x", &[], true),
        Err(StoreError::NotFound("glossary_table"))
    );
}

pub(crate) fn glossary_delete_keeps_history_and_at_least_one_table(s: &mut dyn Store) {
    let session = s.create_session(sess(false)).unwrap();
    let peer = s
        .create_glossary_table("产品术语", GlossaryDirection::Peer, 1)
        .unwrap();
    s.add_glossary_word(&peer.id, "Zephyr").unwrap();
    let mine = s
        .create_glossary_table("人名", GlossaryDirection::Mine, 2)
        .unwrap();
    s.delete_glossary_table(&peer.id).unwrap();
    assert_eq!(
        s.get_glossary_table(&peer.id).unwrap_err(),
        StoreError::NotFound("glossary_table")
    );
    assert_eq!(s.list_glossary_tables().len(), 1);
    // 删表不影响历史
    s.add_utterance(NewUtterance::new(session, ChainKind::Listen, "hello", 1))
        .unwrap();
    assert_eq!(s.list_utterances(session).len(), 1);
    // 至少保留一张表
    assert!(matches!(
        s.delete_glossary_table(&mine.id),
        Err(StoreError::Constraint("glossary_last_table"))
    ));
    assert_eq!(
        s.delete_glossary_table("missing"),
        Err(StoreError::NotFound("glossary_table"))
    );
}

/// 逐句方案标注独立落库（同一场混源不合并成单标签），并按会话分别计数。
/// 旧调用点（`NewUtterance::new`）缺省为本地，读回不丢字段。
pub(crate) fn utterance_scheme_per_line_and_counts(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let b = s.create_session(sess(false)).unwrap();
    // 同一场：本地 → 云端 → 本地（先云后回本地），逐句各是各的。
    let u1 = s
        .add_utterance(NewUtterance::new(a, ChainKind::Listen, "本地一", 1))
        .unwrap();
    let mut cloud = NewUtterance::new(a, ChainKind::Listen, "云端一", 2);
    cloud.source = SourceTag::cloud("gemini", Some("translate".into()));
    let u2 = s.add_utterance(cloud).unwrap();
    let mut back = NewUtterance::new(a, ChainKind::Listen, "回本地", 3);
    back.source = SourceTag::local();
    let u3 = s.add_utterance(back).unwrap();
    let mut doubao = NewUtterance::new(b, ChainKind::Listen, "豆包", 4);
    doubao.source = SourceTag::cloud("doubao", None);
    s.add_utterance(doubao).unwrap();

    let la = s.list_utterances(a);
    let by_id = |id: i64| la.iter().find(|u| u.id == id).unwrap();
    assert_eq!(by_id(u1).scheme, UtteranceScheme::Local);
    assert_eq!(by_id(u1).provider, None);
    assert_eq!(by_id(u2).scheme, UtteranceScheme::Cloud);
    assert_eq!(by_id(u2).provider.as_deref(), Some("gemini"));
    assert_eq!(by_id(u2).mode.as_deref(), Some("translate"));
    assert_eq!(
        by_id(u3).scheme,
        UtteranceScheme::Local,
        "回到本地后逐句仍是本地，不得被会话内其它云端句覆盖"
    );
    assert_eq!(by_id(u3).provider, None);
    let lb = s.list_utterances(b);
    assert_eq!(lb[0].scheme, UtteranceScheme::Cloud);
    assert_eq!(lb[0].provider.as_deref(), Some("doubao"));
    assert_eq!(lb[0].mode, None);

    let counts = s.utterance_scheme_counts();
    assert_eq!(
        counts.get(&a).copied().unwrap_or_default(),
        SchemeCounts { local: 2, cloud: 1 },
        "混源会话逐句计数，不取众数"
    );
    assert_eq!(
        counts.get(&b).copied().unwrap_or_default(),
        SchemeCounts { local: 0, cloud: 1 }
    );
    assert_eq!(s.utterance_counts().get(&a).copied(), Some(3));
}

pub(crate) fn cloud_usage_rules_and_clear(s: &mut dyn Store) {
    let a = s.create_session(sess(false)).unwrap();
    let doubao = s
        .add_cloud_usage(NewCloudUsage {
            session_id: Some(a),
            ts: 10,
            provider: "doubao".into(),
            mode: Some("s2s".into()),
            audio_ms: 3000,
            in_tokens: 0,
            out_tokens: 0,
        })
        .unwrap();
    let gemini = s
        .add_cloud_usage(NewCloudUsage {
            session_id: None,
            ts: 20,
            provider: "gemini".into(),
            mode: None,
            audio_ms: 0,
            in_tokens: 120,
            out_tokens: 80,
        })
        .unwrap();
    assert!(matches!(
        s.add_cloud_usage(NewCloudUsage {
            session_id: Some(a),
            ts: 30,
            provider: "gemini".into(),
            mode: None,
            audio_ms: -1,
            in_tokens: 0,
            out_tokens: 0,
        }),
        Err(StoreError::Constraint(_))
    ));
    assert_eq!(
        s.add_cloud_usage(NewCloudUsage {
            session_id: Some(404),
            ts: 30,
            provider: "gemini".into(),
            mode: None,
            audio_ms: 1,
            in_tokens: 0,
            out_tokens: 0,
        }),
        Err(StoreError::NotFound("session"))
    );
    // 句末/断连把累计值刷进建连时建的那一行（calls 仍是真实建连次数）。
    s.update_cloud_usage(doubao, 3200, 0, 0).unwrap();
    s.update_cloud_usage(gemini, 0, 150, 90).unwrap();
    assert!(matches!(
        s.update_cloud_usage(doubao, -1, 0, 0),
        Err(StoreError::Constraint(_))
    ));
    assert_eq!(
        s.update_cloud_usage(9_999, 1, 0, 0),
        Err(StoreError::NotFound("cloud_usage"))
    );
    let rows = s.list_cloud_usage();
    assert_eq!(rows.len(), 2, "精确逐条记录，不做估算或合并");
    assert_eq!(
        (
            rows[0].provider.as_str(),
            rows[0].mode.as_deref(),
            rows[0].audio_ms
        ),
        ("doubao", Some("s2s"), 3200)
    );
    assert_eq!(
        (rows[1].in_tokens, rows[1].out_tokens, rows[1].audio_ms),
        (150, 90, 0)
    );
    // 清用量同时清云端行；会话与历史不受影响。
    let b = s.create_session(sess(false)).unwrap();
    s.add_cloud_usage(NewCloudUsage {
        session_id: Some(b),
        ts: 40,
        provider: "gemini".into(),
        mode: None,
        audio_ms: 0,
        in_tokens: 1,
        out_tokens: 1,
    })
    .unwrap();
    assert_eq!(s.clear_usage().unwrap(), 3);
    assert!(s.list_cloud_usage().is_empty());
    assert_eq!(s.list_sessions().len(), 2);
    assert_eq!(s.clear_usage().unwrap(), 0, "幂等");
    // 删除会话级联清掉它的云端行。
    s.add_cloud_usage(NewCloudUsage {
        session_id: Some(a),
        ts: 50,
        provider: "gemini".into(),
        mode: None,
        audio_ms: 0,
        in_tokens: 5,
        out_tokens: 5,
    })
    .unwrap();
    s.delete_session(a).unwrap();
    assert!(s.list_cloud_usage().is_empty(), "会话删除级联清云端用量");
}

/// 展开为 `#[test]` 集合；`$mk` 每个用例各求值一次，得到全新的空库。
macro_rules! contract_suite {    ($mk:expr) => {
        contract_suite!(@each $mk;
            fk_and_unique,
            session_roundtrip,
            end_reason_roundtrip,
            rename_session_rules,
            session_summary_roundtrip_and_search,
            seq_monotonic_and_ordering,
            utterance_fields_roundtrip,
            backfill_translation_and_status,
            clear_context_keeps_history_and_cancel_excludes,
            edits_recorded,
            translation_edit_trace_and_alias_search,
            translation_edit_batch,
            speaker_merge_rules,
            heartbeat_interrupt_detection,
            interrupt_with_lock_ignores_timeout_and_overflow,
            interruption_fields_roundtrip,
            no_save_purges_text_on_end,
            purge_session_body_is_idempotent,
            usage_rules_and_clear,
            delete_cascades_and_clear_all_returns_audio,
            background_keeps_three,
            clear_audio_boundary_inclusive,
            clear_audio_paths_drops_only_named_references,
            minutes_rounds_cursor_and_items,
            minutes_delete_item_with_topics_is_atomic,
            draft_roundtrip,
            minutes_item_user_ops,
            speaker_backfill_ops,
            backfill_op_log_rules,
            search_utterances_rules,
            search_misheard_forms_rules,
            search_equivalence_is_bounded_rules,
            search_after_clear_all_is_empty,
            glossary_tables_rules,
            glossary_word_detail_fields_roundtrip,
            glossary_delete_keeps_history_and_at_least_one_table,
            utterance_scheme_per_line_and_counts,
            cloud_usage_rules_and_clear
        );
    };
    (@each $mk:expr; $($name:ident),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                let mut s = $mk;
                $crate::contract::$name(&mut s);
            }
        )+
    };
}
pub(crate) use contract_suite;
