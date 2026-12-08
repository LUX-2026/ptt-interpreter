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

/// 话题状态：P0a 只有“当前话题”；已结束话题由 P0b 引入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicStatus {
    Current,
}

impl TopicStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "current" => Some(Self::Current),
            _ => None,
        }
    }
}

/// 会中当前话题（SPEC-MT-01）。标题由模型给出，`id` 与 `started_at` 由代码分配；
/// P0a 不挂条目、不生成摘要、不改名（`summary`/`item_ids`/`user_edited` 是 P0b 的字段位）。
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
