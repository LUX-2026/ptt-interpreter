//! 配置 → 运行时参数的映射（W6，契约审计 P2 #14）：`translate.*` 与 `llm.*` 里原本“schema 标权威但无消费者”的键
//! 在这里被读出并转成 [`RetryPolicy`] / [`RouterConfig`] / [`BudgetConfig`] 等。纯函数，只读 [`Config`]。
//!
//! 消费关系（谁在运行时用哪个输出）：
//! - `translate.max_retries` → [`retry_policy`]（路由器 `RouterConfig.retry`）；
//! - `llm.tasks.translate.timeout_s`（别名 `translate.timeout_s`，core 已折入）→ [`translate_timeout`]
//!   （真实后端 `GenaiTranslator::new` 的超时；E_TR_TIMEOUT 文案的 `{X}` 也填这个秒数）；
//! - `translate.unit_hint` → [`UnitHint`]、`translate.backlog.merge_short` → `merge_short`、
//!   `translate.backlog.fast_model` → [`FastModel`]、`translate.backlog.lag_hint_s`：由**翻译 actor（app 层）**读取
//!   [`TranslateTuning`]：断句偏好、L3 合并短句开关、L4 快速模型降级、字幕滞后提示阈值。

use std::time::Duration;

use ptt_core::Config;

use crate::budget::{BudgetConfig, OnCap};
use crate::retry::RetryPolicy;
use crate::router::{BackendSpec, Mode, RouterConfig, Task, TaskRoute};

/// `translate.max_retries` 的 schema 上限。
pub const MAX_RETRIES_CAP: u32 = 5;
/// `llm.tasks.translate.timeout_s` 的默认/夹取范围（schema：默认 8，3..=60）。
pub const DEFAULT_TIMEOUT_S: u64 = 8;
/// `llm.tasks.minutes.timeout_s` / `llm.tasks.background.timeout_s` 的默认/夹取范围
/// （schema：默认 30，5..=180；纪要输出较长，与翻译分开）。
pub const DEFAULT_LONG_TASK_TIMEOUT_S: u64 = 30;

/// `translate.unit_hint`：翻译单元提示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitHint {
    /// 按停顿/标点。
    Auto,
    Sentence,
    /// 偏向短语级更早上屏。
    Clause,
}

impl UnitHint {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Self::Auto),
            "sentence" => Some(Self::Sentence),
            "clause" => Some(Self::Clause),
            _ => None,
        }
    }
}

/// `translate.backlog.fast_model`：`后端名:模型名`（按**第一个**冒号切，模型名可含冒号，如 `ollama:qwen3:4b`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastModel {
    pub backend: String,
    pub model: String,
}

/// 空串/缺后端名/缺模型名 → None（空=沿用主模型，仅原文待补）。
pub fn parse_fast_model(s: &str) -> Option<FastModel> {
    let (backend, model) = s.trim().split_once(':')?;
    let (backend, model) = (backend.trim(), model.trim());
    (!backend.is_empty() && !model.is_empty()).then(|| FastModel {
        backend: backend.to_string(),
        model: model.to_string(),
    })
}

/// `translate.max_retries`（夹到 0..=5）→ 重试策略；退避/抖动/Retry-After 上限沿用 ptt-core `state.rs` 常量。
pub fn retry_policy(max_retries: i64) -> RetryPolicy {
    RetryPolicy {
        max_retries: u32::try_from(max_retries.clamp(0, i64::from(MAX_RETRIES_CAP))).unwrap_or(2),
        ..RetryPolicy::default()
    }
}

/// `llm.tasks.translate.timeout_s`（夹到 3..=60）。
pub fn translate_timeout(cfg: &Config) -> Duration {
    let s = cfg
        .get_i64("llm.tasks.translate.timeout_s")
        .unwrap_or(DEFAULT_TIMEOUT_S as i64)
        .clamp(3, 60);
    Duration::from_secs(u64::try_from(s).unwrap_or(DEFAULT_TIMEOUT_S))
}

/// `llm.tasks.minutes.timeout_s`（夹到 5..=180）；与翻译超时分开，纪要输出较长。
pub fn minutes_timeout(cfg: &Config) -> Duration {
    long_task_timeout(cfg, "llm.tasks.minutes.timeout_s")
}

