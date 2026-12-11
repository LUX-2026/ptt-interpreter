//! 路由测试：故障转移/回切/严格本地。

use super::*;

#[test]
fn failover_after_three_failures_then_failback_after_n_probes() {
    // 主=云持续 429；每次请求内部重试 2 次耗尽后算 1 次失败。
    let h = pf(
        down(TrKind::RateLimited),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    assert!(block_on(h.r.route(Task::Translate, &req())).is_err());
    assert!(block_on(h.r.route(Task::Translate, &req())).is_err());
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("deepseek")
    );
    // 第 3 次失败：同一请求立即改走备用并成功。
    let resp = block_on(h.r.route(Task::Translate, &req())).unwrap();
    assert_eq!(resp.backend, "ollama");
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("ollama")
    );
    let ev = h.r.drain_events();
    assert_eq!(
        ev,
        vec![RouterEvent::BackendSwitched {
            task: Task::Translate,
            from: "deepseek".into(),
            to: "ollama".into(),
            reason: SwitchReason::Failures
        }]
    );
    // 之后请求直接走备用，不再碰主。
    let before = h.cloud.calls();
    block_on(h.r.route(Task::Translate, &req())).unwrap();
    assert_eq!(h.cloud.calls(), before);
}

#[test]
fn route_snapshot_reads_actual_backend_and_last_switch() {
    let h = pf(
        down(TrKind::RateLimited),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    let before = h.r.route_snapshot(Task::Translate).unwrap();
    assert_eq!(before.active, "deepseek");
    assert!(!before.on_fallback);
    assert!(before.last_switch.is_none());

    for _ in 0..3 {
        let _ = block_on(h.r.route(Task::Translate, &req()));
    }
    let down = h.r.route_snapshot(Task::Translate).unwrap();
    assert_eq!(down.active, "ollama");
    assert!(down.on_fallback);
    let last = down.last_switch.unwrap();
    assert_eq!(last.from, "deepseek");
    assert_eq!(last.to, "ollama");
    assert_eq!(last.reason, SwitchReason::Failures);
    assert_eq!(SwitchReason::Failures.as_str(), "failures");

    assert_eq!(h.r.switch_to_primary(), 1);
    let back = h.r.route_snapshot(Task::Translate).unwrap();
    assert_eq!(back.active, "deepseek");
    assert!(!back.on_fallback);
    assert_eq!(back.last_switch.unwrap().reason, SwitchReason::Recovered);
}

#[test]
fn switch_to_primary_forces_back_even_inside_dwell_and_resets_breakers() {
    let h = pf(
        down(TrKind::RateLimited),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    for _ in 0..3 {
        let _ = block_on(h.r.route(Task::Translate, &req()));
    }
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("ollama")
    );
    let _ = h.r.drain_events();
    // 刚切过去（驻留时间内）也能强制切回，并发出 Recovered 事件。
    assert_eq!(h.r.switch_to_primary(), 1);
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("deepseek")
    );
    assert_eq!(
        h.r.drain_events(),
        vec![RouterEvent::BackendSwitched {
            task: Task::Translate,
            from: "ollama".into(),
            to: "deepseek".into(),
            reason: SwitchReason::Recovered
        }]
    );
    // 已在主后端：再点一次不做事。
    assert_eq!(h.r.switch_to_primary(), 0);
}

#[test]
fn failback_needs_dwell_and_n_consecutive_successes() {
    // 主：前 3 次请求（每次 3 次调用含重试）失败，之后恢复。
    let script: Vec<Step> = (0..9)
        .map(|_| Step::err(TranslateError::new(TrKind::Server)))
        .collect();
    let h = pf(
        FakeTranslator::new(script),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    for _ in 0..3 {
        let _ = block_on(h.r.route(Task::Translate, &req()));
    }
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("ollama")
    );
    h.r.drain_events();
    // 驻留未满：探测成功也不回切。
    for _ in 0..4 {
        h.clock.advance(10_000);
        assert_eq!(block_on(h.r.probe_primary(Task::Translate)), Some(true));
    }
    // 此时已 >=40s；累计 4 次成功但驻留 <60s 不回切。
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("ollama")
    );
    h.clock.advance(20_000);
    assert_eq!(block_on(h.r.probe_primary(Task::Translate)), Some(true));
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("deepseek")
    );
    let ev = h.r.drain_events();
    assert!(matches!(
        ev.as_slice(),
        [RouterEvent::BackendSwitched {
            reason: SwitchReason::Recovered,
            ..
        }]
    ));
}

#[test]
fn probe_failure_resets_success_streak() {
    let mut script: Vec<Step> = (0..9)
        .map(|_| Step::err(TranslateError::new(TrKind::Server)))
        .collect();
    // 探测序列：成功、成功、失败、成功、成功、成功
    script.extend([
        Step::ok("a"),
        Step::ok("a"),
        Step::err(TranslateError::new(TrKind::Server)),
    ]);
    script.extend([Step::ok("a"), Step::ok("a"), Step::ok("a")]);
    let h = pf(
        FakeTranslator::new(script),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    for _ in 0..3 {
        let _ = block_on(h.r.route(Task::Translate, &req()));
    }
    h.clock.advance(60_000);
    let mut res = Vec::new();
    for _ in 0..6 {
        h.clock.advance(10_000);
        res.push(block_on(h.r.probe_primary(Task::Translate)).unwrap());
        if h.r.active_backend(Task::Translate).as_deref() == Some("deepseek") {
            break;
        }
    }
    // 第 3 次失败清零，之后需再连续 3 次成功才回切：总共 6 次探测。
    assert_eq!(res, vec![true, true, false, true, true, true]);
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("deepseek")
    );
}

