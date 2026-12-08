//! P0b（SPEC-MT-02）话题结构：真实 `SqliteStore`（完整迁移链、文件库）+ 真实 `MinutesDriver`
//! + 逐轮脚本化的假 LLM。时钟固定注入，不真实等待。
//!
//! 场景：`MT-7` 话题分组与未归类；`MT-8` 用户改名不被 3 轮覆盖且重启仍在（`user_edited`），
//! `summary` 仍可更新，`recent_closed` 命中刚关闭的话题；`MT-9` 删除话题后条目变未归类；
//! `MT-10` 会议标题；`MT-11` 前后端导出逐字一致；`MT-12` 13 个话题合并最旧两个；
//! `MT-13` 只读/关闭纪要。另含 trap：重启后 `current + ≥1 closed` 的 DTO 完全一致。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{ok_json_reply, rig, Opts};
use ptt_app::composition::history_svc as h;
use ptt_app::composition::minutes_svc::{MinutesDriver, RefreshResult};
use ptt_app::dto::MinutesFormat;
use ptt_app::listen::fakes::wait_until;
use ptt_minutes::{
    BoxFuture, LlmError, LlmRequest, MinutesConfig, MinutesLlm, RoundOutcome, Topic,
};
use ptt_store::store::MinutesCommit;
use ptt_store::{
    ChainKind, ItemKind, ItemWrite, NewSession, NewUtterance, SqliteStore, Store, Tier,
};
use serde_json::{json, Value};
use std::sync::Mutex;
use tauri::Manager;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::Mock;

/// 逐轮返回预设输出的假 LLM；同时记下每轮请求。
struct Scripted {
    replies: Mutex<Vec<String>>,
    calls: Mutex<Vec<LlmRequest>>,
}

