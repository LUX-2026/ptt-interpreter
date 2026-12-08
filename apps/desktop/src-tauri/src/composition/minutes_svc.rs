//! 纪要运行时（T-0058）：会议进行中周期生成纪要并落到会话库，会后可查看/编辑/删除/置顶/导出。
//!
//! 分两层，便于测试：
//! - [`MinutesDriver`]：不含线程与锁。把会话库里的新定稿句喂给 `ptt_minutes::MinutesEngine`（触发规则、增量游标、
//!   去重、冻结、退避都在引擎里，FT-14），一轮成功后把引擎条目**同步**进库（`persist`）：新条目插入、旧条目覆盖
//!   文本与状态，但用户改过文本的条目（`user_edited`）不再被覆盖、被用户删掉的条目不再写回、置顶标记只由用户改。
//! - [`MinutesHub`]：每场会议一条后台线程（`PipelineHandle` 的会话起止驱动），每 10 秒看一眼要不要跑一轮，
//!   会议结束时把没处理的转写再跑一轮（最后一段不丢）。**不保存的场次（`no_save`）不生成纪要**：纪要会把转写
//!   发给翻译 LLM，也要落盘，与“本场不保存”（FT-30）冲突，所以直接不跑。
//!
//! 隐私：不写日志文本；LLM 请求只经路由器（与翻译同一出口，C2/C3）。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ptt_core::{Action, Chain, Config};
use ptt_minutes::{
    Item, ItemKind as EKind, ItemState as EState, MinutesConfig, MinutesEngine, MinutesLlm,
    RoundOutcome, Segment, TickCtx, Topic,
};
use ptt_store::store::MinutesCommit;
use ptt_store::{ChainKind, ItemKind, ItemState, ItemWrite, Stage, Store, StoreError};

use super::llm::LlmHub;
use super::pipeline::PipelineHandle;
use super::SharedStore;
use crate::listen::terms::TermsBoard;

/// 后台线程每隔多久评估一次“要不要跑一轮”。
const TICK_EVERY: Duration = Duration::from_secs(10);
/// 译文迟迟没回来的句子，超过这个时间就直接用原文，不再等。
const TRANSLATION_WAIT_MS: i64 = 30_000;
/// 会议结束时，待处理转写少于这个字数就不再为它单独调一次模型。
const FLUSH_MIN_CHARS: usize = 20;
/// 会议结束最后一轮失败后的自动重试次数与间隔（R-B3）。
const FLUSH_RETRIES: u32 = 2;
const FLUSH_RETRY_GAP: Duration = Duration::from_secs(3);

/// 当前 unix 毫秒（本模块与历史/纪要命令共用的唯一一份）。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// 从应用配置取纪要引擎参数。`lang`：`follow_subtitle` 解析为本场“我的语言”（旁听字幕的目标语言）。
/// `lang_auto`：`follow_subtitle` 时为真（按输入内容自动判主导语种，判不出回退 `lang`）；
/// 显式语言代码时为假（用户设定优先，永不自动改写，N-1118）。
pub fn engine_config(cfg: &Config, my_lang: &str) -> MinutesConfig {
    let d = MinutesConfig::default();
    let geti = |k: &str, dv: i64| cfg.get_i64(k).unwrap_or(dv);
    let (lang, lang_auto) = match cfg.get_str("llm.tasks.minutes.lang") {
        Some("follow_subtitle") | None => (my_lang.to_string(), true),
        Some(code) => (code.to_string(), false),
    };
    let u = |v: i64| u64::try_from(v).unwrap_or(0);
    MinutesConfig {
        enabled: cfg.get_bool("llm.tasks.minutes.enabled").unwrap_or(false),
        interval_min: u32::try_from(geti(
            "llm.tasks.minutes.interval_min",
            i64::from(d.interval_min),
        ))
        .unwrap_or(d.interval_min),
        min_new_chars: usize::try_from(geti(
            "minutes.min_new_chars",
            i64::try_from(d.min_new_chars).unwrap_or(300),
        ))
        .unwrap_or(d.min_new_chars),
        early_silence_s: u(geti(
            "minutes.early_silence_s",
            i64::try_from(d.early_silence_s).unwrap_or(20),
        )),
        early_min_chars: usize::try_from(geti(
            "minutes.early_min_chars",
            i64::try_from(d.early_min_chars).unwrap_or(150),
        ))
        .unwrap_or(d.early_min_chars),
        session_token_cap: u(geti(
            "minutes.session_token_cap",
            i64::try_from(d.session_token_cap).unwrap_or(200_000),
        )),
        lang_mismatch_n: u32::try_from(geti(
            "minutes.lang_mismatch_n",
            i64::from(d.lang_mismatch_n),
        ))
        .unwrap_or(d.lang_mismatch_n),
        freeze_after: u32::try_from(geti("minutes.freeze_after", i64::from(d.freeze_after)))
            .unwrap_or(d.freeze_after),
        sim_threshold: cfg
            .get_f64("minutes.sim_threshold")
            .unwrap_or(d.sim_threshold),
        bg_enabled: cfg
            .get_bool("llm.tasks.background.enabled")
            .unwrap_or(d.bg_enabled),
        bg_pinned: cfg
            .get_bool("llm.tasks.background.pinned")
            .unwrap_or(d.bg_pinned),
        lang,
        lang_auto,
        ..d
    }
    .normalized()
}

fn kind_to_store(k: EKind) -> ItemKind {
    match k {
        EKind::Decision => ItemKind::Decision,
        EKind::Todo => ItemKind::Todo,
        EKind::Point => ItemKind::Point,
        EKind::Question => ItemKind::Question,
    }
}

fn state_to_store(s: EState) -> ItemState {
    match s {
        EState::Open => ItemState::Open,
        EState::Closed => ItemState::Closed,
        EState::Frozen => ItemState::Frozen,
    }
}

