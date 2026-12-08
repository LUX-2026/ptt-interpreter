//! 复制及时总结真实装配（票 15 / C5）：真实 `SqliteStore`（完整迁移链、文件库）+ 真实
//! `history_svc::copy_minutes` + 真实 macOS 剪贴板（具名 pasteboard，不碰用户剪贴板）。
//!
//! 一次复制写入三种表示，测试逐种读回：HTML 结构（h1/h2/li、待办字符）、RTFD 解析回的纯文本、
//! Markdown 纯文本（与 `minutes_export{format:"md"}` 逐字一致）。改过条目后再复制，三种表示都跟着变，
//! 证明复制与导出、界面读的是同一份“当前”纪要，不是另建的渲染源或缓存。
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_app::composition::history_svc as h;
use ptt_app::composition::history_svc::HistoryError;
use ptt_app::dto::MinutesFormat;
use ptt_platform_macos::MacClipboard;
use ptt_store::store::MinutesCommit;
use ptt_store::{ItemKind, NewItem, NewSession, SqliteStore, Store, Tier};

fn open_session(s: &mut SqliteStore, title: &str) -> i64 {
    s.create_session(NewSession {
        started_at: 1_000,
        preset: "careful".into(),
        tier: Tier::B,
        peer_lang: "en".into(),
        my_lang: "zh".into(),
        title: Some(title.into()),
        no_save: false,
    })
    .unwrap()
}

/// 写入一轮纪要：要点 + 待办（待办保持 open，验证 HTML/RTFD 的 ☐ 与 Markdown 的 `[ ]`）。
/// 返回 (要点条目 id, 待办条目 id)。
fn seed_minutes(s: &mut SqliteStore, sid: i64) -> (i64, i64) {
    let mid = s.ensure_minutes(sid, 1).unwrap();
    let ids = s
        .commit_minutes_round(MinutesCommit {
            minutes_id: mid,
            new_cursor: 0,
            topics: None,
            items: vec![
                NewItem {
                    kind: ItemKind::Point,
                    text: "路线图下月定".into(),
                    src_utt_ids: vec![],
                },
                NewItem {
                    kind: ItemKind::Todo,
                    text: "补发会议材料".into(),
                    src_utt_ids: vec![],
                },
            ],
            round: 1,
            now: 1,
            delete_item_ids: Vec::new(),
        })
        .unwrap();
    (ids[0], ids[1])
}

#[test]
fn copy_writes_html_rtfd_and_markdown_from_current_minutes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");

    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s, "周会");
    let (point_id, todo_id) = seed_minutes(&mut s, sid);
    // ADR-0021 #5：条目文本可从界面改过；复制必须取“当前”文本，而不是生成时的旧文本。
    h::edit_item(&mut s, point_id, "路线图与排期下月定").unwrap();
    assert!(todo_id > 0, "待办条目应真实落库：{todo_id}");

    let clip = MacClipboard::named(format!("ptt-ticket15-copy-main-{}", std::process::id()));
    let receipt = h::copy_minutes(&s, &clip, sid).unwrap();
    assert!(
        receipt.html && receipt.rtfd && receipt.text,
        "三种表示都应写入：{receipt:?}"
    );

    let rb = clip.read_back();

    // HTML：结构来自同一份条目（h1 标题、h2 分组、待办 ☐ 与转义后的条目文本）。
    let html = rb.html.clone().expect("剪贴板应有 public.html");
    assert!(html.contains("<h1>周会</h1>"), "HTML 缺标题：{html}");
    assert!(html.contains("<h2>要点</h2>"), "HTML 缺要点分组：{html}");
    assert!(html.contains("<h2>待办</h2>"), "HTML 缺待办分组：{html}");
    assert!(
        html.contains("<li>路线图与排期下月定</li>"),
        "HTML 应是改过后的条目：{html}"
    );
    assert!(
        html.contains("<li>☐ 补发会议材料</li>"),
        "待办未勾选：{html}"
    );
    assert!(!html.contains("路线图下月定"), "HTML 不应带旧文本：{html}");

    // RTFD：平铺 RTFD 由同一份 HTML 经 AppKit 转换；解析回来必须能读到同一批文本。
    let rtfd_text = rb.rtfd_text.clone().expect("剪贴板应有可解析的 RTFD");
    assert!(
        rtfd_text.contains("路线图与排期下月定"),
        "RTFD 应是改过后的条目：{rtfd_text}"
    );
    assert!(
        rtfd_text.contains("补发会议材料"),
        "RTFD 缺待办条目：{rtfd_text}"
    );
    assert!(
        !rtfd_text.contains("路线图下月定"),
        "RTFD 不应带旧文本：{rtfd_text}"
    );

    // Markdown 纯文本：与 minutes_export{format:"md"} 逐字一致（同一条目源、同一渲染）。
    let md = rb.text.clone().expect("剪贴板应有 public.utf8-plain-text");
    assert_eq!(md, h::export_minutes(&s, sid, MinutesFormat::Md).unwrap());
    assert!(md.starts_with("# 周会\n"), "纯文本应是 Markdown：{md}");
    assert!(
        md.contains("## 要点\n\n- 路线图与排期下月定\n"),
        "缺要点行：{md}"
    );
    assert!(md.contains("- [ ] 补发会议材料\n"), "待办应是 [ ]：{md}");

    // 再改一次条目 → 再复制：三种表示全部反映新文本（同一份真值，不缓存）。
    h::edit_item(&mut s, point_id, "路线图改到十二月定").unwrap();
    h::copy_minutes(&s, &clip, sid).unwrap();
    let rb2 = clip.read_back();
    assert!(rb2.html.unwrap_or_default().contains("路线图改到十二月定"));
    assert!(rb2
        .rtfd_text
        .unwrap_or_default()
        .contains("路线图改到十二月定"));
    let md2 = rb2.text.unwrap_or_default();
    assert_eq!(md2, h::export_minutes(&s, sid, MinutesFormat::Md).unwrap());
    assert!(md2.contains("路线图改到十二月定"));
    assert!(!md2.contains("路线图与排期下月定"));
}

#[test]
fn empty_minutes_rejected_without_touching_clipboard() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let mut s = SqliteStore::open(&path).unwrap();
    let sid = open_session(&mut s, "无纪要");

    let clip = MacClipboard::named(format!("ptt-ticket15-copy-empty-{}", std::process::id()));
    let err = h::copy_minutes(&s, &clip, sid).unwrap_err();
    assert_eq!(err, HistoryError::Invalid("no_minutes"));
    let rb = clip.read_back();
    assert!(
        rb.html.is_none() && rb.rtfd.is_none() && rb.text.is_none(),
        "空纪要不得碰剪贴板：{rb:?}"
    );
}
