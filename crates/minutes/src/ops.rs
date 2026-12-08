//! 模型输出（diff-ops JSON + 术语 + 话题结构 + 会议标题）解析。结构不合法一律视为解析失败（游标不推进）。

use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use crate::config::{TERMS_PER_ROUND_MAX, TERM_MAX_CHARS};
use crate::model::ItemKind;

/// 话题标题上限：**14 个字素**（SPEC-MT-01/02）。组合 emoji 算 1 个；不是 char、UTF-16 码元或字节数。
pub const TOPIC_MAX_GRAPHEMES: usize = 14;
/// 会议标题草稿上限：16 个字符（与界面输入上限一致；后端 `rename_session` 仍保留 100 字硬上限）。
pub const MEETING_TITLE_MAX_CHARS: usize = 16;

/// 解析失败（不带原文，避免日志泄露）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("minutes ops parse failed")]
pub struct ParseError;

#[derive(Clone, PartialEq, Eq)]
pub enum Op {
    Add {
        kind: ItemKind,
        text: String,
    },
    Update {
        id: u64,
        text: String,
        kind: Option<ItemKind>,
    },
    Close {
        id: u64,
    },
    /// 无变化；带 id 表示“本轮提到了该条目”（刷新引用轮次）。
    None {
        id: Option<u64>,
    },
}

impl std::fmt::Debug for Op {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Op::Add { kind, .. } => write!(f, "Add({kind:?})"),
            Op::Update { id, .. } => write!(f, "Update({id})"),
            Op::Close { id } => write!(f, "Close({id})"),
            Op::None { id } => write!(f, "None({id:?})"),
        }
    }
}

fn extract_json(raw: &str) -> Result<Value, ParseError> {
    let t = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        return Ok(v);
    }
    // 容忍 ```json 围栏或前后说明文字：取最外层 [..] / {..}。
    let start = t.find(['[', '{']).ok_or(ParseError)?;
    let end = t.rfind([']', '}']).ok_or(ParseError)?;
    if end <= start {
        return Err(ParseError);
    }
    serde_json::from_str(&t[start..=end]).map_err(|_| ParseError)
}

fn get_id(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn get_text(o: &serde_json::Map<String, Value>) -> Option<String> {
    let t = o.get("text")?.as_str()?.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// 本轮话题操作的目标（SPEC-MT-02）：缺省 `current`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicTarget {
    Current,
    RecentClosed,
}

/// 本轮至多一个话题操作（SPEC-MT-02）。模型从不给 `item_ids`，只给结构操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopicOp {
    Open {
        title: String,
    },
    Close,
    Update {
        target: TopicTarget,
        /// 合法标题（已 trim、≤14 字素）；非法/缺省为 `None`，只忽略该字段。
        title: Option<String>,
        summary: Option<String>,
    },
}

/// 一轮解析结果：条目差异 + 本轮产出的术语（原词写法，无译法）+ 至多一个话题操作 + 会议标题草稿。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundParse {
    pub ops: Vec<Op>,
    pub terms: Vec<String>,
    pub topic_op: Option<TopicOp>,
    /// 会议标题草稿（≤16 字）；缺省/非法为 `None`。
    pub title: Option<String>,
}

/// 术语条目接受两种写法：纯字符串，或 `{"name":"…"}`（容忍 `heard`/`note` 等附加字段，忽略）。
/// 单条不合法只丢弃该条（术语解析失败不影响 ops）。
fn parse_term(v: &Value) -> Option<String> {
    let name = match v {
        Value::String(s) => s.trim(),
        Value::Object(o) => o.get("name")?.as_str()?.trim(),
        _ => return None,
    };
    if name.is_empty() {
        return None;
    }
    let cut: String = name.chars().take(TERM_MAX_CHARS).collect();
    Some(cut.trim().to_string()).filter(|s| !s.is_empty())
}

/// 去重（大小写不敏感）并截断到单轮上限；没有 `terms` 字段或不是数组均视为空。
fn parse_terms(v: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = v else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for v in items {
        let Some(t) = parse_term(v) else { continue };
        let key = t.to_lowercase();
        if out.iter().any(|e| e.to_lowercase() == key) {
            continue;
        }
        out.push(t);
        if out.len() >= TERMS_PER_ROUND_MAX {
            break;
        }
    }
    out
}

/// 话题标题：缺省 / 非字符串 / 去空白后为空 / 超 14 字素 → `None`（保留上一轮，不截断、不报错）。
fn parse_topic_title(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if s.graphemes(true).count() > TOPIC_MAX_GRAPHEMES {
        return None;
    }
    Some(s.to_string())
}