/// `llm.tasks.background.timeout_s`（夹到 5..=180）；与翻译超时分开。
pub fn background_timeout(cfg: &Config) -> Duration {
    long_task_timeout(cfg, "llm.tasks.background.timeout_s")
}

fn long_task_timeout(cfg: &Config, key: &str) -> Duration {
    let s = cfg
        .get_i64(key)
        .unwrap_or(DEFAULT_LONG_TASK_TIMEOUT_S as i64)
        .clamp(5, 180);
    Duration::from_secs(u64::try_from(s).unwrap_or(DEFAULT_LONG_TASK_TIMEOUT_S))
}

/// 翻译链路运行参数（供翻译 actor 读取）。
#[derive(Debug, Clone)]
pub struct TranslateTuning {
    pub retry: RetryPolicy,
    pub timeout: Duration,
    pub unit_hint: UnitHint,
    /// L3：积压时合并短句。
    pub merge_short: bool,
    /// L4：降级用快速模型（None=沿用主模型但仅原文待补）。
    pub fast_model: Option<FastModel>,
    /// 字幕滞后提示阈值（秒）。
    pub lag_hint_s: f64,
}

impl TranslateTuning {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            retry: retry_policy(cfg.get_i64("translate.max_retries").unwrap_or(2)),
            timeout: translate_timeout(cfg),
            unit_hint: cfg
                .get_str("translate.unit_hint")
                .and_then(UnitHint::parse)
                .unwrap_or(UnitHint::Auto),
            merge_short: cfg
                .get_bool("translate.backlog.merge_short")
                .unwrap_or(true),
            fast_model: cfg
                .get_str("translate.backlog.fast_model")
                .and_then(parse_fast_model),
            lag_hint_s: cfg
                .get_f64("translate.backlog.lag_hint_s")
                .unwrap_or(6.0)
                .clamp(2.0, 30.0),
        }
    }
}