impl Scripted {
    fn new(replies: Vec<String>) -> Self {
        Self {
            replies: Mutex::new(replies),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl MinutesLlm for Scripted {
    fn complete<'a>(&'a self, req: &'a LlmRequest) -> BoxFuture<'a, Result<String, LlmError>> {
        self.calls.lock().unwrap().push(req.clone());
        let r = {
            let mut g = self.replies.lock().unwrap();
            if g.is_empty() {
                Ok("[]".to_string())
            } else {
                Ok(g.remove(0))
            }
        };
        Box::pin(async move { r })
    }
}

fn round(ops: Value, topics: Option<Value>, title: Option<&str>) -> String {
    let mut o = json!({ "ops": ops, "terms": [] });
    if let Some(t) = topics {
        o["topics"] = t;
    }
    if let Some(t) = title {
        o["title"] = json!(t);
    }
    o.to_string()
}

fn cfg(enabled: bool) -> MinutesConfig {
    MinutesConfig {
        enabled,
        ..MinutesConfig::default()
    }
}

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

fn feed(s: &mut SqliteStore, sid: i64, ts: i64, text: &str) {
    let mut u = NewUtterance::new(sid, ChainKind::Listen, text, ts);
    u.translated = Some(format!("译:{text}"));
    s.add_utterance(u).unwrap();
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
}

fn stored_topics(s: &dyn Store, sid: i64) -> Value {
    let raw = s
        .minutes_for_session(sid)
        .map_or_else(|| "[]".to_string(), |m| m.topics);
    serde_json::from_str(&raw).unwrap_or_else(|_| json!([]))
}

fn view_topics(s: &dyn Store, sid: i64) -> Value {
    let v = serde_json::to_value(h::minutes_view(s, sid, true, true, 0).unwrap()).unwrap();
    v.get("topics").cloned().unwrap_or(Value::Null)
}

/// 直接往库里写话题（模拟上一版本/重启前已经落库的数据）。
fn seed_topics(s: &mut SqliteStore, sid: i64, topics: Value, now: i64) {
    let mid = s.ensure_minutes(sid, now).unwrap();
    let cursor = s.get_minutes(mid).unwrap().cursor_utt_id;
    s.commit_minutes_round(MinutesCommit {
        minutes_id: mid,
        new_cursor: cursor,
        topics: Some(topics.to_string()),
        items: Vec::new(),
        round: 1,
        now,
        delete_item_ids: Vec::new(),
    })
    .unwrap();
}

fn seed_item(s: &mut SqliteStore, sid: i64, kind: ItemKind, text: &str, now: i64) -> i64 {
    let mid = s.ensure_minutes(sid, now).unwrap();
    s.insert_item(
        mid,
        &ItemWrite {
            kind,
            text: text.into(),
            state: ptt_store::ItemState::Open,
            last_ref_round: 1,
            src_utt_ids: vec![],
        },
    )
    .unwrap()
}

/// MT-7：开放新话题、条目归属当前话题、未归类条目单独成组；`topics[0]` 恒为当前。
/// 未归类来自“还没有任何话题时创建的条目”（旧数据 / 话题开始前），之后不会被重新归属。
#[test]
fn mt7_topics_group_items_and_untagged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);
    let llm = Scripted::new(vec![
        // 还没有话题：条目未归类。
        round(
            json!([{"op":"add","kind":"decision","text":"采用方案B"}]),
            None,
            None,
        ),
        round(
            json!([{"op":"add","kind":"point","text":"预算先过"}]),
            Some(json!([{"op":"open","title":"预算评审"}])),
            None,
        ),
        round(
            json!([{"op":"add","kind":"todo","text":"周五发版"}]),
            Some(json!([{"op":"open","title":"发布计划"}])),
            None,
        ),
    ]);
    let rt = rt();
    for (i, ts) in [10_000, 70_000, 130_000].iter().enumerate() {
        feed(&mut s, sid, *ts, &format!("第{}轮", i + 1));
        d.ingest(&s, *ts);
        assert!(matches!(
            rt.block_on(d.run(&llm, *ts, true)),
            Some(RoundOutcome::Applied { .. })
        ));
        d.persist(&mut s, *ts).unwrap();
    }

    let v = h::minutes_view(&s, sid, true, true, 0).unwrap();
    assert_eq!(v.topics.len(), 2, "两个话题：当前 + 已结束");
    assert_eq!(v.topics[0].title, "发布计划");
    assert_eq!(v.topics[0].status, "current", "current 永远是 topics[0]");
    assert_eq!(v.topics[1].title, "预算评审");
    assert_eq!(v.topics[1].status, "closed");

    let by_text = |t: &str| v.items.iter().find(|i| i.text == t).unwrap().id;
    assert_eq!(v.topics[0].item_ids, vec![by_text("周五发版")]);
    assert_eq!(v.topics[1].item_ids, vec![by_text("预算先过")]);
    let untagged = by_text("采用方案B");
    assert!(
        v.topics.iter().all(|t| !t.item_ids.contains(&untagged)),
        "未归类条目不属于任何话题"
    );
    assert_eq!(v.items.len(), 3, "条目一个不丢");
}

/// 附加（SPEC-MT-02）：非法 `open` 标题（空串 / 超 14 字素）整条忽略——不建无标题话题，
/// 当前话题不变；本轮新建条目仍挂到原当前话题，整轮照常 `Applied`。
#[test]
fn mt_p0b_open_invalid_title_keeps_current() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);
    let too_long = "长".repeat(15);
    let llm = Scripted::new(vec![
        round(
            json!([{"op":"add","kind":"point","text":"第一轮要点"}]),
            Some(json!([{"op":"open","title":"预算评审"}])),
            None,
        ),
        round(
            json!([{"op":"add","kind":"point","text":"第二轮要点"}]),
            Some(json!([{"op":"open","title":""}])),
            None,
        ),
        round(
            json!([{"op":"add","kind":"point","text":"第三轮要点"}]),
            Some(json!([{"op":"open","title":too_long}])),
            None,
        ),
    ]);
    let rt = rt();
    for (i, ts) in [10_000, 70_000, 130_000].iter().enumerate() {
        feed(&mut s, sid, *ts, &format!("第{}轮", i + 1));
        d.ingest(&s, *ts);
        assert!(matches!(
            rt.block_on(d.run(&llm, *ts, true)),
            Some(RoundOutcome::Applied { .. })
        ));
        d.persist(&mut s, *ts).unwrap();
    }

    let v = h::minutes_view(&s, sid, true, true, 0).unwrap();
    assert_eq!(v.topics.len(), 1, "非法 open 不建新话题");
    assert_eq!(v.topics[0].title, "预算评审", "当前话题标题不被替换");
    assert_eq!(v.topics[0].status, "current");
    assert_eq!(v.topics[0].item_ids.len(), 3, "三轮条目都挂到原当前话题");
    assert_eq!(d.fail_streak(), 0, "非法 open 不加 fail_streak");
}

