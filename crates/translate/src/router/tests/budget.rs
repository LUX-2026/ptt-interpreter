//! 路由测试：预算接线。

use super::*;

// ---- 预算接线（T-0040）----

use crate::budget::{
    BudgetConfig, BudgetGuard, OnCap, Price, Pricing, Scope as BScope, UsageRecord, UsageSink,
};
use crate::resilience::QUOTA_BUDGET;

#[derive(Default)]
struct VecSink(Mutex<Vec<UsageRecord>>);
impl UsageSink for VecSink {
    fn record(&self, rec: &UsageRecord) {
        self.0.lock().unwrap().push(rec.clone());
    }
}

struct B {
    r: LlmRouter,
    sink: Arc<VecSink>,
    cloud: Arc<FakeTranslator>,
    local: Arc<FakeTranslator>,
}

/// 单次调用费用 = 1 元（1_000_000 微元）；`cap_tenths` = 日上限（单位：0.1 次调用费用）。
fn bud(on_cap: OnCap, cap_tenths: i64, routes: Vec<(Task, TaskRoute)>, cloud: FakeTranslator) -> B {
    let cloud = Arc::new(cloud);
    let local = Arc::new(FakeTranslator::new(vec![]));
    let mut backends: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    backends.insert("deepseek".into(), cloud.clone());
    backends.insert("ollama".into(), local.clone());
    let q = req();
    let toks = crate::budget::estimate_tokens(&q.system)
        + crate::budget::estimate_tokens(&q.text)
        + crate::budget::estimate_tokens("ok");
    // 每 token 1 微元 * (1e12/1e6)... 令 in/out 单价同为 per_tok*1e6 微元/Mtok
    let per_tok = 1_000_000 / toks;
    let mut pricing = Pricing::default();
    pricing.models.insert(
        "deepseek-chat".into(),
        Price {
            in_micro_per_mtok: per_tok * 1_000_000,
            out_micro_per_mtok: per_tok * 1_000_000,
        },
    );
    let call_cost = per_tok * toks;
    let guard = Arc::new(BudgetGuard::new(
        BudgetConfig {
            daily_cap_micro: Some(call_cost * cap_tenths / 10),
            on_cap,
            ..BudgetConfig::default()
        },
        pricing,
        0,
        Arc::new(|| 1_000_000),
    ));
    let sink = Arc::new(VecSink::default());
    let r = LlmRouter::new(
        RouterConfig {
            tasks: routes,
            ..RouterConfig::default()
        },
        specs(),
        backends,
        Arc::new(ManualClock::new(1_000)),
        Arc::new(RecordingSleeper::default()),
        Arc::new(|| 0.5),
    )
    .unwrap()
    .with_budget(guard)
    .with_usage_sink(sink.clone());
    B {
        r,
        sink,
        cloud,
        local,
    }
}

struct SysMt {
    r: LlmRouter,
    sink: Arc<VecSink>,
    cloud: Arc<FakeTranslator>,
    sysmt: Arc<FakeTranslator>,
}

