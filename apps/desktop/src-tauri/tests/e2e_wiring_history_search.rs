//! 历史搜索同音/听错形式真实装配：真实 `SqliteStore` 文件库（完整迁移链、重开库）与
//! 真实 `MemoryStore` 都经真实 `history_svc::search` 走一遍，验证：
//! 搜误听形式命中写对的句子、搜正确词命中误听句、无词表/停用时行为与旧口径一致。
//! 不 mock 存储；查询词与命中文本不写日志。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_app::composition::history_svc as h;
use ptt_store::{
    ChainKind, GlossaryDirection, MemoryStore, NewSession, NewUtterance, SqliteStore, Store, Tier,
};

fn open_session(s: &mut dyn Store) -> i64 {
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

fn add(s: &mut dyn Store, sid: i64, raw: &str, translated: Option<&str>, ts: i64) -> i64 {
    let mut u = NewUtterance::new(sid, ChainKind::Listen, raw, ts);
    u.translated = translated.map(str::to_string);
    s.add_utterance(u).unwrap()
}

/// 一场三句：写对的名字、被听错的名字、无关句。
fn seed_lines(s: &mut dyn Store) -> (i64, i64, i64) {
    let sid = open_session(s);
    let right = add(s, sid, "李雷 approved the plan", Some("李雷批准了计划"), 10);
    let heard = add(s, sid, "李磊 said the budget", Some("李磊说了预算"), 20);
    let _unrelated = add(s, sid, "unrelated small talk", None, 30);
    (sid, right, heard)
}

fn add_misheard_glossary(s: &mut dyn Store, enabled: bool) -> String {
    let t = s
        .create_glossary_table("人名", GlossaryDirection::Peer, 1)
        .unwrap();
    s.add_glossary_word(&t.id, "李雷").unwrap();
    s.set_glossary_word(&t.id, "李雷", "Li Lei", &["李磊".into()], enabled)
        .unwrap();
    t.id
}

fn utterance_ids(hits: &[ptt_app::dto::SearchHitDto]) -> Vec<i64> {
    let mut ids: Vec<i64> = hits.iter().filter_map(|x| x.utterance_id).collect();
    ids.sort_unstable();
    ids
}

#[test]
fn sqlite_file_db_search_expands_misheard_forms_and_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap(); // 真实文件库：完整迁移链
    let (sid, right, heard) = seed_lines(&mut s);

    // 无术语表：只按字面命中（旧口径）。
    assert_eq!(utterance_ids(&h::search(&s, "李磊", 200)), vec![heard]);
    assert_eq!(utterance_ids(&h::search(&s, "李雷", 200)), vec![right]);

    let table_id = add_misheard_glossary(&mut s, true);
    // 搜误听形式命中写对的句子；搜正确词命中误听句。返回的是当前 raw/translated。
    for q in ["李磊", "李雷"] {
        let hits = h::search(&s, q, 200);
        assert_eq!(utterance_ids(&hits), vec![right, heard], "两向命中：{q}");
        assert!(hits
            .iter()
            .all(|x| x.kind == "utterance" && x.session_id == sid));
    }
    let via_misheard = h::search(&s, "李磊", 200);
    let correct_hit = via_misheard
        .iter()
        .find(|x| x.utterance_id == Some(right))
        .expect("写对的句子应被误听形式搜到");
    assert_eq!(correct_hit.raw, "李雷 approved the plan");
    assert_eq!(correct_hit.translated.as_deref(), Some("李雷批准了计划"));
    // 多词仍全部命中。
    assert_eq!(
        utterance_ids(&h::search(&s, "李磊 budget", 200)),
        vec![heard]
    );

    // 总结正文也按同一套等价组命中。
    s.set_session_summary(sid, "结论：李雷负责发布", "test", "v1", 40, &[])
        .unwrap();
    let hits = h::search(&s, "李磊", 200);
    assert_eq!(hits.len(), 3, "两句原文 + 一篇总结");
    assert_eq!(hits.iter().filter(|x| x.kind == "summary").count(), 1);

    // 重开库：术语表与命中都在（真实落库，不是内存状态）。
    drop(s);
    let s = SqliteStore::open(&path).unwrap();
    assert_eq!(
        utterance_ids(&h::search(&s, "李磊", 200)),
        vec![right, heard]
    );

    // 整表停用：回到字面命中，行为与无词表一致。
    let mut s = s;
    s.set_glossary_enabled(&table_id, false).unwrap();
    assert_eq!(utterance_ids(&h::search(&s, "李磊", 200)), vec![heard]);
    assert_eq!(utterance_ids(&h::search(&s, "李雷", 200)), vec![right]);
    assert_eq!(
        h::search(&s, "李磊", 200)
            .iter()
            .filter(|x| x.kind == "summary")
            .count(),
        0,
        "停用后总结也不扩展"
    );
}

#[test]
fn memory_store_search_expands_misheard_forms_and_keeps_old_behavior_without_glossary() {
    let mut s = MemoryStore::new();
    let (_, right, heard) = seed_lines(&mut s);

    assert_eq!(utterance_ids(&h::search(&s, "李磊", 200)), vec![heard]);
    assert_eq!(utterance_ids(&h::search(&s, "李雷", 200)), vec![right]);

    let table_id = add_misheard_glossary(&mut s, true);
    assert_eq!(
        utterance_ids(&h::search(&s, "李磊", 200)),
        vec![right, heard]
    );
    assert_eq!(
        utterance_ids(&h::search(&s, "李雷", 200)),
        vec![right, heard]
    );

    s.set_glossary_enabled(&table_id, false).unwrap();
    assert_eq!(utterance_ids(&h::search(&s, "李磊", 200)), vec![heard]);
    assert_eq!(utterance_ids(&h::search(&s, "李雷", 200)), vec![right]);
}