fn to_write(it: &Item) -> ItemWrite {
    ItemWrite {
        kind: kind_to_store(it.kind),
        text: it.text.clone(),
        state: state_to_store(it.state),
        last_ref_round: i64::from(it.last_ref_round),
        src_utt_ids: it
            .src_seg_ids
            .iter()
            .filter_map(|x| i64::try_from(*x).ok())
            .collect(),
    }
}

/// 一场会议的纪要驱动（无线程、无锁）。
pub struct MinutesDriver {
    session_id: i64,
    engine: MinutesEngine,
    minutes_id: Option<i64>,
    /// 引擎条目 id → 库条目 id。
    ids: HashMap<u64, i64>,
    /// 用户删掉的引擎条目：不再写回。
    gone: HashSet<u64>,
    /// 已喂入引擎的最大句 id。
    seen_utt: i64,
    /// 最近一句定稿的时间（算“静音多久”）。
    last_speech_ms: i64,
    /// 连续超时的轮数（模型调用没在 `ROUND_TIMEOUT` 内返回）。
    timeouts: u32,
    /// 术语板（票 18）：每轮 `Applied` 后把引擎术语发布给旁听翻译；未接时为 None（测试可只验引擎）。
    terms: Option<Arc<TermsBoard>>,
}

impl MinutesDriver {
    /// 构造即恢复（M1）：建驱动时把库里本场已有话题装回引擎，任何构造路径都绕不过
    /// （此前靠调用方在装配处补一步，删掉那一步测试照样全绿）。
    /// `started_at` 沿用首次出现的时刻，下一轮合法标题只改标题。
    pub fn new(store: &dyn Store, session_id: i64, cfg: MinutesConfig, now: i64) -> Self {
        let mut engine = MinutesEngine::new(cfg, u64::try_from(now).unwrap_or(0));
        engine.restore_topics(
            store
                .minutes_for_session(session_id)
                .map_or_else(Vec::new, |m| Topic::list_from_json(&m.topics)),
        );
        Self {
            session_id,
            engine,
            minutes_id: None,
            ids: HashMap::new(),
            gone: HashSet::new(),
            seen_utt: 0,
            last_speech_ms: now,
            timeouts: 0,
            terms: None,
        }
    }

    /// 接上术语板（票 18）：由 `MinutesHub` 装配；每轮成功后发布本场术语。
    pub fn set_terms_board(&mut self, board: Arc<TermsBoard>) {
        self.terms = Some(board);
    }

    fn publish_terms(&self) {
        if let Some(b) = &self.terms {
            b.publish(self.session_id, self.engine.terms().to_vec());
        }
    }

    pub fn set_config_enabled(&mut self, on: bool) {
        self.engine.set_enabled(on);
    }

    /// 阈值热加载（间隔/字数/早触发/token 上限/语言设定），见 `MinutesEngine::reload_thresholds`。
    pub fn reload_thresholds(&mut self, c: &MinutesConfig) {
        self.engine.reload_thresholds(c);
    }

    /// 固定/取消固定自动段（`llm.tasks.background.pinned`）：切换即时生效，不等下一个 10s 评估周期。
    pub fn set_background_pinned(&mut self, pinned: bool) {
        self.engine.set_background_pinned(pinned);
    }

    pub fn background_pinned(&self) -> bool {
        self.engine.background_pinned()
    }

    pub fn fail_streak(&self) -> u32 {
        self.engine.fail_streak().max(self.timeouts)
    }

    /// 本次会议已写库的纪要条数（不含用户删掉的；H9 徽章 `+N` 的数据源）。
    pub fn item_count(&self) -> u32 {
        u32::try_from(self.ids.len()).unwrap_or(u32::MAX)
    }

    pub fn pending_chars(&self) -> usize {
        self.engine.pending_chars()
    }

    /// 语言守卫提示（读后清零）。
    pub fn take_lang_hint(&mut self) -> bool {
        self.engine.take_lang_hint()
    }

    /// 把库里游标之后的新定稿句喂给引擎。旁听句用译文（没有就用原文），发言句用原文（都是“我的语言”）。
    /// 译文还在补的句子最多等 [`TRANSLATION_WAIT_MS`]：为保证句 id 单调，遇到未到期的就先停在它前面。返回喂入句数。
    pub fn ingest(&mut self, store: &dyn Store, now: i64) -> usize {
        let mut fed = 0;
        for u in store.list_utterances(self.session_id) {
            if u.id <= self.seen_utt {
                continue;
            }
            if u.cancelled || u.asr_status != Stage::Done {
                self.seen_utt = u.id;
                continue;
            }
            let waiting = u.chain == ChainKind::Listen
                && u.tr_status == Stage::Pending
                && u.translated.is_none()
                && now.saturating_sub(u.ts) < TRANSLATION_WAIT_MS;
            if waiting {
                break;
            }
            let text = match (u.chain, u.translated.as_deref()) {
                (ChainKind::Listen, Some(t)) if !t.trim().is_empty() => t.to_string(),
                _ => u.raw.clone(),
            };
            self.seen_utt = u.id;
            self.last_speech_ms = self.last_speech_ms.max(u.ts);
            if let Ok(id) = u64::try_from(u.id) {
                if self.engine.push_segment(Segment { id, text }) {
                    fed += 1;
                }
            }
        }
        fed
    }

    /// 跑一轮（不碰库、不持锁）：`manual` 为用户点“立即生成”。条件不满足返回 `None`。
    pub async fn run(
        &mut self,
        llm: &dyn MinutesLlm,
        now: i64,
        manual: bool,
    ) -> Option<RoundOutcome> {
        let now_u = u64::try_from(now).unwrap_or(0);
        let out = if manual {
            Some(self.engine.refresh(llm, now_u).await)
        } else {
            let ctx = TickCtx {
                silence_ms: u64::try_from(now.saturating_sub(self.last_speech_ms)).unwrap_or(0),
                user_speaking: false,
                translation_backlog: false,
            };
            self.engine.tick(llm, now_u, &ctx).await
        };
        if matches!(out, Some(RoundOutcome::Applied { .. })) {
            self.publish_terms();
        }
        out
    }

