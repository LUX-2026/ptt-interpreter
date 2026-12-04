//! 组合根装配测试·按应用采集系统音频（v1 卡 06 / A6）：真实 `compose()` + mock 平台。
//!
//! 覆盖四环：设置写 `link.listen.apps` → 旁听 actor 在句边界重建系统采集 → `CaptureOpts { exclude_self, apps }`
//! 真的到达平台 → 清空恢复全部应用；单路房间麦不因按应用过滤打开系统 tap。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::time::Duration;

use ptt_app::listen::fakes::wait_until;
use serde_json::json;

fn listen_patch(
    source: &str,
    room_mic: Option<&str>,
    apps: serde_json::Value,
) -> serde_json::Value {
    let mut listen = json!({ "source": source, "apps": apps });
    if let Some(uid) = room_mic {
        listen["room_mic"] = json!(uid);
    }
    json!({
        "speak": {"mode": "hold", "passthrough": "off"},
        "listen": {"enabled": true},
        "link": {"listen": listen},
    })
}

async fn rig_with(patch: serde_json::Value) -> Rig {
    common::rig(Opts {
        grant_mic: true,
        patch,
        ..Opts::default()
    })
    .await
}

fn boot(r: &Rig) {
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
}

#[tokio::test]
async fn e2e_wiring_per_app_selection_reaches_capture_and_clear_restores_all() {
    let r = rig_with(listen_patch("system", None, json!(["us.zoom.xos"]))).await;
    boot(&r);
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "旁听应按配置启动系统采集"
    );
    let opts = r.mock.capture.last_opts().expect("capture started");
    assert_eq!(
        opts.apps,
        vec!["us.zoom.xos".to_string()],
        "所选应用必须到达平台采集参数"
    );
    assert!(opts.exclude_self, "本应用自身始终排除");
    assert_eq!(r.mock.capture.start_count(), 1);

    // 运行中清空：真实配置 → pipeline.configure → 句边界（无语音时立即）重建为空列表（全部应用）。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"listen": {"apps": []}}}))
        .unwrap();
    r.root.state.services().pipeline.configure(&r.root.config());
    assert!(
        wait_until(5, || r
            .mock
            .capture
            .last_opts()
            .is_some_and(|o| o.apps.is_empty()))
        .await,
        "清空选择后应以空列表（全部应用）重建；实际 {:?}",
        r.mock.capture.last_opts()
    );
    assert_eq!(r.mock.capture.start_count(), 2);
    assert!(r.mock.capture.last_opts().expect("restarted").exclude_self);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_per_app_selection_is_ignored_on_room_source() {
    let r = rig_with(listen_patch(
        "room",
        Some("uid-room"),
        json!(["us.zoom.xos"]),
    ))
    .await;
    boot(&r);
    assert!(
        wait_until(5, || r.mock.room_mic.is_active()).await,
        "单路房间麦应启动"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        r.mock.capture.start_count(),
        0,
        "按应用过滤属于系统声音腿：房间单路不应打开系统 tap"
    );
    r.shutdown();
}
