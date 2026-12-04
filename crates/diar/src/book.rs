//! 说话人账本：改名 / 合并 / 改归属 / 撤销恢复的纯逻辑与操作日志。
//!
//! 语义**镜像前端 reducer**（`apps/desktop/src/lib/speakers/reducer.ts`，T-0042），两边必须一起改：
//! - 合并走 `merged_into` 链（不改句子的原始归属），读取一律经 `effective` 解析（防环，最多 32 跳）；
//! - `me` / `unknown` 不可合并、不可作为改归属目标，“我”的句子不可被改归属；`unknown` 不可改名；
//! - 改归属分 `One`（仅这句）与 `AllSame`（同类全部：当前有效归属相同的所有句子，含归属为空的）；
//! - 每次操作入 `done` 栈；撤销移到 `undone`，恢复回 `done`；任何新操作清空 `undone`；
//! - 名称：压缩空白后 ≤20 字，空串 = 恢复默认称呼；与其它有效说话人的显示名重名则拒绝。
//!
//! 与前端的差异（接线时需补）：新增 `Recluster` 日志项（会后离线回填整批改归属，可整体撤销，
//! 对应 spec/ipc.md `backfill_receipt{op:"recluster"}`）；前端 reducer 目前没有该项。
//! 用户手动改过归属的句子（`Reassign` 在 `done` 栈里）视为“已钉住”，回填不会覆盖。

use std::collections::BTreeMap;

use crate::clusterer::SpeakerId;

/// 账本里的说话人行 id（对应 db `speakers.id`，与簇 id 不同）。
pub type SpeakerKey = u32;
/// 句子 id（对应 db `utterances.id`）。
pub type UttId = u64;

/// 名称最大字符数（与前端 `MAX_NAME_CHARS` 一致）。
pub const MAX_NAME_CHARS: usize = 20;
/// 合并链最大跳数（与前端一致）。
const MAX_HOPS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakerRow {
    pub key: SpeakerKey,
    /// `spkN` / `me` / `unknown`（db.sql speakers.label）。
    pub label: String,
    pub display_name: Option<String>,
    pub merged_into: Option<SpeakerKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// 仅这句。
    One,
    /// 同类全部。
    AllSame,
}

/// 与前端 `SpeakerError` 同名同义。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BookError {
    #[error("找不到这位说话人")]
    NotFound,
    #[error("这个标记不能改名")]
    NotRenamable,
    #[error("名称太长")]
    TooLong,
    #[error("已有同名的说话人")]
    Duplicate,
    #[error("没有变化")]
    Unchanged,
    #[error("这位说话人已并入别人")]
    Merged,
    #[error("不能并入自己")]
    Same,
    #[error("我和未知不能合并")]
    NotMergeable,
    #[error("目标已并入别人")]
    TargetMerged,
    #[error("没有可撤销的操作")]
    NothingToUndo,
    #[error("没有可恢复的操作")]
    NothingToRedo,
}

/// 一次整批回填里的一句改动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    pub utt: UttId,
    pub prev: Option<SpeakerKey>,
    pub to: SpeakerKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogEntry {
    Rename {
        op_id: u64,
        ts: i64,
        key: SpeakerKey,
        from: Option<String>,
        to: Option<String>,
    },
    Merge {
        op_id: u64,
        ts: i64,
        from: SpeakerKey,
        into: SpeakerKey,
        count: usize,
    },
    Reassign {
        op_id: u64,
        ts: i64,
        scope: Scope,
        moved: Vec<Moved>,
        to: SpeakerKey,
    },
    Recluster {
        op_id: u64,
        ts: i64,
        moved: Vec<Moved>,
    },
}

impl LogEntry {
    pub fn op_id(&self) -> u64 {
        match self {
            Self::Rename { op_id, .. }
            | Self::Merge { op_id, .. }
            | Self::Reassign { op_id, .. }
            | Self::Recluster { op_id, .. } => *op_id,
        }
    }

    /// 受影响的句数（“已回填 N 条”）；改名只改显示，为 0。
    pub fn backfill_count(&self) -> usize {
        match self {
            Self::Rename { .. } => 0,
            Self::Merge { count, .. } => *count,
            Self::Reassign { moved, .. } | Self::Recluster { moved, .. } => moved.len(),
        }
    }
}

/// 用户可触发的操作（与前端 `SpeakerAction` 对应）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Rename {
        key: SpeakerKey,
        name: String,
    },
    Merge {
        from: SpeakerKey,
        into: SpeakerKey,
    },
    Reassign {
        utt: UttId,
        to: SpeakerKey,
        scope: Scope,
    },
    Undo,
    Redo,
}