    /// 同 [`run`](Self::run)，但单轮最多等 `limit`：超时视为这一轮失败（计入 `fail_streak`），返回 `None`，
    /// 不会让线程卡在一次永不返回的模型调用上。
    pub async fn run_bounded(
        &mut self,
        llm: &dyn MinutesLlm,
        now: i64,
        manual: bool,
        limit: Duration,
    ) -> Option<RoundOutcome> {
        match tokio::time::timeout(limit, self.run(llm, now, manual)).await {
            Ok(r) => {
                if matches!(r, Some(RoundOutcome::Applied { .. })) {
                    self.timeouts = 0;
                }
                r
            }
            Err(_) => {
                self.timeouts = self.timeouts.saturating_add(1);
                None
            }
        }
    }

    /// 会议结束时的最后一轮（R-B3）：失败（调用失败/解析失败/超时）自动重试至多 `retries` 次，间隔 `gap`；
    /// 仍失败返回 `(None 或失败结果, false)`，调用方据此给一次提示。成功或“没有新增”视为完成。
    pub async fn run_flush(
        &mut self,
        llm: &dyn MinutesLlm,
        limit: Duration,
        retries: u32,
        gap: Duration,
    ) -> (Option<RoundOutcome>, bool) {
        let done = |o: &Option<RoundOutcome>| {
            matches!(
                o,
                Some(RoundOutcome::Applied { .. } | RoundOutcome::NothingNew)
            )
        };
        let mut out = self.run_bounded(llm, now_ms(), true, limit).await;
        for _ in 0..retries {
            if done(&out) {
                break;
            }
            tokio::time::sleep(gap).await;
            out = self.run_bounded(llm, now_ms(), true, limit).await;
        }
        let ok = done(&out);
        (out, ok)
    }

    /// 把引擎条目同步进库。已存在的条目：用户改过文本的保留文本；库里已没有的（用户删了）记入 `gone` 不再写回。
    pub fn persist(&mut self, store: &mut dyn Store, now: i64) -> Result<(), StoreError> {
        let mid = match self.minutes_id {
            Some(m) => m,
            None => {
                let m = store.ensure_minutes(self.session_id, now)?;
                self.minutes_id = Some(m);
                m
            }
        };
        for it in self.engine.items() {
            if self.gone.contains(&it.id) {
                continue;
            }
            let w = to_write(it);
            match self.ids.get(&it.id).copied() {
                None => {
                    let sid = store.insert_item(mid, &w)?;
                    self.ids.insert(it.id, sid);
                }
                Some(sid) => match store.get_item(sid) {
                    Ok(cur) => {
                        let w = if cur.user_edited {
                            ItemWrite {
                                text: cur.text,
                                ..w
                            }
                        } else {
                            w
                        };
                        store.update_item(sid, &w)?;
                    }
                    Err(StoreError::NotFound(_)) => {
                        self.gone.insert(it.id);
                    }
                    Err(e) => return Err(e),
                },
            }
        }
        // 游标只前进；空提交只更新游标与时间（`round` 以 updated_at 体现给界面）。
        let cursor = i64::try_from(self.engine.cursor()).unwrap_or(0);
        let cur = store.get_minutes(mid)?.cursor_utt_id;
        // 话题（SPEC-MT-01）写进既有 `minutes.topics`：引擎还没有话题时写 `None`，
        // 让 `COALESCE` 保留库里上一版（重启后新引擎先空跑时不至于把已有话题清掉）。
        let topics = (!self.engine.topics().is_empty())
            .then(|| {
                serde_json::to_string(
                    &self
                        .engine
                        .topics()
                        .iter()
                        .map(|t| t.to_json())
                        .collect::<Vec<_>>(),
                )
                .ok()
            })
            .flatten();
        store.commit_minutes_round(MinutesCommit {
            minutes_id: mid,
            new_cursor: cursor.max(cur),
            topics,
            items: Vec::new(),
            round: i64::from(self.engine.round()),
            now,
        })?;
        Ok(())
    }
}

/// 后台状态（命令层读）。
#[derive(Debug, Default)]
struct Shared {
    fail_streak: AtomicU32,
}

struct Live {
    session_id: i64,
    stop: Arc<AtomicBool>,
    refresh: Arc<AtomicBool>,
    shared: Arc<Shared>,
    handle: std::thread::JoinHandle<()>,
}

/// “立即生成”的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshResult {
    Sent,
    /// 没有进行中的会议。
    NoMeeting,
    /// 纪要总开关是关的：不把转写发给翻译 LLM。
    Disabled,
}

/// 单轮（一次模型调用 + 解析）最长等多久；超过就放弃这一轮（记一次失败），线程不会卡死、会议结束时也能退出。
pub const ROUND_TIMEOUT: Duration = Duration::from_secs(120);