/// MT-8（模型侧）：用户改过的标题不被模型覆盖，`summary` 仍更新；`recent_closed` 命中刚关闭的话题。
#[test]
fn mt8_user_edited_title_kept_and_recent_closed_update() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    // 重启前：当前话题已被用户改名（user_edited=true），另有一条已结束话题。
    seed_topics(
        &mut s,
        sid,
        json!([
            {"id":2,"title":"用户改名","status":"current","summary":"","item_ids":[],"started_at":70,"user_edited":true},
            {"id":1,"title":"旧话题","status":"closed","summary":"","item_ids":[],"started_at":10,"user_edited":false}
        ]),
        100,
    );
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);
    let llm = Scripted::new(vec![
        round(
            json!([]),
            Some(
                json!([{"op":"update","target":"current","title":"模型改名","summary":"当前摘要"}]),
            ),
            None,
        ),
        round(json!([]), Some(json!([{"op":"close"}])), None),
        round(
            json!([]),
            Some(
                json!([{"op":"update","target":"recent_closed","title":"也不该改","summary":"刚关闭摘要"}]),
            ),
            None,
        ),
    ]);
    let rt = rt();
    for ts in [10_000, 70_000] {
        feed(&mut s, sid, ts, "内容");
        d.ingest(&s, ts);
        assert!(matches!(
            rt.block_on(d.run(&llm, ts, true)),
            Some(RoundOutcome::Applied { .. })
        ));
        d.persist(&mut s, ts).unwrap();
    }
    let v = view_topics(&s, sid);
    assert_eq!(
        v[0]["title"],
        json!("用户改名"),
        "用户改过的标题不被模型覆盖"
    );
    assert_eq!(v[0]["summary"], json!("当前摘要"), "summary 仍可更新");
    assert_eq!(v[0]["user_edited"], json!(true));
    assert_eq!(v[0]["status"], json!("closed"), "close 后变已结束");

    // 第三条：update.target=recent_closed 命中刚关闭的那条。
    feed(&mut s, sid, 130_000, "内容");
    d.ingest(&s, 130_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 130_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 130_000).unwrap();
    let v = view_topics(&s, sid);
    let just_closed = v
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["status"] == json!("closed") && t["title"] == json!("用户改名"))
        .expect("刚关闭的话题仍在");
    assert_eq!(just_closed["summary"], json!("刚关闭摘要"));
    assert_eq!(
        just_closed["title"],
        json!("用户改名"),
        "user_edited 仍只收 summary"
    );

    // 重启后：标题 / user_edited / summary 全在。
    drop(d);
    drop(s);
    let s2 = SqliteStore::open(&path).unwrap();
    let after = view_topics(&s2, sid);
    let kept = after
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["title"] == json!("用户改名"))
        .unwrap();
    assert_eq!(kept["user_edited"], json!(true));
    assert_eq!(kept["summary"], json!("刚关闭摘要"));
}

