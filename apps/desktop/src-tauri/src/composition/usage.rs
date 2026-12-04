//! 用量（W1）：`UsageSink` 的 Store 适配、`usage_get` 汇总、`usage_update` 快照、启动 seed。
//!
//! 只处理 token 数/时间/后端名，不含文本。金额一律是**估算**（价表来自 `ptt_translate::budget::Pricing`，
//! 用量表不记模型名，故按缺省单价估；本地后端恒为 0）。

use std::sync::{Arc, PoisonError};

use ptt_core::Config;
use ptt_store::usage::{summarize, summarize_cloud, CloudUsageRow, UsageRange};
use ptt_store::{Store, UsageTask};
use ptt_translate::budget::{
    BudgetConfig, BudgetGuard, Level, OnCap, Pricing, UsageRecord, UsageSink, MICRO_PER_YUAN,
};
use ptt_translate::router::Task;

use super::SharedStore;

/// 本地/离线后端种类（不计费）：本地 LLM 与 macOS 系统翻译。
const LOCAL_KINDS: &[&str] = &["ollama", "lmstudio", "system_mt"];

fn is_local(cfg: &Config, backend: &str) -> bool {
    cfg.get_str(&format!("llm.backends.{backend}.kind"))
        .is_some_and(|k| LOCAL_KINDS.contains(&k))
}

fn task_of(t: Task) -> UsageTask {
    match t {
        Task::Translate => UsageTask::Translate,
        Task::Minutes => UsageTask::Minutes,
        Task::Background => UsageTask::Background,
    }
}

/// 本地时区相对 UTC 的偏移（分钟）。
pub fn local_tz_offset_min() -> i32 {
    jiff::Zoned::now().offset().seconds() / 60
}

/// `UsageSink` 的 Store 适配：每次调用写一行 `usage`（失败只丢这一行，不影响翻译）。
pub struct StoreUsageSink {
    store: Arc<SharedStore>,
    /// 当前会话库 id（0 = 无会话）。
    session: Arc<std::sync::atomic::AtomicU64>,
}

impl StoreUsageSink {
    pub fn new(store: Arc<SharedStore>, session: Arc<std::sync::atomic::AtomicU64>) -> Self {
        Self { store, session }
    }
}

impl UsageSink for StoreUsageSink {
    fn record(&self, rec: &UsageRecord) {
        let sid = self.session.load(std::sync::atomic::Ordering::Relaxed);
        let sid = (sid != 0).then(|| i64::try_from(sid).unwrap_or(0));
        let mut s = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        if s.add_usage(
            sid,
            rec.ts_ms,
            task_of(rec.task),
            &rec.backend,
            rec.in_tokens,
            rec.out_tokens,
        )
        .is_err()
        {
            tracing::warn!(target: "ptt::app", "usage row dropped");
        }
    }
}

/// `usage_get` 的一行（对应 spec `[{task, backend, in_tokens, out_tokens, cost_est}]`）。
#[derive(Debug, Clone, PartialEq)]
pub struct UsageLine {
    pub task: String,
    pub backend: String,
    pub in_tokens: i64,
    pub out_tokens: i64,
    /// 估算金额（元）。
    pub cost_est: f64,
}

/// 用量范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeArg {
    Session(i64),
    Day,
    Month,
}

fn micro_to_yuan(m: i64) -> f64 {
    m as f64 / MICRO_PER_YUAN as f64
}

pub fn usage_lines(
    store: &dyn Store,
    cfg: &Config,
    range: RangeArg,
    now_ms: i64,
    tz_min: i32,
) -> Vec<UsageLine> {
    let r = match range {
        RangeArg::Session(id) => UsageRange::Session(id),
        RangeArg::Day => UsageRange::Day,
        RangeArg::Month => UsageRange::Month,
    };
    let pricing = Pricing::default();
    summarize(store, r, now_ms, tz_min)
        .into_iter()
        .map(|row| UsageLine {
            cost_est: micro_to_yuan(pricing.cost_micro(
                "",
                is_local(cfg, &row.backend),
                row.in_tokens,
                row.out_tokens,
            )),
            task: row.task.as_str().to_string(),
            backend: row.backend,
            in_tokens: row.in_tokens,
            out_tokens: row.out_tokens,
        })
        .collect()
}