/// 纪要线程的提示出口：参数为 `quick.toast.*` 的键。
pub type NoticeFn = Arc<dyn Fn(&'static str) + Send + Sync>;

/// 纪要运行时。组合根装配后由 [`MinutesLifecycle`] 接会话起止。
pub struct MinutesHub {
    store: Arc<SharedStore>,
    llm: Arc<LlmHub>,
    cfg: Mutex<Config>,
    /// 术语板（票 18）：每条纪要线程把本场术语发布到这里，旁听 actor 读取。
    terms: Arc<TermsBoard>,
    live: Mutex<Option<Live>>,
    /// 纪要线程的一行提示出口（组合根绑定成 toast；参数是 `quick.toast.*` 的键；未绑定则不提示）。
    on_notice: std::sync::RwLock<Option<NoticeFn>>,
    /// 纪要条数变化出口（H9：`(会话 id, 条数)`；组合根绑定成 `minutes_count` 事件）。
    on_count: std::sync::RwLock<Option<CountFn>>,
}

/// 纪要条数变化出口：`(会话 id, 条数)`。
pub type CountFn = Arc<dyn Fn(i64, u32) + Send + Sync>;

impl MinutesHub {
    pub fn new(
        store: Arc<SharedStore>,
        llm: Arc<LlmHub>,
        cfg: &Config,
        terms: Arc<TermsBoard>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            llm,
            cfg: Mutex::new(cfg.clone()),
            terms,
            live: Mutex::new(None),
            on_notice: std::sync::RwLock::new(None),
            on_count: std::sync::RwLock::new(None),
        })
    }

    /// 绑定纪要条数变化出口（H9）。
    pub fn on_count(&self, f: CountFn) {
        *self
            .on_count
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(f);
    }

    fn count(&self, session_id: i64, n: u32) {
        let f = self
            .on_count
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(f) = f {
            f(session_id, n);
        }
    }

    /// 绑定纪要提示出口（“已降频”`minutes_throttled`、“纪要语言与字幕不一致”`minutes_lang_hint`）。
    pub fn on_notice(&self, f: NoticeFn) {
        *self
            .on_notice
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(f);
    }

    fn notice(&self, key: &'static str) {
        let f = self
            .on_notice
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(f) = f {
            f(key);
        }
    }

    /// 纪要总开关（`llm.tasks.minutes.enabled`）。
    pub fn enabled(&self) -> bool {
        self.cfg
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_bool("llm.tasks.minutes.enabled")
            .unwrap_or(false)
    }

    /// 固定自动段（`llm.tasks.background.pinned`）的当前真值；纪要线程每 200ms 读同一份配置并注入引擎。
    pub fn background_pinned(&self) -> bool {
        self.cfg
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_bool("llm.tasks.background.pinned")
            .unwrap_or(false)
    }

    /// 正在生成纪要的会话（会议进行中且纪要线程在跑）。
    pub fn live_session(&self) -> Option<i64> {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|l| l.session_id)
    }

    /// 当前连续失败次数（没有在跑的纪要线程为 0）。
    pub fn fail_streak(&self) -> u32 {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map_or(0, |l| l.shared.fail_streak.load(Ordering::Relaxed))
    }

    /// 用户点“立即生成”：下一次循环跳过字数/间隔条件。纪要关闭时一律拒绝（手动也不行：不得把转写发给翻译 LLM）。
    pub fn request_refresh(&self) -> RefreshResult {
        if !self.enabled() {
            return RefreshResult::Disabled;
        }
        let g = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        match g.as_ref() {
            Some(l) => {
                l.refresh.store(true, Ordering::Relaxed);
                RefreshResult::Sent
            }
            None => RefreshResult::NoMeeting,
        }
    }

    fn set_config(&self, cfg: &Config) {
        *self.cfg.lock().unwrap_or_else(PoisonError::into_inner) = cfg.clone();
    }

    fn start(self: &Arc<Self>, session_id: i64) {
        // 不保存的场次不生成纪要（见模块文档）。
        let (my_lang, no_save) = {
            let g = self.store.lock().unwrap_or_else(PoisonError::into_inner);
            match g.get_session(session_id) {
                Ok(s) => (s.my_lang, s.no_save),
                Err(_) => return,
            }
        };
        if no_save {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let refresh = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared::default());
        let hub = Arc::clone(self);
        let (s2, r2, sh2) = (Arc::clone(&stop), Arc::clone(&refresh), Arc::clone(&shared));
        self.count(session_id, 0);
        let spawned = std::thread::Builder::new()
            .name("minutes".into())
            .spawn(move || hub.run_loop(session_id, &my_lang, &s2, &r2, &sh2));
        let Ok(handle) = spawned else {
            tracing::warn!(target: "ptt::app", "minutes thread spawn failed");
            return;
        };
        // 同一时刻只留一条：新会议开始前先让旧线程收尾（stop 没来、或 id 对不上时它也不会永远留着）。
        let _ = self.stop_current();
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = Some(Live {
            session_id,
            stop,
            refresh,
            shared,
            handle,
        });
    }

    /// 通知当前在跑的纪要线程收尾并退出（不等它：它可能在做会议结束时的最后一轮）。返回其句柄，测试用来确认真的退出。
    fn stop_current(&self) -> Option<std::thread::JoinHandle<()>> {
        let l = self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        l.stop.store(true, Ordering::Relaxed);
        Some(l.handle)
    }

    /// 会议结束：只停属于这场会议的线程；id 对不上说明已被新会议顶替（`start` 已让旧线程退出），什么都不用做。
    fn stop(&self, session_id: i64) -> Option<std::thread::JoinHandle<()>> {
        if self.live_session() == Some(session_id) {
            self.stop_current()
        } else {
            None
        }
    }

    fn run_loop(
        &self,
        session_id: i64,
        my_lang: &str,
        stop: &AtomicBool,
        refresh: &AtomicBool,
        shared: &Shared,
    ) {
        // 纪要 LLM 走 reqwest（要建 TCP 连接）：current_thread 运行时必须同时开 io，否则首轮 HTTP 就 panic
        // “A Tokio 1.x context was found, but IO is disabled”，纪要永远落不了库。
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .enable_io()
            .build()
        else {
            tracing::warn!(target: "ptt::app", "minutes runtime build failed");
            return;
        };
        let llm = self.llm.minutes_llm();
        let cfg0 = self
            .cfg
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut driver = {
            let g = self.store.lock().unwrap_or_else(PoisonError::into_inner);
            MinutesDriver::new(&**g, session_id, engine_config(&cfg0, my_lang), now_ms())
        };
        driver.set_terms_board(Arc::clone(&self.terms));
        let mut since_tick = Duration::ZERO;
        let mut last_count = 0_u32;
        loop {
            std::thread::sleep(Duration::from_millis(200));
            since_tick += Duration::from_millis(200);
            let stopping = stop.load(Ordering::Relaxed);
            let manual = refresh.swap(false, Ordering::Relaxed);
            // `llm.tasks.background.pinned` 每次循环对一次真值：设置页一拨就生效（≤200ms），不等 10s 评估周期。
            // 值没变时 `set_background_pinned` 只是赋同一个布尔，代价可忽略。
            let pinned = self
                .cfg
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_bool("llm.tasks.background.pinned")
                .unwrap_or(false);
            driver.set_background_pinned(pinned);
            if !(stopping || manual || since_tick >= TICK_EVERY) {
                continue;
            }
            since_tick = Duration::ZERO;
            let cfg = self
                .cfg
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let enabled = cfg.get_bool("llm.tasks.minutes.enabled").unwrap_or(false);
            driver.set_config_enabled(enabled);
            driver.reload_thresholds(&engine_config(&cfg, my_lang));
            let now = now_ms();
            {
                let g = self.store.lock().unwrap_or_else(PoisonError::into_inner);
                driver.ingest(&**g, now);
            }
            // 会议结束时的最后一轮（flush）失败即终局（P3-v1-07-7，已核对取舍）：线程随会议结束退出，不再退避重试；
            // 未生成的转写留在库里，用户可在纪要页“立即生成”手动补跑（会议已结束时走 `request_refresh` 的 NoMeeting 提示）。
            let flush = stopping && enabled && driver.pending_chars() >= FLUSH_MIN_CHARS;
            // 总开关关着：手动请求也不跑（命令层已拒绝；这里再兜一次，防“点了之后又关掉”）。
            if enabled {
                let outcome = if flush {
                    // R-B3：最后一轮失败即终局的话，最后一段会议永久没有纪要且无提示——先自动重试，仍失败给一条 toast。
                    let (o, ok) = rt.block_on(driver.run_flush(
                        &llm,
                        ROUND_TIMEOUT,
                        FLUSH_RETRIES,
                        FLUSH_RETRY_GAP,
                    ));
                    if !ok {
                        self.notice("minutes_flush_failed");
                    }
                    o
                } else {
                    rt.block_on(driver.run_bounded(&llm, now, manual, ROUND_TIMEOUT))
                };
                shared
                    .fail_streak
                    .store(driver.fail_streak(), Ordering::Relaxed);
                // 本轮用量首次越过会话 token 上限：提示一次“已降频”（P3-v1-07-1；此前信号被丢弃）。
                if let Some(RoundOutcome::Applied {
                    newly_throttled: true,
                    ..
                }) = outcome
                {
                    self.notice("minutes_throttled");
                }
                // P3-v1-07-8：引擎判出“纪要语言连续与设定不符”的提示（只提示一次，读后清零），此前没人消费。
                if driver.take_lang_hint() {
                    self.notice("minutes_lang_hint");
                }
                if matches!(outcome, Some(RoundOutcome::Applied { .. })) {
                    let mut g = self.store.lock().unwrap_or_else(PoisonError::into_inner);
                    if driver.persist(&mut **g, now).is_err() {
                        tracing::warn!(target: "ptt::app", "minutes persist failed");
                    } else {
                        drop(g);
                        let n = driver.item_count();
                        if n != last_count {
                            last_count = n;
                            self.count(session_id, n);
                        }
                    }
                }
            }
            if stopping {
                break;
            }
        }
    }
}