/// MT-12：13 个话题 → 合并最旧两个；复用较旧 id、条目并集去重、标题「前面的话题」、总数 -1。
#[test]
fn mt12_thirteen_topics_merge_oldest_two() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let item = seed_item(&mut s, sid, ItemKind::Point, "旧条目", 100);
    // current(id 13) + 12 个 closed（id 12..1，按 newest-closed first）。
    let mut topics = vec![
        json!({"id":13,"title":"当前","status":"current","summary":"","item_ids":[],"started_at":1300,"user_edited":false}),
    ];
    for id in (1..=12).rev() {
        let item_ids = if id == 1 || id == 2 {
            json!([item])
        } else {
            json!([])
        };
        topics.push(json!({"id":id,"title":format!("话题{id}"),"status":"closed","summary":if id==2 {"较新摘要"} else if id==1 {"较旧摘要"} else {""},"item_ids":item_ids,"started_at":id*100,"user_edited":false}));
    }
    seed_topics(&mut s, sid, Value::Array(topics), 100);
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);
    let llm = Scripted::new(vec![round(json!([]), None, None)]);
    feed(&mut s, sid, 10_000, "内容");
    d.ingest(&s, 10_000);
    assert!(matches!(
        rt().block_on(d.run(&llm, 10_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 10_000).unwrap();

    let v = view_topics(&s, sid);
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 12, "13 → 合并一次 → 12");
    assert_eq!(arr[0]["title"], json!("当前"), "当前不参与合并");
    let merged = arr.last().unwrap();
    assert_eq!(merged["id"], json!(1), "复用较旧的 id");
    assert_eq!(merged["title"], json!("前面的话题"));
    assert_eq!(merged["summary"], json!("较新摘要"), "summary 取第一个非空");
    assert_eq!(merged["item_ids"], json!([item]), "item_ids 并集去重");
    // 条目总数不变。
    assert_eq!(
        h::minutes_view(&s, sid, true, true, 0).unwrap().items.len(),
        1
    );
}

/// 竞争场景（review）：12 条话题时用户删掉最旧的 A，同时模型 `open` 新话题。
/// 对齐必须在「上限合并」之前：否则 A 与 B 会先合并成 A 的 id，再按库删 A 时连 B 的条目一起丢。
#[test]
fn mt12_delete_oldest_while_model_opens_new_topic_keeps_next_oldest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let a_item = seed_item(&mut s, sid, ItemKind::Point, "A 的条目", 100);
    let b_item = seed_item(&mut s, sid, ItemKind::Point, "B 的条目", 100);
    // current(id 12) + 11 个 closed（11..1，newest-closed first），A=1、B=2 各带一个条目。
    let mut topics = vec![
        json!({"id":12,"title":"当前","status":"current","summary":"","item_ids":[],"started_at":1200,"user_edited":false}),
    ];
    for id in (1..=11).rev() {
        let item_ids = if id == 1 {
            json!([a_item])
        } else if id == 2 {
            json!([b_item])
        } else {
            json!([])
        };
        topics.push(json!({"id":id,"title":format!("话题{id}"),"status":"closed","summary":"","item_ids":item_ids,"started_at":id*100,"user_edited":false}));
    }
    seed_topics(&mut s, sid, Value::Array(topics), 100);
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);

    // 用户在库里删掉最旧的 A：命令层已写库，但引擎还没看到（正是竞争窗口）。
    h::delete_topic(&mut s, sid, 1).unwrap();
    assert_eq!(stored_topics(&s, sid).as_array().unwrap().len(), 11);

    // 同一窗口里模型开了新话题：引擎内 13 条（当前 + 12 closed）。
    let llm = Scripted::new(vec![round(
        json!([]),
        Some(json!([{"op":"open","title":"新话题"}])),
        None,
    )]);
    feed(&mut s, sid, 10_000, "内容");
    d.ingest(&s, 10_000);
    assert!(matches!(
        rt().block_on(d.run(&llm, 10_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 10_000).unwrap();

    let v = view_topics(&s, sid);
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 12, "先删 A 再合并预算 → 12 条，不需要合并");
    assert_eq!(arr[0]["title"], json!("新话题"), "新话题是当前");
    assert!(
        arr.iter().all(|t| t["id"] != json!(1)),
        "用户删掉的 A 不得被合并逻辑重新写回"
    );
    let b = arr
        .iter()
        .find(|t| t["id"] == json!(2))
        .expect("B（下一个最旧）必须还在");
    assert_eq!(b["title"], json!("话题2"), "B 没有被合并/删除");
    assert_eq!(b["item_ids"], json!([b_item]), "B 的条目归属保住了");
    // 条目行一个不少：A 的条目变未归类，B 的仍在 B 下。
    let view = h::minutes_view(&s, sid, true, true, 0).unwrap();
    assert_eq!(view.items.len(), 2);
    assert!(view.items.iter().any(|i| i.id == a_item));
    assert!(view.items.iter().any(|i| i.id == b_item));
}

/// trap：current + 至少一条 closed，重启重开库、重建驱动后 `minutes_get.topics[]` 完全一致
/// （数量、顺序、id、started_at、user_edited、item_ids），current 仍在最前。
#[test]
fn restart_keeps_current_and_closed_identical() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let item = seed_item(&mut s, sid, ItemKind::Todo, "条目", 100);
    let seeded = json!([
        {"id":2,"title":"当前","status":"current","summary":"现摘要","item_ids":[item],"started_at":70,"user_edited":false},
        {"id":1,"title":"已结束","status":"closed","summary":"旧摘要","item_ids":[item],"started_at":10,"user_edited":true}
    ]);
    seed_topics(&mut s, sid, seeded.clone(), 100);
    let before = view_topics(&s, sid);
    assert_eq!(before, seeded, "写库后 DTO 原样");
    drop(s);

    // 重启：重开库 + 重建驱动（构造即恢复），不再跑任何一轮。
    let s2 = SqliteStore::open(&path).unwrap();
    let d = MinutesDriver::new(&s2, sid, cfg(true), 999_000);
    let after = view_topics(&s2, sid);
    assert_eq!(after, before, "重启后 closed 话题不得消失，字段逐字一致");
    assert_eq!(after[0]["status"], json!("current"), "current 仍在最前");
    assert_eq!(after.as_array().unwrap().len(), 2);

    // 直接断言恢复后的驱动本身（不是只看库或 DTO）：`restore_topics` 一旦不恢复整表，这里立刻红。
    let restored_topics = d.topics();
    assert_eq!(restored_topics.len(), 2, "驱动也恢复了两条");
    assert_eq!(
        (
            restored_topics[0].id,
            restored_topics[0].title.as_str(),
            restored_topics[0].status,
            restored_topics[0].summary.as_str(),
            restored_topics[0].started_at,
            restored_topics[0].user_edited,
        ),
        (
            2,
            "当前",
            ptt_minutes::TopicStatus::Current,
            "现摘要",
            70,
            false
        )
    );
    assert_eq!(
        (
            restored_topics[1].id,
            restored_topics[1].title.as_str(),
            restored_topics[1].status,
            restored_topics[1].summary.as_str(),
            restored_topics[1].started_at,
            restored_topics[1].user_edited,
        ),
        (
            1,
            "已结束",
            ptt_minutes::TopicStatus::Closed,
            "旧摘要",
            10,
            true
        )
    );
    assert_eq!(
        restored_topics[0].item_ids, restored_topics[1].item_ids,
        "两条话题都引用同一个库条目（在驱动里映射成同一个引擎 id）"
    );
    assert_eq!(restored_topics[0].item_ids.len(), 1);

    // 再用引擎本身验证 restore_topics 保留了整张表（不只是一条 current）。
    let restored = Topic::list_from_json(&stored_topics(&s2, sid).to_string());
    assert_eq!(restored.len(), 2);
}

