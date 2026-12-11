//! 纪要引擎：diff-ops 增量、稳定 ID、冻结、去重、游标事务、token 上限、故障隔离。
//!
//! 事务语义：一轮的全部变更先作用在 items 副本上，仅在解析成功后一次性提交（条目、游标、轮次、
//! 待处理队列同时前进）；解析/调用失败则状态原样保留，下一轮重读同一批（“失败不推进游标”）。

use std::collections::VecDeque;

use serde_json::{json, Value};

use crate::background::{Background, BgReject};
use crate::config::{
    MinutesConfig, BG_PROMPT_MAX_ITEMS, ITEM_MAX_CHARS, MAX_INPUT_CHARS, OUTPUT_MAX_TOKENS,
    PARSE_RETRIES, SRC_IDS_MAX, TERMS_MAX,
};
use crate::export::to_markdown;
use crate::lang::{LangGuard, LangTally};
use crate::model::{Item, ItemKind, ItemState, Segment, Topic, TopicStatus};
use crate::ops::{parse_round, Op, RoundParse, TopicOp, TopicTarget};
use crate::prompt::{background_prompt, minutes_prompt};
use crate::similarity::jaccard3;
use crate::trigger::{backoff_ms, decide, throttled, TickCtx, TriggerDecision, TriggerState};
use crate::{estimate_tokens, LlmErrorKind, LlmRequest, LlmTask, MinutesLlm};

/// 话题硬上限（SPEC-MT-02）：超出时把最旧两个已结束话题合并，当前话题永不参与。
const TOPIC_CAP: usize = 12;
/// 合并后的话题标题（固定文案）。
const MERGED_TOPIC_TITLE: &str = "前面的话题";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RoundStats {
    pub added: usize,
    pub updated: usize,
    pub closed: usize,
    /// 被去重拦截的新增（转为 update 或丢弃）。
    pub deduped: usize,
    /// 引用了不存在/已冻结条目等被忽略的操作。
    pub rejected: usize,
    /// 本轮新冻结的条目数。
    pub frozen: usize,
    /// `update` 指向的话题不存在（当前/最近结束都没有）：按 SPEC-MT-02 整条忽略，
    /// 这里显式记下，供测试与诊断区分“模型没给”与“给了但目标不在”。
    pub topic_update_ignored: bool,
}

/// 话题结构操作的显式结果（SPEC-MT-02：目标不存在时整条忽略，不回退、不报错）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopicOpOutcome {
    /// 没有话题操作，或操作已生效。
    Applied,
    /// `update` 的目标（当前或最近结束）不存在。
    UpdateTargetMissing,
}