/// 与 [`bud`] 相同的计费口径（一次云端调用 = 1 元），链路固定为「云主 + system_mt 备用」。
fn bud_with_system_mt(on_cap: OnCap, cap_tenths: i64, cloud: FakeTranslator) -> SysMt {
    let cloud = Arc::new(cloud);
    let sysmt = Arc::new(FakeTranslator::new(vec![]));
    let mut backends: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    backends.insert("deepseek".into(), cloud.clone());
    backends.insert("sysmt".into(), sysmt.clone());
    let mut specs = specs();
    specs.push(BackendSpec {
        name: "sysmt".into(),
        kind: "system_mt".into(),
        base_url: String::new(),
        model: String::new(),
    });
    let q = req();
    let toks = crate::budget::estimate_tokens(&q.system)
        + crate::budget::estimate_tokens(&q.text)
        + crate::budget::estimate_tokens("ok");
    let per_tok = 1_000_000 / toks;
    let mut pricing = Pricing::default();
    pricing.models.insert(
        "deepseek-chat".into(),
        Price {
            in_micro_per_mtok: per_tok * 1_000_000,
            out_micro_per_mtok: per_tok * 1_000_000,
        },
    );
    let call_cost = per_tok * toks;
    let guard = Arc::new(BudgetGuard::new(
        BudgetConfig {
            daily_cap_micro: Some(call_cost * cap_tenths / 10),
            on_cap,
            ..BudgetConfig::default()
        },
        pricing,
        0,
        Arc::new(|| 1_000_000),
    ));
    let sink = Arc::new(VecSink::default());
    let r = LlmRouter::new(
        RouterConfig {
            tasks: vec![(
                Task::Translate,
                TaskRoute {
                    mode: Mode::PrimaryFallback,
                    primary: "deepseek".into(),
                    fallback: Some("sysmt".into()),
                },
            )],
            ..RouterConfig::default()
        },
        specs,
        backends,
        Arc::new(ManualClock::new(1_000)),
        Arc::new(RecordingSleeper::default()),
        Arc::new(|| 0.5),
    )
    .unwrap()
    .with_budget(guard)
    .with_usage_sink(sink.clone());
    SysMt {
        r,
        sink,
        cloud,
        sysmt,
    }
}

fn cloud_route(t: Task) -> (Task, TaskRoute) {
    (
        t,
        TaskRoute {
            mode: Mode::Cloud,
            primary: "deepseek".into(),
            fallback: None,
        },
    )
}

fn pf_route(t: Task) -> (Task, TaskRoute) {
    (
        t,
        TaskRoute {
            mode: Mode::PrimaryFallback,
            primary: "deepseek".into(),
            fallback: Some("ollama".into()),
        },
    )
}

#[test]
fn usage_sink_without_budget_uses_injected_clock_for_ts() {
    let cloud = Arc::new(FakeTranslator::new(vec![]));
    let mut backends: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    backends.insert("deepseek".into(), cloud.clone());
    backends.insert("ollama".into(), Arc::new(FakeTranslator::new(vec![])));
    let sink = Arc::new(VecSink::default());
    let r = LlmRouter::new(
        RouterConfig {
            tasks: vec![cloud_route(Task::Translate)],
            ..RouterConfig::default()
        },
        specs(),
        backends,
        Arc::new(ManualClock::new(1_234)),
        Arc::new(RecordingSleeper::default()),
        Arc::new(|| 0.5),
    )
    .unwrap()
    .with_usage_sink(sink.clone());
    block_on(r.route(Task::Translate, &req())).unwrap();
    assert_eq!(sink.0.lock().unwrap()[0].ts_ms, 1_234);
}

#[test]
fn budget_every_successful_call_writes_usage_without_text() {
    let b = bud(
        OnCap::Continue,
        1000,
        vec![cloud_route(Task::Translate)],
        FakeTranslator::new(vec![]),
    );
    block_on(b.r.route(Task::Translate, &req())).unwrap();
    block_on(b.r.route(Task::Translate, &req())).unwrap();
    let v = b.sink.0.lock().unwrap();
    assert_eq!(v.len(), 2);
    assert_eq!(
        (
            v[0].task,
            v[0].backend.as_str(),
            v[0].model.as_str(),
            v[0].local
        ),
        (Task::Translate, "deepseek", "deepseek-chat", false)
    );
    assert!(v[0].in_tokens > 0 && v[0].out_tokens == 1);
    let dbg = format!("{:?}", v[0]);
    assert!(!dbg.contains(crate::conn_test::TEST_TEXT));
}

#[test]
fn budget_failed_calls_are_not_recorded() {
    let b = bud(
        OnCap::Continue,
        1000,
        vec![cloud_route(Task::Translate)],
        down(TrKind::Auth),
    );
    assert!(block_on(b.r.route(Task::Translate, &req())).is_err());
    assert!(b.sink.0.lock().unwrap().is_empty());
}