/// 默认称呼：我 / ? / 对方 A（与前端 `defaultName`、palette 的 `letterOf` 一致）。
pub fn default_name(label: &str) -> String {
    match label {
        "me" => "我".to_string(),
        "unknown" => "?".to_string(),
        _ => match label_index(label) {
            Some(i) => format!("对方 {}", letter_of(i)),
            None => label.to_string(),
        },
    }
}

fn label_index(label: &str) -> Option<u32> {
    let rest = label.strip_prefix("spk")?;
    if rest.is_empty() || rest.len() > 6 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

fn letter_of(i: u32) -> char {
    char::from(b'A' + (i % 26) as u8)
}

fn normalize_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone)]
pub struct SpeakerBook {
    rows: BTreeMap<SpeakerKey, SpeakerRow>,
    order: Vec<SpeakerKey>,
    utts: BTreeMap<UttId, Option<SpeakerKey>>,
    peers: BTreeMap<SpeakerId, SpeakerKey>,
    done: Vec<LogEntry>,
    undone: Vec<LogEntry>,
    next_key: SpeakerKey,
    next_op: u64,
}

impl Default for SpeakerBook {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeakerBook {
    /// `me` 固定为 key 0，`unknown` 固定为 key 1。
    pub const ME: SpeakerKey = 0;
    pub const UNKNOWN: SpeakerKey = 1;

    pub fn new() -> Self {
        let mut b = Self {
            rows: BTreeMap::new(),
            order: Vec::new(),
            utts: BTreeMap::new(),
            peers: BTreeMap::new(),
            done: Vec::new(),
            undone: Vec::new(),
            next_key: 2,
            next_op: 1,
        };
        b.insert_row(Self::ME, "me");
        b.insert_row(Self::UNKNOWN, "unknown");
        b
    }

    fn insert_row(&mut self, key: SpeakerKey, label: &str) {
        self.rows.insert(
            key,
            SpeakerRow {
                key,
                label: label.to_string(),
                display_name: None,
                merged_into: None,
            },
        );
        self.order.push(key);
    }

    /// 取（必要时创建）某个聚类簇对应的说话人行，标签 `spk{簇 id}`。
    pub fn ensure_peer(&mut self, cluster: SpeakerId) -> SpeakerKey {
        if let Some(k) = self.peers.get(&cluster) {
            return *k;
        }
        let key = self.next_key;
        self.next_key += 1;
        self.insert_row(key, &format!("spk{cluster}"));
        self.peers.insert(cluster, key);
        key
    }

    /// 行 key 对应的簇 id（`me`/`unknown` 为 `None`）。
    pub fn cluster_of(&self, key: SpeakerKey) -> Option<SpeakerId> {
        self.peers.iter().find(|(_, k)| **k == key).map(|(c, _)| *c)
    }

    pub fn row(&self, key: SpeakerKey) -> Option<&SpeakerRow> {
        self.rows.get(&key)
    }

    /// 仍有效（未被合并掉）的说话人，按创建顺序。
    pub fn active(&self) -> Vec<&SpeakerRow> {
        self.order
            .iter()
            .filter_map(|k| self.rows.get(k))
            .filter(|r| r.merged_into.is_none())
            .collect()
    }

    /// 记录一句话的原始归属（新句子，或覆盖未被用户钉住的旧归属）。
    pub fn record_utt(&mut self, utt: UttId, speaker: Option<SpeakerKey>) {
        self.utts.insert(utt, speaker);
    }

    pub fn raw_speaker(&self, utt: UttId) -> Option<Option<SpeakerKey>> {
        self.utts.get(&utt).copied()
    }

    pub fn utt_count(&self) -> usize {
        self.utts.len()
    }

    /// 沿合并链解析当前有效说话人（防环，最多 32 跳）。
    pub fn resolve(&self, key: Option<SpeakerKey>) -> Option<SpeakerKey> {
        let mut cur = key;
        for _ in 0..MAX_HOPS {
            let Some(k) = cur else { break };
            match self.rows.get(&k) {
                None => return cur,
                Some(r) => match r.merged_into {
                    None => return cur,
                    Some(next) => cur = Some(next),
                },
            }
        }
        cur
    }

    /// 某句话当前有效的说话人；未记录的句子返回 `None`。
    pub fn effective(&self, utt: UttId) -> Option<SpeakerKey> {
        self.utts.get(&utt).and_then(|raw| self.resolve(*raw))
    }

