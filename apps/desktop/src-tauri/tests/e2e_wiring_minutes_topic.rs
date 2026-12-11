//! P0a（SPEC-MT-01）会中当前话题的真实装配：真实 `SqliteStore`（完整迁移链、文件库）+ 真实
//! `MinutesDriver` + 逐轮脚本化的假 LLM。时钟由调用方注入固定值，不真实等待任何一轮间隔。
//!
//! 场景：`MT-1` 第 2 轮起 `minutes_get.topics[0].title` 非空且与模型输出逐字一致；`MT-2` 重启后同场
//! topics 仍在且只有一个（含重启后的下一轮不改写 `started_at`）；`MT-3` 非法 topic 保留上一轮、不报错、
//! 不加 `fail_streak`；`MT-4` 纪要关闭时不写 topics、打开后从下一轮开始；`MT-5` P0a 不挂条目、条目与
//! 导出保持原样。
//!
//! 另有 `mt_p0a_compose_wires_topics_into_minutes_get`：走真实 `compose`（`common::rig`）+ 真实
//! `minutes_get` 命令，证明组合根确实挂了 `MinutesLifecycle`/`MinutesHub`，而不是测试自己拼的驱动。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{ok_json_reply, rig, Opts};
use ptt_app::composition::history_svc as h;
use ptt_app::composition::minutes_svc::{MinutesDriver, RefreshResult};
use ptt_app::dto::MinutesFormat;
use ptt_app::listen::fakes::wait_until;
use ptt_minutes::{BoxFuture, LlmError, LlmRequest, MinutesConfig, MinutesLlm, RoundOutcome};
use ptt_store::{ChainKind, NewSession, NewUtterance, SqliteStore, Store, Tier};
use serde_json::{json, Value};
use std::sync::Mutex;
use tauri::Manager;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::Mock;

/// 逐轮返回预设输出的假 LLM；同时记下每轮请求，证明“每轮都真的调了模型”。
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