#[test]
fn budget_warn_then_exceeded_events_from_router() {
    let b = bud(
        OnCap::Continue,
        25,
        vec![cloud_route(Task::Translate)],
        FakeTranslator::new(vec![]),
    );
    block_on(b.r.route(Task::Translate, &req())).unwrap(); // 40%
    assert!(b.r.drain_events().is_empty());
    block_on(b.r.route(Task::Translate, &req())).unwrap(); // 80% -> warn
    assert_eq!(
        b.r.drain_events(),
        vec![RouterEvent::BudgetWarn {
            scope: BScope::Daily
        }]
    );
    block_on(b.r.route(Task::Translate, &req())).unwrap(); // 120% -> exceeded
    assert_eq!(
        b.r.drain_events(),
        vec![RouterEvent::BudgetExceeded {
            scope: BScope::Daily
        }]
    );
    block_on(b.r.route(Task::Translate, &req())).unwrap();
    assert!(b.r.drain_events().is_empty(), "每周期只提示一次");
}

#[test]
fn budget_cap_pauses_minutes_and_background_but_not_translate_when_continue() {
    let b = bud(
        OnCap::Continue,
        10,
        vec![
            cloud_route(Task::Translate),
            cloud_route(Task::Minutes),
            cloud_route(Task::Background),
        ],
        FakeTranslator::new(vec![]),
    );
    block_on(b.r.route(Task::Translate, &req())).unwrap(); // 到 100%
    let calls = b.cloud.calls();
    for t in [Task::Minutes, Task::Background] {
        let e = block_on(b.r.route(t, &req())).unwrap_err();
        assert_eq!(e.kind, TrKind::Quota);
        assert_eq!(
            e.detail.as_deref(),
            Some(format!("reason={QUOTA_BUDGET}").as_str())
        );
    }
    assert_eq!(b.cloud.calls(), calls, "被拦截时不得调用云后端");
    block_on(b.r.route(Task::Translate, &req())).unwrap();
    assert_eq!(b.cloud.calls(), calls + 1);
}

#[test]
fn budget_on_cap_source_only_and_stop_block_cloud_translate() {
    for oc in [OnCap::SourceOnly, OnCap::Stop] {
        let b = bud(
            oc,
            10,
            vec![cloud_route(Task::Translate)],
            FakeTranslator::new(vec![]),
        );
        block_on(b.r.route(Task::Translate, &req())).unwrap();
        let e = block_on(b.r.route(Task::Translate, &req())).unwrap_err();
        assert_eq!(e.kind, TrKind::Quota);
        assert_eq!(b.cloud.calls(), 1);
        assert_eq!(b.sink.0.lock().unwrap().len(), 1);
    }
}

#[test]
fn budget_cap_diverts_to_local_fallback_without_switching_state() {
    let b = bud(
        OnCap::Stop,
        10,
        vec![pf_route(Task::Translate), pf_route(Task::Minutes)],
        FakeTranslator::new(vec![]),
    );
    block_on(b.r.route(Task::Translate, &req())).unwrap();
    // 到上限：翻译与纪要都改走本地（免费），不报错
    let r1 = block_on(b.r.route(Task::Translate, &req())).unwrap();
    let r2 = block_on(b.r.route(Task::Minutes, &req())).unwrap();
    assert_eq!(
        (r1.backend.as_str(), r2.backend.as_str()),
        ("ollama", "ollama")
    );
    assert_eq!((b.cloud.calls(), b.local.calls()), (1, 2));
    assert_eq!(
        b.r.active_backend(Task::Translate).as_deref(),
        Some("deepseek")
    );
    assert!(b
        .r
        .drain_events()
        .iter()
        .all(|e| !matches!(e, RouterEvent::BackendSwitched { .. })));
    // 本地调用也写 usage，但费用为 0，不再推高用量
    let v = b.sink.0.lock().unwrap();
    assert!(v[1].local && v[2].local);
}

