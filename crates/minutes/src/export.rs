//! 纪要导出（零额外费用，功能设计 §15 “会后”）：Markdown / 纯文本 / HTML。
//!
//! 三种格式共用 [`groups`] 的分组、顺序与 [`one_line`] 的空白折叠规则——一份真值，不做第二套渲染。
//! HTML 供剪贴板富文本（`public.html`）与平台层的 RTFD 转换使用（票 15 / C5）。
//! P0b（SPEC-MT-02）：传入会议标题与话题时按 `会议标题 → 话题 → 类型分组` 输出，未归属任何话题的条目
//! 放在最后的「未归类」组；不传话题时保持 P0a 的扁平布局（旧调用与旧测试不变）。

use crate::model::{Item, ItemKind, ItemState, Topic};

const UNTAGGED_TITLE: &str = "未归类";
const DEFAULT_TITLE: &str = "会议纪要";

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 分组：决定 / 待办 / 要点 / 问题（界面写“要点”）；空组不出现。调用方按返回顺序输出。
fn groups<'a>(
    items: impl IntoIterator<Item = &'a Item>,
) -> Vec<(ItemKind, &'static str, Vec<&'a Item>)> {
    let all: Vec<&Item> = items.into_iter().collect();
    [
        (ItemKind::Decision, "决定"),
        (ItemKind::Todo, "待办"),
        (ItemKind::Point, "要点"),
        (ItemKind::Question, "问题"),
    ]
    .into_iter()
    .filter_map(|(kind, title)| {
        let rows: Vec<&Item> = all.iter().copied().filter(|i| i.kind == kind).collect();
        (!rows.is_empty()).then_some((kind, title, rows))
    })
    .collect()
}

/// 按话题切分条目：话题按传入顺序（当前在前），空话题不出现；不属于任何话题的条目单独返回。
/// 同一条目若被多个话题引用，会在每个话题下各出现一次（数据层已做去重，这里只按事实渲染）。
fn topic_groups<'a>(
    items: &'a [Item],
    topics: &'a [Topic],
) -> (Vec<(&'a str, Vec<&'a Item>)>, Vec<&'a Item>) {
    let mut tagged: Vec<u64> = Vec::new();
    let mut out = Vec::new();
    for t in topics {
        let rows: Vec<&Item> = items
            .iter()
            .filter(|i| t.item_ids.contains(&i.id))
            .collect();
        tagged.extend(t.item_ids.iter().copied());
        if !rows.is_empty() {
            out.push((t.title.as_str(), rows));
        }
    }
    let loose = items.iter().filter(|i| !tagged.contains(&i.id)).collect();
    (out, loose)
}

fn meeting_title(title: Option<&str>) -> String {
    title
        .map(one_line)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| DEFAULT_TITLE.to_string())
}

fn write_md_group(out: &mut String, kind: ItemKind, title: &str, rows: &[&Item]) {
    out.push_str(&format!("\n### {title}\n\n"));
    for it in rows {
        let line = one_line(&it.text);
        if kind == ItemKind::Todo {
            let done = it.state != ItemState::Open;
            out.push_str(&format!("- [{}] {line}\n", if done { "x" } else { " " }));
        } else {
            out.push_str(&format!("- {line}\n"));
        }
    }
}

fn write_txt_group(out: &mut String, kind: ItemKind, title: &str, rows: &[&Item]) {
    out.push_str(&format!("\n〔{title}〕\n"));
    for it in rows {
        let line = one_line(&it.text);
        if kind == ItemKind::Todo {
            let done = it.state != ItemState::Open;
            out.push_str(&format!("- [{}] {line}\n", if done { "x" } else { " " }));
        } else {
            out.push_str(&format!("- {line}\n"));
        }
    }
}

fn write_html_group(out: &mut String, kind: ItemKind, title: &str, rows: &[&Item]) {
    out.push_str(&format!("<h3>{title}</h3>\n<ul>\n"));
    for it in rows {
        let line = esc(&one_line(&it.text));
        let text = if kind == ItemKind::Todo {
            let mark = if it.state == ItemState::Open {
                "☐"
            } else {
                "☑"
            };
            format!("{mark} {line}")
        } else {
            line
        };
        out.push_str(&format!("<li>{text}</li>\n"));
    }
    out.push_str("</ul>\n");
}

