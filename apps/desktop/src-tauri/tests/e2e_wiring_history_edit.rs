//! 历史译文编辑真实装配（票 11 / ADR-0021）：真实 `SqliteStore`（完整迁移链、文件库）+ 真实 `history_svc` +
//! 真实 `MinutesDriver`。不 mock 存储——编辑后历史读取、搜索（旧词别名/新词）、会后总结输入、纪要 ingest 同源，
//! 重开库仍在（证明落库而非只改内存）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use ptt_app::composition::history_svc as h;
use ptt_app::composition::history_svc::HistoryError;
use ptt_app::composition::minutes_svc::MinutesDriver;
use ptt_minutes::{BoxFuture, LlmError, LlmRequest, MinutesConfig, MinutesLlm};
use ptt_store::{ChainKind, NewSession, NewUtterance, SqliteStore, Stage, Store, Tier};

/// 捕获本轮纪要提示词的假 LLM（不联网）；返回空操作数组，只关心“喂进模型的是什么”。
#[derive(Default)]
struct CaptureLlm {
    user: Mutex<String>,
}

impl MinutesLlm for CaptureLlm {
    fn complete<'a>(&'a self, req: &'a LlmRequest) -> BoxFuture<'a, Result<String, LlmError>> {
        *self.user.lock().unwrap() = req.user.clone();
        Box::pin(async { Ok("[]".to_string()) })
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

fn add(
    s: &mut SqliteStore,
    sid: i64,
    chain: ChainKind,
    raw: &str,
    translated: Option<&str>,
    ts: i64,
) -> i64 {
    let mut u = NewUtterance::new(sid, chain, raw, ts);
    u.translated = translated.map(str::to_string);
    s.add_utterance(u).unwrap()
}

#[test]
fn edit_flows_into_history_search_summary_and_minutes_and_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");

    let mut s = SqliteStore::open(&path).unwrap(); // 真实文件库：完整迁移链
    let log = h::HistoryEditLog::default();
    let sid = open_session(&mut s);
    let edited = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "let's ship project alpha",
        Some("我们要上线阿尔法项目"),
        2_000,
    );
    let other = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "beta plan approved",
        Some("贝塔计划已确认"),
        3_000,
    );
    let speak = add(
        &mut s,
        sid,
        ChainKind::Speak,
        "i will present it",
        Some("我来演示"),
        4_000,
    );
    let cancelled = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "never mind",
        Some("算了"),
        5_000,
    );
    s.set_cancelled(cancelled).unwrap();
    let pending = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "still translating",
        Some("占位"),
        6_000,
    );
    s.set_tr_status(pending, Stage::Pending).unwrap();
    let untranslated = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "never translated",
        None,
        6_500,
    );

    // 记录中的场次拒绝编辑（会中改当前句走字幕行内编辑）。
    assert_eq!(
        h::edit_translation_line(&mut s, &log, edited, "改不了", 7_000),
        Err(HistoryError::Invalid("running"))
    );

    s.end_session(sid, 7_000).unwrap();

    // 取消 / 未定稿 / 空 / 超长 / 不存在：各自的拒绝口径。
    assert_eq!(
        h::edit_translation_line(&mut s, &log, cancelled, "x", 7_100),
        Err(HistoryError::Invalid("cancelled"))
    );
    assert_eq!(
        h::edit_translation_line(&mut s, &log, pending, "x", 7_100),
        Err(HistoryError::Invalid("not_final"))
    );
    assert_eq!(
        h::edit_translation_line(&mut s, &log, edited, "   ", 7_100),
        Err(HistoryError::Invalid("empty_text"))
    );
    let long = "字".repeat(h::MAX_EDIT_CHARS + 1);
    assert_eq!(
        h::edit_translation_line(&mut s, &log, edited, &long, 7_100),
        Err(HistoryError::Invalid("too_long"))
    );
    assert_eq!(
        h::edit_translation_line(&mut s, &log, 99_999, "x", 7_100),
        Err(HistoryError::NotFound("utterance"))
    );

    // 真实编辑（旁听句）：留痕 + 回执。
    let receipt =
        h::edit_translation_line(&mut s, &log, edited, "我们要上线贝塔项目", 8_000).unwrap();
    assert!(receipt.op_id > 0, "写库的编辑带撤销号");
    assert_eq!(receipt.utterance_id, edited);
    assert_eq!(receipt.translated, "我们要上线贝塔项目");
    assert_eq!(
        receipt.original_translated.as_deref(),
        Some("我们要上线阿尔法项目")
    );
    assert_eq!(receipt.edited_at, Some(8_000));

    // 同值幂等：不追加留痕、时间不变、没有可撤销的操作（op_id=0）。
    let again =
        h::edit_translation_line(&mut s, &log, edited, " 我们要上线贝塔项目 ", 8_500).unwrap();
    assert_eq!(again.op_id, 0);
    assert_eq!(again.edited_at, Some(8_000));
    assert_eq!(s.list_edits(edited).len(), 1);

    // 发言句（speak）也可改译文（ADR 只限定“只改译文”）。
    let sp = h::edit_translation_line(&mut s, &log, speak, "我来现场演示", 8_600).unwrap();
    assert_eq!(sp.translated, "我来现场演示");
    assert_eq!(sp.original_translated.as_deref(), Some("我来演示"));

    // 原本没翻成（translated=NULL）也能补：原译文按 `null` 回执，留痕里的旧值是空串。
    let never = h::edit_translation_line(&mut s, &log, untranslated, "补上的译文", 8_700).unwrap();
    assert_eq!(never.translated, "补上的译文");
    assert_eq!(never.original_translated, None, "首次编辑前没有译文");
    assert_eq!(never.edited_at, Some(8_700));

    // 历史读取同源：当前值 + 已编辑 + 原译文 + 编辑时间；原文不动。
    let detail = h::session_detail(&s, sid).unwrap();
    let line = detail.lines.iter().find(|l| l.id == edited).unwrap();
    assert_eq!(line.raw, "let's ship project alpha", "原文不改");
    assert_eq!(line.translated.as_deref(), Some("我们要上线贝塔项目"));
    assert!(line.edited);
    assert_eq!(
        line.original_translated.as_deref(),
        Some("我们要上线阿尔法项目")
    );
    assert_eq!(line.edited_at, Some(8_000));
    let untouched = detail.lines.iter().find(|l| l.id == other).unwrap();
    assert!(!untouched.edited);
    assert_eq!(untouched.original_translated, None);
    assert_eq!(untouched.edited_at, None);

    // 搜索：新词命中；旧译文按别名命中且返回当前值；从未出现过的词不命中（无幽灵）。
    let old_hits = h::search(&s, "阿尔法", 50);
    let old_hit = old_hits
        .iter()
        .find(|x| x.utterance_id == Some(edited))
        .expect("旧译文别名可搜");
    assert_eq!(old_hit.translated.as_deref(), Some("我们要上线贝塔项目"));
    assert_eq!(old_hit.raw, "let's ship project alpha");
    assert!(h::search(&s, "贝塔项目", 50)
        .iter()
        .any(|x| x.utterance_id == Some(edited)));
    assert!(h::search(&s, "伽马", 50).is_empty(), "无幽灵命中");

    // 会后总结输入同源：喂给模型的句子是编辑后译文。
    let lines = h::summary_input(&s, sid).unwrap();
    let fed = lines.iter().find(|l| l.id == edited).unwrap();
    assert_eq!(fed.text, "我们要上线贝塔项目");
    assert!(
        !lines.iter().any(|l| l.text.contains("阿尔法项目")),
        "旧译文不再进总结"
    );

    // 纪要 ingest 同源：真实 MinutesDriver 从同一个库读，提示词里是编辑后译文。
    let mut driver = MinutesDriver::new(
        &s,
        sid,
        MinutesConfig {
            enabled: true,
            ..MinutesConfig::default()
        },
        0,
    );
    assert!(driver.ingest(&s, 9_000) > 0, "有句子喂进纪要引擎");
    let llm = CaptureLlm::default();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let outcome = rt.block_on(driver.run(&llm, 9_000, true));
    assert!(outcome.is_some(), "手动刷新跑完一轮");
    let prompt = llm.user.lock().unwrap().clone();
    assert!(!prompt.is_empty(), "纪要真的发起了模型请求");
    assert!(prompt.contains("我们要上线贝塔项目"), "纪要读编辑后译文");
    assert!(!prompt.contains("阿尔法项目"), "纪要不再读旧译文");

    // 落库而非只改内存：重开库仍见当前译文、原译文与别名搜索。
    drop(s);
    let s2 = SqliteStore::open(&path).unwrap();
    let u = s2.get_utterance(edited).unwrap();
    assert_eq!(u.translated.as_deref(), Some("我们要上线贝塔项目"));
    assert!(u.edited);
    let e = s2.list_translation_edits(sid);
    assert_eq!(e.len(), 3, "旁听句、发言句、补译句各一条留痕");
    let trace = e.iter().find(|x| x.utterance_id == edited).unwrap();
    assert_eq!(trace.old_value, "我们要上线阿尔法项目");
    assert_eq!(trace.new_value, "我们要上线贝塔项目");
    assert_eq!(trace.ts, 8_000);
    let after = h::session_detail(&s2, sid).unwrap();
    let l = after.lines.iter().find(|x| x.id == edited).unwrap();
    assert_eq!(
        l.original_translated.as_deref(),
        Some("我们要上线阿尔法项目")
    );
    assert!(h::search(&s2, "阿尔法", 50)
        .iter()
        .any(|x| x.utterance_id == Some(edited)));
}