#[test]
fn budget_stage3_prefers_local_even_when_continue() {
    let b = bud(
        OnCap::Continue,
        9,
        vec![pf_route(Task::Translate)],
        FakeTranslator::new(vec![]),
    );
    block_on(b.r.route(Task::Translate, &req())).unwrap(); // 111% => 阶梯 2
    assert_eq!(
        block_on(b.r.route(Task::Translate, &req()))
            .unwrap()
            .backend,
        "deepseek"
    ); // 250% => 阶梯 3 之后
    let r = block_on(b.r.route(Task::Translate, &req())).unwrap();
    assert_eq!(r.backend, "ollama");
}

#[test]
fn budget_local_primary_unaffected_by_cap() {
    let b = bud(
        OnCap::Stop,
        1,
        vec![(
            Task::Translate,
            TaskRoute {
                mode: Mode::Local,
                primary: "ollama".into(),
                fallback: None,
            },
        )],
        FakeTranslator::new(vec![]),
    );
    for _ in 0..3 {
        block_on(b.r.route(Task::Translate, &req())).unwrap();
    }
    assert_eq!((b.cloud.calls(), b.local.calls()), (0, 3));
}

#[test]
fn budget_shrink_context_and_snapshot_readable_by_caller() {
    let b = bud(
        OnCap::Continue,
        9,
        vec![cloud_route(Task::Translate)],
        FakeTranslator::new(vec![]),
    );
    assert!(!b.r.shrink_context());
    assert_eq!(b.r.budget_snapshot().unwrap().stage, 0);
    block_on(b.r.route(Task::Translate, &req())).unwrap(); // 111% => 阶梯 2
    assert!(b.r.shrink_context());
    assert!(b.r.budget_snapshot().unwrap().stage >= 2);
    // BudgetExceeded 事件由 drain_events 输出（供上层转状态机 Event::BudgetExceeded）。
    assert!(b
        .r
        .drain_events()
        .iter()
        .any(|e| matches!(e, RouterEvent::BudgetExceeded { .. })));
    // 未接预算：恒 false / None。
    let h = harness(Mode::Cloud, "deepseek", None, false);
    assert!(!h.r.shrink_context());
    assert!(h.r.budget_snapshot().is_none());
}

#[test]
fn budget_cap_without_local_falls_back_to_system_mt() {
    // N-1171：到上限且链里没有本地后端、但有 system_mt 备用 → 改走系统翻译（免费、不写 usage），
    // 不再直接报 E_TR_BUDGET；也不改主备 active 状态（与本地备用同一口径）。
    let b = bud_with_system_mt(OnCap::Stop, 10, FakeTranslator::new(vec![]));
    block_on(b.r.route(Task::Translate, &req())).unwrap(); // 到 100%
    let r = block_on(b.r.route(Task::Translate, &req())).unwrap();
    assert_eq!(
        (r.backend.as_str(), r.model.as_str()),
        ("system_mt", "system_mt")
    );
    assert_eq!((b.cloud.calls(), b.sysmt.calls()), (1, 1));
    assert_eq!(
        b.sink.0.lock().unwrap().len(),
        1,
        "系统翻译免费，不写 usage"
    );
    assert_eq!(
        b.r.active_backend(Task::Translate).as_deref(),
        Some("deepseek"),
        "预算改道不切换主备状态"
    );
}

#[test]
fn prefer_local_but_not_blocked_keeps_cloud_even_with_system_mt_in_chain() {
    // prefer_local（阶梯 ≥3）但任务未被 blocks 拦截（on_cap=continue 的翻译）→ 现状不变：
    // 仍走云端；不得因为链里有 system_mt 就擅自改走系统翻译。
    let b = bud_with_system_mt(OnCap::Continue, 9, FakeTranslator::new(vec![]));
    block_on(b.r.route(Task::Translate, &req())).unwrap(); // 111% → 阶梯 2
    block_on(b.r.route(Task::Translate, &req())).unwrap(); // 222% → 阶梯 3（prefer_local）
    assert!(b.r.budget_snapshot().unwrap().stage >= 3);
    let r = block_on(b.r.route(Task::Translate, &req())).unwrap();
    assert_eq!(r.backend, "deepseek");
    assert_eq!(b.sysmt.calls(), 0, "未 blocked 不改走系统翻译");
}