/// MT-11（Rust 侧）：共享 fixture 的 md/txt 逐字一致，未归类排在最后。
#[test]
fn mt11_export_by_topic_matches_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    // 会议标题（fixture 的 title）。
    s.rename_session(sid, Some("周会")).unwrap();
    let budget = seed_item(&mut s, sid, ItemKind::Decision, "采用方案 B", 100);
    let todo = seed_item(&mut s, sid, ItemKind::Todo, "写文档", 100);
    let loose = seed_item(&mut s, sid, ItemKind::Point, "散落要点", 100);
    seed_topics(
        &mut s,
        sid,
        json!([
            {"id":2,"title":"发布计划","status":"current","summary":"","item_ids":[todo],"started_at":70,"user_edited":false},
            {"id":1,"title":"预算评审","status":"closed","summary":"","item_ids":[budget],"started_at":10,"user_edited":false}
        ]),
        100,
    );
    let json_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/minutes/tests/fixtures/minutes_export_topics.json");
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(
        h::export_minutes(&s, sid, MinutesFormat::Md).unwrap(),
        fixture["expected_md"].as_str().unwrap(),
        "Rust Markdown 与共享 fixture 逐字一致"
    );
    assert_eq!(
        h::export_minutes(&s, sid, MinutesFormat::Txt).unwrap(),
        fixture["expected_txt"].as_str().unwrap(),
        "Rust 纯文本与共享 fixture 逐字一致"
    );
    let md = h::export_minutes(&s, sid, MinutesFormat::Md).unwrap();
    let pos = |t: &str| md.find(t).unwrap();
    assert!(pos("## 发布计划") < pos("## 预算评审"));
    assert!(pos("## 预算评审") < pos("## 未归类"), "未归类最后");
    assert!(md.contains("散落要点"));
    assert!(
        view_topics(&s, sid)
            .as_array()
            .unwrap()
            .iter()
            .all(|t| !t["item_ids"].as_array().unwrap().contains(&json!(loose))),
        "未归类条目不属于任何话题"
    );
}