/// `cloud_usage_get` 的一行（票 17）：云端方案的真实计数，精确求和、不做估算。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudUsageLine {
    pub provider: String,
    pub mode: Option<String>,
    pub calls: i64,
    pub audio_ms: i64,
    pub in_tokens: i64,
    pub out_tokens: i64,
}

impl From<CloudUsageRow> for CloudUsageLine {
    fn from(r: CloudUsageRow) -> Self {
        CloudUsageLine {
            provider: r.provider,
            mode: r.mode,
            calls: r.calls,
            audio_ms: r.audio_ms,
            in_tokens: r.in_tokens,
            out_tokens: r.out_tokens,
        }
    }
}

/// `cloud_usage_get`：云端方案用量（诊断页展示；只显示不拦截）。
pub fn cloud_usage_lines(
    store: &dyn Store,
    range: RangeArg,
    now_ms: i64,
    tz_min: i32,
) -> Vec<CloudUsageLine> {
    let r = match range {
        RangeArg::Session(id) => UsageRange::Session(id),
        RangeArg::Day => UsageRange::Day,
        RangeArg::Month => UsageRange::Month,
    };
    summarize_cloud(store, r, now_ms, tz_min)
        .into_iter()
        .map(Into::into)
        .collect()
}

/// `usage_update` 事件的数据。
#[derive(Debug, Clone, PartialEq)]
pub struct UsageSnapshot {
    pub session_cost_est: f64,
    pub day_cost_est: f64,
    pub month_cost_est: f64,
    /// 日/月上限里较高的占比（0~；无上限为 0）。
    pub ratio: f64,
    /// `ok|warn|cap`。
    pub level: &'static str,
}

fn budget_cfg(cfg: &Config) -> BudgetConfig {
    BudgetConfig::from_yuan(
        cfg.get_f64("llm.budget.daily_cap"),
        cfg.get_f64("llm.budget.monthly_cap"),
        match cfg.get_str("llm.budget.on_cap") {
            Some("source_only") => OnCap::SourceOnly,
            Some("stop") => OnCap::Stop,
            _ => OnCap::Continue,
        },
        cfg.get_f64("llm.budget.warn_ratio").unwrap_or(0.8),
    )
}

/// 库里的全部用量行 → 预算守卫的 seed 记录（启动/重建路由器时恢复当日/当月累计）。
pub fn usage_records(store: &dyn Store, cfg: &Config) -> Vec<UsageRecord> {
    store
        .list_usage()
        .iter()
        .map(|u| UsageRecord {
            ts_ms: u.ts,
            task: match u.task {
                UsageTask::Minutes => Task::Minutes,
                UsageTask::Background => Task::Background,
                UsageTask::Translate | UsageTask::Backtranslate => Task::Translate,
            },
            backend: u.backend.clone(),
            model: String::new(),
            local: is_local(cfg, &u.backend),
            in_tokens: u.in_tokens,
            out_tokens: u.out_tokens,
        })
        .collect()
}

/// 预算配置（`llm.budget`）。
pub fn budget_config_of(cfg: &Config) -> BudgetConfig {
    budget_cfg(cfg)
}