    /// 展示名：显示名，否则默认称呼；`None`/未知行显示 `?`。
    pub fn display_label(&self, key: Option<SpeakerKey>) -> String {
        let Some(k) = key else {
            return default_name("unknown");
        };
        let eff = self.resolve(Some(k)).unwrap_or(k);
        match self.rows.get(&eff) {
            Some(r) => r
                .display_name
                .clone()
                .unwrap_or_else(|| default_name(&r.label)),
            None => default_name("unknown"),
        }
    }

    /// 每个有效说话人的句数。
    pub fn counts(&self) -> BTreeMap<SpeakerKey, usize> {
        let mut out: BTreeMap<SpeakerKey, usize> =
            self.active().iter().map(|r| (r.key, 0)).collect();
        for raw in self.utts.values() {
            if let Some(r) = self.resolve(*raw) {
                if let Some(c) = out.get_mut(&r) {
                    *c += 1;
                }
            }
        }
        out
    }

    pub fn done(&self) -> &[LogEntry] {
        &self.done
    }

    pub fn undone(&self) -> &[LogEntry] {
        &self.undone
    }

    /// 该句是否被用户手动改过归属（回填不得覆盖）。
    pub fn is_pinned(&self, utt: UttId) -> bool {
        self.done.iter().any(|e| match e {
            LogEntry::Reassign { moved, .. } => moved.iter().any(|m| m.utt == utt),
            _ => false,
        })
    }

    fn shown(&self, r: &SpeakerRow) -> String {
        r.display_name
            .clone()
            .unwrap_or_else(|| default_name(&r.label))
    }

    fn push_log(&mut self, e: LogEntry) {
        self.done.push(e);
        self.undone.clear();
        self.next_op += 1;
    }

    /// 执行一次用户操作；成功返回对应日志项（撤销/恢复返回被撤销/恢复的那一项）。
    pub fn apply(&mut self, action: Action, ts: i64) -> Result<LogEntry, BookError> {
        match action {
            Action::Rename { key, name } => self.rename(key, &name, ts),
            Action::Merge { from, into } => self.merge(from, into, ts),
            Action::Reassign { utt, to, scope } => self.reassign(utt, to, scope, ts),
            Action::Undo => self.undo(),
            Action::Redo => self.redo(),
        }
    }

    fn rename(&mut self, key: SpeakerKey, name: &str, ts: i64) -> Result<LogEntry, BookError> {
        let sp = self.rows.get(&key).ok_or(BookError::NotFound)?;
        if sp.merged_into.is_some() {
            return Err(BookError::Merged);
        }
        if sp.label == "unknown" {
            return Err(BookError::NotRenamable);
        }
        let name = normalize_name(name);
        if name.chars().count() > MAX_NAME_CHARS {
            return Err(BookError::TooLong);
        }
        let to = if name.is_empty() { None } else { Some(name) };
        if to == sp.display_name {
            return Err(BookError::Unchanged);
        }
        let shown = to.clone().unwrap_or_else(|| default_name(&sp.label));
        for other in self.active() {
            if other.key != key && self.shown(other) == shown {
                return Err(BookError::Duplicate);
            }
        }
        let from = sp.display_name.clone();
        if let Some(r) = self.rows.get_mut(&key) {
            r.display_name = to.clone();
        }
        let entry = LogEntry::Rename {
            op_id: self.next_op,
            ts,
            key,
            from,
            to,
        };
        self.push_log(entry.clone());
        Ok(entry)
    }

    fn merge(
        &mut self,
        from: SpeakerKey,
        into: SpeakerKey,
        ts: i64,
    ) -> Result<LogEntry, BookError> {
        let f = self.rows.get(&from).ok_or(BookError::NotFound)?;
        let t = self.rows.get(&into).ok_or(BookError::NotFound)?;
        if from == into {
            return Err(BookError::Same);
        }
        if f.merged_into.is_some() {
            return Err(BookError::Merged);
        }
        if t.merged_into.is_some() {
            return Err(BookError::TargetMerged);
        }
        let special = |r: &SpeakerRow| r.label == "me" || r.label == "unknown";
        if special(f) || special(t) {
            return Err(BookError::NotMergeable);
        }
        let count = self
            .utts
            .values()
            .filter(|r| self.resolve(**r) == Some(from))
            .count();
        if let Some(r) = self.rows.get_mut(&from) {
            r.merged_into = Some(into);
        }
        let entry = LogEntry::Merge {
            op_id: self.next_op,
            ts,
            from,
            into,
            count,
        };
        self.push_log(entry.clone());
        Ok(entry)
    }