/// MT-13（数据侧）：纪要关闭时不调模型、不写 topics；`minutes_get.enabled=false`。
#[test]
fn mt13_disabled_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let mut d = MinutesDriver::new(&s, sid, cfg(false), 0);
    let llm = Scripted::new(vec![round(
        json!([{"op":"add","kind":"point","text":"不该出现"}]),
        Some(json!([{"op":"open","title":"不该出现"}])),
        Some("不该出现"),
    )]);
    feed(&mut s, sid, 10_000, "关闭期间");
    d.ingest(&s, 10_000);
    assert!(rt().block_on(d.run(&llm, 10 * 60_000, false)).is_none());
    assert_eq!(llm.calls(), 0);
    let v = h::minutes_view(&s, sid, false, false, 0).unwrap();
    assert!(!v.enabled);
    assert!(v.topics.is_empty());
    assert!(v.items.is_empty());
}

/// 真实装配冒烟：`compose` 打开纪要后，模型返回 `topics` 能被 `minutes_get` 读到。
#[tokio::test]
async fn compose_wires_topic_structure_into_minutes_get() {
    let r = rig(Opts {
        patch: json!({"llm": {"tasks": {"minutes": {"enabled": true, "primary": "mock"}}}}),
        ..Opts::default()
    })
    .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_string_contains("<transcript>"))
        .respond_with(ok_json_reply(
            r#"{"ops":[],"terms":[],"topics":[{"op":"open","title":"预算评审"}]}"#,
        ))
        .with_priority(1)
        .mount(&r.srv)
        .await;

    let (sid, start) = r.root.state.session_start().unwrap();
    r.emit_applied(&start);
    let sid = i64::try_from(sid).unwrap();
    let hub = r
        .root
        .state
        .services()
        .minutes
        .get()
        .cloned()
        .expect("compose 必须装配纪要运行时");
    assert_eq!(hub.live_session(), Some(sid));
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());

    feed_rig(&r, sid, 10_000, "预算评审开始");
    assert_eq!(hub.request_refresh(), RefreshResult::Sent);
    assert!(
        wait_until(15, || {
            topics_of(&app, sid).is_some_and(|t| t.iter().any(|x| x.title == "预算评审"))
        })
        .await,
        "topics op 应落库并经 minutes_get 读到"
    );
    let topics = topics_of(&app, sid).unwrap();
    assert_eq!(topics[0].status, "current");
}

