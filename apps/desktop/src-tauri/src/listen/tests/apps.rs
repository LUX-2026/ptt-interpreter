//! 按应用采集系统音频（票 A6）：真实 actor + 状态机 + mock 平台采集。
//!
//! 覆盖：选择写进系统腿的采集参数（含 exclude_self）；空列表恢复全部；运行中改选择在句边界重建；
//! 同一集合换顺序不重建；房间单路不受影响；配置解析去空白/去重。

use std::time::Duration;

use crate::listen::fakes::{ok_steps, wait_until, OnceAsrFactory, Rig, RigOpts};

fn apps_patch(apps: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"link": {"listen": {"apps": apps}}})
}

fn app_rig(apps: serde_json::Value) -> Rig {
    Rig::new(RigOpts {
        config_patch: Some(apps_patch(apps)),
        ..RigOpts::new(Box::new(OnceAsrFactory::scripted(vec![])), ok_steps(1))
    })
}

#[tokio::test]
async fn selected_apps_reach_the_system_capture_with_self_excluded() {
    let rig = app_rig(serde_json::json!(["us.zoom.xos"]));
    rig.start_session().await;
    let opts = rig
        .caps
        .capture
        .last_opts()
        .expect("system capture started");
    assert_eq!(opts.apps, vec!["us.zoom.xos".to_string()]);
    assert!(opts.exclude_self, "本应用自身始终排除");
    assert_eq!(rig.caps.capture.start_count(), 1);
}

#[tokio::test]
async fn empty_list_restores_all_apps_at_sentence_boundary() {
    let rig = app_rig(serde_json::json!(["us.zoom.xos"]));
    rig.start_session().await;
    assert_eq!(
        rig.caps.capture.last_opts().expect("started").apps,
        vec!["us.zoom.xos".to_string()]
    );
    // 运行中清空：没有语音时立即在句边界生效（停旧源 → 按新配置重建）。
    rig.reconfigure(&apps_patch(serde_json::json!([])));
    assert!(
        wait_until(5, || rig
            .caps
            .capture
            .last_opts()
            .is_some_and(|o| o.apps.is_empty()))
        .await,
        "清空后应以空列表（全部应用）重建；实际 {:?}",
        rig.caps.capture.last_opts()
    );
    assert_eq!(rig.caps.capture.start_count(), 2);
    assert!(rig.caps.capture.last_opts().expect("started").exclude_self);
}

#[tokio::test]
async fn reordering_the_same_set_does_not_rebuild() {
    let rig = app_rig(serde_json::json!(["us.zoom.xos", "com.google.Chrome"]));
    rig.start_session().await;
    assert_eq!(rig.caps.capture.start_count(), 1);
    rig.reconfigure(&apps_patch(serde_json::json!([
        "com.google.Chrome",
        "us.zoom.xos"
    ])));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        rig.caps.capture.start_count(),
        1,
        "同一集合只换顺序不应重建采集"
    );
}

#[tokio::test]
async fn room_only_source_never_opens_the_system_capture_for_apps() {
    let rig = Rig::new(RigOpts {
        config_patch: Some(serde_json::json!({
            "link": {"listen": {"source": "room", "room_mic": "uid-room", "apps": ["us.zoom.xos"]}}
        })),
        ..RigOpts::new(Box::new(OnceAsrFactory::scripted(vec![])), ok_steps(1))
    });
    rig.start_session_room().await;
    assert!(rig.caps.room_mic.is_active());
    assert_eq!(
        rig.caps.capture.start_count(),
        0,
        "单路房间麦不应为按应用过滤打开系统 tap"
    );
}

#[tokio::test]
async fn config_list_is_trimmed_and_deduped() {
    let rig = app_rig(serde_json::json!([
        " us.zoom.xos ",
        "",
        "us.zoom.xos",
        "com.google.Chrome"
    ]));
    rig.start_session().await;
    let opts = rig
        .caps
        .capture
        .last_opts()
        .expect("system capture started");
    // 调用前统一排序，所以断言与配置顺序无关。
    assert_eq!(
        opts.apps,
        vec!["com.google.Chrome".to_string(), "us.zoom.xos".to_string()]
    );
}