/// 票 13 / C3：同词全篇替换的真实装配——真实文件库 + `history_svc` + `MinutesDriver`。
/// 预览命中数 = 执行命中数；只改译文并逐句留痕；0 命中不写库；纪要/总结读新值；撤销整批恢复；重开库仍在。
#[test]
fn replace_all_preview_matches_write_and_flows_into_summary_and_minutes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");

    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let first = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "muna will join",
        Some("木娜会参加，木娜带资料"),
        2_000,
    );
    let second = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "muna owns it",
        Some("这件事由木娜负责"),
        3_000,
    );
    let third = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "unrelated",
        Some("与名字无关"),
        4_000,
    );
    let cancelled = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "cancelled muna",
        Some("木娜已取消"),
        4_500,
    );
    s.set_cancelled(cancelled).unwrap();
    let pending = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "pending muna",
        Some("木娜待定"),
        5_000,
    );
    s.set_tr_status(pending, Stage::Pending).unwrap();
    s.end_session(sid, 6_000).unwrap();

    // 预览：句子数（第一句出现两次也只算一句），取消/未定稿不计；不写库。
    assert_eq!(h::replace_preview(&s, sid, "木娜", "穆娜").unwrap(), 2);
    assert_eq!(s.list_translation_edits(sid).len(), 0, "预览不写库");

    // 0 命中：执行拒绝、不写库、不产生 op。
    assert_eq!(
        h::replace_all(
            &mut s,
            &h::HistoryEditLog::default(),
            sid,
            "不存在",
            "X",
            6_100
        ),
        Err(HistoryError::Invalid("no_hits"))
    );
    assert_eq!(s.list_translation_edits(sid).len(), 0, "0 命中不写库");
    assert_eq!(
        s.get_utterance(first).unwrap().translated.as_deref(),
        Some("木娜会参加，木娜带资料")
    );

    let log = h::HistoryEditLog::default();
    let r = h::replace_all(&mut s, &log, sid, "木娜", "穆娜", 7_000).unwrap();
    assert_eq!(r.hits, 2, "预览与执行命中数一致");
    assert_eq!(r.session_id, sid);
    assert!(r.op_id > 0);

    // 历史读取同源：只改译文、原文不动、逐句「已编辑」，原译文是替换前值。
    let detail = h::session_detail(&s, sid).unwrap();
    let l1 = detail.lines.iter().find(|l| l.id == first).unwrap();
    assert_eq!(l1.raw, "muna will join", "原文不改");
    assert_eq!(l1.translated.as_deref(), Some("穆娜会参加，穆娜带资料"));
    assert!(l1.edited);
    assert_eq!(
        l1.original_translated.as_deref(),
        Some("木娜会参加，木娜带资料")
    );
    assert_eq!(l1.edited_at, Some(7_000));
    let l3 = detail.lines.iter().find(|l| l.id == third).unwrap();
    assert!(!l3.edited, "无命中的句不动");
    let lc = detail.lines.iter().find(|l| l.id == cancelled).unwrap();
    assert_eq!(lc.translated.as_deref(), Some("木娜已取消"), "取消句不改");
    let lp = detail.lines.iter().find(|l| l.id == pending).unwrap();
    assert_eq!(lp.translated.as_deref(), Some("木娜待定"), "未定稿句不改");

    // 搜索：新词命中当前值，旧词仍按别名命中。
    assert!(h::search(&s, "穆娜", 50)
        .iter()
        .any(|x| x.utterance_id == Some(first)));
    let old = h::search(&s, "木娜会参加", 50);
    assert_eq!(
        old.iter()
            .find(|x| x.utterance_id == Some(first))
            .unwrap()
            .translated
            .as_deref(),
        Some("穆娜会参加，穆娜带资料"),
        "旧译文别名返回当前值"
    );

    // 会后总结输入同源：喂给模型的是替换后的译文。
    let fed = h::summary_input(&s, sid).unwrap();
    assert_eq!(
        fed.iter().find(|l| l.id == first).unwrap().text,
        "穆娜会参加，穆娜带资料"
    );
    assert!(
        !fed.iter()
            .any(|l| l.id != pending && l.text.contains("木娜")),
        "旧名不再进总结（未定稿句不参与替换，按原样保留）"
    );

    // 纪要 ingest 同源：真实 MinutesDriver 从同一个库读，提示词里是新译文。
    let mut driver = MinutesDriver::new(
        &s,
        sid,
        MinutesConfig {
            enabled: true,
            ..MinutesConfig::default()
        },
        0,
    );
    assert!(driver.ingest(&s, 8_000) > 0);
    let llm = CaptureLlm::default();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    assert!(rt.block_on(driver.run(&llm, 8_100, true)).is_some());
    let prompt = llm.user.lock().unwrap().clone();
    assert!(prompt.contains("穆娜会参加"), "纪要读替换后译文");
    assert!(!prompt.contains("木娜会参加"), "纪要不再读旧译文");

    // 撤销整批：所有受影响句恢复替换前译文；撤销同样留痕（同一 op 只能撤一次）。
    h::history_undo(&mut s, &log, r.op_id, 9_000).unwrap();
    assert_eq!(
        s.get_utterance(first).unwrap().translated.as_deref(),
        Some("木娜会参加，木娜带资料")
    );
    assert_eq!(
        s.get_utterance(second).unwrap().translated.as_deref(),
        Some("这件事由木娜负责")
    );
    assert_eq!(
        h::history_undo(&mut s, &log, r.op_id, 9_100),
        Err(HistoryError::NotFound("history_op"))
    );

    // 再次替换后落库：重开库仍见替换值、原译文与留痕。
    let r2 = h::replace_all(&mut s, &log, sid, "木娜", "穆娜", 9_200).unwrap();
    drop(s);
    let s2 = SqliteStore::open(&path).unwrap();
    assert_eq!(
        s2.get_utterance(first).unwrap().translated.as_deref(),
        Some("穆娜会参加，穆娜带资料")
    );
    let after = h::session_detail(&s2, sid).unwrap();
    let reopened = after.lines.iter().find(|l| l.id == first).unwrap();
    assert_eq!(
        reopened.original_translated.as_deref(),
        Some("木娜会参加，木娜带资料"),
        "原译文始终取首条译文编辑的旧值"
    );
    assert!(reopened.edited);
    let traces: Vec<_> = s2
        .list_translation_edits(sid)
        .into_iter()
        .filter(|e| e.utterance_id == first)
        .collect();
    assert_eq!(traces.len(), 3, "替换、撤销、再替换各一条留痕");
    assert_eq!(
        (traces[0].old_value.as_str(), traces[0].new_value.as_str()),
        ("木娜会参加，木娜带资料", "穆娜会参加，穆娜带资料")
    );
    assert_eq!(r2.hits, 2);
}

