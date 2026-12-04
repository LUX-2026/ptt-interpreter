//! 用量计费与费用上限（T-0040，ADR-0007 §6）。纯逻辑、可注入时钟。
//!
//! - 金额一律用整数“微元”（1 元 = 1_000_000 微元），单价为“微元 / 百万 token”，全程无浮点累计。
//! - 日/月按调用方给定的时区偏移分界（跨天/跨月自动重置）。
//! - usage 记录只含任务/后端/模型/token 数/时间，不含任何文本与密钥。
//! - 未知模型用 `Pricing.default`（缺省值为保守占位，待核对官方价后在 pricing.json 覆盖）；本地后端恒为 0。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::router::Task;

pub const MICRO_PER_YUAN: i64 = 1_000_000;
const MTOK: i128 = 1_000_000;

/// 单价（微元 / 百万 token）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    pub in_micro_per_mtok: i64,
    pub out_micro_per_mtok: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pricing {
    pub models: HashMap<String, Price>,
    /// 未知模型的缺省单价（占位值，未核对官方价；可由 pricing.json 的 `default` 覆盖）。
    pub default: Price,
}

impl Default for Pricing {
    fn default() -> Self {
        Self {
            models: HashMap::new(),
            default: Price {
                in_micro_per_mtok: 2 * MICRO_PER_YUAN,
                out_micro_per_mtok: 8 * MICRO_PER_YUAN,
            },
        }
    }
}

pub fn yuan_to_micro(y: f64) -> i64 {
    if !y.is_finite() {
        return 0;
    }
    (y * MICRO_PER_YUAN as f64).round() as i64
}

impl Pricing {
    /// 解析 `pricing.json`：`{"default":{"in":2,"out":8},"models":{"m":{"in":1,"out":2}}}`，单位 元/百万 token。
    /// 格式错误返回 None（调用方保留缺省价表）。
    pub fn from_json(text: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let price = |p: &serde_json::Value| -> Option<Price> {
            let (i, o) = (p.get("in")?.as_f64()?, p.get("out")?.as_f64()?);
            if i < 0.0 || o < 0.0 {
                return None;
            }
            Some(Price {
                in_micro_per_mtok: yuan_to_micro(i),
                out_micro_per_mtok: yuan_to_micro(o),
            })
        };
        let mut out = Self::default();
        if let Some(d) = v.get("default") {
            out.default = price(d)?;
        }
        if let Some(m) = v.get("models").and_then(|m| m.as_object()) {
            for (k, p) in m {
                out.models.insert(k.clone(), price(p)?);
            }
        }
        Some(out)
    }

    pub fn price_of(&self, model: &str) -> Price {
        self.models.get(model).copied().unwrap_or(self.default)
    }

    pub fn is_known(&self, model: &str) -> bool {
        self.models.contains_key(model)
    }

    /// 费用（微元，向上取整，饱和）。`local` 恒为 0。
    pub fn cost_micro(&self, model: &str, local: bool, in_tokens: i64, out_tokens: i64) -> i64 {
        if local {
            return 0;
        }
        let p = self.price_of(model);
        let total = i128::from(in_tokens.max(0)) * i128::from(p.in_micro_per_mtok)
            + i128::from(out_tokens.max(0)) * i128::from(p.out_micro_per_mtok);
        i64::try_from((total + MTOK - 1) / MTOK).unwrap_or(i64::MAX)
    }
}

/// 粗估 token：ASCII 约 4 字符 1 token，非 ASCII 每字符 1 token（偏保守）。
pub fn estimate_tokens(s: &str) -> i64 {
    let (mut ascii, mut other) = (0i64, 0i64);
    for c in s.chars() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    (ascii + 3) / 4 + other
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnCap {
    Continue,
    SourceOnly,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Daily,
    Monthly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetConfig {
    /// None 或 ≤0 视为不限。
    pub daily_cap_micro: Option<i64>,
    pub monthly_cap_micro: Option<i64>,
    pub on_cap: OnCap,
    /// 预警比例（千分比，默认 800 = 80%）。
    pub warn_permille: i64,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            daily_cap_micro: None,
            monthly_cap_micro: None,
            on_cap: OnCap::Continue,
            warn_permille: 800,
        }
    }
}