/// Markdown 导出。待办用复选框，已关闭/冻结视为已完成。
pub fn to_markdown(items: &[Item]) -> String {
    to_markdown_topics(items, None, &[])
}

/// 按话题分组的 Markdown 导出（SPEC-MT-02 / MT-11）：`# 会议标题 → ## 话题 → ### 类型`；
/// 未归属话题的条目放最后的「未归类」组。`topics` 为空时退回扁平布局。
pub fn to_markdown_topics(items: &[Item], title: Option<&str>, topics: &[Topic]) -> String {
    let mut out = format!("# {}\n", meeting_title(title));
    if topics.is_empty() {
        let flat = groups(items.iter());
        for (kind, gtitle, rows) in &flat {
            out.push_str(&format!("\n## {gtitle}\n\n"));
            for it in rows {
                let done = it.state != ItemState::Open;
                let line = one_line(&it.text);
                match kind {
                    ItemKind::Todo => {
                        out.push_str(&format!("- [{}] {line}\n", if done { "x" } else { " " }))
                    }
                    _ => out.push_str(&format!("- {line}\n")),
                }
            }
        }
        if flat.is_empty() {
            out.push_str("\n（暂无条目）\n");
        }
        return out;
    }

    let (topic_groups, loose) = topic_groups(items, topics);
    let mut any = false;
    for (ttitle, rows) in topic_groups {
        out.push_str(&format!("\n## {}\n", one_line(ttitle)));
        for (kind, gtitle, rows) in groups(rows.iter().copied()) {
            write_md_group(&mut out, kind, gtitle, &rows);
        }
        any = true;
    }
    if !loose.is_empty() {
        out.push_str(&format!("\n## {UNTAGGED_TITLE}\n"));
        for (kind, gtitle, rows) in groups(loose.iter().copied()) {
            write_md_group(&mut out, kind, gtitle, &rows);
        }
        any = true;
    }
    if !any {
        out.push_str("\n（暂无条目）\n");
    }
    out
}

/// 纯文本导出（`minutes_export{format:"txt"}`，T-0042）：与 Markdown 同样分组与复选框，
/// 但不带 `#`/`##` 标记，分组名用【】，便于直接粘贴到聊天或邮件。
pub fn to_plain_text(items: &[Item]) -> String {
    to_plain_text_topics(items, None, &[])
}

/// 按话题分组的纯文本导出（MT-11）：首行会议标题，话题用【】，类型分组用〔〕。
pub fn to_plain_text_topics(items: &[Item], title: Option<&str>, topics: &[Topic]) -> String {
    let mut out = format!("{}\n", meeting_title(title));
    if topics.is_empty() {
        let flat = groups(items.iter());
        for (kind, gtitle, rows) in &flat {
            out.push_str(&format!("\n【{gtitle}】\n"));
            for it in rows {
                let line = one_line(&it.text);
                if *kind == ItemKind::Todo {
                    let done = it.state != ItemState::Open;
                    out.push_str(&format!("- [{}] {line}\n", if done { "x" } else { " " }));
                } else {
                    out.push_str(&format!("- {line}\n"));
                }
            }
        }
        if flat.is_empty() {
            out.push_str("\n（暂无条目）\n");
        }
        return out;
    }

    let (topic_groups, loose) = topic_groups(items, topics);
    let mut any = false;
    for (ttitle, rows) in topic_groups {
        out.push_str(&format!("\n【{}】\n", one_line(ttitle)));
        for (kind, gtitle, rows) in groups(rows.iter().copied()) {
            write_txt_group(&mut out, kind, gtitle, &rows);
        }
        any = true;
    }
    if !loose.is_empty() {
        out.push_str(&format!("\n【{UNTAGGED_TITLE}】\n"));
        for (kind, gtitle, rows) in groups(loose.iter().copied()) {
            write_txt_group(&mut out, kind, gtitle, &rows);
        }
        any = true;
    }
    if !any {
        out.push_str("\n（暂无条目）\n");
    }
    out
}

