//! 纪要导出（零额外费用，功能设计 §15 “会后”）：Markdown / 纯文本 / HTML。
//!
//! 三种格式共用 [`groups`] 的分组、顺序与 [`one_line`] 的空白折叠规则——一份真值，不做第二套渲染。
//! HTML 供剪贴板富文本（`public.html`）与平台层的 RTFD 转换使用（票 15 / C5）。

use crate::model::{Item, ItemKind, ItemState};

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 分组：决定 / 待办 / 要点 / 问题（界面写“要点”）；空组不出现。调用方按返回顺序输出。
fn groups(items: &[Item]) -> Vec<(ItemKind, &'static str, Vec<&Item>)> {
    [
        (ItemKind::Decision, "决定"),
        (ItemKind::Todo, "待办"),
        (ItemKind::Point, "要点"),
        (ItemKind::Question, "问题"),
    ]
    .into_iter()
    .filter_map(|(kind, title)| {
        let rows: Vec<&Item> = items.iter().filter(|i| i.kind == kind).collect();
        (!rows.is_empty()).then_some((kind, title, rows))
    })
    .collect()
}

/// Markdown 导出。待办用复选框，已关闭/冻结视为已完成。
pub fn to_markdown(items: &[Item]) -> String {
    let mut out = String::from("# 会议纪要\n");
    let groups = groups(items);
    for (kind, title, rows) in &groups {
        out.push_str(&format!("\n## {title}\n\n"));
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
    if groups.is_empty() {
        out.push_str("\n（暂无条目）\n");
    }
    out
}

/// 纯文本导出（`minutes_export{format:"txt"}`，T-0042）：与 Markdown 同样分组与复选框，
/// 但不带 `#`/`##` 标记，分组名用【】，便于直接粘贴到聊天或邮件。
pub fn to_plain_text(items: &[Item]) -> String {
    let mut out = String::from("会议纪要\n");
    let groups = groups(items);
    for (kind, title, rows) in &groups {
        out.push_str(&format!("\n【{title}】\n"));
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
    if groups.is_empty() {
        out.push_str("\n（暂无条目）\n");
    }
    out
}

/// HTML 导出（票 15 / C5）：标题 `h1`、分组 `h2`、条目不排序的 `ul/li`，与 Markdown 同分组、同顺序、
/// 同空白折叠。待办用 `☐`/`☑`——复选框控件粘到文档应用会丢，字符不会（Cicada `RichCopy.swift` 同做法）。
/// 纯文本（Markdown）才是纯文本目标的真值；HTML 只负责富文本目标的结构，不引入视觉样式。
pub fn to_html(items: &[Item]) -> String {
    let groups = groups(items);
    let mut body = String::from("<h1>会议纪要</h1>\n");
    if groups.is_empty() {
        body.push_str("<p>（暂无条目）</p>\n");
    } else {
        for (kind, title, rows) in groups {
            body.push_str(&format!("<h2>{title}</h2>\n<ul>\n"));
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
}