    fn reassign(
        &mut self,
        utt: UttId,
        to: SpeakerKey,
        scope: Scope,
        ts: i64,
    ) -> Result<LogEntry, BookError> {
        if !self.utts.contains_key(&utt) {
            return Err(BookError::NotFound);
        }
        let target = self.rows.get(&to).ok_or(BookError::NotFound)?;
        if target.merged_into.is_some() {
            return Err(BookError::TargetMerged);
        }
        if target.label == "me" || target.label == "unknown" {
            return Err(BookError::NotMergeable);
        }
        let cur = self.effective(utt);
        if cur
            .and_then(|k| self.rows.get(&k))
            .is_some_and(|r| r.label == "me")
        {
            return Err(BookError::NotMergeable);
        }
        if cur == Some(to) {
            return Err(BookError::Unchanged);
        }
        let ids: Vec<UttId> = match scope {
            Scope::One => vec![utt],
            Scope::AllSame => self
                .utts
                .keys()
                .copied()
                .filter(|u| self.effective(*u) == cur)
                .collect(),
        };
        let moved: Vec<Moved> = ids
            .iter()
            .map(|u| Moved {
                utt: *u,
                prev: self.utts.get(u).copied().flatten(),
                to,
            })
            .collect();
        for m in &moved {
            self.utts.insert(m.utt, Some(to));
        }
        let entry = LogEntry::Reassign {
            op_id: self.next_op,
            ts,
            scope,
            moved,
            to,
        };
        self.push_log(entry.clone());
        Ok(entry)
    }

    /// 会后离线回填的整批改归属（可整体撤销）。跳过：被用户钉住的句子、“我”的句子、
    /// 目标是 me/unknown 的条目、已经在目标上的句子。没有任何改动时返回 `None` 且不写日志。
    pub fn apply_recluster(&mut self, moves: &[(UttId, SpeakerKey)], ts: i64) -> Option<LogEntry> {
        let mut moved = Vec::new();
        for (utt, to) in moves {
            let Some(raw) = self.utts.get(utt).copied() else {
                continue;
            };
            if self.is_pinned(*utt) {
                continue;
            }
            let Some(target) = self.resolve(Some(*to)) else {
                continue;
            };
            let t_ok = self
                .rows
                .get(&target)
                .is_some_and(|r| r.label != "me" && r.label != "unknown");
            if !t_ok {
                continue;
            }
            let cur = self.resolve(raw);
            if cur
                .and_then(|k| self.rows.get(&k))
                .is_some_and(|r| r.label == "me")
            {
                continue;
            }
            if cur == Some(target) {
                continue;
            }
            moved.push(Moved {
                utt: *utt,
                prev: raw,
                to: target,
            });
        }
        if moved.is_empty() {
            return None;
        }
        for m in &moved {
            self.utts.insert(m.utt, Some(m.to));
        }
        let entry = LogEntry::Recluster {
            op_id: self.next_op,
            ts,
            moved,
        };
        self.push_log(entry.clone());
        Some(entry)
    }

    fn revert(&mut self, e: &LogEntry) {
        match e {
            LogEntry::Rename { key, from, .. } => {
                if let Some(r) = self.rows.get_mut(key) {
                    r.display_name = from.clone();
                }
            }
            LogEntry::Merge { from, .. } => {
                if let Some(r) = self.rows.get_mut(from) {
                    r.merged_into = None;
                }
            }
            LogEntry::Reassign { moved, .. } | LogEntry::Recluster { moved, .. } => {
                for m in moved {
                    self.utts.insert(m.utt, m.prev);
                }
            }
        }
    }

    fn replay(&mut self, e: &LogEntry) {
        match e {
            LogEntry::Rename { key, to, .. } => {
                if let Some(r) = self.rows.get_mut(key) {
                    r.display_name = to.clone();
                }
            }
            LogEntry::Merge { from, into, .. } => {
                if let Some(r) = self.rows.get_mut(from) {
                    r.merged_into = Some(*into);
                }
            }
            LogEntry::Reassign { moved, .. } | LogEntry::Recluster { moved, .. } => {
                for m in moved {
                    self.utts.insert(m.utt, Some(m.to));
                }
            }
        }
    }

    fn undo(&mut self) -> Result<LogEntry, BookError> {
        let e = self.done.pop().ok_or(BookError::NothingToUndo)?;
        self.revert(&e);
        self.undone.push(e.clone());
        Ok(e)
    }

    fn redo(&mut self) -> Result<LogEntry, BookError> {
        let e = self.undone.pop().ok_or(BookError::NothingToRedo)?;
        self.replay(&e);
        self.done.push(e.clone());
        Ok(e)
    }
}