/// HTML 导出（票 15 / C5）：标题 `h1`、分组 `h2`、条目不排序的 `ul/li`，与 Markdown 同分组、同顺序、
/// 同空白折叠。待办用 `☐`/`☑`——复选框控件粘到文档应用会丢，字符不会（Cicada `RichCopy.swift` 同做法）。
/// 纯文本（Markdown）才是纯文本目标的真值；HTML 只负责富文本目标的结构，不引入视觉样式。
pub fn to_html(items: &[Item]) -> String {
    to_html_topics(items, None, &[])
}

/// 按话题分组的 HTML 导出：`h1` 会议标题、`h2` 话题、`h3` 类型分组，结构同 Markdown。
pub fn to_html_topics(items: &[Item], title: Option<&str>, topics: &[Topic]) -> String {
    let mut body = format!("<h1>{}</h1>\n", esc(&meeting_title(title)));
    if topics.is_empty() {
        let flat = groups(items.iter());
        if flat.is_empty() {
            body.push_str("<p>（暂无条目）</p>\n");
        } else {
            for (kind, gtitle, rows) in flat {
                body.push_str(&format!("<h2>{gtitle}</h2>\n<ul>\n"));
                for it in rows {
                    let line = esc(&one_line(&it.text));
                    let text = if kind == ItemKind::Todo {
                        let mark = if it.state == ItemState::Open {
                            "☐"
                        } else {
                            "☑"
                        };
                        format!("{mark} {line}")
                    } else {
                        line
                    };
                    body.push_str(&format!("<li>{text}</li>\n"));
                }
                body.push_str("</ul>\n");
            }
        }
        return format!(
            "<html><head><meta charset=\"utf-8\"></head><body>\n{body}</body></html>\n"
        );
    }

    let (topic_groups, loose) = topic_groups(items, topics);
    let mut any = false;
    for (ttitle, rows) in topic_groups {
        body.push_str(&format!("<h2>{}</h2>\n", esc(&one_line(ttitle))));
        for (kind, gtitle, rows) in groups(rows.iter().copied()) {
            write_html_group(&mut body, kind, gtitle, &rows);
        }
        any = true;
    }
    if !loose.is_empty() {
        body.push_str(&format!("<h2>{UNTAGGED_TITLE}</h2>\n"));
        for (kind, gtitle, rows) in groups(loose.iter().copied()) {
            write_html_group(&mut body, kind, gtitle, &rows);
        }
        any = true;
    }
    if !any {
        body.push_str("<p>（暂无条目）</p>\n");
    }
    format!("<html><head><meta charset=\"utf-8\"></head><body>\n{body}</body></html>\n")
}

