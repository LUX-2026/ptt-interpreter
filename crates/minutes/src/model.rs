//! 纪要条目与转写片段。含文本的类型手写 `Debug`，不输出文本。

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