/// `PipelineHandle` 视图：会议开始起纪要线程，结束时让它把剩余转写跑完最后一轮再退出。
pub struct MinutesLifecycle(pub Arc<MinutesHub>);

impl PipelineHandle for MinutesLifecycle {
    fn run_actions(&self, _chain: Chain, _actions: &[Action]) {}
    fn panic_stop(&self) {}
    fn session_started(&self, session_id: u64) {
        if let Ok(id) = i64::try_from(session_id) {
            self.0.start(id);
        }
    }
    fn session_ended(&self, session_id: u64) {
        if let Ok(id) = i64::try_from(session_id) {
            let _ = self.0.stop(id);
        }
    }
    fn configure(&self, cfg: &Config) {
        self.0.set_config(cfg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_minutes::{BoxFuture, LlmError, LlmErrorKind, LlmRequest};
    use ptt_store::{MemoryStore, NewSession, NewUtterance, Tier};
    use std::sync::atomic::AtomicUsize;

    /// 按顺序返回预设回复的假 LLM。
    struct Fake {
        replies: Mutex<Vec<Result<String, LlmErrorKind>>>,
        calls: AtomicUsize,
    }
    impl Fake {
        fn new(r: Vec<Result<String, LlmErrorKind>>) -> Self {
            Self {
                replies: Mutex::new(r),
                calls: AtomicUsize::new(0),
            }
        }
    }
    impl MinutesLlm for Fake {
        fn complete<'a>(&'a self, _req: &'a LlmRequest) -> BoxFuture<'a, Result<String, LlmError>> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let r = {
                let mut g = self.replies.lock().unwrap();
                if g.is_empty() {
                    Ok("[]".to_string())
                } else {
                    g.remove(0)
                }
            };
            Box::pin(async move { r.map_err(LlmError::new) })
        }
    }

    fn cfg() -> MinutesConfig {
        MinutesConfig {
            enabled: true,
            ..MinutesConfig::default()
        }
    }

    fn setup(texts: &[&str]) -> (MemoryStore, i64) {
        let mut s = MemoryStore::new();
        let a = s
            .create_session(NewSession {
                started_at: 0,
                preset: "careful".into(),
                tier: Tier::B,
                peer_lang: "en".into(),
                my_lang: "zh".into(),
                title: None,
                no_save: false,
            })
            .unwrap();
        for (i, t) in texts.iter().enumerate() {
            let mut u = NewUtterance::new(a, ChainKind::Listen, t, i64::try_from(i).unwrap() + 1);
            u.translated = Some(format!("译:{t}"));
            s.add_utterance(u).unwrap();
        }
        (s, a)
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    const ADD_TODO: &str = r#"[{"op":"add","kind":"todo","text":"周五前发周报"}]"#;

    #[test]
    fn round_is_persisted_and_readable_after_the_meeting() {
        let (mut s, a) = setup(&["a", "b", "c"]);
        let mut d = MinutesDriver::new(&s, a, cfg(), 0);
        assert_eq!(d.ingest(&s, 100), 3);
        let llm = Fake::new(vec![Ok(ADD_TODO.to_string())]);
        let out = rt().block_on(d.run(&llm, 100, true)).unwrap();
        assert!(matches!(out, RoundOutcome::Applied { .. }));
        d.persist(&mut s, 100).unwrap();
        let m = s.minutes_for_session(a).unwrap();
        let items = s.list_items(m.id);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, ItemKind::Todo);
        assert_eq!(items[0].text, "周五前发周报");
        assert!(m.cursor_utt_id > 0, "游标已前进");
        // 引用的来源句是真实 utterance id
        assert!(!items[0].src_utt_ids.is_empty());
    }

    #[test]
    fn llm_failure_persists_nothing_and_counts_failure() {
        let (mut s, a) = setup(&["a", "b"]);
        let mut d = MinutesDriver::new(&s, a, cfg(), 0);
        d.ingest(&s, 100);
        let llm = Fake::new(vec![Err(LlmErrorKind::Auth)]);
        let out = rt().block_on(d.run(&llm, 100, true)).unwrap();
        assert!(matches!(out, RoundOutcome::LlmFailed { .. }));
        assert_eq!(d.fail_streak(), 1);
        // 失败不落库：下一次 persist 前库里没有纪要条目
        assert!(s.minutes_for_session(a).is_none());
        // 重试同一批成功后才落库
        let llm = Fake::new(vec![Ok(ADD_TODO.to_string())]);
        rt().block_on(d.run(&llm, 200, true)).unwrap();
        d.persist(&mut s, 200).unwrap();
        assert_eq!(d.fail_streak(), 0);
        assert_eq!(s.list_items(s.minutes_for_session(a).unwrap().id).len(), 1);
    }

    #[test]
    fn user_edit_pin_and_delete_survive_later_rounds() {
        let (mut s, a) = setup(&["a", "b"]);
        let mut d = MinutesDriver::new(&s, a, cfg(), 0);
        d.ingest(&s, 100);
        let two_items = r#"[{"op":"add","kind":"todo","text":"发周报"},{"op":"add","kind":"decision","text":"下周上线"}]"#;
        rt().block_on(d.run(&Fake::new(vec![Ok(two_items.into())]), 100, true));
        d.persist(&mut s, 100).unwrap();
        let mid = s.minutes_for_session(a).unwrap().id;
        let items = s.list_items(mid);
        let (todo, decision) = (items[0].id, items[1].id);
        s.edit_item_text(todo, "我自己改的文字").unwrap();
        s.set_item_pinned(todo, true).unwrap();
        s.delete_item(decision).unwrap();
        // 新一轮：模型更新了这两条并关闭待办
        let mut u = NewUtterance::new(a, ChainKind::Listen, "d", 10);
        u.translated = Some("译:d".into());
        s.add_utterance(u).unwrap();
        d.ingest(&s, 200);
        let ops = r#"[{"op":"update","id":1,"text":"模型改写的待办"},{"op":"close","id":1},{"op":"update","id":2,"text":"模型改写的决定"}]"#;
        rt().block_on(d.run(&Fake::new(vec![Ok(ops.into())]), 200, true));
        d.persist(&mut s, 200).unwrap();
        let after = s.list_items(mid);
        assert_eq!(after.len(), 1, "被删的决定不会写回");
        assert_eq!(after[0].id, todo);
        assert_eq!(after[0].text, "我自己改的文字", "用户改过的文本不被覆盖");
        assert!(after[0].pinned && after[0].user_edited);
        assert_eq!(after[0].state, ItemState::Closed, "状态仍随模型更新");
    }

    #[test]
    fn ingest_uses_translation_waits_for_pending_then_falls_back_to_raw() {
        let (mut s, a) = setup(&[]);
        let mut u = NewUtterance::new(a, ChainKind::Listen, "raw text", 1_000);
        u.tr_status = Stage::Pending;
        let pending = s.add_utterance(u).unwrap();
        let mut d = MinutesDriver::new(&s, a, cfg(), 0);
        assert_eq!(d.ingest(&s, 5_000), 0, "译文还在补，先不喂");
        assert_eq!(d.ingest(&s, 40_000), 1, "超时就用原文");
        // 译文回来之前已喂入的不会重复喂
        s.set_translation(pending, "译文", "b", "m", None).unwrap();
        assert_eq!(d.ingest(&s, 41_000), 0);
    }

    #[test]
    fn ingest_skips_cancelled_and_does_not_replay_old_lines() {
        let (mut s, a) = setup(&["x", "y"]);
        let c = s
            .add_utterance(NewUtterance::new(a, ChainKind::Speak, "取消的", 3))
            .unwrap();
        s.set_cancelled(c).unwrap();
        let mut d = MinutesDriver::new(&s, a, cfg(), 0);
        assert_eq!(d.ingest(&s, 100), 2);
        assert_eq!(d.ingest(&s, 100), 0);
        s.add_utterance(NewUtterance::new(a, ChainKind::Speak, "我说的", 4))
            .unwrap();
        assert_eq!(d.ingest(&s, 100), 1, "发言句用原文喂入");
    }

    #[test]
    fn disabled_engine_does_not_call_the_model_on_tick() {
        let (s, a) = setup(&["a"]);
        let mut c = cfg();
        c.enabled = false;
        let mut d = MinutesDriver::new(&s, a, c, 0);
        d.ingest(&s, 100);
        let llm = Fake::new(vec![]);
        assert!(rt().block_on(d.run(&llm, 10 * 60_000, false)).is_none());
        assert_eq!(llm.calls.load(Ordering::Relaxed), 0);
    }

    fn hub_with(store: MemoryStore) -> Arc<MinutesHub> {
        hub_cfg(store, false)
    }

    fn hub_cfg(store: MemoryStore, enabled: bool) -> Arc<MinutesHub> {
        use crate::composition::translator::SwappableTranslator;
        let shared: Arc<SharedStore> = Arc::new(Mutex::new(Box::new(store)));
        let llm = LlmHub::new(
            Arc::new(SwappableTranslator::default()),
            Arc::clone(&shared),
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            Arc::new(ptt_platform::mock::MockSystemMt::default()),
        );
        let cfg = Config::from_value(
            serde_json::json!({"llm": {"tasks": {"minutes": {"enabled": enabled}}}}),
        )
        .unwrap();
        MinutesHub::new(shared, llm, &cfg, Arc::new(TermsBoard::default()))
    }

    fn two_sessions() -> (MemoryStore, i64, i64) {
        let mut s = MemoryStore::new();
        let mk = || NewSession {
            started_at: 0,
            preset: "careful".into(),
            tier: Tier::B,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save: false,
        };
        let a = s.create_session(mk()).unwrap();
        let b = s.create_session(mk()).unwrap();
        (s, a, b)
    }

    #[test]
    fn minutes_terms_reach_the_real_translate_prompt() {
        let (s, a) = setup(&["我们接入 Nova", "李雷负责联调"]);
        let board = Arc::new(TermsBoard::default());
        let mut d = MinutesDriver::new(&s, a, cfg(), 0);
        d.set_terms_board(Arc::clone(&board));
        assert_eq!(d.ingest(&s, 100), 2);
        let llm = Fake::new(vec![Ok(
            r#"{"ops":[{"op":"add","kind":"point","text":"接入 Nova"}],"terms":["Nova","李雷"]}"#
                .to_string(),
        )]);
        assert!(matches!(
            rt().block_on(d.run(&llm, 10 * 60_000, true)),
            Some(RoundOutcome::Applied { .. })
        ));
        // 真实纪要引擎解析 → driver 发布 → 术语板按会话隔离。
        let terms = board.terms_for(a);
        assert_eq!(terms, vec!["Nova".to_string(), "李雷".into()]);
        assert!(board.terms_for(a + 1).is_empty(), "别场次看不到");
        // 真实翻译 prompt builder（不 mock）：术语进入文档级上下文。
        let o = ptt_translate::prompt::PromptOptions {
            terms: &terms,
            fixes: true,
            ..Default::default()
        };
        let req = ptt_translate::prompt::build_request(
            ptt_core::UtteranceId(1),
            Chain::Listen,
            ptt_core::Lang::new("en"),
            ptt_core::Lang::new("zh"),
            "we ship Nova",
            None,
            &[],
            &o,
        );
        assert!(
            req.system.contains("Names the notes guessed"),
            "{}",
            req.system
        );
        assert!(req.system.contains("Nova") && req.system.contains("李雷"));
    }

    fn exits(h: std::thread::JoinHandle<()>) -> bool {
        let t0 = std::time::Instant::now();
        while !h.is_finished() {
            if t0.elapsed() > Duration::from_secs(5) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        h.join().is_ok()
    }

    #[test]
    fn session_end_makes_the_thread_really_exit() {
        let (s, a, _) = two_sessions();
        let hub = hub_cfg(s, false);
        hub.start(a);
        assert_eq!(hub.live_session(), Some(a));
        let h = hub.stop(a).expect("有在跑的线程");
        assert!(exits(h), "stop 标志置位后线程必须退出");
        assert_eq!(hub.live_session(), None);
    }

    #[test]
    fn starting_a_new_session_retires_the_previous_thread() {
        let (s, a, b) = two_sessions();
        let hub = hub_cfg(s, false);
        hub.start(a);
        let old_stop = {
            let g = hub.live.lock().unwrap();
            Arc::clone(&g.as_ref().unwrap().stop)
        };
        hub.start(b);
        assert!(old_stop.load(Ordering::Relaxed), "旧线程已被通知收尾");
        assert_eq!(hub.live_session(), Some(b));
        // 旧会议的结束事件迟到/id 对不上：不得误停新会议
        assert!(hub.stop(a).is_none());
        assert_eq!(hub.live_session(), Some(b));
        assert!(exits(hub.stop(b).unwrap()));
    }

    #[test]
    fn manual_refresh_is_rejected_when_minutes_are_off_and_never_calls_the_model() {
        let (s, a, _) = two_sessions();
        let off = hub_cfg(s, false);
        off.start(a);
        assert_eq!(off.request_refresh(), RefreshResult::Disabled);
        assert!(exits(off.stop(a).unwrap()));
        let (s, a, _) = two_sessions();
        let on = hub_cfg(s, true);
        assert_eq!(on.request_refresh(), RefreshResult::NoMeeting);
        on.start(a);
        assert_eq!(on.request_refresh(), RefreshResult::Sent);
        assert!(exits(on.stop(a).unwrap()));
    }

    /// 永不返回的模型：用来证明单轮有超时上限。
    struct Hang;
    impl MinutesLlm for Hang {
        fn complete<'a>(&'a self, _r: &'a LlmRequest) -> BoxFuture<'a, Result<String, LlmError>> {
            Box::pin(std::future::pending())
        }
    }

    #[test]
    fn a_hanging_model_call_times_out_and_counts_as_a_failure() {
        let (s, a) = setup(&["a", "b"]);
        let mut d = MinutesDriver::new(&s, a, cfg(), 0);
        d.ingest(&s, 100);
        let out = rt().block_on(d.run_bounded(&Hang, 100, true, Duration::from_millis(50)));
        assert!(out.is_none());
        assert_eq!(d.fail_streak(), 1, "超时计一次失败，界面会提示检查 AI 服务");
        // 恢复后成功一轮，失败计数清零
        let llm = Fake::new(vec![Ok(ADD_TODO.to_string())]);
        rt().block_on(d.run_bounded(&llm, 200, true, Duration::from_secs(5)));
        assert_eq!(d.fail_streak(), 0);
    }

    /// R-B3：最后一轮失败自动重试；重试后成功就落库；全失败返回 false（调用方发 toast）。
    #[test]
    fn flush_round_retries_then_reports_failure_only_when_all_attempts_fail() {
        let (s, a) = setup(&["a", "b", "c"]);
        let mut d = MinutesDriver::new(&s, a, cfg(), 0);
        assert_eq!(d.ingest(&s, 100), 3);
        let llm = Fake::new(vec![Err(LlmErrorKind::Timeout), Ok(ADD_TODO.to_string())]);
        let (out, ok) = rt().block_on(d.run_flush(&llm, Duration::from_secs(5), 2, Duration::ZERO));
        assert!(ok && matches!(out, Some(RoundOutcome::Applied { .. })));
        assert_eq!(
            llm.calls.load(Ordering::Relaxed),
            2,
            "失败一次后重试一次即成功"
        );

        let (s2, a2) = setup(&["x", "y", "z"]);
        let mut d2 = MinutesDriver::new(&s2, a2, cfg(), 0);
        d2.ingest(&s2, 100);
        let bad = Fake::new(vec![
            Err(LlmErrorKind::Timeout),
            Err(LlmErrorKind::Timeout),
            Err(LlmErrorKind::Timeout),
        ]);
        let (_, ok) = rt().block_on(d2.run_flush(&bad, Duration::from_secs(5), 2, Duration::ZERO));
        assert!(!ok, "首轮 + 2 次重试全失败 → 失败");
        assert_eq!(bad.calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn no_save_sessions_never_start_minutes_and_normal_ones_go_live_then_stop() {
        let mut s = MemoryStore::new();
        let mk = |no_save| NewSession {
            started_at: 0,
            preset: "careful".into(),
            tier: Tier::B,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save,
        };
        let a = s.create_session(mk(true)).unwrap();
        let b = s.create_session(mk(false)).unwrap();
        let hub = hub_with(s);
        let life = MinutesLifecycle(Arc::clone(&hub));
        life.session_started(u64::try_from(a).unwrap());
        assert_eq!(hub.live_session(), None, "不保存的场次不生成纪要");
        assert_eq!(hub.request_refresh(), RefreshResult::Disabled);
        life.session_started(u64::try_from(b).unwrap());
        assert_eq!(hub.live_session(), Some(b));
        assert!(!hub.enabled(), "默认关");
        life.session_ended(u64::try_from(b).unwrap());
        assert_eq!(hub.live_session(), None);
        assert_eq!(hub.fail_streak(), 0);
    }

    #[test]
    fn engine_config_follows_subtitle_lang_and_clamps() {
        let cfg_v = Config::from_value(serde_json::json!({
            "llm": {"tasks": {"minutes": {"enabled": true, "interval_min": 7, "lang": "follow_subtitle"}}},
            "minutes": {"min_new_chars": 400}
        }))
        .unwrap();
        let c = engine_config(&cfg_v, "ja");
        assert!(c.enabled);
        assert_eq!(c.lang, "ja");
        assert!(c.lang_auto, "跟随字幕时允许按内容自动判主导语种");
        assert_eq!(c.interval_min, 7);
        assert_eq!(c.min_new_chars, 400);
        let explicit = Config::from_value(serde_json::json!({
            "llm": {"tasks": {"minutes": {"lang": "en"}}}
        }))
        .unwrap();
        assert_eq!(engine_config(&explicit, "zh").lang, "en");
        assert!(
            !engine_config(&explicit, "zh").lang_auto,
            "显式语言代码优先，不做自动判定"
        );
        assert!(!engine_config(&Config::default(), "zh").enabled, "默认关");
    }

    #[test]
    fn engine_config_reads_background_enabled_and_pinned() {
        let cfg_v = Config::from_value(serde_json::json!({
            "llm": {"tasks": {"background": {"enabled": false, "pinned": true}}}
        }))
        .unwrap();
        let c = engine_config(&cfg_v, "zh");
        assert!(
            !c.bg_enabled,
            "自动背景总开关来自 llm.tasks.background.enabled"
        );
        assert!(c.bg_pinned, "固定自动段来自 llm.tasks.background.pinned");
        let d = engine_config(&Config::default(), "zh");
        assert!(d.bg_enabled, "默认开");
        assert!(!d.bg_pinned, "默认不固定");
    }

    #[test]
    fn configure_injects_background_pinned_into_the_running_engine_path() {
        let hub = hub_with(MemoryStore::new());
        let life = MinutesLifecycle(Arc::clone(&hub));
        let pinned = Config::from_value(serde_json::json!({
            "llm": {"tasks": {"background": {"pinned": true}}}
        }))
        .unwrap();
        // 设置页写盘 → `config://changed` → `PipelineHandle::configure`：纪要线程每 200ms 读同一份配置。
        PipelineHandle::configure(&life, &pinned);
        assert!(hub.background_pinned());
        let empty = MemoryStore::new();
        let mut d = MinutesDriver::new(&empty, 1, engine_config(&pinned, "zh"), 0);
        assert!(d.background_pinned(), "新会话按配置注入");
        d.set_background_pinned(false);
        assert!(!d.background_pinned(), "切换即时生效");
        let unpinned = Config::from_value(serde_json::json!({
            "llm": {"tasks": {"background": {"pinned": false}}}
        }))
        .unwrap();
        PipelineHandle::configure(&life, &unpinned);
        assert!(!hub.background_pinned());
    }
}
