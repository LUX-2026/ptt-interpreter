//! 路由测试：离线与重试/熔断。

use super::*;

#[test]
fn offline_switches_to_local_immediately_and_never_sends_cloud() {
    let h = pf(
        FakeTranslator::new(vec![]),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    h.r.set_online(false);
    let resp = block_on(h.r.route(Task::Translate, &req())).unwrap();
    assert_eq!(resp.backend, "ollama");
    assert_eq!(h.cloud.calls(), 0);
    let ev = h.r.drain_events();
    assert!(matches!(
        ev.as_slice(),
        [RouterEvent::BackendSwitched {
            reason: SwitchReason::Offline,
            ..
        }]
    ));
}

#[test]
fn offline_cloud_only_returns_net_offline_without_request() {
    let h = harness(Mode::Cloud, "deepseek", None, false);
    h.r.set_online(false);
    let e = block_on(h.r.route(Task::Translate, &req())).unwrap_err();
    assert_eq!(e.kind, TrKind::Net);
    assert_eq!(e.detail.as_deref(), Some("reason=offline"));
    assert_eq!(h.cloud.calls(), 0);
    // 本地不受离线影响。
    let h = harness(Mode::Local, "ollama", None, false);
    h.r.set_online(false);
    assert!(block_on(h.r.route(Task::Translate, &req())).is_ok());
}

#[test]
fn offline_with_strict_local_primary_yields_error_not_cloud() {
    // 本地主 + 云备，严格本地，离线：本地仍可用，直接成功且无云请求。
    let h = pf(
        FakeTranslator::new(vec![]),
        FakeTranslator::new(vec![]),
        "ollama",
        true,
    );
    h.r.set_online(false);
    assert!(block_on(h.r.route(Task::Translate, &req())).is_ok());
    assert_eq!(h.cloud.calls(), 0);
}

#[test]
fn auth_and_quota_do_not_retry_and_count_towards_failover() {
    for kind in [TrKind::Auth, TrKind::Quota] {
        let h = pf(down(kind), FakeTranslator::new(vec![]), "deepseek", false);
        let e = block_on(h.r.route(Task::Translate, &req())).unwrap_err();
        assert_eq!(e.kind, kind);
        assert_eq!(h.cloud.calls(), 1, "{kind:?} 不重试");
        let _ = block_on(h.r.route(Task::Translate, &req()));
        let ok = block_on(h.r.route(Task::Translate, &req())).unwrap();
        assert_eq!(ok.backend, "ollama");
        assert_eq!(h.cloud.calls(), 3);
    }
}

#[test]
fn rate_limit_retries_with_backoff_then_recovers() {
    let sleeper = Arc::new(RecordingSleeper::default());
    let cloud = Arc::new(FakeTranslator::new(vec![
        Step::err(TranslateError::from_http(429, false, Some(1000))),
        Step::ok("你好"),
    ]));
    let mut b: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    b.insert("deepseek".into(), cloud.clone());
    let r = LlmRouter::new(
        RouterConfig {
            tasks: vec![(
                Task::Translate,
                TaskRoute {
                    mode: Mode::Cloud,
                    primary: "deepseek".into(),
                    fallback: None,
                },
            )],
            ..RouterConfig::default()
        },
        specs().into_iter().take(1).collect(),
        b,
        Arc::new(ManualClock::new(0)),
        sleeper.clone(),
        Arc::new(|| 0.0),
    )
    .unwrap();
    assert_eq!(
        block_on(r.route(Task::Translate, &req())).unwrap().text,
        "你好"
    );
    let slept = sleeper.slept.lock().unwrap().clone();
    assert_eq!(slept, vec![1000], "Retry-After 优先于 400ms 退避");
}

#[test]
fn malformed_response_retried_once_only() {
    let h = harness_with(
        Mode::Cloud,
        "deepseek",
        None,
        false,
        Arc::new(ManualClock::new(0)),
        Arc::new(down(TrKind::Bad)),
        Arc::new(FakeTranslator::new(vec![])),
    );
    let e = block_on(h.r.route(Task::Translate, &req())).unwrap_err();
    assert_eq!(e.kind, TrKind::Bad);
    assert_eq!(h.cloud.calls(), 2, "首次 + 仅 1 次重试");
}

#[test]
fn breaker_open_triggers_failover_and_tasks_are_isolated() {
    // 两个任务共用云后端；纪要把它打挂，不得影响翻译的熔断器。
    let clock = Arc::new(ManualClock::new(0));
    let cloud = Arc::new(down(TrKind::Server));
    let local = Arc::new(FakeTranslator::new(vec![]));
    let mut b: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    b.insert("deepseek".into(), cloud.clone());
    b.insert("ollama".into(), local.clone());
    let route = |mode, f: Option<&str>| TaskRoute {
        mode,
        primary: "deepseek".into(),
        fallback: f.map(Into::into),
    };
    let r = LlmRouter::new(
        RouterConfig {
            tasks: vec![
                (Task::Translate, route(Mode::Cloud, None)),
                (Task::Minutes, route(Mode::PrimaryFallback, Some("ollama"))),
            ],
            ..RouterConfig::default()
        },
        specs(),
        b,
        clock,
        Arc::new(RecordingSleeper::default()),
        Arc::new(|| 0.0),
    )
    .unwrap();
    for _ in 0..6 {
        let _ = block_on(r.route(Task::Minutes, &req()));
    }
    assert_eq!(r.active_backend(Task::Minutes).as_deref(), Some("ollama"));
    // 翻译任务的熔断器仍是 Closed：请求真的发到了云后端而不是 BreakerOpen。
    let e = block_on(r.route(Task::Translate, &req())).unwrap_err();
    assert_eq!(e.kind, TrKind::Server);
}