impl BudgetConfig {
    /// 由 `llm.budget`（元）构造。warn_ratio 按 schema 夹到 [0.5, 1]。
    pub fn from_yuan(
        daily: Option<f64>,
        monthly: Option<f64>,
        on_cap: OnCap,
        warn_ratio: f64,
    ) -> Self {
        let w = if warn_ratio.is_finite() {
            warn_ratio.clamp(0.5, 1.0)
        } else {
            0.8
        };
        Self {
            daily_cap_micro: daily.map(yuan_to_micro),
            monthly_cap_micro: monthly.map(yuan_to_micro),
            on_cap,
            warn_permille: (w * 1000.0).round() as i64,
        }
    }
}

/// 一次调用的用量（无文本）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRecord {
    pub ts_ms: i64,
    pub task: Task,
    pub backend: String,
    pub model: String,
    pub local: bool,
    pub in_tokens: i64,
    pub out_tokens: i64,
}

/// 用量落库注入点（应用层以 `ptt_store::Store::add_usage` 实现；translate 不依赖 store）。
pub trait UsageSink: Send + Sync {
    fn record(&self, rec: &UsageRecord);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Cap,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Cap => "cap",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetNotice {
    Warn(Scope),
    Exceeded(Scope),
}

/// 对应 ipc `usage_update`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub session_micro: i64,
    pub day_micro: i64,
    pub month_micro: i64,
    pub ratio_permille: i64,
    pub level: Level,
    /// 降级阶梯：0=无；1=暂停纪要/背景；2=缩短上下文并关闭背景注入；3=优先切本地/备用。
    pub stage: u8,
}

#[derive(Default)]
struct Period {
    key: i64,
    cost: i64,
    warned: bool,
    exceeded: bool,
}

struct State {
    day: Period,
    month: Period,
    session: i64,
    notices: Vec<BudgetNotice>,
}

pub struct BudgetGuard {
    cfg: BudgetConfig,
    pricing: Pricing,
    tz_offset_min: i32,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    st: Mutex<State>,
}

fn lk<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 自 1970-01-01 起的本地日序号。
pub fn day_key(ts_ms: i64, tz_offset_min: i32) -> i64 {
    (ts_ms + i64::from(tz_offset_min) * 60_000).div_euclid(86_400_000)
}

/// 本地年月键：year*12 + (month-1)。
pub fn month_key(ts_ms: i64, tz_offset_min: i32) -> i64 {
    // Howard Hinnant civil_from_days
    let z = day_key(ts_ms, tz_offset_min) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    y * 12 + (m - 1)
}

/// `cost*100 >= cap*pct` 形式的乘法比较（避免整数除法在边界偏晚）。
fn reached(cost: i64, cap: Option<i64>, permille: i64) -> bool {
    match cap.filter(|c| *c > 0) {
        Some(c) => i128::from(cost) * 1000 >= i128::from(c) * i128::from(permille),
        None => false,
    }
}

fn permille(cost: i64, cap: Option<i64>) -> Option<i64> {
    let cap = cap.filter(|c| *c > 0)?;
    Some(i64::try_from(i128::from(cost) * 1000 / i128::from(cap)).unwrap_or(i64::MAX))
}

