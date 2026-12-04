//! 路由测试：网络路径与 test_backend。

use super::*;

#[test]
fn network_path_feed_offline_online_and_kind_change() {
    use ptt_platform::{NetworkKind, NetworkPath};
    let p = |online, kind| NetworkPath { online, kind };
    let h = harness(Mode::PrimaryFallback, "deepseek", Some("ollama"), false);
    // 离线：云后端不发请求，立即改走本地备用。
    h.r.on_network_path(&p(false, NetworkKind::Wifi));
    let r = block_on(h.r.route(Task::Translate, &req())).unwrap();
    assert_eq!(r.backend, "ollama");
    assert_eq!(h.cloud.calls(), 0);
    // 重复的同状态事件不增加 generation；上线后恢复在线。
    h.r.on_network_path(&p(false, NetworkKind::Wifi));
    h.r.on_network_path(&p(true, NetworkKind::Wifi));
    assert!(lk(&h.r.net).online);
    let g = lk(&h.r.net).generation;
    h.r.on_network_path(&p(true, NetworkKind::Wifi));
    assert_eq!(lk(&h.r.net).generation, g, "无变化不计");
    h.r.on_network_path(&p(true, NetworkKind::Ethernet));
    assert_eq!(lk(&h.r.net).generation, g + 1, "Wi-Fi→有线 视为路径变化");
    // 首个事件没有“上一个类型”：不误判为切换。
    let h2 = harness(Mode::Cloud, "deepseek", None, false);
    h2.r.on_network_path(&p(true, NetworkKind::Ethernet));
    assert_eq!(lk(&h2.r.net).generation, 0);
}

#[derive(Default)]
struct Rec(Mutex<Vec<UsageRecord>>);
impl UsageSink for Rec {
    fn record(&self, rec: &UsageRecord) {
        lk(&self.0).push(rec.clone());
    }
}

#[test]
fn test_backend_hits_named_backend_once_and_accounts_usage_on_success_only() {
    let rec = Arc::new(Rec::default());
    let mut h = harness_with(
        Mode::Cloud,
        "deepseek",
        None,
        false,
        Arc::new(ManualClock::new(1_000)),
        Arc::new(down(TrKind::Server)),
        Arc::new(FakeTranslator::new(vec![])),
    );
    h.r = h.r.with_usage_sink(rec.clone());
    // 不在路由里的后端也能测；单次，不重试，不碰路由后端。
    let resp = block_on(h.r.test_backend("ollama", &req())).unwrap();
    assert_eq!(resp.backend, "ollama");
    assert_eq!((h.cloud.calls(), h.local.calls()), (0, 1));
    let got = lk(&rec.0).clone();
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got[0].task, got[0].backend.as_str(), got[0].local),
        (Task::Translate, "ollama", true)
    );
    // 失败不记 usage，且不重试（只调用一次）。
    let e = block_on(h.r.test_backend("deepseek", &req())).unwrap_err();
    assert_eq!(e.kind, TrKind::Server);
    assert_eq!(h.cloud.calls(), 1);
    assert_eq!(lk(&rec.0).len(), 1);
}

#[test]
fn test_backend_failures_do_not_touch_breaker_or_route_state() {
    let h = pf(
        down(TrKind::Auth),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    for _ in 0..10 {
        let e = block_on(h.r.test_backend("deepseek", &req())).unwrap_err();
        assert_eq!(e.kind, TrKind::Auth, "没有熔断拦截");
    }
    assert_eq!(h.cloud.calls(), 10);
    // 路由状态未被“测试连接”的失败推向备用。
    assert_eq!(
        h.r.active_backend(Task::Translate).as_deref(),
        Some("deepseek")
    );
    assert!(h.r.drain_events().is_empty());
}

#[test]
fn test_backend_unknown_is_unconfigured_and_cloud_offline_sends_nothing() {
    let h = harness(Mode::Cloud, "deepseek", None, false);
    let e = block_on(h.r.test_backend("ghost", &req())).unwrap_err();
    assert_eq!(e.kind, TrKind::Unconfigured);
    h.r.set_online(false);
    let e = block_on(h.r.test_backend("deepseek", &req())).unwrap_err();
    assert_eq!(e.kind, TrKind::Net);
    assert_eq!(h.cloud.calls(), 0);
    // 本地后端不受离线影响。
    assert!(block_on(h.r.test_backend("ollama", &req())).is_ok());
}