/// 会议标题草稿：缺省 / 非字符串 / 去空白后为空 / 超 16 字符 → `None`（不截断、不报错）。
fn parse_meeting_title(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?.trim();
    if s.is_empty() || s.chars().count() > MEETING_TITLE_MAX_CHARS {
        return None;
    }
    Some(s.to_string())
}

/// 单条话题操作。`topics` 不是数组、元素不是对象、`op` 未知或 `open` 标题非法 → 跳过该条
/// （整条忽略，不报错、不影响 ops 提交），继续看后面的元素；取第一个**合法**操作。
fn parse_topic_op(v: Option<&Value>) -> Option<TopicOp> {
    let Value::Array(items) = v? else {
        return None;
    };
    for item in items {
        let Some(o) = item.as_object() else { continue };
        let Some(name) = o.get("op").and_then(Value::as_str) else {
            continue;
        };
        match name {
            "open" => {
                // 非法标题的 `open` 整条忽略，继续看后面的元素（不能就此认定本轮没有话题操作）。
                if let Some(title) = parse_topic_title(o.get("title")) {
                    return Some(TopicOp::Open { title });
                }
            }
            "close" => return Some(TopicOp::Close),
            "update" => {
                let target = match o.get("target").and_then(Value::as_str) {
                    Some("recent_closed") => TopicTarget::RecentClosed,
                    _ => TopicTarget::Current,
                };
                return Some(TopicOp::Update {
                    target,
                    title: parse_topic_title(o.get("title")),
                    summary: o
                        .get("summary")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string()),
                });
            }
            _ => {}
        }
    }
    None
}

/// 解析一轮输出：`[{op..}]`（旧形态，无术语/话题）或
/// `{"ops":[..],"terms":[..],"topics":[..],"title":"…"}`。
/// `ops` 不合法 → 整轮失败；`terms`/`topics`/`title` 不合法 → 只丢该项，不影响 ops 提交。
/// P0a 的 `topic` 字段已移除：同时出现时 `topics` 优先，`topic` 静默忽略。
pub fn parse_round(raw: &str) -> Result<RoundParse, ParseError> {
    let root = extract_json(raw)?;
    let (arr, terms, topic_op, title) = match root {
        Value::Array(a) => (a, Vec::new(), None, None),
        Value::Object(mut o) => {
            let terms = parse_terms(o.get("terms"));
            let topic_op = parse_topic_op(o.get("topics"));
            let title = parse_meeting_title(o.get("title"));
            match o.remove("ops") {
                Some(Value::Array(a)) => (a, terms, topic_op, title),
                _ => return Err(ParseError),
            }
        }
        _ => return Err(ParseError),
    };
    let mut out = Vec::with_capacity(arr.len());
    for v in &arr {
        let o = v.as_object().ok_or(ParseError)?;
        let name = o.get("op").and_then(Value::as_str).ok_or(ParseError)?;
        let id = o.get("id").and_then(get_id);
        let kind = o
            .get("kind")
            .and_then(Value::as_str)
            .map(|k| ItemKind::parse(k).ok_or(ParseError))
            .transpose()?;
        let op = match name {
            "add" => Op::Add {
                kind: kind.ok_or(ParseError)?,
                text: get_text(o).ok_or(ParseError)?,
            },
            "update" => Op::Update {
                id: id.ok_or(ParseError)?,
                text: get_text(o).ok_or(ParseError)?,
                kind,
            },
            "close" => Op::Close {
                id: id.ok_or(ParseError)?,
            },
            "none" => Op::None { id },
            _ => return Err(ParseError),
        };
        out.push(op);
    }
    Ok(RoundParse {
        ops: out,
        terms,
        topic_op,
        title,
    })
}

