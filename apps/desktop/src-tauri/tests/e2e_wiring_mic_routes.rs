//! 组合根装配测试·应用麦克风路由事实（v1 卡 05）：真实 `compose()` 的 mock 平台读数经 app DTO 出口，
//! 三态逐字与「读不到 / 没有应用」两种空结果区分。真机进程可见性见 README.md「已知限制」。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use ptt_app::ipc_auto::build_mic_routing;
use ptt_platform::{AppMicRoute, AppMicState};

fn route(bundle: &str, name: &str, state: AppMicState) -> AppMicRoute {
    AppMicRoute {
        bundle_id: bundle.into(),
        app_name: name.into(),
        state,
    }
}

#[tokio::test]
async fn e2e_wiring_mic_routes_maps_composed_platform_facts_to_dto() {
    let r = rig(Opts::default()).await;
    r.mock.mic_routing.set(Some(vec![
        route("us.zoom.xos", "Zoom", AppMicState::Virtual),
        route(
            "com.microsoft.teams2",
            "Microsoft Teams",
            AppMicState::Other {
                device: "MacBook Pro 麦克风".into(),
            },
        ),
        route("com.electron.lark", "飞书", AppMicState::Idle),
        route("com.example.x", "X", AppMicState::Unknown),
    ]));
    let dto = build_mic_routing(r._svc.mic_routing.app_mic_routes());
    assert!(dto.readable);
    let got: Vec<(&str, &str, Option<&str>)> = dto
        .apps
        .iter()
        .map(|a| (a.name.as_str(), a.state.as_str(), a.device.as_deref()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("Zoom", "virtual", None),
            ("Microsoft Teams", "other", Some("MacBook Pro 麦克风")),
            ("飞书", "idle", None),
            ("X", "unknown", None),
        ]
    );
}

#[tokio::test]
async fn e2e_wiring_mic_routes_unreadable_is_not_empty() {
    let r = rig(Opts::default()).await;
    // 先确认默认 mock 是「读得到、没人用」。
    let empty = build_mic_routing(r._svc.mic_routing.app_mic_routes());
    assert!(empty.readable && empty.apps.is_empty());

    r.mock.mic_routing.set(None);
    let unreadable = build_mic_routing(r._svc.mic_routing.app_mic_routes());
    assert!(!unreadable.readable, "系统级读不到必须与「没有应用」区分");
    assert!(unreadable.apps.is_empty());
}