/// MT-9：删除话题只解除归属（条目全保留）；删除条目会从每个话题的 `item_ids` 摘掉。
#[test]
fn mt9_delete_topic_untags_items_and_delete_item_clears_refs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let budget = seed_item(&mut s, sid, ItemKind::Decision, "预算先过", 100);
    let release = seed_item(&mut s, sid, ItemKind::Todo, "周五发版", 100);
    seed_topics(
        &mut s,
        sid,
        json!([
            {"id":2,"title":"发布计划","status":"current","summary":"","item_ids":[release],"started_at":70,"user_edited":false},
            {"id":1,"title":"预算评审","status":"closed","summary":"","item_ids":[budget],"started_at":10,"user_edited":false}
        ]),
        100,
    );

    h::delete_topic(&mut s, sid, 1).unwrap();
    let v = view_topics(&s, sid);
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1, "话题已删除");
    assert_eq!(arr[0]["id"], json!(2));
    assert_eq!(arr[0]["item_ids"], json!([release]), "别的话题不受影响");
    let items = h::minutes_view(&s, sid, true, false, 0).unwrap().items;
    assert_eq!(items.len(), 2, "条目一个不丢，只是变未归类");
    assert!(items.iter().any(|i| i.text == "预算先过"));

    // 删除条目：从所有话题里摘掉，不留悬空 id。
    h::delete_item(&mut s, release).unwrap();
    let v = view_topics(&s, sid);
    assert_eq!(v[0]["item_ids"], json!([]));
    assert_eq!(
        h::minutes_view(&s, sid, true, false, 0)
            .unwrap()
            .items
            .len(),
        1
    );
    // 删除不存在的话题：明确报错，不静默成功。
    assert!(matches!(
        h::delete_topic(&mut s, sid, 99),
        Err(h::HistoryError::NotFound("topic"))
    ));
}

/// MT-10（边界 + 用户清空）：16 字符接受、17 字符拒绝；用户清空后恢复默认名，
/// 且下一轮模型草稿不得把它写回来（用户改过 = user_edited）。
#[test]
fn mt10_title_boundary_and_user_cleared_stays_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    s.rename_session(sid, None).unwrap();
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);
    let exactly16 = "字".repeat(16);
    let llm = Scripted::new(vec![
        round(json!([]), None, Some(&exactly16)),
        round(json!([]), None, Some(&"长".repeat(17))),
        round(json!([]), None, Some("清空后写回")),
    ]);
    let rt = rt();
    let title = |s: &SqliteStore| s.get_session(sid).unwrap().title;

    // 16 字符：接受并落库。
    feed(&mut s, sid, 10_000, "一");
    d.ingest(&s, 10_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 10_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 10_000).unwrap();
    assert_eq!(title(&s).as_deref(), Some(exactly16.as_str()), "16 字接受");

    // 17 字符：整条忽略，标题保持 16 字那条。
    feed(&mut s, sid, 20_000, "二");
    d.ingest(&s, 20_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 20_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 20_000).unwrap();
    assert_eq!(title(&s).as_deref(), Some(exactly16.as_str()), "17 字拒绝");

    // 用户清空标题（命令层 rename_session(None) + 通知驱动）；空标题恢复默认名。
    s.rename_session(sid, None).unwrap();
    d.mark_title_user_edited();
    assert!(title(&s).is_none(), "清空后回到默认名");

    // 下一轮模型再给标题：不得写回（用户亲手清空过）。
    feed(&mut s, sid, 30_000, "三");
    d.ingest(&s, 30_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 30_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 30_000).unwrap();
    assert!(
        title(&s).is_none(),
        "用户清空的标题保持清空，不被模型草稿写回"
    );
}

/// MT-10：会议标题草稿只在场次标题为空时写入，写一次后不再覆盖；用户命名优先；超 16 字忽略。
#[test]
fn mt10_meeting_title_written_once_and_never_over_user() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);
    let llm = Scripted::new(vec![
        round(json!([]), None, Some("周会")),
        round(json!([]), None, Some("模型想改名")),
        round(json!([]), None, Some("字字字字字字字字字字字字字字字字字")), // 17 字：非法，忽略
        round(json!([]), None, Some("模型再改名")),
    ]);
    let rt = rt();
    let title = |s: &SqliteStore| s.get_session(sid).unwrap().title;
    for (i, text) in ["一", "二", "三", "四"].iter().enumerate() {
        let ts = 10_000 * i64::try_from(i + 1).unwrap();
        feed(&mut s, sid, ts, text);
        d.ingest(&s, ts);
        assert!(matches!(
            rt.block_on(d.run(&llm, ts, true)),
            Some(RoundOutcome::Applied { .. })
        ));
        d.persist(&mut s, ts).unwrap();
        if i == 0 {
            assert_eq!(title(&s).as_deref(), Some("周会"), "空标题时写入模型草稿");
        } else {
            assert_eq!(title(&s).as_deref(), Some("周会"), "已有标题不再被草稿覆盖");
        }
    }
    // 用户显式命名后，模型再给标题也不动。
    s.rename_session(sid, Some("客户周会")).unwrap();
    feed(&mut s, sid, 90_000, "五");
    d.ingest(&s, 90_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 90_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 90_000).unwrap();
    assert_eq!(title(&s).as_deref(), Some("客户周会"));
}