/// 只取条目差异（兼容旧调用/测试）；术语丢弃。
pub fn parse_ops(raw: &str) -> Result<Vec<Op>, ParseError> {
    parse_round(raw).map(|r| r.ops)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_array_object_and_fenced() {
        let a =
            r#"[{"op":"add","kind":"todo","text":"写文档"},{"op":"close","id":3},{"op":"none"}]"#;
        assert_eq!(parse_ops(a).unwrap().len(), 3);
        let b = r#"{"ops":[{"op":"update","id":"2","text":"改"}]}"#;
        assert!(matches!(parse_ops(b).unwrap()[0], Op::Update { id: 2, .. }));
        let c = "好的：\n```json\n[{\"op\":\"none\",\"id\":1}]\n```";
        assert_eq!(parse_ops(c).unwrap(), vec![Op::None { id: Some(1) }]);
        assert!(parse_ops("[]").unwrap().is_empty());
    }

    #[test]
    fn malformed_is_error() {
        for bad in [
            "",
            "not json",
            r#"[{"op":"add","text":"x"}]"#,
            r#"[{"op":"add","kind":"zzz","text":"x"}]"#,
            r#"[{"op":"update","text":"x"}]"#,
            r#"[{"op":"fly"}]"#,
            r#"[1]"#,
            r#"{"x":1}"#,
            r#"[{"op":"add","kind":"todo","text":"  "}]"#,
        ] {
            assert_eq!(parse_ops(bad), Err(ParseError), "{bad}");
        }
    }

    #[test]
    fn round_parses_ops_and_terms_together() {
        let raw = r#"{"ops":[{"op":"add","kind":"point","text":"接入 Nova"}],"terms":["Nova","李雷",{"name":"Acme"},{"name":"  "},"",42]}"#;
        let r = parse_round(raw).unwrap();
        assert_eq!(r.ops.len(), 1);
        assert_eq!(
            r.terms,
            vec!["Nova", "李雷", "Acme"],
            "字符串/对象名都收，空与非法丢"
        );
        // 裸 ops 数组仍兼容：术语为空。
        let old = parse_round(r#"[{"op":"none"}]"#).unwrap();
        assert!(old.terms.is_empty());
        // 术语字段坏掉不影响 ops 提交。
        let bad_terms = parse_round(r#"{"ops":[{"op":"none"}],"terms":"oops"}"#).unwrap();
        assert_eq!(bad_terms.ops, vec![Op::None { id: None }]);
        assert!(bad_terms.terms.is_empty());
        // terms 单个元素无效只丢该条。
        let mixed = parse_round(r#"{"ops":[],"terms":[1,null,"A"]}"#).unwrap();
        assert_eq!(mixed.terms, vec!["A"]);
    }

    #[test]
    fn topic_legal_trimmed_and_capped_at_14_graphemes() {
        let one = |raw: &str| {
            let r = parse_round(raw).unwrap();
            match r.topic_op {
                Some(TopicOp::Open { title }) => Some(title),
                _ => None,
            }
        };
        assert_eq!(
            one(r#"{"ops":[],"topics":[{"op":"open","title":"  预算评审  "}]}"#).as_deref(),
            Some("预算评审"),
            "去首尾空白"
        );
        // 14 个字素合法；家庭 emoji 是 1 个字素（4 char、11 UTF-16 码元），按字素计才不误判。
        let exactly = format!("👨‍👩‍👧‍👦{}", "字".repeat(13));
        assert_eq!(
            one(
                &serde_json::json!({ "ops": [], "topics": [{"op":"open","title": exactly}] })
                    .to_string()
            )
            .as_deref(),
            Some(exactly.as_str()),
            "14 字素完整保留，不截断"
        );
        assert!(
            exactly.encode_utf16().count() > 14,
            "用例能区分字素与 UTF-16"
        );
        // 15 个字素 → 整条 open 非法（不截断、不建话题）。
        let long = "字".repeat(TOPIC_MAX_GRAPHEMES + 1);
        assert_eq!(
            one(
                &serde_json::json!({ "ops": [], "topics": [{"op":"open","title": long}] })
                    .to_string()
            ),
            None,
            "非法 open 整条忽略"
        );
        // 缺省 / 非字符串 / 空串 / 去空白后为空 / 元素不是对象 → 没有话题；ops 照常提交。
        for raw in [
            r#"{"ops":[]}"#,
            r#"{"ops":[],"topics":[]}"#,
            r#"{"ops":[],"topics":"open"}"#,
            r#"{"ops":[],"topics":[{"op":"open","title":""}]}"#,
            r#"{"ops":[],"topics":[{"op":"open","title":"   "}]}"#,
            r#"{"ops":[],"topics":[{"op":"open","title":42}]}"#,
            r#"{"ops":[],"topics":[{"op":"fly"}]}"#,
            r#"{"ops":[],"topics":["不是对象"]}"#,
        ] {
            let r = parse_round(raw).unwrap();
            assert_eq!(r.topic_op, None, "{raw}");
            assert!(r.ops.is_empty(), "{raw}");
        }
        // 裸 ops 数组（旧形态）没有话题。
        assert_eq!(parse_round(r#"[{"op":"none"}]"#).unwrap().topic_op, None);
    }

    #[test]
    fn topics_supersede_legacy_topic_and_parse_close_and_update() {
        // P0a 的 `topic` 与 P0b 的 `topics` 同时出现：`topics` 胜出，`topic` 静默忽略。
        let r =
            parse_round(r#"{"ops":[],"topic":"旧形态","topics":[{"op":"open","title":"新形态"}]}"#)
                .unwrap();
        assert_eq!(
            r.topic_op,
            Some(TopicOp::Open {
                title: "新形态".into()
            })
        );
        // 只有 `topic`：不再产生话题（字段已移除）。
        assert_eq!(
            parse_round(r#"{"ops":[],"topic":"旧形态"}"#)
                .unwrap()
                .topic_op,
            None
        );
        assert_eq!(
            parse_round(r#"{"ops":[],"topics":[{"op":"close"}]}"#)
                .unwrap()
                .topic_op,
            Some(TopicOp::Close)
        );
        let up = parse_round(
            r#"{"ops":[],"topics":[{"op":"update","target":"recent_closed","title":"改名","summary":"摘要"}]}"#,
        )
        .unwrap()
        .topic_op;
        assert_eq!(
            up,
            Some(TopicOp::Update {
                target: TopicTarget::RecentClosed,
                title: Some("改名".into()),
                summary: Some("摘要".into())
            })
        );
        // 非法标题只忽略该字段，summary 仍生效；target 缺省 current。
        let up = parse_round(
            r#"{"ops":[],"topics":[{"op":"update","title":"字字字字字字字字字字字字字字字","summary":"摘要"}]}"#,
        )
        .unwrap()
        .topic_op;
        assert_eq!(
            up,
            Some(TopicOp::Update {
                target: TopicTarget::Current,
                title: None,
                summary: Some("摘要".into())
            })
        );
        // 数组里至多取第一条合法操作。
        let r =
            parse_round(r#"{"ops":[],"topics":[{"op":"close"},{"op":"open","title":"第二条"}]}"#)
                .unwrap();
        assert_eq!(r.topic_op, Some(TopicOp::Close));
        // 非法操作被跳过，后面的合法操作仍生效（不要因为第一条非法就整轮当作没有话题操作）。
        let r = parse_round(
            r#"{"ops":[],"topics":[{"op":"open","title":""},{"op":"fly"},{"op":"open","title":"预算评审"}]}"#,
        )
        .unwrap();
        assert_eq!(
            r.topic_op,
            Some(TopicOp::Open {
                title: "预算评审".into()
            }),
            "跳过非法 open / 未知 op，取第一条合法操作"
        );
        let r = parse_round(
            r#"{"ops":[],"topics":[{"op":"open","title":"字字字字字字字字字字字字字字字"},{"op":"close"}]}"#,
        )
        .unwrap();
        assert_eq!(
            r.topic_op,
            Some(TopicOp::Close),
            "非法 open 标题后仍能看到合法的 close"
        );
    }

    #[test]
    fn meeting_title_capped_at_16_chars() {
        let title = |raw: &str| parse_round(raw).unwrap().title;
        assert_eq!(
            title(r#"{"ops":[],"title":"  周会  "}"#).as_deref(),
            Some("周会")
        );
        let exactly = "字".repeat(MEETING_TITLE_MAX_CHARS);
        assert_eq!(
            title(&serde_json::json!({ "ops": [], "title": exactly }).to_string()),
            Some(exactly)
        );
        assert_eq!(
            title(&serde_json::json!({ "ops": [], "title": "字".repeat(17) }).to_string()),
            None,
            "17 字整条忽略"
        );
        for raw in [
            r#"{"ops":[]}"#,
            r#"{"ops":[],"title":""}"#,
            r#"{"ops":[],"title":"   "}"#,
            r#"{"ops":[],"title":42}"#,
            r#"{"ops":[],"title":null}"#,
        ] {
            assert_eq!(title(raw), None, "{raw}");
        }
        // 标题不合法不影响 ops 提交。
        let r =
            parse_round(r#"{"ops":[{"op":"none"}],"title":"字字字字字字字字字字字字字字字字字"}"#)
                .unwrap();
        assert_eq!(r.ops, vec![Op::None { id: None }]);
        assert_eq!(r.title, None);
    }

    #[test]
    fn terms_deduped_capped_and_cut_per_item() {
        let mut terms: Vec<serde_json::Value> = (0..20)
            .map(|i| serde_json::json!(format!("T{i}")))
            .collect();
        terms.push(serde_json::json!("t0"));
        let raw = serde_json::json!({ "ops": [], "terms": terms }).to_string();
        let r = parse_round(&raw).unwrap();
        assert_eq!(r.terms.len(), TERMS_PER_ROUND_MAX, "单轮上限");
        assert_eq!(r.terms[0], "T0");
        assert!(
            !r.terms
                .iter()
                .any(|t| t.eq_ignore_ascii_case("t0") && t != "T0"),
            "大小写不敏感去重"
        );
        let long = serde_json::json!({ "ops": [], "terms": ["长".repeat(80)] }).to_string();
        let r = parse_round(&long).unwrap();
        assert_eq!(r.terms[0].chars().count(), TERM_MAX_CHARS, "单条截断");
    }

    #[test]
    fn debug_has_no_text() {
        let op = Op::Add {
            kind: ItemKind::Point,
            text: "机密内容".into(),
        };
        assert!(!format!("{op:?}").contains("机密"));
    }
}