#[test]
fn probe_respects_interval_and_only_when_on_fallback() {
    let h = pf(
        down(TrKind::Server),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    assert_eq!(
        block_on(h.r.probe_primary(Task::Translate)),
        None,
        "主用中不探测"
    );
    for _ in 0..3 {
        let _ = block_on(h.r.route(Task::Translate, &req()));
    }
    h.clock.advance(10_000);
    assert!(block_on(h.r.probe_primary(Task::Translate)).is_some());
    assert_eq!(
        block_on(h.r.probe_primary(Task::Translate)),
        None,
        "未到间隔"
    );
}

#[test]
fn strict_local_blocks_cloud_fallback() {
    let h = pf(
        FakeTranslator::new(vec![]),
        down(TrKind::LocalDown),
        "ollama",
        true,
    );
    for _ in 0..5 {
        let e = block_on(h.r.route(Task::Translate, &req())).unwrap_err();
        assert_eq!(e.kind, TrKind::LocalDown);
    }
    assert_eq!(h.cloud.calls(), 0, "严格本地：不得有任何云请求");
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("ollama")
    );
    // 没有后端切换事件；本地连续失败 5 次只会让熔断打开（N-027：BreakerChanged）。
    assert_eq!(
        h.r.drain_events(),
        vec![RouterEvent::BreakerChanged { open: true }]
    );
    // 对照：关闭严格开关则 3 次后切到云。
    let h = pf(
        FakeTranslator::new(vec![]),
        down(TrKind::LocalDown),
        "ollama",
        false,
    );
    let mut last = None;
    for _ in 0..3 {
        last = Some(block_on(h.r.route(Task::Translate, &req())));
    }
    assert_eq!(last.unwrap().unwrap().backend, "deepseek");
}

#[test]
fn probe_recovers_after_breaker_cooldown_without_self_lock() {
    let mut script: Vec<Step> = (0..9)
        .map(|_| Step::err(TranslateError::new(TrKind::Server)))
        .collect();
    script.extend((0..4).map(|_| Step::ok("a")));
    let h = pf(
        FakeTranslator::new(script),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    for _ in 0..3 {
        let _ = block_on(h.r.route(Task::Translate, &req()));
    }
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("ollama")
    );
    {
        let mut b = lk(&h.r.breakers);
        let br = h.r.breaker_of(&mut b, Task::Translate, "deepseek");
        for _ in 0..10 {
            br.record_failure();
        }
        assert_eq!(br.state(), crate::breaker::BreakerState::Open);
    }
    // 冷却到期（半开）后，第一次探测必须真正发出并成功，而不是被自己占的名额拒绝。
    h.clock.advance(60_000);
    assert_eq!(block_on(h.r.probe_primary(Task::Translate)), Some(true));
    {
        let mut b = lk(&h.r.breakers);
        let br = h.r.breaker_of(&mut b, Task::Translate, "deepseek");
        assert_eq!(br.state(), crate::breaker::BreakerState::Closed);
    }
    for _ in 0..4 {
        h.clock.advance(10_000);
        let _ = block_on(h.r.probe_primary(Task::Translate));
    }
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("deepseek")
    );
}

#[test]
fn strict_local_allows_local_fallback_for_cloud_primary() {
    let h = pf(
        down(TrKind::Server),
        FakeTranslator::new(vec![]),
        "deepseek",
        true,
    );
    let mut last = None;
    for _ in 0..3 {
        last = Some(block_on(h.r.route(Task::Translate, &req())));
    }
    assert_eq!(last.unwrap().unwrap().backend, "ollama");
}

#[test]
fn breaker_changed_event_is_emitted_on_open_and_on_reset() {
    // N-027：熔断打开/复位各发一次 BreakerChanged（此前只有测试代码会发这个事件）。
    let h = harness_with(
        Mode::Cloud,
        "deepseek",
        None,
        false,
        Arc::new(ManualClock::new(1_000)),
        Arc::new(down(TrKind::Server)),
        Arc::new(FakeTranslator::new(vec![])),
    );
    for _ in 0..8 {
        let _ = block_on(h.r.route(Task::Translate, &req()));
    }
    let opened: Vec<_> =
        h.r.drain_events()
            .into_iter()
            .filter(|e| matches!(e, RouterEvent::BreakerChanged { .. }))
            .collect();
    assert_eq!(opened, vec![RouterEvent::BreakerChanged { open: true }]);
    h.r.reset_breakers();
    assert_eq!(
        h.r.drain_events(),
        vec![RouterEvent::BreakerChanged { open: false }]
    );
}

/// R-B5：熔断冷却结束进入半开后即使没有新请求，定时复核也要把“熔断中”撤下（发 `BreakerChanged{open:false}`）。
#[test]
fn poll_breaker_clears_the_open_flag_after_cooldown_without_new_requests() {
    let h = harness_with(
        Mode::Cloud,
        "deepseek",
        None,
        false,
        Arc::new(ManualClock::new(1_000)),
        Arc::new(down(TrKind::Server)),
        Arc::new(FakeTranslator::new(vec![])),
    );
    for _ in 0..8 {
        let _ = block_on(h.r.route(Task::Translate, &req()));
    }
    assert_eq!(
        h.r.drain_events()
            .into_iter()
            .filter(|e| matches!(e, RouterEvent::BreakerChanged { .. }))
            .collect::<Vec<_>>(),
        vec![RouterEvent::BreakerChanged { open: true }]
    );
    h.r.poll_breaker();
    assert!(
        h.r.drain_events().is_empty(),
        "冷却未到：标志不变、不重复发"
    );
    h.clock.advance(120_000); // 超过熔断冷却，之后没有任何新请求
    h.r.poll_breaker();
    assert_eq!(
        h.r.drain_events(),
        vec![RouterEvent::BreakerChanged { open: false }]
    );
}