/// 命令层“库先写、引擎同步被跳过”时，下一轮 persist 以库为准：删掉的话题不复活、用户改的标题不被模型盖回。
#[test]
fn persist_keeps_library_authoritative_when_engine_sync_was_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);
    let llm = Scripted::new(vec![
        round(
            json!([]),
            Some(json!([{"op":"open","title":"第一个"}])),
            None,
        ),
        round(
            json!([]),
            Some(json!([{"op":"open","title":"第二个"}])),
            None,
        ),
    ]);
    let rt = rt();
    feed(&mut s, sid, 10_000, "一");
    d.ingest(&s, 10_000);
    rt.block_on(d.run(&llm, 10_000, true));
    d.persist(&mut s, 10_000).unwrap();
    feed(&mut s, sid, 20_000, "二");
    d.ingest(&s, 20_000);
    rt.block_on(d.run(&llm, 20_000, true));
    d.persist(&mut s, 20_000).unwrap();
    assert_eq!(view_topics(&s, sid).as_array().unwrap().len(), 2);

    // 模拟命令层只写了库、引擎内存同步被跳过：删掉旧话题 + 用户改名当前话题。
    let mut topics = ptt_minutes::Topic::list_from_json(&stored_topics(&s, sid).to_string());
    topics.retain(|t| t.title != "第一个");
    if let Some(t) = topics.first_mut() {
        t.title = "用户改名".into();
        t.user_edited = true;
    }
    let m = s.minutes_for_session(sid).unwrap();
    s.commit_minutes_round(MinutesCommit {
        minutes_id: m.id,
        new_cursor: m.cursor_utt_id,
        topics: Some(
            serde_json::to_string(&topics.iter().map(|t| t.to_json()).collect::<Vec<_>>()).unwrap(),
        ),
        items: Vec::new(),
        round: 0,
        now: 30_000,
        delete_item_ids: Vec::new(),
    })
    .unwrap();

    // 下一轮模型仍按旧内存想写「第一个」并改当前标题。
    let llm = Scripted::new(vec![round(
        json!([]),
        Some(json!([{"op":"update","title":"模型改名"}])),
        None,
    )]);
    feed(&mut s, sid, 40_000, "三");
    d.ingest(&s, 40_000);
    rt.block_on(d.run(&llm, 40_000, true));
    d.persist(&mut s, 40_000).unwrap();
    let v = view_topics(&s, sid);
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1, "用户删掉的话题没被引擎写回");
    assert_eq!(arr[0]["title"], json!("用户改名"), "用户标题没被模型覆盖");
    assert_eq!(arr[0]["user_edited"], json!(true));
}

fn feed_rig(r: &common::Rig, sid: i64, ts: i64, text: &str) {
    let mut store = r.root.state.services().store.lock().unwrap();
    let mut u = NewUtterance::new(sid, ChainKind::Listen, text, ts);
    u.translated = Some(format!("译:{text}"));
    store.add_utterance(u).unwrap();
}

fn topics_of<R: tauri::Runtime>(
    app: &tauri::App<R>,
    sid: i64,
) -> Option<Vec<ptt_app::dto::MinuteTopicDto>> {
    ptt_app::ipc_history::minutes_get(app.state(), Some(sid))
        .ok()
        .map(|v| v.topics)
}