/// 一轮合法输出：`ops` + 可选的 `topics` 操作数组（缺省时整轮不出现 `topics` 字段）。
/// P0b 起单个 `topic` 字段已被 `topics` 取代（`topic` 静默忽略）。
fn reply(ops: Value, topics: Option<Value>) -> String {
    match topics {
        None => json!({ "ops": ops, "terms": [] }).to_string(),
        Some(t) => json!({ "ops": ops, "terms": [], "topics": t }).to_string(),
    }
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

/// 库里 `minutes.topics` 的原始 JSON（没有纪要行时按 `[]`）。
fn stored_topics(s: &dyn Store, sid: i64) -> Value {
    let raw = s
        .minutes_for_session(sid)
        .map_or_else(|| "[]".to_string(), |m| m.topics);
    serde_json::from_str(&raw).unwrap_or_else(|_| json!([]))
}

/// `minutes_get` 实际走的数据源（`history_svc::minutes_view`）序列化后的 `topics`。
fn view_topics(s: &dyn Store, sid: i64) -> Value {
    let v = serde_json::to_value(h::minutes_view(s, sid, true, true, 0).unwrap()).unwrap();
    v.get("topics").cloned().unwrap_or(Value::Null)
}

/// MT-1 + MT-2 + MT-5：固定时钟注入 4 轮；合法 topic 逐字保留、重启仍在、条目与导出不变。
#[test]
fn mt_p0a_current_topic_persisted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);

    const R2: &str = "预算评审";
    const R3: &str = "下周发布计划";
    // 14 个字素：家庭 emoji 是 1 个字素（4 个 char、11 个 UTF-16 码元）+ 13 个汉字。
    // 按字素计数才合法；按字节或 UTF-16 长度会被误判超限。
    const R4: &str = "👨‍👩‍👧‍👦一二三四五六七八九十一二三";

    let llm = Scripted::new(vec![
        reply(json!([]), None),
        reply(json!([]), Some(json!([{"op":"open","title":R2}]))),
        reply(
            json!([{"op":"add","kind":"point","text":"先砍差旅"}]),
            Some(json!([{"op":"update","title":R3}])),
        ),
        reply(json!([]), Some(json!([{"op":"update","title":R4}]))),
    ]);
    let rt = rt();

    // 第 1 轮：模型没给 topics 操作 → 不建话题；`minutes_get.topics` 为空。
    feed(&mut s, sid, 10_000, "预算先过一遍");
    d.ingest(&s, 10_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 10_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 10_000).unwrap();
    assert_eq!(stored_topics(&s, sid), json!([]), "没有 topic 时不建话题");
    assert_eq!(view_topics(&s, sid), json!([]));

    // 第 2 轮：合法 open → `minutes_get.topics[0].title` 非空，字段按 P0b 固定值。
    feed(&mut s, sid, 70_000, "预算评审开始");
    d.ingest(&s, 70_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 70_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 70_000).unwrap();
    let stored = stored_topics(&s, sid);
    let t = &stored[0];
    assert_eq!(t["id"], json!(1), "代码分配首个 id=1");
    assert_eq!(t["title"], json!(R2), "标题与模型输出逐字一致");
    assert_eq!(t["status"], json!("current"));
    assert_eq!(t["summary"], json!(""));
    assert_eq!(t["item_ids"], json!([]));
    assert_eq!(t["user_edited"], json!(false));
    assert!(
        t["started_at"].as_i64().unwrap_or(0) > 0,
        "started_at 由代码填"
    );
    let view = view_topics(&s, sid);
    assert_eq!(view.as_array().unwrap().len(), 1);
    assert_eq!(
        view[0]["title"],
        json!(R2),
        "minutes_get.topics[0].title 非空"
    );

    // 第 3 轮：合法 update 更新当前话题标题，仍是同一个话题（不重复建）。
    feed(&mut s, sid, 130_000, "发布计划对齐");
    d.ingest(&s, 130_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 130_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 130_000).unwrap();
    assert_eq!(stored_topics(&s, sid).as_array().unwrap().len(), 1);
    assert_eq!(view_topics(&s, sid)[0]["title"], json!(R3));

    // 第 4 轮：14 个字素的标题完整保留（不截断、不按 char/UTF-16 计）。
    assert!(
        R4.encode_utf16().count() > 14,
        "用例本身要能区分字素与 UTF-16"
    );
    feed(&mut s, sid, 190_000, "总结刚才的决定");
    d.ingest(&s, 190_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 190_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 190_000).unwrap();
    assert_eq!(view_topics(&s, sid)[0]["title"], json!(R4));
    assert_eq!(
        llm.calls(),
        4,
        "4 轮都真的调用了模型（固定时钟，无真实等待）"
    );

    // MT-5/SPEC-MT-02 归属：本轮新建条目挂到当前话题；条目数据本身照旧。
    let v = h::minutes_view(&s, sid, true, true, 0).unwrap();
    assert_eq!(v.items.len(), 1);
    assert_eq!(v.items[0].kind, "point");
    assert_eq!(v.items[0].text, "先砍差旅");
    assert_eq!(v.items[0].state, "open");
    assert!(!v.items[0].src_seg_ids.is_empty());
    assert_eq!(
        h::export_minutes(&s, sid, MinutesFormat::Md).unwrap(),
        format!("# 周会\n\n## {R4}\n\n### 要点\n\n- 先砍差旅\n"),
        "有话题时按话题分组导出"
    );
    assert_eq!(view_topics(&s, sid)[0]["item_ids"], json!([1]));

    // MT-2：重启应用（重开库）后同场 topics 仍在、只有一个。
    drop(d);
    drop(s);
    let s2 = SqliteStore::open(&path).unwrap();
    let after = view_topics(&s2, sid);
    assert_eq!(after.as_array().unwrap().len(), 1, "不重复建话题");
    assert_eq!(after[0]["title"], json!(R4), "重启后标题不丢");
    assert_eq!(
        stored_topics(&s2, sid),
        after,
        "库与 minutes_get 同一份真值"
    );
}

/// M1：重启后新建驱动时从库里装回话题（构造即恢复）；下一轮合法标题只改标题，
/// `started_at` 保持首次出现的时刻。
#[test]
fn mt_p0a_restart_keeps_started_at() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let rt = rt();

    // 第一次运行：第 1 轮建立话题，started_at = 70_000。
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);
    let llm = Scripted::new(vec![reply(
        json!([]),
        Some(json!([{"op":"open","title":"预算评审"}])),
    )]);
    feed(&mut s, sid, 70_000, "预算评审开始");
    d.ingest(&s, 70_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 70_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 70_000).unwrap();
    assert_eq!(stored_topics(&s, sid)[0]["started_at"], json!(70_000));
    drop(d);
    drop(s);

    // 重启：仅靠构造路径（`MinutesDriver::new`）就必须装回已有话题，没有额外的装配步骤可漏。
    let mut s = SqliteStore::open(&path).unwrap();
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 190_000);
    let llm = Scripted::new(vec![reply(
        json!([]),
        Some(json!([{"op":"update","title":"下周发布计划"}])),
    )]);
    feed(&mut s, sid, 190_000, "发布计划对齐");
    d.ingest(&s, 190_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 190_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 190_000).unwrap();

    let stored = stored_topics(&s, sid);
    assert_eq!(stored.as_array().unwrap().len(), 1, "重启后不重复建话题");
    assert_eq!(stored[0]["id"], json!(1));
    assert_eq!(stored[0]["title"], json!("下周发布计划"), "标题随本轮更新");
    assert_eq!(
        stored[0]["started_at"],
        json!(70_000),
        "started_at 保持首次出现的时刻，不按重启后的 now 重置"
    );
}