/// HTML 文本转义（条目文本可能含 `<`、`&` 等；不转义会破坏结构）。
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_groups_and_empty() {
        let txt = to_plain_text(&[
            it(1, ItemKind::Todo, "写文档", ItemState::Open),
            it(2, ItemKind::Todo, "发版\n本周", ItemState::Closed),
            it(3, ItemKind::Decision, "采用方案 B", ItemState::Open),
        ]);
        assert_eq!(
            txt,
            "会议纪要\n\n【决定】\n- 采用方案 B\n\n【待办】\n- [ ] 写文档\n- [x] 发版 本周\n"
        );
        assert_eq!(to_plain_text(&[]), "会议纪要\n\n（暂无条目）\n");
    }

    fn it(id: u64, kind: ItemKind, text: &str, state: ItemState) -> Item {
        Item {
            id,
            kind,
            text: text.into(),
            state,
            last_ref_round: 0,
            src_seg_ids: vec![],
        }
    }

    #[test]
    fn groups_and_checkboxes() {
        let md = to_markdown(&[
            it(1, ItemKind::Todo, "写文档", ItemState::Open),
            it(2, ItemKind::Todo, "发版\n本周", ItemState::Closed),
            it(3, ItemKind::Decision, "采用方案 B", ItemState::Open),
            it(4, ItemKind::Question, "预算够吗", ItemState::Frozen),
        ]);
        assert_eq!(
            md,
            "# 会议纪要\n\n## 决定\n\n- 采用方案 B\n\n## 待办\n\n- [ ] 写文档\n- [x] 发版 本周\n\n## 问题\n\n- 预算够吗\n"
        );
    }

    #[test]
    fn empty() {
        assert_eq!(to_markdown(&[]), "# 会议纪要\n\n（暂无条目）\n");
    }

    #[test]
    fn html_groups_order_and_todo_marks() {
        let html = to_html(&[
            it(1, ItemKind::Todo, "写文档", ItemState::Open),
            it(2, ItemKind::Todo, "发版\n本周", ItemState::Frozen),
            it(3, ItemKind::Decision, "采用方案 B", ItemState::Open),
            it(4, ItemKind::Question, "预算够吗", ItemState::Closed),
        ]);
        assert_eq!(
            html,
            "<html><head><meta charset=\"utf-8\"></head><body>\n\
<h1>会议纪要</h1>\n\
<h2>决定</h2>\n<ul>\n<li>采用方案 B</li>\n</ul>\n\
<h2>待办</h2>\n<ul>\n<li>☐ 写文档</li>\n<li>☑ 发版 本周</li>\n</ul>\n\
<h2>问题</h2>\n<ul>\n<li>预算够吗</li>\n</ul>\n\
</body></html>\n"
        );
    }

    #[test]
    fn html_escapes_text() {
        let html = to_html(&[it(
            1,
            ItemKind::Point,
            "<b> & \"引号\" '单引号'",
            ItemState::Open,
        )]);
        assert!(html.contains("<li>&lt;b&gt; &amp; &quot;引号&quot; &#39;单引号&#39;</li>"));
        assert!(!html.contains("<b> &"));
    }

    #[test]
    fn html_empty() {
        assert_eq!(
            to_html(&[]),
            "<html><head><meta charset=\"utf-8\"></head><body>\n\
<h1>会议纪要</h1>\n<p>（暂无条目）</p>\n\
</body></html>\n"
        );
    }

    /// MT-11 共享 fixture：Rust 与前端 `export.test.ts` 读同一份文件，逐字比对 md/txt。
    #[test]
    fn export_by_topic_matches_shared_fixture() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/minutes_export_topics.json");
        let raw = std::fs::read_to_string(&path).expect("fixture 必须存在");
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let parse_kind = |s: &str| ItemKind::parse(s).unwrap();
        let parse_state = |s: &str| ItemState::parse(s).unwrap();
        let items: Vec<Item> = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| Item {
                id: i["id"].as_u64().unwrap(),
                kind: parse_kind(i["kind"].as_str().unwrap()),
                text: i["text"].as_str().unwrap().to_string(),
                state: parse_state(i["state"].as_str().unwrap()),
                last_ref_round: 0,
                src_seg_ids: vec![],
            })
            .collect();
        let topics: Vec<Topic> = v["topics"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Topic::from_json)
            .collect();
        let title = v["title"].as_str();
        assert_eq!(
            to_markdown_topics(&items, title, &topics),
            v["expected_md"].as_str().unwrap(),
            "Markdown 按话题分组逐字一致"
        );
        assert_eq!(
            to_plain_text_topics(&items, title, &topics),
            v["expected_txt"].as_str().unwrap(),
            "纯文本按话题分组逐字一致"
        );
        // 无话题时保持 P0a 扁平布局（旧导出测试即回归护栏）。
        let flat = to_markdown_topics(&items, None, &[]);
        assert_eq!(flat, to_markdown(&items));
        assert!(!flat.contains("未归类"));
    }

    /// 有话题但标题为空 / 全空白时回退默认标题，不输出空 `#` 行。
    #[test]
    fn topic_export_falls_back_on_blank_title() {
        let items = vec![it(1, ItemKind::Point, "要点", ItemState::Open)];
        let topics = vec![Topic {
            id: 1,
            title: "话题".into(),
            status: crate::model::TopicStatus::Current,
            summary: String::new(),
            item_ids: vec![1],
            started_at: 0,
            user_edited: false,
        }];
        assert!(to_markdown_topics(&items, Some("   "), &topics).starts_with("# 会议纪要\n"));
        assert!(to_plain_text_topics(&items, Some(""), &topics).starts_with("会议纪要\n"));
        assert!(to_html_topics(&items, None, &topics).contains("<h1>会议纪要</h1>"));
    }
}
