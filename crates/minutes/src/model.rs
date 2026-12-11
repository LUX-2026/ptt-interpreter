//! 纪要条目、话题与转写片段。含文本的类型手写 `Debug`，不输出文本。

use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Decision,
    Todo,
    Point,
    Question,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Todo => "todo",
            Self::Point => "point",
            Self::Question => "question",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "decision" => Some(Self::Decision),
            "todo" => Some(Self::Todo),
            "point" => Some(Self::Point),
            "question" => Some(Self::Question),
            _ => None,
        }
    }
}

/// 与 db.sql `minutes_items.state` 一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemState {
    Open,
    Closed,
    Frozen,
}

impl ItemState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Frozen => "frozen",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "open" => Some(Self::Open),
            "closed" => Some(Self::Closed),
            "frozen" => Some(Self::Frozen),
            _ => None,
        }
    }
}

/// 纪要条目；`id` 由代码分配、稳定，模型只引用。
#[derive(Clone, PartialEq, Eq)]
pub struct Item {
    pub id: u64,
    pub kind: ItemKind,
    pub text: String,
    pub state: ItemState,
    /// 最近一次被模型引用（add/update/close/none+id）的轮次。
    pub last_ref_round: u32,
    pub src_seg_ids: Vec<u64>,
}

impl std::fmt::Debug for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Item")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("state", &self.state)
            .field("text_chars", &self.text.chars().count())
            .finish()
    }
}

/// 话题状态（SPEC-MT-02）：当前话题与已结束话题。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicStatus {
    Current,
    Closed,
}

impl TopicStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Closed => "closed",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "current" => Some(Self::Current),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }
}

/// 会中话题（SPEC-MT-01/02）。标题由模型给出，`id` 与 `started_at` 由代码分配。
/// `topics[0]` 在有当前话题时恒为当前话题；已结束话题按最近关闭在前排列（模型只读写当前与最近关闭）。
#[derive(Clone, PartialEq, Eq)]
pub struct Topic {
    pub id: u64,
    pub title: String,
    pub status: TopicStatus,
    pub summary: String,
    pub item_ids: Vec<u64>,
    /// 当前话题首次出现的时刻（会话时间轴，毫秒）。
    pub started_at: u64,
    pub user_edited: bool,
}

impl Topic {
    /// 落库形态，对应 `db.sql` `minutes.topics` JSON 数组的元素。
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "status": self.status.as_str(),
            "summary": self.summary,
            "item_ids": self.item_ids,
            "started_at": self.started_at,
            "user_edited": self.user_edited,
        })
    }

    /// 从 `minutes.topics` 的单个 JSON 元素还原（重启恢复用）；不合法返回 `None`。
    pub fn from_json(v: &Value) -> Option<Self> {
        let o = v.as_object()?;
        let title = o.get("title")?.as_str()?.trim();
        if title.is_empty() {
            return None;
        }
        Some(Self {
            id: o.get("id")?.as_u64()?,
            title: title.to_string(),
            status: TopicStatus::parse(o.get("status")?.as_str()?)?,
            summary: o
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            item_ids: o
                .get("item_ids")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default(),
            started_at: o.get("started_at").and_then(Value::as_u64).unwrap_or(0),
            user_edited: o
                .get("user_edited")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    /// 整段 `minutes.topics` JSON → 话题列表；不是数组/坏 JSON 按“没有话题”，单个元素不合法只丢该条。
    pub fn list_from_json(raw: &str) -> Vec<Self> {
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Array(items)) => items.iter().filter_map(Self::from_json).collect(),
            _ => Vec::new(),
        }
    }
}

impl std::fmt::Debug for Topic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Topic")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("title_chars", &self.title.chars().count())
            .field("started_at", &self.started_at)
            .finish()
    }
}

/// 一条定稿转写（id 单调递增，对应 utterance id）。
#[derive(Clone, PartialEq, Eq)]
pub struct Segment {
    pub id: u64,
    pub text: String,
}

impl std::fmt::Debug for Segment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Segment")
            .field("id", &self.id)
            .field("text_chars", &self.text.chars().count())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_json_roundtrip_and_tolerant_list_parse() {
        let t = Topic {
            id: 1,
            title: "预算评审".into(),
            status: TopicStatus::Current,
            summary: "摘要".into(),
            item_ids: vec![2, 3],
            started_at: 70_000,
            user_edited: true,
        };
        assert_eq!(Topic::from_json(&t.to_json()).as_ref(), Some(&t));
        // `closed` 与 `current` 一样能往返；未知状态仍按不合法丢弃。
        let closed = Topic {
            status: TopicStatus::Closed,
            ..t.clone()
        };
        assert_eq!(Topic::from_json(&closed.to_json()).as_ref(), Some(&closed));
        assert_eq!(TopicStatus::parse("closed"), Some(TopicStatus::Closed));
        assert_eq!(TopicStatus::parse("Closed"), None);
        assert_eq!(TopicStatus::Closed.as_str(), "closed");
        // 坏 JSON / 非数组 → 没有话题；坏元素只丢该条。
        assert_eq!(Topic::list_from_json("不是 JSON"), Vec::new());
        assert_eq!(Topic::list_from_json(r#"{"id":1}"#), Vec::new());
        let list = Topic::list_from_json(
            r#"[{"id":1,"title":"预算评审","status":"current","started_at":70},
                {"id":2,"title":"  ","status":"current"},
                {"id":3,"title":"缺状态"},
                "不是对象"]"#,
        );
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].started_at, 70);
        assert_eq!(
            (
                list[0].summary.as_str(),
                list[0].item_ids.len(),
                list[0].user_edited
            ),
            ("", 0, false),
            "缺的可选字段按缺省值补齐"
        );
    }
}