/// 从库里全部用量重算预算快照（无状态，避免内存累计与库不一致；启动 seed 即这条路径）。
pub fn usage_snapshot(
    store: &dyn Store,
    cfg: &Config,
    session_id: Option<i64>,
    now_ms: i64,
    tz_min: i32,
) -> UsageSnapshot {
    let guard = BudgetGuard::new(
        budget_cfg(cfg),
        Pricing::default(),
        tz_min,
        Arc::new(move || now_ms),
    );
    let all = store.list_usage();
    guard.seed(&usage_records(store, cfg));
    let snap = guard.snapshot();
    let pricing = Pricing::default();
    let session_micro: i64 = all
        .iter()
        .filter(|u| session_id.is_some() && u.session_id == session_id)
        .map(|u| pricing.cost_micro("", is_local(cfg, &u.backend), u.in_tokens, u.out_tokens))
        .fold(0i64, i64::saturating_add);
    UsageSnapshot {
        session_cost_est: micro_to_yuan(session_micro),
        day_cost_est: micro_to_yuan(snap.day_micro),
        month_cost_est: micro_to_yuan(snap.month_micro),
        ratio: snap.ratio_permille as f64 / 1000.0,
        level: match snap.level {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Cap => "cap",
        },
    }
}

#[cfg(test)]
mod tests {
    /// The offset must agree with the system `date +%z` (east positive), including under a `TZ` override.
    #[test]
    fn local_tz_offset_matches_system_date() {
        let out = std::process::Command::new("date")
            .arg("+%z")
            .output()
            .expect("date runs");
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let sign = if raw.starts_with('-') { -1 } else { 1 };
        let hh: i32 = raw[1..3].parse().expect("hours");
        let mm: i32 = raw[3..5].parse().expect("minutes");
        assert_eq!(
            local_tz_offset_min(),
            sign * (hh * 60 + mm),
            "date said {raw}"
        );
    }

    use super::*;
    use ptt_store::model::{NewSession, Tier};
    use ptt_store::MemoryStore;
    use serde_json::json;
    use std::sync::atomic::AtomicU64;
    use std::sync::Mutex;

    const DAY: i64 = 86_400_000;

    fn shared() -> Arc<SharedStore> {
        Arc::new(Mutex::new(Box::new(MemoryStore::new())))
    }

    fn rec(ts: i64, backend: &str, i: i64, o: i64) -> UsageRecord {
        UsageRecord {
            ts_ms: ts,
            task: Task::Translate,
            backend: backend.into(),
            model: String::new(),
            local: false,
            in_tokens: i,
            out_tokens: o,
        }
    }