/// `llm.backends`（不含 api_key；密钥由调用方从配置/`SecretStore` 单独取）。名字排序，便于稳定输出。
pub fn backend_specs(cfg: &Config) -> Vec<BackendSpec> {
    let Some(map) = cfg.get("llm.backends").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut out: Vec<BackendSpec> = map
        .iter()
        .map(|(name, v)| {
            let s = |k: &str| {
                v.get(k)
                    .and_then(|x| x.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            BackendSpec {
                name: name.clone(),
                kind: s("kind"),
                base_url: s("base_url"),
                model: s("model"),
            }
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn parse_mode(s: &str) -> Option<Mode> {
    match s {
        "cloud" => Some(Mode::Cloud),
        "local" => Some(Mode::Local),
        "primary_fallback" => Some(Mode::PrimaryFallback),
        _ => None,
    }
}

/// `llm.tasks.*` → 路由表。翻译恒有；纪要/背景仅在 `enabled=true` 时有路由（未启用的任务调用会得到“未配置”）。
pub fn task_routes(cfg: &Config) -> Vec<(Task, TaskRoute)> {
    let mut out: Vec<(Task, TaskRoute)> = Vec::new();
    for task in [Task::Translate, Task::Minutes, Task::Background] {
        let p = format!("llm.tasks.{}", task.as_str());
        if task != Task::Translate && cfg.get_bool(&format!("{p}.enabled")) != Some(true) {
            continue;
        }
        let follow = match task {
            Task::Minutes => cfg.get_bool("llm.tasks.minutes.follow") == Some(true),
            Task::Background => cfg.get_bool("llm.tasks.background.follow") == Some(true),
            Task::Translate => false,
        };
        if follow {
            if let Some((_, route)) = out.iter().find(|(t, _)| *t == Task::Translate) {
                out.push((task, route.clone()));
            }
            continue;
        }
        let Some(mode) = cfg.get_str(&format!("{p}.mode")).and_then(parse_mode) else {
            continue;
        };
        let Some(primary) = cfg.get_str(&format!("{p}.primary")) else {
            continue;
        };
        out.push((
            task,
            TaskRoute {
                mode,
                primary: primary.to_string(),
                fallback: cfg
                    .get_str(&format!("{p}.fallback"))
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            },
        ));
    }
    out
}

/// `llm.budget` → 预算配置（元 → 微元由 [`BudgetConfig::from_yuan`] 完成）。
pub fn budget_config(cfg: &Config) -> BudgetConfig {
    let on_cap = match cfg.get_str("llm.budget.on_cap") {
        Some("source_only") => OnCap::SourceOnly,
        Some("stop") => OnCap::Stop,
        _ => OnCap::Continue,
    };
    BudgetConfig::from_yuan(
        cfg.get_f64("llm.budget.daily_cap"),
        cfg.get_f64("llm.budget.monthly_cap"),
        on_cap,
        cfg.get_f64("llm.budget.warn_ratio").unwrap_or(0.8),
    )
}

/// 整份路由配置：任务路由 + `llm.never_cloud_fallback` + 重试策略（`translate.max_retries`）。
/// 其余字段（切换阈值/驻留/熔断）保持默认，它们来自 spec 常量而非配置。
pub fn router_config(cfg: &Config) -> RouterConfig {
    RouterConfig {
        tasks: task_routes(cfg),
        never_cloud_fallback: cfg.get_bool("llm.never_cloud_fallback").unwrap_or(false),
        retry: retry_policy(cfg.get_i64("translate.max_retries").unwrap_or(2)),
        ..RouterConfig::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(v: serde_json::Value) -> Config {
        Config::from_value(v).unwrap()
    }

    #[test]
    fn defaults_match_schema() {
        let t = TranslateTuning::from_config(&Config::default());
        assert_eq!(t.retry.max_retries, 2);
        assert_eq!(t.timeout, Duration::from_secs(8));
        assert_eq!(t.unit_hint, UnitHint::Auto);
        assert!(t.merge_short);
        assert_eq!(t.fast_model, None);
        assert_eq!(t.lag_hint_s, 6.0);
        // 与 RetryPolicy::default 的退避常量一致（唯一来源 ptt-core state.rs）。
        let d = RetryPolicy::default();
        assert_eq!(
            (
                t.retry.base_ms,
                t.retry.max_delay_ms,
                t.retry.max_retry_after_ms
            ),
            (d.base_ms, d.max_delay_ms, d.max_retry_after_ms)
        );
    }

    #[test]
    fn user_values_are_consumed() {
        let c = cfg(json!({"translate": {
            "max_retries": 4,
            "unit_hint": "clause",
            "backlog": {"merge_short": false, "fast_model": "ollama:qwen3:4b", "lag_hint_s": 10}
        }, "llm": {"tasks": {"translate": {"timeout_s": 15}}}}));
        let t = TranslateTuning::from_config(&c);
        assert_eq!(t.retry.max_retries, 4);
        assert_eq!(t.timeout, Duration::from_secs(15));
        assert_eq!(t.unit_hint, UnitHint::Clause);
        assert!(!t.merge_short);
        assert_eq!(
            t.fast_model,
            Some(FastModel {
                backend: "ollama".into(),
                model: "qwen3:4b".into()
            })
        );
        assert_eq!(t.lag_hint_s, 10.0);
        // translate.timeout_s 别名折入 llm（core 行为）后同样被消费。
        let c = cfg(json!({"translate": {"timeout_s": 12}}));
        assert_eq!(translate_timeout(&c), Duration::from_secs(12));
    }

    #[test]
    fn minutes_and_background_timeouts_are_separate_and_clamped() {
        let d = Config::default();
        assert_eq!(minutes_timeout(&d), Duration::from_secs(30));
        assert_eq!(background_timeout(&d), Duration::from_secs(30));
        let c = Config::from_value(json!({"llm": {"tasks": {
            "translate": {"timeout_s": 8},
            "minutes": {"timeout_s": 90},
            "background": {"timeout_s": 45}
        }}}))
        .unwrap_or_else(|e| panic!("cfg rejected: {e:?}"));
        assert_eq!(translate_timeout(&c), Duration::from_secs(8));
        assert_eq!(minutes_timeout(&c), Duration::from_secs(90));
        assert_eq!(background_timeout(&c), Duration::from_secs(45));
        // 边界值（schema 5..=180）照常通过。
        let c = Config::from_value(json!({"llm": {"tasks": {
            "minutes": {"timeout_s": 5},
            "background": {"timeout_s": 180}
        }}}))
        .unwrap_or_else(|e| panic!("cfg rejected: {e:?}"));
        assert_eq!(minutes_timeout(&c), Duration::from_secs(5));
        assert_eq!(background_timeout(&c), Duration::from_secs(180));
    }

    #[test]
    fn max_retries_zero_disables_retry_and_cap_clamps() {
        let p = retry_policy(0);
        assert!(!p.should_retry(&crate::TranslateError::new(crate::TrKind::Server), 0));
        assert_eq!(retry_policy(99).max_retries, 5);
        assert_eq!(retry_policy(-3).max_retries, 0);
    }

    #[test]
    fn fast_model_parsing() {
        assert_eq!(parse_fast_model(""), None);
        assert_eq!(parse_fast_model("deepseek"), None);
        assert_eq!(parse_fast_model(":m"), None);
        assert_eq!(parse_fast_model("b:"), None);
        assert_eq!(
            parse_fast_model(" deepseek : deepseek-chat "),
            Some(FastModel {
                backend: "deepseek".into(),
                model: "deepseek-chat".into()
            })
        );
    }

    #[test]
    fn routes_specs_budget_and_strict_local() {
        let c = cfg(json!({"llm": {
            "never_cloud_fallback": true,
            "backends": {
                "deepseek": {"kind": "deepseek", "base_url": "https://api.deepseek.com/v1/", "model": "deepseek-chat"},
                "ollama": {"kind": "ollama", "base_url": "http://127.0.0.1:11434/", "model": "qwen3:4b"}
            },
            "tasks": {
                "translate": {"mode": "primary_fallback", "primary": "ollama", "fallback": "deepseek"},
                "minutes": {"enabled": true, "mode": "cloud", "primary": "deepseek"},
                "background": {"enabled": false}
            },
            "budget": {"daily_cap": 2.5, "on_cap": "stop", "warn_ratio": 0.9}
        }, "translate": {"max_retries": 3}}));
        let specs = backend_specs(&c);
        assert_eq!(
            specs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["deepseek", "ollama"]
        );
        assert!(specs[1].is_local());
        let rc = router_config(&c);
        assert!(rc.never_cloud_fallback);
        assert_eq!(rc.retry.max_retries, 3);
        let tasks: Vec<Task> = rc.tasks.iter().map(|(t, _)| *t).collect();
        assert_eq!(
            tasks,
            [Task::Translate, Task::Minutes],
            "background 未启用不建路由"
        );
        assert_eq!(rc.tasks[0].1.fallback.as_deref(), Some("deepseek"));
        assert_eq!(rc.tasks[1].1.fallback, None);
        let b = budget_config(&c);
        assert_eq!(b.on_cap, OnCap::Stop);
        assert_eq!(b.daily_cap_micro, Some(2_500_000));
        assert_eq!(b.monthly_cap_micro, None);
        assert_eq!(b.warn_permille, 900);
    }

    #[test]
    fn follow_main_service_copies_translate_route() {
        let c = cfg(json!({"llm": {"tasks": {
            "translate": {"mode": "primary_fallback", "primary": "ollama", "fallback": "deepseek"},
            "minutes": {"enabled": true, "follow": true, "mode": "cloud", "primary": "deepseek"},
            "background": {"enabled": true, "follow": false, "mode": "local", "primary": "ollama"}
        }}}));
        let routes = task_routes(&c);
        let minutes = routes
            .iter()
            .find(|(t, _)| *t == Task::Minutes)
            .map(|(_, r)| r)
            .expect("minutes route");
        assert_eq!(minutes.mode, Mode::PrimaryFallback);
        assert_eq!(minutes.primary, "ollama");
        assert_eq!(minutes.fallback.as_deref(), Some("deepseek"));
        let background = routes
            .iter()
            .find(|(t, _)| *t == Task::Background)
            .map(|(_, r)| r)
            .expect("background route");
        assert_eq!(background.mode, Mode::Local);
        assert_eq!(background.primary, "ollama");
        assert_eq!(background.fallback, None);
    }

    #[test]
    fn default_config_yields_buildable_router_config() {
        let c = Config::default();
        let rc = router_config(&c);
        assert_eq!(rc.tasks.first().map(|(t, _)| *t), Some(Task::Translate));
        assert!(!rc.never_cloud_fallback);
        let specs = backend_specs(&c);
        assert!(specs.iter().any(|s| s.name == "deepseek"));
        // 路由引用的后端都在后端表里。
        for (_, r) in &rc.tasks {
            assert!(specs.iter().any(|s| s.name == r.primary));
        }
    }
}