impl BudgetGuard {
    pub fn new(
        cfg: BudgetConfig,
        pricing: Pricing,
        tz_offset_min: i32,
        now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            cfg,
            pricing,
            tz_offset_min,
            now_ms,
            st: Mutex::new(State {
                day: Period::default(),
                month: Period::default(),
                session: 0,
                notices: Vec::new(),
            }),
        }
    }

    pub fn pricing(&self) -> &Pricing {
        &self.pricing
    }

    pub fn now_ms(&self) -> i64 {
        (self.now_ms)()
    }

    pub fn on_cap(&self) -> OnCap {
        self.cfg.on_cap
    }

    fn roll(&self, st: &mut State, ts: i64) {
        let (d, m) = (
            day_key(ts, self.tz_offset_min),
            month_key(ts, self.tz_offset_min),
        );
        // 只前进：时钟回退（NTP 校时/手动改时间）不得重置周期，否则已累计费用被清零
        if d > st.day.key {
            st.day = Period {
                key: d,
                ..Period::default()
            };
        }
        if m > st.month.key {
            st.month = Period {
                key: m,
                ..Period::default()
            };
        }
    }

    /// 新会话：本场计数清零（日/月不动）。
    pub fn begin_session(&self) {
        lk(&self.st).session = 0;
    }

    /// 用历史 usage 恢复当日/当月累计（启动时调用；不产生提示，但会标记已提示避免重复弹）。
    pub fn seed(&self, recs: &[UsageRecord]) {
        let now = (self.now_ms)();
        let mut guard = lk(&self.st);
        let st = &mut *guard;
        self.roll(st, now);
        let (d, m) = (st.day.key, st.month.key);
        for r in recs {
            let c = self
                .pricing
                .cost_micro(&r.model, r.local, r.in_tokens, r.out_tokens);
            if day_key(r.ts_ms, self.tz_offset_min) == d {
                st.day.cost = st.day.cost.saturating_add(c);
            }
            if month_key(r.ts_ms, self.tz_offset_min) == m {
                st.month.cost = st.month.cost.saturating_add(c);
            }
        }
        for (p, cap) in [
            (&mut st.day, self.cfg.daily_cap_micro),
            (&mut st.month, self.cfg.monthly_cap_micro),
        ] {
            if cap.is_some_and(|c| c > 0) {
                p.warned = reached(p.cost, cap, self.cfg.warn_permille);
                p.exceeded = reached(p.cost, cap, 1000);
            }
        }
    }

    /// 记一笔用量，返回其费用（微元）。跨过预警/上限时压入一次性通知。
    pub fn record(&self, rec: &UsageRecord) -> i64 {
        let cost = self
            .pricing
            .cost_micro(&rec.model, rec.local, rec.in_tokens, rec.out_tokens);
        let mut guard = lk(&self.st);
        let st = &mut *guard;
        self.roll(st, rec.ts_ms);
        st.day.cost = st.day.cost.saturating_add(cost);
        st.month.cost = st.month.cost.saturating_add(cost);
        st.session = st.session.saturating_add(cost);
        let w = self.cfg.warn_permille;
        let mut out = Vec::new();
        for (scope, cap, p) in [
            (Scope::Daily, self.cfg.daily_cap_micro, &mut st.day),
            (Scope::Monthly, self.cfg.monthly_cap_micro, &mut st.month),
        ] {
            if cap.is_none_or(|c| c <= 0) {
                continue;
            }
            if reached(p.cost, cap, 1000) && !p.exceeded {
                p.exceeded = true;
                p.warned = true;
                out.push(BudgetNotice::Exceeded(scope));
            } else if reached(p.cost, cap, w) && !p.warned {
                p.warned = true;
                out.push(BudgetNotice::Warn(scope));
            }
        }
        st.notices.extend(out);
        cost
    }

    pub fn drain_notices(&self) -> Vec<BudgetNotice> {
        std::mem::take(&mut lk(&self.st).notices)
    }

    pub fn snapshot(&self) -> Snapshot {
        let now = (self.now_ms)();
        let mut st = lk(&self.st);
        self.roll(&mut st, now);
        let ratio = [
            permille(st.day.cost, self.cfg.daily_cap_micro),
            permille(st.month.cost, self.cfg.monthly_cap_micro),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
        // 阈值判断用乘法比较，避免 permille 整数除法在边界偏晚
        let hit = |pm: i64| {
            reached(st.day.cost, self.cfg.daily_cap_micro, pm)
                || reached(st.month.cost, self.cfg.monthly_cap_micro, pm)
        };
        let (level, stage) = if hit(1000) {
            (
                Level::Cap,
                if hit(1200) {
                    3
                } else if hit(1100) {
                    2
                } else {
                    1
                },
            )
        } else if hit(self.cfg.warn_permille) {
            (Level::Warn, 0)
        } else {
            (Level::Ok, 0)
        };
        Snapshot {
            session_micro: st.session,
            day_micro: st.day.cost,
            month_micro: st.month.cost,
            ratio_permille: ratio,
            level,
            stage,
        }
    }

    /// 该任务当前是否应被预算拦下（云后端不得再调用）：
    /// 纪要/背景在到上限后暂停；翻译仅在 `on_cap≠continue` 时拦截。
    pub fn blocks(&self, task: Task) -> bool {
        let s = self.snapshot();
        if s.stage < 1 {
            return false;
        }
        match task {
            Task::Minutes | Task::Background => true,
            Task::Translate => self.cfg.on_cap != OnCap::Continue,
        }
    }

    /// 阶梯 ≥2：调用方应缩短上下文并关闭背景注入。
    pub fn shrink_context(&self) -> bool {
        self.snapshot().stage >= 2
    }

    /// 阶梯 ≥3：优先使用本地/备用后端。
    pub fn prefer_local(&self) -> bool {
        self.snapshot().stage >= 3
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};

    const DAY: i64 = 86_400_000;

    fn guard_at(cfg: BudgetConfig, clock: Arc<AtomicI64>) -> BudgetGuard {
        let mut p = Pricing::default();
        p.models.insert(
            "m".into(),
            Price {
                in_micro_per_mtok: MICRO_PER_YUAN,
                out_micro_per_mtok: 2 * MICRO_PER_YUAN,
            },
        );
        BudgetGuard::new(cfg, p, 0, Arc::new(move || clock.load(Ordering::SeqCst)))
    }

    fn rec(ts: i64, task: Task, model: &str, local: bool, i: i64, o: i64) -> UsageRecord {
        UsageRecord {
            ts_ms: ts,
            task,
            backend: "b".into(),
            model: model.into(),
            local,
            in_tokens: i,
            out_tokens: o,
        }
    }

    fn cfg(daily: i64, on_cap: OnCap) -> BudgetConfig {
        BudgetConfig {
            daily_cap_micro: Some(daily),
            on_cap,
            ..BudgetConfig::default()
        }
    }

    #[test]
    fn budget_integer_cost_rounds_up_and_local_is_free() {
        let p = Pricing::default();
        assert_eq!(p.cost_micro("x", true, 1_000_000, 1_000_000), 0);
        // 1 token in @2元/Mtok = 2 微元；out 1 token @8 = 8 微元
        assert_eq!(p.cost_micro("x", false, 1, 1), 10);
        // 向上取整：0.5 微元 → 1
        let q = Pricing {
            default: Price {
                in_micro_per_mtok: 500_000,
                out_micro_per_mtok: 0,
            },
            ..Pricing::default()
        };
        assert_eq!(q.cost_micro("x", false, 1, 0), 1);
        assert_eq!(q.cost_micro("x", false, 0, 0), 0);
        assert_eq!(q.cost_micro("x", false, -5, -5), 0);
        assert_eq!(
            Pricing::default().cost_micro("x", false, i64::MAX, i64::MAX),
            i64::MAX
        );
    }

    #[test]
    fn budget_unknown_model_uses_default_known_uses_table() {
        let g = guard_at(BudgetConfig::default(), Arc::new(AtomicI64::new(0)));
        assert!(g.pricing().is_known("m") && !g.pricing().is_known("zzz"));
        assert_eq!(
            g.record(&rec(0, Task::Translate, "m", false, 1_000_000, 1_000_000)),
            3_000_000
        );
        assert_eq!(
            g.record(&rec(0, Task::Translate, "zzz", false, 1_000_000, 0)),
            2_000_000
        );
    }

    #[test]
    fn budget_pricing_json_parse() {
        let p = Pricing::from_json(
            r#"{"default":{"in":1.5,"out":3},"models":{"a":{"in":0.5,"out":1}}}"#,
        )
        .unwrap();
        assert_eq!(p.default.in_micro_per_mtok, 1_500_000);
        assert_eq!(p.price_of("a").out_micro_per_mtok, 1_000_000);
        assert!(Pricing::from_json("{").is_none());
        assert!(Pricing::from_json(r#"{"models":{"a":{"in":-1,"out":1}}}"#).is_none());
        assert!(Pricing::from_json(r#"{"models":{"a":{"in":1}}}"#).is_none());
    }

    #[test]
    fn budget_warn_once_at_80_then_exceeded_once_at_100() {
        let clock = Arc::new(AtomicI64::new(1_000));
        let g = guard_at(cfg(1_000_000, OnCap::Continue), clock);
        // m: in 1元/Mtok；每 100_000 token = 100_000 微元 = 10%
        let mut notices = Vec::new();
        for i in 0..12 {
            g.record(&rec(1_000, Task::Translate, "m", false, 100_000, 0));
            for n in g.drain_notices() {
                notices.push((i, n));
            }
        }
        assert_eq!(
            notices,
            vec![
                (7, BudgetNotice::Warn(Scope::Daily)),
                (9, BudgetNotice::Exceeded(Scope::Daily))
            ]
        );
        assert_eq!(g.snapshot().level, Level::Cap);
    }

    #[test]
    fn budget_level_thresholds_and_custom_warn_ratio() {
        let c = BudgetConfig::from_yuan(Some(1.0), None, OnCap::Continue, 0.5);
        assert_eq!(c.warn_permille, 500);
        assert_eq!(
            BudgetConfig::from_yuan(None, None, OnCap::Stop, 0.1).warn_permille,
            500
        );
        let g = guard_at(c, Arc::new(AtomicI64::new(0)));
        assert_eq!(g.snapshot().level, Level::Ok);
        g.record(&rec(0, Task::Translate, "m", false, 499_999, 0));
        assert_eq!(g.snapshot().level, Level::Ok);
        g.record(&rec(0, Task::Translate, "m", false, 1, 0));
        assert_eq!(g.snapshot().level, Level::Warn);
        g.record(&rec(0, Task::Translate, "m", false, 500_000, 0));
        assert_eq!(g.snapshot().level, Level::Cap);
    }

    #[test]
    fn budget_no_cap_or_nonpositive_cap_means_unlimited() {
        let g = guard_at(BudgetConfig::default(), Arc::new(AtomicI64::new(0)));
        g.record(&rec(0, Task::Translate, "m", false, 10_000_000, 0));
        assert_eq!(g.snapshot().level, Level::Ok);
        assert!(!g.blocks(Task::Minutes));
        let g = guard_at(cfg(0, OnCap::Stop), Arc::new(AtomicI64::new(0)));
        g.record(&rec(0, Task::Translate, "m", false, 10_000_000, 0));
        assert!(!g.blocks(Task::Translate));
    }

    #[test]
    fn budget_ladder_stages_and_blocking_by_on_cap() {
        let clock = Arc::new(AtomicI64::new(0));
        let g = guard_at(cfg(1_000_000, OnCap::Continue), clock.clone());
        g.record(&rec(0, Task::Translate, "m", false, 1_000_000, 0)); // 100%
        assert_eq!(g.snapshot().stage, 1);
        assert!(g.blocks(Task::Minutes) && g.blocks(Task::Background));
        assert!(!g.blocks(Task::Translate), "continue 不拦翻译");
        assert!(!g.shrink_context() && !g.prefer_local());
        g.record(&rec(0, Task::Translate, "m", false, 100_000, 0)); // 110%
        assert!(g.shrink_context() && !g.prefer_local());
        g.record(&rec(0, Task::Translate, "m", false, 100_000, 0)); // 120%
        assert!(g.prefer_local());
        assert!(!g.blocks(Task::Translate));
        for oc in [OnCap::SourceOnly, OnCap::Stop] {
            let g = guard_at(cfg(1_000_000, oc), clock.clone());
            g.record(&rec(0, Task::Translate, "m", false, 1_000_000, 0));
            assert!(g.blocks(Task::Translate));
        }
        // 未到上限不拦
        let g = guard_at(cfg(1_000_000, OnCap::Stop), clock);
        g.record(&rec(0, Task::Translate, "m", false, 900_000, 0));
        assert!(!g.blocks(Task::Translate) && !g.blocks(Task::Minutes));
    }

    #[test]
    fn budget_resets_across_day_and_keeps_month() {
        let clock = Arc::new(AtomicI64::new(10 * DAY));
        let g = guard_at(
            BudgetConfig {
                daily_cap_micro: Some(1_000_000),
                monthly_cap_micro: Some(100_000_000),
                ..BudgetConfig::default()
            },
            clock.clone(),
        );
        g.record(&rec(10 * DAY, Task::Translate, "m", false, 1_000_000, 0));
        assert_eq!(g.snapshot().level, Level::Cap);
        g.drain_notices();
        clock.store(11 * DAY, Ordering::SeqCst);
        let s = g.snapshot();
        assert_eq!((s.day_micro, s.month_micro), (0, 1_000_000));
        assert_eq!(s.level, Level::Ok);
        // 新一天可再次提示
        g.record(&rec(11 * DAY, Task::Translate, "m", false, 1_000_000, 0));
        assert_eq!(
            g.drain_notices(),
            vec![BudgetNotice::Exceeded(Scope::Daily)]
        );
    }

    #[test]
    fn budget_clock_going_backwards_does_not_reset_period() {
        let clock = Arc::new(AtomicI64::new(10 * DAY));
        let g = guard_at(cfg(1_000_000, OnCap::Continue), clock.clone());
        g.record(&rec(10 * DAY, Task::Translate, "m", false, 500_000, 0));
        // 时钟回退到前一天：累计不得清零
        clock.store(9 * DAY, Ordering::SeqCst);
        assert_eq!(g.snapshot().day_micro, 500_000);
        g.record(&rec(9 * DAY, Task::Translate, "m", false, 500_000, 0));
        let s = g.snapshot();
        assert_eq!(s.day_micro, 1_000_000);
        assert_eq!(s.level, Level::Cap);
        // 回退后再前进到新一天才重置
        clock.store(11 * DAY, Ordering::SeqCst);
        assert_eq!(g.snapshot().day_micro, 0);
    }

    #[test]
    fn budget_threshold_boundaries_use_exact_multiplication() {
        // cap=1_000_001：800_001*1000/1_000_001 整数除法得 799（偏晚），乘法比较
        // 800_001*1000 >= 1_000_001*800 成立，应已 Warn
        let g = guard_at(cfg(1_000_001, OnCap::Continue), Arc::new(AtomicI64::new(0)));
        g.record(&rec(0, Task::Translate, "m", false, 800_001, 0));
        assert_eq!(g.snapshot().level, Level::Warn);
        assert_eq!(g.drain_notices(), vec![BudgetNotice::Warn(Scope::Daily)]);
        // 100% 边界：cost == cap 即 Cap；cap-1 仍为 Warn
        let g = guard_at(cfg(1_000_001, OnCap::Continue), Arc::new(AtomicI64::new(0)));
        g.record(&rec(0, Task::Translate, "m", false, 1_000_000, 0));
        assert_eq!(g.snapshot().level, Level::Warn);
        g.record(&rec(0, Task::Translate, "m", false, 1, 0));
        assert_eq!(g.snapshot().level, Level::Cap);
        assert_eq!(
            g.drain_notices().last(),
            Some(&BudgetNotice::Exceeded(Scope::Daily))
        );
    }

    #[test]
    fn budget_resets_across_month_and_tz_offset() {
        // 2026-01-31 23:30 UTC 与 2026-02-01 00:30 UTC
        let jan = 20_484 * DAY + 23 * 3_600_000 + 30 * 60_000; // 2026-01-31
        assert_eq!(day_key(jan, 0) + 1, day_key(jan + 3_600_000, 0));
        assert_ne!(month_key(jan, 0), month_key(jan + 3_600_000, 0));
        assert_eq!(month_key(jan, 0) + 1, month_key(jan + 3_600_000, 0));
        // 东八区：UTC 16:00 已是次日
        assert_eq!(day_key(16 * 3_600_000, 480), 1);
        assert_eq!(day_key(16 * 3_600_000 - 1, 480), 0);
        // 负偏移：UTC 00:00 仍是前一天
        assert_eq!(day_key(0, -60), -1);
        // 月历：2024-02-29 与 2024-03-01
        let feb29 = 19_782 * DAY;
        assert_eq!(month_key(feb29, 0) + 1, month_key(feb29 + DAY, 0));

        let clock = Arc::new(AtomicI64::new(jan));
        let g = guard_at(
            BudgetConfig {
                monthly_cap_micro: Some(1_000_000),
                ..BudgetConfig::default()
            },
            clock.clone(),
        );
        g.record(&rec(jan, Task::Translate, "m", false, 1_000_000, 0));
        assert_eq!(g.snapshot().level, Level::Cap);
        clock.store(jan + 3_600_000, Ordering::SeqCst);
        assert_eq!(g.snapshot().level, Level::Ok);
    }

    #[test]
    fn budget_seed_restores_totals_without_renotifying() {
        let now = 5 * DAY + 1000;
        let clock = Arc::new(AtomicI64::new(now));
        let g = guard_at(cfg(1_000_000, OnCap::Continue), clock);
        g.seed(&[
            rec(now - DAY, Task::Translate, "m", false, 5_000_000, 0), // 昨天不计日
            rec(now, Task::Translate, "m", false, 900_000, 0),
            rec(now, Task::Translate, "m", true, 9_000_000, 0), // 本地免费
        ]);
        let s = g.snapshot();
        assert_eq!(s.day_micro, 900_000);
        assert_eq!(s.level, Level::Warn);
        assert!(g.drain_notices().is_empty());
        g.record(&rec(now, Task::Translate, "m", false, 50_000, 0));
        assert!(g.drain_notices().is_empty(), "已预警过不重复");
        g.record(&rec(now, Task::Translate, "m", false, 100_000, 0));
        assert_eq!(
            g.drain_notices(),
            vec![BudgetNotice::Exceeded(Scope::Daily)]
        );
    }

    #[test]
    fn budget_session_counter_resets_on_new_session() {
        let g = guard_at(BudgetConfig::default(), Arc::new(AtomicI64::new(0)));
        g.record(&rec(0, Task::Minutes, "m", false, 1_000_000, 0));
        assert_eq!(g.snapshot().session_micro, 1_000_000);
        g.begin_session();
        let s = g.snapshot();
        assert_eq!((s.session_micro, s.day_micro), (0, 1_000_000));
    }

    #[test]
    fn budget_estimate_tokens_and_record_has_no_text_field() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        assert_eq!(estimate_tokens("你好"), 2);
        // Debug 输出只含元数据
        let d = format!("{:?}", rec(1, Task::Translate, "m", false, 2, 3));
        assert!(d.contains("in_tokens") && !d.contains("text"));
    }
}