/// MT-3：缺省 / 非法 `topics` / 非法 open 标题 → 保留上一轮，不报错、不加 fail_streak。
#[test]
fn mt_p0a_invalid_topic_keeps_previous() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let mut d = MinutesDriver::new(&s, sid, cfg(true), 0);
    let rt = rt();

    const KEEP: &str = "预算评审";
    let llm = Scripted::new(vec![
        reply(json!([]), Some(json!([{"op":"open","title":KEEP}]))),
        // 缺省整个 topics 字段。
        reply(json!([]), None),
        // 非数组。
        reply(json!([]), Some(json!({}))),
        // 元素不是对象。
        reply(json!([]), Some(json!(["不是对象"]))),
        // 非字符串（对象）标题。
        reply(json!([]), Some(json!([{"op":"open","title":{}}]))),
        // 空串。
        reply(json!([]), Some(json!([{"op":"open","title":""}]))),
        // 去首尾空白后为空。
        reply(json!([]), Some(json!([{"op":"open","title":"   "}]))),
        // 超 14 字素（一见就知道是长的；不截断，整条视为非法）。
        reply(
            json!([]),
            Some(json!([{"op":"open","title":"长".repeat(200)}])),
        ),
        // 非字符串（数字）。
        reply(json!([]), Some(json!([{"op":"open","title":42}]))),
    ]);

    // 先建立上一轮标题。
    feed(&mut s, sid, 10_000, "预算评审开始");
    d.ingest(&s, 10_000);
    assert!(matches!(
        rt.block_on(d.run(&llm, 10_000, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 10_000).unwrap();
    assert_eq!(view_topics(&s, sid)[0]["title"], json!(KEEP));

    for i in 0..8u64 {
        let now = 70_000 + i as i64 * 60_000;
        feed(&mut s, sid, now, &format!("第{}轮新增内容", i + 2));
        d.ingest(&s, now);
        let out = rt.block_on(d.run(&llm, now, true));
        assert!(
            matches!(out, Some(RoundOutcome::Applied { .. })),
            "非法 topics 不得让整轮失败（无错误事件）：{out:?}"
        );
        assert_eq!(d.fail_streak(), 0, "非法 topics 不加 fail_streak");
        d.persist(&mut s, now).unwrap();
        let v = view_topics(&s, sid);
        assert_eq!(
            v.as_array().unwrap().len(),
            1,
            "不重复建话题、不建无标题话题"
        );
        assert_eq!(v[0]["title"], json!(KEEP), "保留上一轮标题");
    }
}

/// MT-4：纪要总开关关闭 → 不写 topics、不调模型；打开后从下一轮开始写。
#[test]
fn mt_p0a_disabled_writes_nothing_until_next_round() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let mut d = MinutesDriver::new(&s, sid, cfg(false), 0);
    let rt = rt();

    feed(&mut s, sid, 10_000, "关闭期间的转写");
    d.ingest(&s, 10_000);
    let llm = Scripted::new(vec![reply(
        json!([]),
        Some(json!([{"op":"open","title":"不该出现"}])),
    )]);
    assert!(rt.block_on(d.run(&llm, 10 * 60_000, false)).is_none());
    assert_eq!(llm.calls(), 0, "关闭时不发模型请求");
    assert!(
        s.minutes_for_session(sid).is_none(),
        "关闭时不写 topics（连纪要行都没有）"
    );
    let off = h::minutes_view(&s, sid, false, false, 0).unwrap();
    assert!(!off.enabled);
    assert_eq!(
        serde_json::to_value(&off).unwrap()["topics"],
        json!([]),
        "关闭时没有话题"
    );

    // 打开后：从下一轮开始出现标题。
    d.set_config_enabled(true);
    let llm2 = Scripted::new(vec![reply(
        json!([]),
        Some(json!([{"op":"open","title":"预算评审"}])),
    )]);
    assert!(matches!(
        rt.block_on(d.run(&llm2, 10 * 60_000 + 1, true)),
        Some(RoundOutcome::Applied { .. })
    ));
    d.persist(&mut s, 10 * 60_000 + 1).unwrap();
    let on = h::minutes_view(&s, sid, true, true, 0).unwrap();
    assert!(on.enabled);
    assert_eq!(
        serde_json::to_value(&on).unwrap()["topics"][0]["title"],
        json!("预算评审"),
        "打开后下一轮开始写"
    );
}

/// 真实装配的 P0a/P0b 端到端（CodeRabbit Major）：`compose` → 配置打开纪要 → 会话开始 → 假 LLM
/// 先 `open` 再 `update` → 真实 `minutes_get` 命令读到 `topics`。此前本文件直接 `MinutesDriver::new`
/// 并手填 `enabled/live/fail_streak`，`compose` 漏挂 `MinutesLifecycle` 也照样绿。
///
/// 能变红的点：`compose` 漏挂 `MinutesLifecycle` → 会话开始不启纪要线程（`live_session` 空）；
/// 漏 `services.minutes.set` → 命令层读不到 hub（`live=false`、永远不会跑轮次）。
#[tokio::test]
async fn mt_p0a_compose_wires_topics_into_minutes_get() {
    let r = rig(Opts {
        patch: json!({"llm": {"tasks": {"minutes": {"enabled": true, "primary": "mock"}}}}),
        ..Opts::default()
    })
    .await;
    // 纪要提示词一定带 <transcript>：第一轮按本轮源文本匹配，返回第一个标题。
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_string_contains("<transcript>"))
        .and(body_string_contains("预算评审开始"))
        .respond_with(ok_json_reply(
            r#"{"ops":[],"terms":[],"topics":[{"op":"open","title":"预算评审"}]}"#,
        ))
        .with_priority(1)
        .mount(&r.srv)
        .await;

    let (sid, start) = r.root.state.session_start().unwrap();
    r.emit_applied(&start);
    let sid = i64::try_from(sid).unwrap();

    // 纪要开关走配置（不是给驱动塞布尔）：装配后的 hub 自己是开的，会话开始后线程跑在这一场。
    let hub = r
        .root
        .state
        .services()
        .minutes
        .get()
        .cloned()
        .expect("compose 必须装配纪要运行时");
    assert!(hub.enabled(), "llm.tasks.minutes.enabled 经配置打开");
    assert_eq!(
        hub.live_session(),
        Some(sid),
        "MinutesLifecycle 必须把会话接到纪要线程"
    );

    // 真实命令层：`minutes_get` 自己从 hub 取 enabled/live/fail_streak，测试不手填。
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());

    feed_rig(&r, sid, 10_000, "预算评审开始");
    assert_eq!(hub.request_refresh(), RefreshResult::Sent);
    assert!(
        wait_until(15, || {
            topics_of(&app, sid).is_some_and(|t| t.first().is_some_and(|x| x.title == "预算评审"))
        })
        .await,
        "第一轮 topic 应经 minutes_get 读到"
    );
    let first = topics_of(&app, sid).expect("minutes_get 应成功");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].status, "current");
    let first_id = first[0].id;

    // 模型请求里必须有本轮源文本：ingest 真的把转写喂进了提示词，不是空跑。
    let requests = r.srv.received_requests().await.unwrap_or_default();
    assert!(
        requests.iter().any(|q| {
            let body = String::from_utf8_lossy(&q.body);
            body.contains("<transcript>") && body.contains("预算评审开始")
        }),
        "纪要请求必须包含本轮源文本"
    );

    // 第二轮换标题：仍是同一条话题（id 不变、不重复建）。
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_string_contains("<transcript>"))
        .respond_with(ok_json_reply(
            r#"{"ops":[],"terms":[],"topics":[{"op":"update","title":"下周发布计划"}]}"#,
        ))
        .with_priority(1)
        .mount(&r.srv)
        .await;
    feed_rig(&r, sid, 70_000, "发布计划对齐");
    assert_eq!(hub.request_refresh(), RefreshResult::Sent);
    assert!(
        wait_until(15, || {
            topics_of(&app, sid)
                .is_some_and(|t| t.first().is_some_and(|x| x.title == "下周发布计划"))
        })
        .await,
        "第二轮应就地更新标题"
    );
    let after = topics_of(&app, sid).expect("minutes_get 应成功");
    assert_eq!(after.len(), 1, "同一个话题，不重复建");
    assert_eq!(after[0].id, first_id, "话题 id 不变");
    assert_eq!(after[0].title, "下周发布计划");
    assert_eq!(after[0].status, "current");
}

/// 往真实装配的共享库里种一条已定稿、已翻译的旁听句（等价于 ASR 落库后的状态）。
fn feed_rig(r: &common::Rig, sid: i64, ts: i64, text: &str) {
    let mut store = r.root.state.services().store.lock().unwrap();
    let mut u = NewUtterance::new(sid, ChainKind::Listen, text, ts);
    u.translated = Some(format!("译:{text}"));
    store.add_utterance(u).unwrap();
}

/// 真实 `minutes_get` 命令的 `topics`（失败 = 没有）。
fn topics_of<R: tauri::Runtime>(
    app: &tauri::App<R>,
    sid: i64,
) -> Option<Vec<ptt_app::dto::MinuteTopicDto>> {
    ptt_app::ipc_history::minutes_get(app.state(), Some(sid))
        .ok()
        .map(|v| v.topics)
}