/// 票 12 / C2：撤销最近一次编辑的真实装配——真实文件库 + 真实日志；恢复操作前译文、同样留痕，
/// 恢复后历史读取/搜索/总结输入同源；同一 op 只能撤销一次；句子暂不可编辑时保留 op。
#[test]
fn undo_restores_previous_translation_and_keeps_the_trace() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");

    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s);
    let line = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "ship alpha",
        Some("上线阿尔法"),
        2_000,
    );
    let blank = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "never translated",
        None,
        2_100,
    );
    s.end_session(sid, 3_000).unwrap();

    let log = h::HistoryEditLog::default();
    let first = h::edit_translation_line(&mut s, &log, line, "上线贝塔", 4_000).unwrap();
    let second = h::edit_translation_line(&mut s, &log, line, "上线伽马", 5_000).unwrap();
    assert_ne!(first.op_id, second.op_id, "每次写库一个撤销号");

    // 撤销最近一次：回到上一次的译文；edited 保持 1，原译文仍是首条旧值，撤销本身进留痕。
    h::history_undo(&mut s, &log, second.op_id, 6_000).unwrap();
    let u = s.get_utterance(line).unwrap();
    assert_eq!(u.translated.as_deref(), Some("上线贝塔"));
    assert!(u.edited, "撤销也留痕，edited 保持 1");
    let detail = h::session_detail(&s, sid).unwrap();
    let d = detail.lines.iter().find(|l| l.id == line).unwrap();
    assert_eq!(d.original_translated.as_deref(), Some("上线阿尔法"));
    assert_eq!(d.edited_at, Some(6_000), "编辑时间取最近一次留痕");
    assert_eq!(
        s.list_translation_edits(sid)
            .iter()
            .filter(|e| e.utterance_id == line)
            .count(),
        3,
        "两次编辑 + 一次撤销恢复"
    );

    // 同一 op 不可撤销两次。
    assert_eq!(
        h::history_undo(&mut s, &log, second.op_id, 6_500),
        Err(HistoryError::NotFound("history_op"))
    );

    // 撤销到原译文：历史读取、搜索、总结输入都读恢复后的值（搜索仍能搜到被撤掉的旧值别名）。
    h::history_undo(&mut s, &log, first.op_id, 7_000).unwrap();
    let after = h::session_detail(&s, sid).unwrap();
    let a = after.lines.iter().find(|l| l.id == line).unwrap();
    assert_eq!(a.translated.as_deref(), Some("上线阿尔法"));
    assert!(a.edited);
    assert_eq!(a.original_translated.as_deref(), Some("上线阿尔法"));
    let fed = h::summary_input(&s, sid).unwrap();
    assert_eq!(
        fed.iter().find(|l| l.id == line).unwrap().text,
        "上线阿尔法"
    );
    assert!(
        h::search(&s, "伽马", 50)
            .iter()
            .any(|x| x.utterance_id == Some(line)),
        "被撤掉的旧值仍是搜索别名"
    );

    // 原本没有译文的句子：补译后撤销 → 回到“没翻成”（空值），总结输入退回原文，不吞句。
    let supply = h::edit_translation_line(&mut s, &log, blank, "补上的译文", 8_000).unwrap();
    h::history_undo(&mut s, &log, supply.op_id, 8_100).unwrap();
    let b = s.get_utterance(blank).unwrap();
    assert_eq!(b.translated.as_deref(), Some(""));
    let fed2 = h::summary_input(&s, sid).unwrap();
    assert_eq!(
        fed2.iter().find(|l| l.id == blank).map(|l| l.text.as_str()),
        Some("never translated"),
        "空译文退回原文"
    );

    // 暂不可编辑时保留 op（不是“操作不存在”）：取消该句后撤销，连试两次都报 cancelled。
    let doomed = add(
        &mut s,
        sid,
        ChainKind::Listen,
        "cancel me",
        Some("取消我"),
        2_200,
    );
    let op = h::edit_translation_line(&mut s, &log, doomed, "改过", 9_000).unwrap();
    s.set_cancelled(doomed).unwrap();
    assert_eq!(
        h::history_undo(&mut s, &log, op.op_id, 9_100),
        Err(HistoryError::Invalid("cancelled"))
    );
    assert_eq!(
        h::history_undo(&mut s, &log, op.op_id, 9_200),
        Err(HistoryError::Invalid("cancelled")),
        "失败的撤销不丢 op"
    );

    // 落库：重开库仍是恢复后的值，撤销留痕也在。
    drop(s);
    let s2 = SqliteStore::open(&path).unwrap();
    assert_eq!(
        s2.get_utterance(line).unwrap().translated.as_deref(),
        Some("上线阿尔法")
    );
    assert_eq!(
        s2.list_translation_edits(sid)
            .iter()
            .filter(|e| e.utterance_id == line)
            .count(),
        4,
        "两次编辑 + 两次撤销各一条留痕"
    );
}