    #[test]
    fn sink_writes_rows_tagged_with_current_session() {
        let store = shared();
        let sid = store
            .lock()
            .unwrap()
            .create_session(NewSession {
                started_at: 1,
                preset: "careful".into(),
                tier: Tier::B,
                peer_lang: "en".into(),
                my_lang: "zh".into(),
                title: None,
                no_save: false,
            })
            .unwrap();
        let cur = Arc::new(AtomicU64::new(0));
        let sink = StoreUsageSink::new(store.clone(), cur.clone());
        sink.record(&rec(10, "deepseek", 100, 50)); // 无会话
        cur.store(
            u64::try_from(sid).unwrap(),
            std::sync::atomic::Ordering::Relaxed,
        );
        sink.record(&rec(20, "deepseek", 7, 3));
        let rows = store.lock().unwrap().list_usage();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].session_id, None);
        assert_eq!(rows[1].session_id, Some(sid));
        assert_eq!((rows[1].in_tokens, rows[1].out_tokens), (7, 3));
    }

    #[test]
    fn usage_lines_estimate_cost_and_local_backends_are_free() {
        let store = shared();
        let sink = StoreUsageSink::new(store.clone(), Arc::new(AtomicU64::new(0)));
        sink.record(&rec(10, "deepseek", 1_000_000, 0));
        sink.record(&rec(11, "ollama_local", 1_000_000, 1_000_000));
        let mut v = Config::default().as_value().clone();
        v["llm"]["backends"]["ollama_local"] =
            json!({ "kind": "ollama", "base_url": "http://127.0.0.1:11434" });
        let cfg = Config::from_value(v).unwrap();
        let g = store.lock().unwrap();
        let lines = usage_lines(&**g, &cfg, RangeArg::Day, 12, 0);
        let cloud = lines.iter().find(|l| l.backend == "deepseek").unwrap();
        assert!(cloud.cost_est > 0.0);
        let local = lines.iter().find(|l| l.backend == "ollama_local").unwrap();
        assert_eq!(local.cost_est, 0.0);
    }

    #[test]
    fn snapshot_ratio_and_level_follow_budget_caps() {
        let store = shared();
        let now = 20_000 * DAY + 3_600_000;
        let sink = StoreUsageSink::new(store.clone(), Arc::new(AtomicU64::new(0)));
        // 默认单价 2 元/百万入 token：1M token = 2 元
        sink.record(&rec(now - 1000, "deepseek", 1_000_000, 0));
        let mut v = Config::default().as_value().clone();
        v["llm"]["budget"]["daily_cap"] = json!(2.0);
        let cfg = Config::from_value(v).unwrap();
        let g = store.lock().unwrap();
        let s = usage_snapshot(&**g, &cfg, None, now, 0);
        assert_eq!(s.level, "cap");
        assert!((s.ratio - 1.0).abs() < 1e-9);
        assert!((s.day_cost_est - 2.0).abs() < 1e-9);
        // 无上限：ok、ratio 0
        let s = usage_snapshot(&**g, &Config::default(), None, now, 0);
        assert_eq!((s.level, s.ratio), ("ok", 0.0));
    }

    #[test]
    fn snapshot_session_cost_only_counts_that_session() {
        let store = shared();
        let sid = store
            .lock()
            .unwrap()
            .create_session(NewSession {
                started_at: 1,
                preset: "careful".into(),
                tier: Tier::B,
                peer_lang: "en".into(),
                my_lang: "zh".into(),
                title: None,
                no_save: false,
            })
            .unwrap();
        let cur = Arc::new(AtomicU64::new(u64::try_from(sid).unwrap()));
        let sink = StoreUsageSink::new(store.clone(), cur);
        sink.record(&rec(10, "deepseek", 1_000_000, 0));
        let g = store.lock().unwrap();
        let s = usage_snapshot(&**g, &Config::default(), Some(sid), 11, 0);
        assert!((s.session_cost_est - 2.0).abs() < 1e-9);
        let other = usage_snapshot(&**g, &Config::default(), Some(sid + 99), 11, 0);
        assert_eq!(other.session_cost_est, 0.0);
    }

    #[test]
    fn cloud_usage_lines_are_exact_and_not_estimated() {
        let store = shared();
        let sid = store
            .lock()
            .unwrap()
            .create_session(NewSession {
                started_at: 1,
                preset: "careful".into(),
                tier: Tier::B,
                peer_lang: "en".into(),
                my_lang: "zh".into(),
                title: None,
                no_save: false,
            })
            .unwrap();
        {
            let mut g = store.lock().unwrap();
            g.add_cloud_usage(ptt_store::NewCloudUsage {
                session_id: Some(sid),
                ts: 100,
                provider: "doubao".into(),
                mode: Some("s2s".into()),
                audio_ms: 2500,
                in_tokens: 0,
                out_tokens: 0,
            })
            .unwrap();
            g.add_cloud_usage(ptt_store::NewCloudUsage {
                session_id: Some(sid),
                ts: 200,
                provider: "doubao".into(),
                mode: Some("s2s".into()),
                audio_ms: 500,
                in_tokens: 0,
                out_tokens: 0,
            })
            .unwrap();
        }
        let g = store.lock().unwrap();
        let rows = cloud_usage_lines(&**g, RangeArg::Session(sid), 300, 0);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].calls, rows[0].audio_ms), (2, 3000));
        assert!(cloud_usage_lines(&**g, RangeArg::Session(sid + 1), 300, 0).is_empty());
    }

    #[test]
    fn tz_offset_is_sane() {
        let m = local_tz_offset_min();
        assert!((-14 * 60..=14 * 60).contains(&m));
    }
}