impl RoundStats {
    pub fn changed(&self) -> bool {
        self.added + self.updated + self.closed > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoundOutcome {
    /// 没有新增转写，未调用模型。
    NothingNew,
    Applied {
        stats: RoundStats,
        cursor: u64,
        /// 本轮用量首次越过会话 token 上限（调用方据此提示一次“已降频”）。
        newly_throttled: bool,
    },
    /// 解析失败（已在轮内重试），游标与条目不变。
    ParseFailed { cursor: u64 },
    /// 调用失败，游标与条目不变，进入退避。
    LlmFailed { kind: LlmErrorKind, cursor: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgOutcome {
    Updated,
    /// 未启用 / 无条目可依据。
    Skipped,
    /// 会话 token 已达上限：不再调用模型（保留旧背景）。
    Throttled,
    Rejected(BgReject),
    LlmFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("minutes draft invalid")]
pub struct DraftError;

pub struct MinutesEngine {
    cfg: MinutesConfig,
    items: Vec<Item>,
    /// 会话术语（票 18）：纪要轮次产出的专名原词，按首见顺序、大小写不敏感去重、≤[`TERMS_MAX`]。
    /// 仅内存、仅本场；解析失败时保持上一版。
    terms: Vec<String>,
    /// 会中话题（SPEC-MT-01/02）：有当前话题时 `topics[0]` 恒为当前，其余为已结束话题（最近关闭在前）。
    topics: Vec<Topic>,
    /// 下一个话题 id（代码分配，模型从不创建 id）；重启后从 `max(id)+1` 继续。
    next_topic_id: u64,
    /// 会议标题草稿（模型每轮可给 ≤16 字）；仅当场次标题为空且用户未改过时由驱动落库。
    title_draft: Option<String>,
    next_id: u64,
    /// 已处理到的转写 id（游标，仅成功解析后前进）。
    cursor: u64,
    round: u32,
    tokens_used: u64,
    pending: VecDeque<Segment>,
    last_seg_id: u64,
    last_run_ms: u64,
    fail_streak: u32,
    next_retry_ms: u64,
    lang_guard: LangGuard,
    lang_hint: bool,
    /// 本次会话输入文本的语种构成（N-1118）；只在 `cfg.lang_auto` 时用于选输出语言。
    lang_tally: LangTally,
    pub background: Background,
}

impl std::fmt::Debug for MinutesEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MinutesEngine")
            .field("items", &self.items.len())
            .field("terms", &self.terms.len())
            .field("topics", &self.topics.len())
            .field("cursor", &self.cursor)
            .field("round", &self.round)
            .field("pending", &self.pending.len())
            .finish()
    }
}

/// 条目入库清洗：控制字符/换行转空格、trim、截断。**不**做尖括号全角化——存储与导出保留原文，
/// 防注入的全角化只在 prompt 构造层（`prompt::flat`）做。
fn clean_item_text(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .chars()
        .take(ITEM_MAX_CHARS)
        .collect()
}

fn add_src(it: &mut Item, src: &[u64]) {
    for id in src {
        if !it.src_seg_ids.contains(id) {
            it.src_seg_ids.push(*id);
        }
    }
    let n = it.src_seg_ids.len();
    if n > SRC_IDS_MAX {
        it.src_seg_ids.drain(0..n - SRC_IDS_MAX);
    }
}

/// 把 ops 作用到 `items`（调用方传副本）。
fn apply_ops(
    items: &mut Vec<Item>,
    next_id: &mut u64,
    ops: &[Op],
    round: u32,
    src: &[u64],
    sim: f64,
) -> RoundStats {
    let mut st = RoundStats::default();
    for op in ops {
        match op {
            Op::Add { kind, text } => {
                let text = clean_item_text(text);
                if text.is_empty() {
                    st.rejected += 1;
                    continue;
                }
                // 字符相似度兜底：与任一既有条目（含已冻结）过于相似则不新增。
                let mut best: Option<(usize, f64)> = None;
                for (i, it) in items.iter().enumerate() {
                    let s = jaccard3(&it.text, &text);
                    if best.is_none_or(|(_, b)| s > b) {
                        best = Some((i, s));
                    }
                }
                if let Some((i, s)) = best.filter(|(_, s)| *s >= sim) {
                    let _ = s;
                    st.deduped += 1;
                    if items[i].state != ItemState::Frozen {
                        items[i].text = text;
                        items[i].last_ref_round = round;
                        add_src(&mut items[i], src);
                        st.updated += 1;
                    }
                    continue;
                }
                let mut it = Item {
                    id: *next_id,
                    kind: *kind,
                    text,
                    state: ItemState::Open,
                    last_ref_round: round,
                    src_seg_ids: Vec::new(),
                };
                add_src(&mut it, src);
                *next_id += 1;
                items.push(it);
                st.added += 1;
            }
            Op::Update { id, text, kind } => {
                let text = clean_item_text(text);
                match items.iter_mut().find(|i| i.id == *id) {
                    Some(it) if it.state != ItemState::Frozen && !text.is_empty() => {
                        it.text = text;
                        if let Some(k) = kind {
                            it.kind = *k;
                        }
                        it.last_ref_round = round;
                        add_src(it, src);
                        st.updated += 1;
                    }
                    _ => st.rejected += 1,
                }
            }
            Op::Close { id } => match items.iter_mut().find(|i| i.id == *id) {
                Some(it) if it.state != ItemState::Frozen => {
                    if it.state == ItemState::Open {
                        it.state = ItemState::Closed;
                        st.closed += 1;
                    }
                    it.last_ref_round = round;
                }
                _ => st.rejected += 1,
            },
            Op::None { id } => {
                if let Some(id) = id {
                    if let Some(it) = items
                        .iter_mut()
                        .find(|i| i.id == *id && i.state != ItemState::Frozen)
                    {
                        it.last_ref_round = round;
                    }
                }
            }
        }
    }
    st
}

impl MinutesEngine {
    pub fn new(cfg: MinutesConfig, now_ms: u64) -> Self {
        let cfg = cfg.normalized();
        let mut background = Background::new(&cfg);
        // `llm.tasks.background.pinned` 在会话开始时注入（之后由 `set_background_pinned` 随设置即时切换）。
        background.set_pinned(cfg.bg_pinned);
        Self {
            background,
            lang_guard: LangGuard::new(&cfg.lang, cfg.lang_mismatch_n),
            cfg,
            items: Vec::new(),
            terms: Vec::new(),
            topics: Vec::new(),
            next_topic_id: 1,
            title_draft: None,
            next_id: 1,
            cursor: 0,
            round: 0,
            tokens_used: 0,
            pending: VecDeque::new(),
            last_seg_id: 0,
            last_run_ms: now_ms,
            fail_streak: 0,
            next_retry_ms: 0,
            lang_hint: false,
            lang_tally: LangTally::default(),
        }
    }

    pub fn config(&self) -> &MinutesConfig {
        &self.cfg
    }
    pub fn set_enabled(&mut self, on: bool) {
        self.cfg.enabled = on;
    }
    /// 热加载触发阈值（P3-v1-07-5）：间隔、字数、早触发静音/字数、会话 token 上限随设置即时生效；
    /// 语言设定也随设置即时生效（N-1118：显式设定可随时覆盖自动判定）。
    /// 不动已累积的状态（条目、游标、退避、背景与语言守卫）。
    pub fn reload_thresholds(&mut self, c: &MinutesConfig) {
        let n = c.clone().normalized();
        self.cfg.interval_min = n.interval_min;
        self.cfg.min_new_chars = n.min_new_chars;
        self.cfg.early_silence_s = n.early_silence_s;
        self.cfg.early_min_chars = n.early_min_chars;
        self.cfg.session_token_cap = n.session_token_cap;
        self.cfg.lang = n.lang;
        self.cfg.lang_auto = n.lang_auto;
        self.cfg.bg_enabled = n.bg_enabled;
        self.cfg.bg_pinned = n.bg_pinned;
        self.background.set_pinned(n.bg_pinned);
    }
    /// 固定/取消固定自动段（`llm.tasks.background.pinned` 设置切换时即时生效）。
    pub fn set_background_pinned(&mut self, pinned: bool) {
        self.cfg.bg_pinned = pinned;
        self.background.set_pinned(pinned);
    }
    pub fn background_pinned(&self) -> bool {
        self.background.pinned()
    }
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    /// 会话术语（票 18）：原词写法、首见序、已去重；只进当场的翻译上下文，不落库。
    pub fn terms(&self) -> &[String] {
        &self.terms
    }
    /// 会中话题（SPEC-MT-01/02）：有当前话题时 `topics[0]` 恒为当前；由 `persist` 写进 `minutes.topics`。
    pub fn topics(&self) -> &[Topic] {
        &self.topics
    }
    /// 会议标题草稿（≤16 字，已校验）；缺省为 `None`，由驱动决定是否写进 `sessions.title`。
    pub fn title_draft(&self) -> Option<&str> {
        self.title_draft.as_deref()
    }
    /// 取走标题草稿（驱动落库后调用，避免用户清空标题后又被旧草稿写回）。
    pub fn take_title_draft(&mut self) -> Option<String> {
        self.title_draft.take()
    }
    /// 重启恢复（M1/SPEC-MT-02）：整张表按库里原顺序装回（closed 也保留），`id`/`started_at`/
    /// `user_edited` 原样；`next_topic_id` 从 `max(id)+1` 继续，模型不会撞 id。
    pub fn restore_topics(&mut self, topics: Vec<Topic>) {
        self.next_topic_id = topics
            .iter()
            .map(|t| t.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        self.topics = topics;
    }
    /// 用户改名（命令层已 trim/校验 1–20 字）：置 `user_edited=true`，之后模型只可更新 `summary`。
    /// 话题不存在返回 `false`（不报错、不改数据）。
    pub fn rename_topic(&mut self, topic_id: u64, title: &str) -> bool {
        let Some(t) = self.topics.iter_mut().find(|t| t.id == topic_id) else {
            return false;
        };
        t.title = title.to_string();
        t.user_edited = true;
        true
    }
    /// 用户删除话题：条目留在引擎里，只是不再归属任何话题（变未归类）。
    pub fn delete_topic(&mut self, topic_id: u64) -> bool {
        let before = self.topics.len();
        self.topics.retain(|t| t.id != topic_id);
        self.topics.len() != before
    }
    /// 用户删除条目：从每个话题的 `item_ids` 移除，不留悬空 id。
    pub fn forget_item(&mut self, item_id: u64) {
        for t in &mut self.topics {
            t.item_ids.retain(|id| *id != item_id);
        }
    }
    pub fn cursor(&self) -> u64 {
        self.cursor
    }
    pub fn round(&self) -> u32 {
        self.round
    }
    pub fn tokens_used(&self) -> u64 {
        self.tokens_used
    }
    pub fn is_throttled(&self) -> bool {
        throttled(&self.cfg, self.tokens_used)
    }
    pub fn fail_streak(&self) -> u32 {
        self.fail_streak
    }
    pub fn pending_chars(&self) -> usize {
        self.pending.iter().map(|s| s.text.chars().count()).sum()
    }
    pub fn to_markdown(&self) -> String {
        to_markdown(&self.items)
    }

    /// 取走“语种不符”提示（连续 N 段不符时为真一次；只提示，不切换语言）。
    pub fn take_lang_hint(&mut self) -> bool {
        std::mem::take(&mut self.lang_hint)
    }

    /// 本轮纪要的输出语言（N-1118）：优先级 = 显式设置 > 自动判定 > 跟随字幕（`cfg.lang`）。
    fn effective_lang(&self) -> &str {
        if self.cfg.lang_auto {
            self.lang_tally.resolved().unwrap_or(&self.cfg.lang)
        } else {
            &self.cfg.lang
        }
    }

    /// 喂入一句定稿转写。id 必须单调递增；空文本或已处理/重复的 id 忽略。
    pub fn push_segment(&mut self, seg: Segment) -> bool {
        if seg.text.trim().is_empty() || seg.id <= self.cursor.max(self.last_seg_id) {
            return false;
        }
        if self.lang_guard.observe(&seg.text) {
            self.lang_hint = true;
        }
        self.lang_tally.observe(&seg.text);
        self.last_seg_id = seg.id;
        self.push_pieces(seg);
        if !self.cfg.enabled {
            // 纪要关闭期间不让转写无限堆积：只保留最近约一轮的量（丢最旧；整体留 1 句也不丢）。
            let mut total = self.pending_chars();
            while total > MAX_INPUT_CHARS && self.pending.len() > 1 {
                if let Some(old) = self.pending.pop_front() {
                    total -= old.text.chars().count();
                }
            }
        }
        true
    }

    /// 入队；超长单句按 `MAX_INPUT_CHARS` 拆成同 id 的多段，保证不丢内容（游标见 `run_round`）。
    fn push_pieces(&mut self, seg: Segment) {
        let chars: Vec<char> = seg.text.chars().collect();
        if chars.len() <= MAX_INPUT_CHARS {
            self.pending.push_back(seg);
            return;
        }
        for c in chars.chunks(MAX_INPUT_CHARS) {
            self.pending.push_back(Segment {
                id: seg.id,
                text: c.iter().collect(),
            });
        }
    }

    /// 清空翻译上下文时同时清空自动背景；纪要增量状态与翻译上下文互相独立，不动。
    pub fn on_context_cleared(&mut self) {
        self.background.reset_auto();
    }

    pub fn decide(&self, now_ms: u64, ctx: &TickCtx) -> TriggerDecision {
        decide(
            &self.cfg,
            &TriggerState {
                now_ms,
                last_run_ms: self.last_run_ms,
                new_chars: self.pending_chars(),
                tokens_used: self.tokens_used,
                fail_streak: self.fail_streak,
                next_retry_ms: self.next_retry_ms,
            },
            ctx,
        )
    }

    /// 定时驱动：条件满足才跑一轮，否则返回 None。
    pub async fn tick(
        &mut self,
        llm: &dyn MinutesLlm,
        now_ms: u64,
        ctx: &TickCtx,
    ) -> Option<RoundOutcome> {
        match self.decide(now_ms, ctx) {
            TriggerDecision::Run(_) => Some(self.run_round(llm, now_ms).await),
            TriggerDecision::Wait(_) => None,
        }
    }

    /// 手动刷新：不看字数与间隔，并清除退避/放弃状态。
    pub async fn refresh(&mut self, llm: &dyn MinutesLlm, now_ms: u64) -> RoundOutcome {
        self.fail_streak = 0;
        self.next_retry_ms = 0;
        self.run_round(llm, now_ms).await
    }

    /// 一个周期：纪要增量，若有变化再按需更新背景自动段。
    pub async fn run_cycle(
        &mut self,
        llm: &dyn MinutesLlm,
        now_ms: u64,
    ) -> (RoundOutcome, Option<BgOutcome>) {
        let r = self.run_round(llm, now_ms).await;
        let bg = match &r {
            RoundOutcome::Applied { stats, .. } if stats.changed() => {
                Some(self.update_background(llm).await)
            }
            _ => None,
        };
        (r, bg)
    }

    /// 取一批待处理转写（总字数 ≤ MAX_INPUT_CHARS；超长单句已在入队时拆段，故每段都能整段放入）。
    fn take_batch(&self) -> Vec<Segment> {
        let mut batch = Vec::new();
        let mut chars = 0usize;
        for s in &self.pending {
            let n = s.text.chars().count();
            if !batch.is_empty() && chars + n > MAX_INPUT_CHARS {
                break;
            }
            chars += n;
            batch.push(s.clone());
        }
        batch
    }

    fn note_failure(&mut self, now_ms: u64) {
        self.fail_streak = self.fail_streak.saturating_add(1);
        self.next_retry_ms = now_ms.saturating_add(backoff_ms(self.fail_streak));
    }

    /// 把本轮术语并入会话表：按小写去重、首见序保留、只追加不重排，满 [`TERMS_MAX`] 后不再收。
    fn merge_terms(&mut self, incoming: Vec<String>) {
        for t in incoming {
            let name = t.trim();
            if name.is_empty() {
                continue;
            }
            let key = name.to_lowercase();
            if self.terms.iter().any(|e| e.to_lowercase() == key) {
                continue;
            }
            if self.terms.len() >= TERMS_MAX {
                break;
            }
            self.terms.push(name.to_string());
        }
    }

    /// 应用本轮至多一个话题操作（SPEC-MT-02），在条目提交后、挂载本轮新条目前执行。
    /// `topics[0]` 恒为当前话题；关闭后仍留在原位（最近关闭的排最前）。`user_edited` 的话题只收
    /// `summary`，模型给的标题被忽略；目标不存在时整条忽略。
    fn apply_topic_op(&mut self, op: Option<TopicOp>, now_ms: u64) -> TopicOpOutcome {
        match op {
            None => {}
            Some(TopicOp::Open { title }) => {
                if let Some(t) = self.topics.first_mut() {
                    if t.status == TopicStatus::Current {
                        t.status = TopicStatus::Closed;
                    }
                }
                let id = self.next_topic_id;
                self.next_topic_id = self.next_topic_id.saturating_add(1);
                self.topics.insert(
                    0,
                    Topic {
                        id,
                        title,
                        status: TopicStatus::Current,
                        summary: String::new(),
                        item_ids: Vec::new(),
                        started_at: now_ms,
                        user_edited: false,
                    },
                );
            }
            Some(TopicOp::Close) => {
                if let Some(t) = self.topics.first_mut() {
                    if t.status == TopicStatus::Current {
                        t.status = TopicStatus::Closed;
                    }
                }
            }
            Some(TopicOp::Update {
                target,
                title,
                summary,
            }) => {
                let idx = match target {
                    TopicTarget::Current => self
                        .topics
                        .iter()
                        .position(|t| t.status == TopicStatus::Current),
                    TopicTarget::RecentClosed => self
                        .topics
                        .iter()
                        .position(|t| t.status == TopicStatus::Closed),
                };
                // #108：目标不存在时整条忽略（不回退到另一个目标）。显式返回，不再静默 return。
                let Some(t) = idx.and_then(|i| self.topics.get_mut(i)) else {
                    return TopicOpOutcome::UpdateTargetMissing;
                };
                if let Some(s) = summary {
                    t.summary = s;
                }
                if !t.user_edited {
                    if let Some(title) = title {
                        t.title = title;
                    }
                }
            }
        }
        TopicOpOutcome::Applied
    }

    /// 上一轮新分配的条目 id 区间 `[first, next_id)` 归属本轮结束时的当前话题；
    /// 关闭后再没有当前话题时保持未归类。已有条目的 update 不改变归属。
    fn attach_created(&mut self, created: &[u64]) {
        if created.is_empty() {
            return;
        }
        if let Some(t) = self.topics.first_mut() {
            if t.status == TopicStatus::Current {
                t.item_ids.extend(created.iter().copied());
            }
        }
    }

    /// 超出 [`TOPIC_CAP`] 时把 `topics[1..]` 里最旧的两个合并成一条（当前话题永不参与）：
    /// 复用较旧一条的 id 与 `started_at`，条目并集去重，`summary` 取先出现的非空，标题固定。
    ///
    /// 由驱动在**库 → 引擎对齐之后**调用（SPEC-MT-02）：用户可能刚在库里删掉一条已结束话题，
    /// 若先合并再对齐，被删话题的 id 会连同并进来的话题一起被丢掉。引擎自身不在 `run_round`
    /// 末尾合并，正是为了把这一步排在对齐之后。
    pub fn enforce_topic_cap(&mut self) {
        while self.topics.len() > TOPIC_CAP {
            let len = self.topics.len();
            if len < 3 {
                break;
            }
            let mut newer = self.topics.remove(len - 2);
            let Some(mut older) = self.topics.pop() else {
                break;
            };
            for id in newer.item_ids.drain(..) {
                if !older.item_ids.contains(&id) {
                    older.item_ids.push(id);
                }
            }
            if !newer.summary.is_empty() {
                older.summary = newer.summary;
            }
            older.title = MERGED_TOPIC_TITLE.to_string();
            older.status = TopicStatus::Closed;
            older.user_edited = false;
            self.topics.push(older);
        }
    }

    /// 跑一轮增量纪要。任何失败只体现在返回值与退避状态，不 panic、不动条目/游标。
    pub async fn run_round(&mut self, llm: &dyn MinutesLlm, now_ms: u64) -> RoundOutcome {
        let batch = self.take_batch();
        let Some(last) = batch.last().map(|s| s.id) else {
            return RoundOutcome::NothingNew;
        };
        // 游标只推进到“已完整送入”的最后一句：批尾若是某超长句的中间段，则回退到其前一句。
        let tail_complete = self.pending.get(batch.len()).is_none_or(|n| n.id != last);
        let new_cursor = if tail_complete {
            last
        } else {
            batch
                .iter()
                .rev()
                .map(|s| s.id)
                .find(|id| *id != last)
                .unwrap_or(self.cursor)
        };
        let round = self.round + 1;
        let lang = self.effective_lang().to_string();
        let req = {
            let input: Vec<&Item> = self
                .items
                .iter()
                .filter(|i| i.state != ItemState::Frozen)
                .collect();
            let (system, user) = minutes_prompt(&input, &batch, &lang, &self.topics);
            LlmRequest {
                task: LlmTask::Minutes,
                system,
                user,
                max_tokens: OUTPUT_MAX_TOKENS,
            }
        };
        let in_tokens = estimate_tokens(&req.system) + estimate_tokens(&req.user);
        let was_throttled = self.is_throttled();

        let mut parsed = None;
        for _ in 0..=PARSE_RETRIES {
            match llm.complete(&req).await {
                Err(e) => {
                    self.note_failure(now_ms);
                    return RoundOutcome::LlmFailed {
                        kind: e.kind,
                        cursor: self.cursor,
                    };
                }
                Ok(text) => {
                    self.tokens_used += in_tokens + estimate_tokens(&text);
                    if let Ok(r) = parse_round(&text) {
                        parsed = Some(r);
                        break;
                    }
                }
            }
        }
        let Some(parsed) = parsed else {
            self.note_failure(now_ms);
            return RoundOutcome::ParseFailed {
                cursor: self.cursor,
            };
        };
        let RoundParse {
            ops,
            terms,
            topic_op,
            title,
        } = parsed;

        // 提交：副本上应用 → 冻结 → 一次性替换。
        let mut src: Vec<u64> = batch.iter().map(|s| s.id).collect();
        src.dedup();
        let mut items = self.items.clone();
        let mut next_id = self.next_id;
        let first_new_id = next_id;
        let mut stats = apply_ops(
            &mut items,
            &mut next_id,
            &ops,
            round,
            &src,
            self.cfg.sim_threshold,
        );
        for it in items.iter_mut() {
            if it.state == ItemState::Closed
                && round.saturating_sub(it.last_ref_round) >= self.cfg.freeze_after
            {
                it.state = ItemState::Frozen;
                stats.frozen += 1;
            }
        }
        self.items = items;
        self.next_id = next_id;
        // 术语与话题只在整轮成功提交后并入（票 18 / SPEC-MT-02）：失败保留上一版。
        self.merge_terms(terms);
        if self.apply_topic_op(topic_op, now_ms) == TopicOpOutcome::UpdateTargetMissing {
            stats.topic_update_ignored = true;
        }
        let created: Vec<u64> = (first_new_id..self.next_id).collect();
        self.attach_created(&created);
        if title.is_some() {
            self.title_draft = title;
        }
        self.cursor = new_cursor;
        self.round = round;
        for _ in 0..batch.len() {
            self.pending.pop_front();
        }
        self.last_run_ms = now_ms;
        self.fail_streak = 0;
        self.next_retry_ms = 0;
        RoundOutcome::Applied {
            stats,
            cursor: new_cursor,
            newly_throttled: !was_throttled && self.is_throttled(),
        }
    }

    /// 更新背景自动段：失败/校验不过保留旧版，不影响纪要状态。
    pub async fn update_background(&mut self, llm: &dyn MinutesLlm) -> BgOutcome {
        if !self.cfg.bg_enabled || self.background.pinned() {
            return BgOutcome::Skipped;
        }
        if self.is_throttled() {
            return BgOutcome::Throttled;
        }
        let req = {
            let live: Vec<&Item> = self
                .items
                .iter()
                .filter(|i| i.state != ItemState::Frozen)
                .collect();
            if live.is_empty() {
                return BgOutcome::Skipped;
            }
            let skip = live.len().saturating_sub(BG_PROMPT_MAX_ITEMS);
            let recent = &live[skip..];
            let (system, user) = background_prompt(
                self.background.fixed(),
                self.background.auto(),
                recent,
                self.cfg.bg_auto_max,
            );
            LlmRequest {
                task: LlmTask::Background,
                system,
                user,
                max_tokens: OUTPUT_MAX_TOKENS,
            }
        };
        let in_tokens = estimate_tokens(&req.system) + estimate_tokens(&req.user);
        match llm.complete(&req).await {
            Err(_) => BgOutcome::LlmFailed,
            Ok(text) => {
                self.tokens_used += in_tokens + estimate_tokens(&text);
                let t = text.trim().trim_matches('`').trim();
                match self.background.apply_model_auto(t) {
                    Ok(()) => BgOutcome::Updated,
                    Err(r) => BgOutcome::Rejected(r),
                }
            }
        }
    }

    /// 崩溃恢复草稿（对应 db.sql `minutes_draft.payload`）：条目 + 游标 + 轮次 + 用量。
    /// 待处理转写不入草稿——重启后由 store 按游标重新读取。
    pub fn draft_json(&self) -> String {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|i| {
                json!({
                    "id": i.id,
                    "kind": i.kind.as_str(),
                    "text": i.text,
                    "state": i.state.as_str(),
                    "last_ref_round": i.last_ref_round,
                    "src": i.src_seg_ids,
                })
            })
            .collect();
        json!({
            "v": 1,
            "cursor": self.cursor,
            "round": self.round,
            "next_id": self.next_id,
            "tokens_used": self.tokens_used,
            "items": items,
            // 背景固定段/自动段/固定开关随草稿往返（历史版本不入草稿，另表 background_versions）。
            "background": {
                "fixed": self.background.fixed(),
                "auto": self.background.auto(),
                "pinned": self.background.pinned(),
            },
        })
        .to_string()
    }

    /// 从草稿恢复；任一字段不合法则整体拒绝且不改动现状。
    pub fn restore_draft(&mut self, payload: &str) -> Result<(), DraftError> {
        let v: Value = serde_json::from_str(payload).map_err(|_| DraftError)?;
        let num = |k: &str| v.get(k).and_then(Value::as_u64).ok_or(DraftError);
        if num("v")? != 1 {
            return Err(DraftError);
        }
        let (cursor, round, next_id, tokens) = (
            num("cursor")?,
            num("round")?,
            num("next_id")?,
            num("tokens_used")?,
        );
        let mut items = Vec::new();
        for o in v.get("items").and_then(Value::as_array).ok_or(DraftError)? {
            let g = |k: &str| o.get(k).ok_or(DraftError);
            items.push(Item {
                id: g("id")?.as_u64().ok_or(DraftError)?,
                kind: g("kind")?
                    .as_str()
                    .and_then(ItemKind::parse)
                    .ok_or(DraftError)?,
                text: g("text")?.as_str().ok_or(DraftError)?.to_string(),
                state: g("state")?
                    .as_str()
                    .and_then(ItemState::parse)
                    .ok_or(DraftError)?,
                last_ref_round: u32::try_from(g("last_ref_round")?.as_u64().ok_or(DraftError)?)
                    .map_err(|_| DraftError)?,
                src_seg_ids: g("src")?
                    .as_array()
                    .ok_or(DraftError)?
                    .iter()
                    .map(|x| x.as_u64().ok_or(DraftError))
                    .collect::<Result<_, _>>()?,
            });
        }
        // id 必须唯一；next_id 必须大于所有现存 id，否则后续新增会撞号（旧草稿/损坏时修正）。
        let mut seen = std::collections::HashSet::new();
        if !items.iter().all(|i| seen.insert(i.id)) {
            return Err(DraftError);
        }
        let max_id = items.iter().map(|i| i.id).max().unwrap_or(0);
        let next_id = next_id.max(max_id.checked_add(1).ok_or(DraftError)?).max(1);
        let round = u32::try_from(round).map_err(|_| DraftError)?;
        // 背景为可选字段（旧草稿没有）；存在则必须合法。
        let bg = match v.get("background") {
            None | Some(Value::Null) => None,
            Some(b) => {
                let fixed = b.get("fixed").and_then(Value::as_str).ok_or(DraftError)?;
                let auto = b.get("auto").and_then(Value::as_str).ok_or(DraftError)?;
                let pinned = b.get("pinned").and_then(Value::as_bool).ok_or(DraftError)?;
                Some((fixed.to_string(), auto.to_string(), pinned))
            }
        };
        if let Some((f, a, p)) = bg {
            self.background.restore_state(&f, &a, p);
        }
        self.items = items;
        self.cursor = cursor;
        self.round = round;
        self.next_id = next_id;
        self.tokens_used = tokens;
        self.pending.retain(|s| s.id > cursor);
        self.last_seg_id = self.last_seg_id.max(cursor);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trigger::{TriggerReason, WaitReason};
    use crate::{BoxFuture, LlmError};
    use std::sync::Mutex;

    fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        use std::task::{Context, Poll, Waker};
        let mut cx = Context::from_waker(Waker::noop());
        let mut fut = Box::pin(fut);
        for _ in 0..100_000 {
            if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
        }
        panic!("future 长期 Pending（测试防挂）");
    }

    #[derive(Default)]
    struct Mock {
        replies: Mutex<VecDeque<Result<String, LlmError>>>,
        seen: Mutex<Vec<LlmRequest>>,
    }
    impl Mock {
        fn with(r: Vec<Result<&str, LlmErrorKind>>) -> Self {
            let m = Mock::default();
            for x in r {
                m.replies
                    .lock()
                    .unwrap()
                    .push_back(x.map(String::from).map_err(LlmError::new));
            }
            m
        }
        fn calls(&self) -> usize {
            self.seen.lock().unwrap().len()
        }
        fn last_user(&self) -> String {
            self.seen.lock().unwrap().last().unwrap().user.clone()
        }
        fn last_system(&self) -> String {
            self.seen.lock().unwrap().last().unwrap().system.clone()
        }
    }
    impl MinutesLlm for Mock {
        fn complete<'a>(&'a self, req: &'a LlmRequest) -> BoxFuture<'a, Result<String, LlmError>> {
            self.seen.lock().unwrap().push(req.clone());
            let r = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(LlmError::new(LlmErrorKind::Other)));
            Box::pin(async move { r })
        }
    }

    fn eng() -> MinutesEngine {
        MinutesEngine::new(
            MinutesConfig {
                enabled: true,
                lang: "zh".into(),
                ..Default::default()
            },
            0,
        )
    }
    fn seg(id: u64, t: &str) -> Segment {
        Segment { id, text: t.into() }
    }
    const ADD_A: &str = r#"[{"op":"add","kind":"todo","text":"张三周五前完成接口联调"}]"#;
    const WITH_TERMS: &str = r#"{"ops":[{"op":"none"}],"terms":["Nova","李雷"]}"#;

    #[test]
    fn terms_merge_stable_deduped_and_fail_silent() {
        let mut e = eng();
        let m = Mock::with(vec![
            Ok(WITH_TERMS),
            Ok(r#"{"ops":[],"terms":["nova","Acme"]}"#),
            // 解析失败（含重试）不推进、不动术语。
            Ok("not json"),
            Ok("still not json"),
            Ok(r#"{"ops":[],"terms":["Uniswap V3"]}"#),
        ]);
        e.push_segment(seg(1, "Nova 接入，李雷负责"));
        assert!(matches!(
            block_on(e.run_round(&m, 1)),
            RoundOutcome::Applied { .. }
        ));
        assert_eq!(e.terms().to_vec(), vec!["Nova".to_string(), "李雷".into()]);
        e.push_segment(seg(2, "Acme 也来了"));
        block_on(e.run_round(&m, 2));
        assert_eq!(
            e.terms().to_vec(),
            vec!["Nova".to_string(), "李雷".into(), "Acme".into()],
            "小写重复不追加，新词只追加在尾部"
        );
        e.push_segment(seg(3, "坏输出"));
        assert!(matches!(
            block_on(e.run_round(&m, 3)),
            RoundOutcome::ParseFailed { .. }
        ));
        assert_eq!(
            e.terms().to_vec(),
            vec!["Nova".to_string(), "李雷".into(), "Acme".into()],
            "整轮失败不动术语"
        );
        e.push_segment(seg(4, "Uniswap V3 上线"));
        block_on(e.run_round(&m, 4));
        assert_eq!(e.terms().last().map(String::as_str), Some("Uniswap V3"));
        // 相邻两次集合小幅增长的注入行是前缀关系（稳定不重排）。
        let before = format!("Names: {}", e.terms()[..3].join("; "));
        let after = format!("Names: {}", e.terms().join("; "));
        assert!(after.starts_with(before.trim_end()));
    }

    #[test]
    fn topic_created_updated_kept_on_invalid_and_not_in_debug() {
        let mut e = eng();
        let m = Mock::with(vec![
            // 没有 topics → 不建话题。
            Ok(r#"{"ops":[],"terms":[]}"#),
            // 合法 open → 建一条当前话题，started_at 取本轮时刻。
            Ok(r#"{"ops":[],"terms":[],"topics":[{"op":"open","title":"预算评审"}]}"#),
            // 非法 open（超 14 字素）→ 保留上一轮标题，整轮仍成功。
            Ok(
                r#"{"ops":[],"terms":[],"topics":[{"op":"open","title":"字字字字字字字字字字字字字字字"}]}"#,
            ),
            // 合法 update（缺省 target=current）→ 更新同一条话题的标题，不重复建。
            Ok(r#"{"ops":[],"terms":[],"topics":[{"op":"update","title":"下周发布计划"}]}"#),
        ]);
        e.push_segment(seg(1, "第一轮"));
        block_on(e.run_round(&m, 1_000));
        assert!(e.topics().is_empty(), "没有 topics 不建话题");

        e.push_segment(seg(2, "第二轮"));
        block_on(e.run_round(&m, 70_000));
        assert_eq!(e.topics().len(), 1);
        assert_eq!(e.topics()[0].id, 1, "代码分配 id，模型从不给 id");
        assert_eq!(e.topics()[0].title, "预算评审");
        assert_eq!(e.topics()[0].status, TopicStatus::Current);
        assert_eq!(
            e.topics()[0].started_at,
            70_000,
            "started_at 取首次出现的时刻"
        );
        assert_eq!(
            (e.topics()[0].summary.as_str(), e.topics()[0].item_ids.len()),
            ("", 0)
        );
        assert!(!e.topics()[0].user_edited);

        e.push_segment(seg(3, "第三轮"));
        block_on(e.run_round(&m, 130_000));
        assert_eq!(e.topics().len(), 1, "非法标题保留上一轮，不重复建");
        assert_eq!(e.topics()[0].title, "预算评审");
        assert_eq!(e.topics()[0].started_at, 70_000, "沿用首次出现时刻");

        e.push_segment(seg(4, "第四轮"));
        block_on(e.run_round(&m, 190_000));
        assert_eq!(e.topics().len(), 1);
        assert_eq!(e.topics()[0].title, "下周发布计划");

        assert!(!format!("{e:?}").contains("发布计划"), "Debug 不输出标题");
        assert_eq!(
            e.topics()[0].to_json()["status"],
            json!("current"),
            "落库形态与 DTO 一致"
        );
    }

    #[test]
    fn restored_topic_keeps_started_at_and_only_title_changes() {
        let mut e = eng();
        // 重启恢复：库里已有当前话题（首次出现于 70_000）。
        e.restore_topics(vec![Topic {
            id: 1,
            title: "预算评审".into(),
            status: TopicStatus::Current,
            summary: String::new(),
            item_ids: Vec::new(),
            started_at: 70_000,
            user_edited: false,
        }]);
        let m = Mock::with(vec![Ok(
            r#"{"ops":[],"terms":[],"topics":[{"op":"update","title":"下周发布计划"}]}"#,
        )]);
        e.push_segment(seg(1, "重启后的第一轮"));
        block_on(e.run_round(&m, 190_000));
        assert_eq!(e.topics().len(), 1, "不重复建话题");
        assert_eq!(e.topics()[0].title, "下周发布计划");
        assert_eq!(
            e.topics()[0].started_at,
            70_000,
            "started_at 保持首次出现的时刻，不按重启后的 now 重置"
        );
    }

    #[test]
    fn update_without_matching_target_is_explicitly_ignored() {
        // #108：`update` 目标不存在 → 整条忽略（不回退、不报错），但不静默：RoundStats 记下。
        let mut e = eng();
        let m = Mock::with(vec![Ok(
            r#"{"ops":[],"terms":[],"topics":[{"op":"update","target":"recent_closed","summary":"没有目标"}]}"#,
        )]);
        e.push_segment(seg(1, "没有话题的一轮"));
        match block_on(e.run_round(&m, 1_000)) {
            RoundOutcome::Applied { stats, .. } => {
                assert!(stats.topic_update_ignored, "目标不存在要显式记录");
            }
            other => panic!("{other:?}"),
        }
        assert!(e.topics().is_empty(), "没有话题可改，不凭空建");

        // 只有最近结束话题（没有当前）时，`recent_closed` 仍能改到它。
        e.restore_topics(vec![Topic {
            id: 1,
            title: "已结束".into(),
            status: TopicStatus::Closed,
            summary: "旧".into(),
            item_ids: Vec::new(),
            started_at: 10,
            user_edited: false,
        }]);
        let m = Mock::with(vec![Ok(
            r#"{"ops":[],"terms":[],"topics":[{"op":"update","target":"recent_closed","summary":"新摘要"}]}"#,
        )]);
        e.push_segment(seg(2, "第二轮"));
        match block_on(e.run_round(&m, 2_000)) {
            RoundOutcome::Applied { stats, .. } => {
                assert!(!stats.topic_update_ignored);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(e.topics()[0].summary, "新摘要");
    }

    #[test]
    fn restore_keeps_whole_table_and_next_id_continues() {
        let mut e = eng();
        e.restore_topics(vec![
            Topic {
                id: 7,
                title: "当前".into(),
                status: TopicStatus::Current,
                summary: "现摘要".into(),
                item_ids: vec![3],
                started_at: 200,
                user_edited: false,
            },
            Topic {
                id: 4,
                title: "已结束".into(),
                status: TopicStatus::Closed,
                summary: "旧摘要".into(),
                item_ids: vec![1, 2],
                started_at: 10,
                user_edited: true,
            },
        ]);
        assert_eq!(e.topics().len(), 2, "closed 话题也必须恢复");
        assert_eq!(e.topics()[0].title, "当前", "原顺序不变");
        assert_eq!(e.topics()[1].title, "已结束");
        let m = Mock::with(vec![Ok(
            r#"{"ops":[],"terms":[],"topics":[{"op":"open","title":"新一轮"}]}"#,
        )]);
        e.push_segment(seg(1, "重启后的第一轮"));
        block_on(e.run_round(&m, 1_000));
        assert_eq!(e.topics()[0].title, "新一轮");
        assert_eq!(e.topics()[0].id, 8, "新 id 从 max(id)+1 继续");
        assert_eq!(e.topics()[1].title, "当前", "原当前话题被关闭保留");
        assert_eq!(e.topics()[1].status, TopicStatus::Closed);
        assert_eq!(e.topics()[2].title, "已结束");
    }

    #[test]
    fn failed_round_keeps_previous_topic() {
        let mut e = eng();
        let m = Mock::with(vec![
            Ok(r#"{"ops":[],"terms":[],"topics":[{"op":"open","title":"预算评审"}]}"#),
            Ok("not json"),
            Ok("still not json"),
        ]);
        e.push_segment(seg(1, "第一轮"));
        block_on(e.run_round(&m, 1_000));
        assert_eq!(e.topics()[0].title, "预算评审");
        e.push_segment(seg(2, "第二轮"));
        assert!(matches!(
            block_on(e.run_round(&m, 2_000)),
            RoundOutcome::ParseFailed { .. }
        ));
        assert_eq!(e.topics()[0].title, "预算评审", "整轮失败不动话题");
    }

    #[test]
    fn terms_capped_at_thirty_keeping_first_seen() {
        let mut e = eng();
        let m = Mock::default();
        for round in 0..4 {
            let terms: Vec<String> = (0..10).map(|i| format!("T{}", round * 10 + i)).collect();
            m.replies.lock().unwrap().push_back(Ok(
                serde_json::json!({ "ops": [], "terms": terms }).to_string(),
            ));
        }
        for id in 1..=4 {
            e.push_segment(seg(id, &format!("第 {id} 段")));
            block_on(e.run_round(&m, id));
        }
        assert_eq!(e.terms().len(), TERMS_MAX);
        assert_eq!(e.terms()[0], "T0");
        assert_eq!(e.terms().last().map(String::as_str), Some("T29"));
    }

    #[test]
    fn incremental_no_repeat_and_stable_ids() {
        let mut e = eng();
        let m = Mock::with(vec![
            Ok(ADD_A),
            Ok(r#"[{"op":"add","kind":"decision","text":"采用方案B"}]"#),
        ]);
        e.push_segment(seg(1, "第一批旧转写内容AAA"));
        let r = block_on(e.run_round(&m, 1));
        assert!(matches!(r, RoundOutcome::Applied { cursor: 1, .. }));
        e.push_segment(seg(2, "第二批新转写内容BBB"));
        block_on(e.run_round(&m, 2));
        let u = m.last_user();
        assert!(u.contains("第二批新转写内容BBB"));
        assert!(!u.contains("第一批旧转写内容AAA"), "只送游标之后的新增");
        assert!(u.contains("[1] todo(open)"), "未关闭条目带稳定 id 送入");
        let ids: Vec<u64> = e.items().iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![1, 2]);
        assert_eq!(e.cursor(), 2);
        assert_eq!(block_on(e.run_round(&m, 3)), RoundOutcome::NothingNew);
        assert_eq!(m.calls(), 2, "无新增不调用模型");
    }

    #[test]
    fn dedup_similarity_fallback() {
        let mut e = eng();
        let m = Mock::with(vec![
            Ok(ADD_A),
            Ok(r#"[{"op":"add","kind":"todo","text":"张三周五前完成接口联调工作"}]"#),
        ]);
        e.push_segment(seg(1, "x1"));
        block_on(e.run_round(&m, 1));
        e.push_segment(seg(2, "x2"));
        let r = block_on(e.run_round(&m, 2));
        let RoundOutcome::Applied { stats, .. } = r else {
            panic!("{r:?}")
        };
        assert_eq!((stats.added, stats.deduped, stats.updated), (0, 1, 1));
        assert_eq!(e.items().len(), 1, "不重复新增");
        assert!(e.items()[0].text.ends_with("工作"), "转为 update");
    }

    #[test]
    fn parse_failure_rolls_back_and_retries_once() {
        let mut e = eng();
        let m = Mock::with(vec![Ok(ADD_A)]);
        e.push_segment(seg(1, "第一批"));
        block_on(e.run_round(&m, 1));
        let before_items = e.items().to_vec();
        let before_tokens = e.tokens_used();
        e.push_segment(seg(2, "第二批"));
        let bad = Mock::with(vec![Ok("乱码"), Ok("[{\"op\":")]);
        let r = block_on(e.run_round(&bad, 2));
        assert_eq!(r, RoundOutcome::ParseFailed { cursor: 1 });
        assert_eq!(bad.calls(), 2, "轮内重试 1 次");
        assert_eq!(e.cursor(), 1, "游标不前进");
        assert_eq!(e.round(), 1);
        assert_eq!(e.items(), &before_items[..]);
        assert_eq!(e.pending_chars(), 3, "同一批保留待重读");
        assert!(e.tokens_used() > before_tokens);
        // 下一轮补上，不遗漏。
        let ok = Mock::with(vec![Ok(r#"[{"op":"none"}]"#)]);
        let r = block_on(e.refresh(&ok, 3));
        assert!(matches!(
            r,
            RoundOutcome::NothingNew | RoundOutcome::Applied { .. }
        ));
    }

    #[test]
    fn parse_failure_then_retry_succeeds_in_round() {
        let mut e = eng();
        let m = Mock::with(vec![Ok("oops"), Ok(ADD_A)]);
        e.push_segment(seg(1, "第一批"));
        let r = block_on(e.run_round(&m, 1));
        assert!(matches!(r, RoundOutcome::Applied { .. }));
        assert_eq!(m.calls(), 2);
        assert_eq!(e.items().len(), 1);
    }

    #[test]
    fn failed_batch_is_reread_next_round() {
        let mut e = eng();
        e.push_segment(seg(1, "批一内容"));
        let bad = Mock::with(vec![Ok("x"), Ok("y")]);
        block_on(e.run_round(&bad, 1));
        e.push_segment(seg(2, "批二内容"));
        let ok = Mock::with(vec![Ok(ADD_A)]);
        let r = block_on(e.run_round(&ok, 100_000));
        assert!(matches!(r, RoundOutcome::Applied { cursor: 2, .. }));
        let u = ok.last_user();
        assert!(u.contains("批一内容") && u.contains("批二内容"));
    }

    #[test]
    fn llm_failure_isolated_with_backoff() {
        let mut e = eng();
        e.push_segment(seg(1, &"字".repeat(400)));
        let m = Mock::with(vec![Err(LlmErrorKind::Timeout)]);
        let r = block_on(e.run_round(&m, 10 * 60_000));
        assert_eq!(
            r,
            RoundOutcome::LlmFailed {
                kind: LlmErrorKind::Timeout,
                cursor: 0
            }
        );
        assert_eq!((e.cursor(), e.round(), e.items().len()), (0, 0, 0));
        assert_eq!(e.fail_streak(), 1);
        let ctx = TickCtx::default();
        assert_eq!(
            e.decide(10 * 60_000 + 29_999, &ctx),
            TriggerDecision::Wait(WaitReason::Backoff)
        );
        assert_eq!(
            e.decide(10 * 60_000 + 30_000, &ctx),
            TriggerDecision::Run(TriggerReason::Periodic)
        );
    }

    #[test]
    fn gives_up_after_8_failures_until_manual_refresh() {
        let mut e = eng();
        e.push_segment(seg(1, &"字".repeat(400)));
        let m = Mock::default(); // 默认返回 Err(Other)
        let mut now = 10 * 60_000;
        for _ in 0..8 {
            block_on(e.run_round(&m, now));
            now += 16 * 60_000;
        }
        assert_eq!(
            e.decide(now, &TickCtx::default()),
            TriggerDecision::Wait(WaitReason::GaveUp)
        );
        let ok = Mock::with(vec![Ok(ADD_A)]);
        assert!(matches!(
            block_on(e.refresh(&ok, now)),
            RoundOutcome::Applied { .. }
        ));
        assert_eq!(e.fail_streak(), 0);
    }

    #[test]
    fn token_cap_throttles_and_flags_once() {
        let mut cfg = MinutesConfig {
            enabled: true,
            session_token_cap: 20_000,
            ..Default::default()
        };
        cfg.interval_min = 5;
        let mut e = MinutesEngine::new(cfg, 0);
        e.push_segment(seg(1, &"字".repeat(11_000)));
        let m = Mock::with(vec![Ok(ADD_A), Ok(ADD_A)]);
        let r = block_on(e.run_round(&m, 5 * 60_000));
        let RoundOutcome::Applied {
            newly_throttled, ..
        } = r
        else {
            panic!("{r:?}")
        };
        assert!(
            !newly_throttled && !e.is_throttled(),
            "约 11k+ token 未到 20k"
        );
        e.push_segment(seg(2, &"字".repeat(11_000)));
        let r = block_on(e.run_round(&m, 10 * 60_000));
        let RoundOutcome::Applied {
            newly_throttled, ..
        } = r
        else {
            panic!("{r:?}")
        };
        assert!(newly_throttled && e.is_throttled());
        assert!(e.tokens_used() >= 20_000);
        // 降频到 15 分钟，且不再提前触发。
        e.push_segment(seg(3, &"字".repeat(400)));
        let quiet = TickCtx {
            silence_ms: 120_000,
            ..Default::default()
        };
        assert_eq!(
            e.decide(10 * 60_000 + 14 * 60_000, &quiet),
            TriggerDecision::Wait(WaitReason::NotDue)
        );
        assert_eq!(
            e.decide(10 * 60_000 + 15 * 60_000, &quiet),
            TriggerDecision::Run(TriggerReason::Periodic)
        );
    }

    #[test]
    fn oversized_input_is_split_across_rounds_without_loss() {
        let mut e = eng();
        for i in 1..=3u64 {
            e.push_segment(seg(i, &"字".repeat(6_000)));
        }
        let m = Mock::with(vec![Ok("[]"), Ok("[]")]);
        let r = block_on(e.run_round(&m, 1));
        assert!(matches!(r, RoundOutcome::Applied { cursor: 2, .. }));
        assert_eq!(e.pending_chars(), 6_000, "余下留待下一轮");
        let r = block_on(e.run_round(&m, 2));
        assert!(matches!(r, RoundOutcome::Applied { cursor: 3, .. }));
    }

    #[test]
    fn closed_items_freeze_after_three_unreferenced_rounds() {
        let mut e = eng();
        let m = Mock::with(vec![
            Ok(ADD_A),
            Ok(r#"[{"op":"close","id":1}]"#),
            Ok(r#"[{"op":"none"}]"#),
            Ok(r#"[{"op":"none"}]"#),
            Ok(r#"[{"op":"none"}]"#),
        ]);
        for r in 1..=4u64 {
            e.push_segment(seg(r, &format!("第{r}轮内容")));
            block_on(e.run_round(&m, r));
            if r == 2 {
                assert_eq!(e.items()[0].state, ItemState::Closed);
            }
            if r == 3 {
                assert_eq!(e.items()[0].state, ItemState::Closed, "仅 1 个周期未引用");
            }
        }
        assert_eq!(
            e.items()[0].state,
            ItemState::Closed,
            "第 4 轮结束：close 于第 2 轮，差 2"
        );
        e.push_segment(seg(5, "第5轮内容"));
        block_on(e.run_round(&m, 5));
        assert_eq!(
            e.items()[0].state,
            ItemState::Frozen,
            "3 个周期未被引用即冻结"
        );
        e.push_segment(seg(6, "第6轮内容"));
        let m2 = Mock::with(vec![Ok(
            r#"[{"op":"update","id":1,"text":"想改冻结条目"},{"op":"close","id":99}]"#,
        )]);
        let r = block_on(e.run_round(&m2, 6));
        let RoundOutcome::Applied { stats, .. } = r else {
            panic!("{r:?}")
        };
        assert_eq!((stats.updated, stats.rejected), (0, 2));
        assert_eq!(
            e.items()[0].text,
            "张三周五前完成接口联调",
            "冻结条目不被改写"
        );
        assert!(!m2.last_user().contains("[1] "), "冻结条目不再进入输入");
        // 与冻结条目近似的新增被丢弃，不会复活。
        e.push_segment(seg(7, "第7轮内容"));
        let m3 = Mock::with(vec![Ok(ADD_A)]);
        block_on(e.run_round(&m3, 7));
        assert_eq!(e.items().len(), 1);
    }

    #[test]
    fn background_updates_with_minutes_and_keeps_old_on_failure() {
        let mut e = eng();
        e.background.set_fixed("Q3 路线图评审");
        let m = Mock::with(vec![Ok(ADD_A), Ok("讨论接口联调与发布排期")]);
        e.push_segment(seg(1, "内容"));
        let (r, bg) = block_on(e.run_cycle(&m, 1));
        assert!(matches!(r, RoundOutcome::Applied { .. }));
        assert_eq!(bg, Some(BgOutcome::Updated));
        assert_eq!(e.background.auto(), "讨论接口联调与发布排期");
        assert_eq!(e.background.fixed(), "Q3 路线图评审");
        assert_eq!(
            e.background.render().as_deref(),
            Some("Q3 路线图评审\n讨论接口联调与发布排期")
        );
        let req = m.seen.lock().unwrap().last().unwrap().clone();
        assert_eq!(req.task, LlmTask::Background);
        // 过长 → 保留旧版；模型失败 → 保留旧版；固定后不再调用。
        let long = "长".repeat(300);
        let m2 = Mock::with(vec![Ok(&long), Err(LlmErrorKind::Timeout)]);
        assert_eq!(
            block_on(e.update_background(&m2)),
            BgOutcome::Rejected(BgReject::TooLong)
        );
        assert_eq!(block_on(e.update_background(&m2)), BgOutcome::LlmFailed);
        assert_eq!(e.background.auto(), "讨论接口联调与发布排期");
        e.background.set_pinned(true);
        assert_eq!(block_on(e.update_background(&m2)), BgOutcome::Skipped);
        assert_eq!(m2.calls(), 2);
        e.background.set_pinned(false);
        e.on_context_cleared();
        assert_eq!(e.background.auto(), "");
        assert_eq!(
            e.background.fixed(),
            "Q3 路线图评审",
            "清空上下文只清自动段"
        );
        assert_eq!(e.items().len(), 1, "纪要状态与翻译上下文独立");
    }

    #[test]
    fn background_pinned_comes_from_config_and_switches_immediately() {
        let pinned_cfg = MinutesConfig {
            bg_pinned: true,
            ..Default::default()
        };
        let mut e = MinutesEngine::new(pinned_cfg, 0);
        assert!(e.background.pinned(), "会话开始即按配置注入固定状态");
        assert_eq!(
            e.background.apply_model_auto("讨论预算与发布时间"),
            Err(BgReject::Pinned),
            "固定后自动段不被模型改写"
        );
        // 设置切换（热加载）→ 立刻可改写；再切回 → 立刻拦住。
        e.reload_thresholds(&MinutesConfig {
            bg_pinned: false,
            ..Default::default()
        });
        assert!(!e.background.pinned());
        assert!(e.background.apply_model_auto("讨论预算与发布时间").is_ok());
        e.reload_thresholds(&MinutesConfig {
            bg_pinned: true,
            ..Default::default()
        });
        assert_eq!(
            e.background
                .apply_model_auto("讨论预算与发布时间，新增人员"),
            Err(BgReject::Pinned)
        );
        // 纪要线程每 200ms 走的即时通道。
        e.set_background_pinned(false);
        assert!(!e.background.pinned());
    }

    #[test]
    fn background_off_skips_auto_update() {
        let mut e = MinutesEngine::new(
            MinutesConfig {
                bg_enabled: false,
                ..Default::default()
            },
            0,
        );
        let m = Mock::with(vec![Ok("讨论接口联调")]);
        assert_eq!(block_on(e.update_background(&m)), BgOutcome::Skipped);
        assert_eq!(m.calls(), 0, "关着自动背景时不调模型");
    }

    #[test]
    fn tick_respects_enabled_and_conditions() {
        let mut cfg = MinutesConfig::default();
        assert!(!cfg.enabled, "默认关");
        cfg.enabled = false;
        let mut e = MinutesEngine::new(cfg, 0);
        e.push_segment(seg(1, &"字".repeat(400)));
        let m = Mock::with(vec![Ok(ADD_A)]);
        assert!(block_on(e.tick(&m, 6 * 60_000, &TickCtx::default())).is_none());
        e.set_enabled(true);
        assert!(block_on(e.tick(&m, 4 * 60_000, &TickCtx::default())).is_none());
        let busy = TickCtx {
            user_speaking: true,
            ..Default::default()
        };
        assert!(block_on(e.tick(&m, 6 * 60_000, &busy)).is_none());
        assert!(block_on(e.tick(&m, 6 * 60_000, &TickCtx::default())).is_some());
    }

    #[test]
    fn segment_guards_and_lang_hint() {
        let mut e = eng();
        assert!(e.push_segment(seg(1, "ok then")));
        assert!(!e.push_segment(seg(1, "dup")));
        assert!(!e.push_segment(seg(2, "   ")));
        for (i, t) in [
            "we should ship it",
            "the budget is fine",
            "next topic please",
        ]
        .iter()
        .enumerate()
        {
            e.push_segment(seg(10 + i as u64, t));
        }
        assert!(e.take_lang_hint());
        assert!(!e.take_lang_hint());
    }

    #[test]
    fn explicit_language_overrides_auto_detection() {
        let mut e = MinutesEngine::new(
            MinutesConfig {
                enabled: true,
                lang: "zh".into(),
                lang_auto: false,
                ..Default::default()
            },
            0,
        );
        e.push_segment(seg(
            1,
            "Let's review the budget next Monday morning and ship it.",
        ));
        e.push_segment(seg(
            2,
            "Please send the report to the whole team before the meeting.",
        ));
        let m = Mock::with(vec![Ok(ADD_A)]);
        block_on(e.run_round(&m, 1));
        assert!(
            m.last_system().contains("语言代码 zh"),
            "显式设定优先于自动判定"
        );

        // 热加载：会话中途改为显式设定也立即生效。
        let mut auto = MinutesEngine::new(
            MinutesConfig {
                enabled: true,
                lang: "zh".into(),
                lang_auto: true,
                ..Default::default()
            },
            0,
        );
        auto.push_segment(seg(
            1,
            "Let's review the budget next Monday morning and ship it.",
        ));
        auto.push_segment(seg(
            2,
            "Please send the report to the whole team before the meeting.",
        ));
        let m2 = Mock::with(vec![Ok(ADD_A)]);
        block_on(auto.run_round(&m2, 1));
        assert!(
            m2.last_system().contains("语言代码 en"),
            "跟随字幕时自动判英文"
        );
        auto.reload_thresholds(&MinutesConfig {
            enabled: true,
            lang: "zh".into(),
            lang_auto: false,
            ..Default::default()
        });
        auto.push_segment(seg(3, "Another sentence to trigger the next round."));
        let m3 = Mock::with(vec![Ok(ADD_A)]);
        block_on(auto.run_round(&m3, 2));
        assert!(
            m3.last_system().contains("语言代码 zh"),
            "显式设定热加载后覆盖自动判定"
        );
    }

    #[test]
    fn auto_language_falls_back_when_undecided() {
        let mut e = MinutesEngine::new(
            MinutesConfig {
                enabled: true,
                lang: "en".into(),
                lang_auto: true,
                ..Default::default()
            },
            0,
        );
        e.push_segment(seg(1, "我们下周开会"));
        let m = Mock::with(vec![Ok(ADD_A)]);
        block_on(e.run_round(&m, 1));
        assert!(
            m.last_system().contains("语言代码 en"),
            "样本不足回退到用户设定"
        );
    }

    #[test]
    fn draft_roundtrip_and_invalid_rejected() {
        let mut e = eng();
        let m = Mock::with(vec![Ok(ADD_A)]);
        e.push_segment(seg(1, "内容"));
        block_on(e.run_round(&m, 1));
        let d = e.draft_json();
        let mut e2 = eng();
        e2.restore_draft(&d).unwrap();
        assert_eq!(e2.items(), e.items());
        assert_eq!(
            (e2.cursor(), e2.round(), e2.tokens_used()),
            (1, 1, e.tokens_used())
        );
        assert!(!e2.push_segment(seg(1, "已处理")), "恢复后已处理 id 被忽略");
        assert_eq!(e2.restore_draft("{\"v\":2}"), Err(DraftError));
        assert_eq!(e2.restore_draft("garbage"), Err(DraftError));
        assert_eq!(e2.items().len(), 1, "非法草稿不改动现状");
    }

    #[test]
    fn debug_and_requests_leak_no_text() {
        let mut e = eng();
        e.push_segment(seg(1, "极度机密的转写"));
        assert!(!format!("{e:?}").contains("机密"));
        let r = LlmRequest {
            task: LlmTask::Minutes,
            system: "机密".into(),
            user: "机密".into(),
            max_tokens: 1,
        };
        assert!(!format!("{r:?}").contains("机密"));
    }

    #[test]
    fn markdown_export_from_engine() {
        let mut e = eng();
        let m = Mock::with(vec![Ok(ADD_A)]);
        e.push_segment(seg(1, "内容"));
        block_on(e.run_round(&m, 1));
        assert!(e.to_markdown().contains("- [ ] 张三周五前完成接口联调"));
    }

    #[test]
    fn background_not_called_when_throttled() {
        let cfg = MinutesConfig {
            enabled: true,
            session_token_cap: 20_000,
            ..Default::default()
        };
        let mut e = MinutesEngine::new(cfg, 0);
        let m = Mock::with(vec![Ok(ADD_A)]);
        e.push_segment(seg(1, "内容"));
        block_on(e.run_round(&m, 1));
        e.tokens_used = 20_000;
        assert!(e.is_throttled());
        let calls = m.calls();
        let m2 = Mock::with(vec![Ok("讨论接口联调")]);
        assert_eq!(block_on(e.update_background(&m2)), BgOutcome::Throttled);
        assert_eq!(m2.calls(), 0, "超限后不得再调用模型");
        assert_eq!(m.calls(), calls);
        assert_eq!(e.background.auto(), "");
        assert_eq!(e.tokens_used(), 20_000, "不产生额外用量");
        // run_cycle 同样遵守。
        e.push_segment(seg(2, "更多内容"));
        let m3 = Mock::with(vec![Ok(
            r#"[{"op":"add","kind":"point","text":"全新要点XYZ"}]"#,
        )]);
        let (_, bg) = block_on(e.run_cycle(&m3, 2));
        assert_eq!(bg, Some(BgOutcome::Throttled));
        assert_eq!(m3.calls(), 1, "只有纪要轮调用了模型");
    }

    #[test]
    fn restore_draft_fixes_next_id_and_rejects_duplicate_ids() {
        let mut e = eng();
        let m = Mock::with(vec![Ok(ADD_A)]);
        e.push_segment(seg(1, "内容"));
        block_on(e.run_round(&m, 1));
        let mut v: Value = serde_json::from_str(&e.draft_json()).unwrap();
        // next_id 落后于现存 id → 修正为 max+1，新增不撞号。
        v["next_id"] = json!(1);
        let mut e2 = eng();
        e2.restore_draft(&v.to_string()).unwrap();
        let m2 = Mock::with(vec![Ok(
            r#"[{"op":"add","kind":"decision","text":"采用方案B"}]"#,
        )]);
        e2.push_segment(seg(2, "新内容"));
        block_on(e2.run_round(&m2, 2));
        let ids: Vec<u64> = e2.items().iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![1, 2]);
        // 重复 id → 拒绝且不改现状。
        let mut v: Value = serde_json::from_str(&e.draft_json()).unwrap();
        let dup = v["items"][0].clone();
        v["items"].as_array_mut().unwrap().push(dup);
        let before = e2.items().to_vec();
        assert_eq!(e2.restore_draft(&v.to_string()), Err(DraftError));
        assert_eq!(e2.items(), before.as_slice());
    }

    #[test]
    fn oversized_single_segment_is_split_not_truncated() {
        let mut e = eng();
        let text = format!(
            "{}{}{}",
            "甲".repeat(MAX_INPUT_CHARS),
            "乙".repeat(MAX_INPUT_CHARS),
            "丙".repeat(500)
        );
        e.push_segment(seg(1, &text));
        e.push_segment(seg(2, "后续一句"));
        assert_eq!(e.pending_chars(), text.chars().count() + 4, "入队不丢字");
        let m = Mock::with(vec![Ok("[]"), Ok("[]"), Ok("[]")]);
        let r = block_on(e.run_round(&m, 1));
        assert!(
            matches!(r, RoundOutcome::Applied { cursor: 0, .. }),
            "{r:?}"
        );
        let r = block_on(e.run_round(&m, 2));
        assert!(
            matches!(r, RoundOutcome::Applied { cursor: 0, .. }),
            "{r:?}"
        );
        let r = block_on(e.run_round(&m, 3));
        assert!(
            matches!(r, RoundOutcome::Applied { cursor: 2, .. }),
            "{r:?}"
        );
        let seen = m.seen.lock().unwrap();
        assert_eq!(seen[0].user.matches('甲').count(), MAX_INPUT_CHARS);
        assert_eq!(seen[1].user.matches('乙').count(), MAX_INPUT_CHARS);
        assert_eq!(seen[2].user.matches('丙').count(), 500);
        assert!(seen[2].user.contains("后续一句"));
        drop(seen);
        assert_eq!(e.pending_chars(), 0);
        assert_eq!(block_on(e.run_round(&m, 4)), RoundOutcome::NothingNew);
    }

    #[test]
    fn draft_roundtrips_background_and_rejects_bad_background() {
        let mut e = eng();
        e.background.set_fixed("Q3 路线图评审");
        e.background.set_auto_manual("讨论预算与发布时间");
        e.background.set_pinned(true);
        let d = e.draft_json();
        let mut e2 = eng();
        e2.restore_draft(&d).unwrap();
        assert_eq!(e2.background.fixed(), "Q3 路线图评审");
        assert_eq!(e2.background.auto(), "讨论预算与发布时间");
        assert!(e2.background.pinned());
        // 旧草稿无 background 字段：兼容且不改动现有背景。
        let mut v: Value = serde_json::from_str(&d).unwrap();
        v.as_object_mut().unwrap().remove("background");
        e2.background.set_fixed("别的");
        e2.restore_draft(&v.to_string()).unwrap();
        assert_eq!(e2.background.fixed(), "别的");
        // 字段残缺 → 拒绝且不改现状。
        v["background"] = json!({"fixed": "x"});
        assert_eq!(e2.restore_draft(&v.to_string()), Err(DraftError));
        assert_eq!(e2.background.fixed(), "别的");
    }

    #[test]
    fn angle_brackets_kept_in_storage_and_export_but_neutralized_in_prompt() {
        let mut e = eng();
        let m = Mock::with(vec![
            Ok(r#"[{"op":"add","kind":"todo","text":"用 Vec<String> 实现 </transcript>"}]"#),
            Ok("[]"),
        ]);
        e.push_segment(seg(1, "内容"));
        block_on(e.run_round(&m, 1));
        assert_eq!(e.items()[0].text, "用 Vec<String> 实现 </transcript>");
        assert!(e.to_markdown().contains("Vec<String>"));
        assert!(e.draft_json().contains("Vec<String>"));
        e.push_segment(seg(2, "更多"));
        block_on(e.run_round(&m, 2));
        let u = m.last_user();
        assert!(u.contains("Vec＜String＞"), "{u}");
        assert_eq!(u.matches("</transcript>").count(), 1);
    }

    #[test]
    fn disabled_minutes_bounds_pending_by_dropping_oldest() {
        let mut e = MinutesEngine::new(MinutesConfig::default(), 0);
        assert!(!e.config().enabled);
        for i in 1..=10u64 {
            assert!(e.push_segment(seg(i, &"字".repeat(5_000))));
        }
        assert!(
            e.pending_chars() <= MAX_INPUT_CHARS,
            "{}",
            e.pending_chars()
        );
        assert!(e.pending_chars() > 0);
        // 保留的是最新的；之后开启仍能正常跑一轮。
        e.set_enabled(true);
        let m = Mock::with(vec![Ok("[]")]);
        let r = block_on(e.run_round(&m, 1));
        assert!(
            matches!(r, RoundOutcome::Applied { cursor: 10, .. }),
            "{r:?}"
        );
    }
}
