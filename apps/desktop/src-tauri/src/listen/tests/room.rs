//! 同室收音（ADR-0023 / 票 A2）：房间麦作为旁听源、错误如实上报（不回落默认输入）、热切换在句边界生效。
//! 这里驱动真实 actor + 状态机 + mock 平台；真实 `compose()` 的装配断言在
//! `apps/desktop/src-tauri/tests/e2e_wiring_room_mic.rs`。

use super::*;
use crate::listen::actor::room_err;
use ptt_platform::{
    CaptureEvent, DeviceId, PermKind as PlatformPermKind, PermState, PlatformError,
};

fn room_patch(source: &str, uid: Option<&str>) -> serde_json::Value {
    let mut listen = serde_json::json!({"source": source});
    if let Some(u) = uid {
        listen["room_mic"] = serde_json::json!(u);
    }
    serde_json::json!({"link": {"listen": listen}})
}

fn room_rig(source: &str, uid: Option<&str>, texts: &[&'static str]) -> Rig {
    Rig::new(RigOpts {
        config_patch: Some(room_patch(source, uid)),
        ..RigOpts::new(Box::new(script(texts)), ok_steps(texts.len().max(1)))
    })
}

#[test]
fn room_start_errors_map_to_the_a1_codes_and_never_to_generic_errors() {
    use ptt_core::state::ListenSource;
    let perm = room_err(
        &PlatformError::PermissionDenied(PlatformPermKind::Microphone),
        ListenSource::Room,
    );
    assert_eq!(perm.code, ErrorCode::ListenRoomPerm);
    let missing = room_err(
        &PlatformError::DeviceNotFound("uid-x".into()),
        ListenSource::Room,
    );
    assert_eq!(missing.code, ErrorCode::ListenRoomLost);
    assert_eq!(missing.detail.as_deref(), Some("room"));
    // 打开失败（含被其他进程占用，errors.md 不单立错误码）→ LOST，detail 标明是 both 腿。
    let busy = room_err(&PlatformError::Os("busy".into()), ListenSource::Both);
    assert_eq!(busy.code, ErrorCode::ListenRoomLost);
    assert_eq!(busy.detail.as_deref(), Some("both"));
}

#[tokio::test]
async fn room_source_opens_configured_device_only_and_feeds_the_same_chain() {
    let rig = room_rig("room", Some("uid-room"), &["room sentence"]);
    rig.start_session_room().await;
    assert_eq!(
        rig.caps.room_mic.devices(),
        vec![Some(DeviceId("uid-room".into()))],
        "只按配置 UID 打开设备，绝不回落 None（系统默认输入）"
    );
    assert!(!rig.caps.capture.is_active(), "room 下不得开系统声音 tap");
    rig.play_room(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "房间麦帧必须走同一条 VAD/识别/翻译通路；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret("room sentence".into()),
        "同一份字幕输出"
    );
    rig.state.session_end();
    assert!(
        wait_until(5, || !rig.caps.room_mic.is_active()).await,
        "结束会话即关房间麦"
    );
}

#[tokio::test]
async fn both_source_opens_system_and_room_legs_and_room_leg_still_produces_subtitles() {
    // A3：`both` = 系统声音主腿 + 房间影子腿，两路进同一条识别/翻译链。
    let rig = room_rig("both", Some("uid-both"), &["room leg sentence"]);
    rig.state.session_start().expect("session_start");
    assert!(
        wait_until(5, || rig.caps.capture.is_active()).await,
        "both 必须起系统声音主腿"
    );
    assert!(
        wait_until(5, || rig.caps.room_mic.is_active()).await,
        "both 必须起房间影子腿"
    );
    assert_eq!(
        rig.caps.room_mic.devices(),
        vec![Some(DeviceId("uid-both".into()))]
    );
    rig.play_room(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "房间腿独有的一句话照常出字幕"
    );
    rig.state.session_end();
    assert!(
        wait_until(5, || !rig.caps.room_mic.is_active()
            && !rig.caps.capture.is_active())
        .await,
        "结束会话两条腿都关"
    );
}

#[tokio::test]
async fn room_without_device_reports_unset_and_never_opens_any_input() {
    let rig = room_rig("room", None, &["unused"]);
    rig.state.session_start().expect("session_start");
    assert!(
        wait_until(5, || banners(&rig)
            .iter()
            .any(|c| c == "E_LISTEN_ROOM_UNSET"))
        .await,
        "未选房间麦应报 E_LISTEN_ROOM_UNSET；实际 {:?}",
        banners(&rig)
    );
    assert_eq!(
        rig.caps.room_mic.start_count(),
        0,
        "绝不以系统默认输入打开设备（票 80：不回落）"
    );
    assert!(!rig.caps.room_mic.is_active());
    assert!(!rig.caps.capture.is_active(), "也不回落到系统声音 tap");
}

#[tokio::test]
async fn room_device_missing_reports_lost_without_falling_back() {
    let rig = room_rig("room", Some("uid-gone"), &["unused"]);
    rig.caps
        .room_mic
        .fail_next_start(PlatformError::DeviceNotFound("uid-gone".into()));
    rig.state.session_start().expect("session_start");
    assert!(
        wait_until(5, || banners(&rig)
            .iter()
            .any(|c| c == "E_LISTEN_ROOM_LOST"))
        .await,
        "UID 失效应报 E_LISTEN_ROOM_LOST；实际 {:?}",
        banners(&rig)
    );
    assert!(!rig.caps.room_mic.is_active());
    assert!(
        !rig.caps.capture.is_active(),
        "设备缺失不得改道系统声音/默认输入"
    );
}

#[tokio::test]
async fn room_permission_denied_reports_perm_and_never_opens_the_device() {
    let rig = room_rig("room", Some("uid-room"), &["unused"]);
    rig.caps
        .perms
        .set_state(PlatformPermKind::Microphone, PermState::Denied);
    rig.state.session_start().expect("session_start");
    assert!(
        wait_until(5, || banners(&rig)
            .iter()
            .any(|c| c == "E_LISTEN_ROOM_PERM"))
        .await,
        "权限被拒应报 E_LISTEN_ROOM_PERM；实际 {:?}",
        banners(&rig)
    );
    assert_eq!(rig.caps.room_mic.start_count(), 0, "被拒不开设备");
    assert!(!rig.caps.room_mic.is_active());
}

#[tokio::test]
async fn room_permission_loss_is_confirmed_before_reporting_and_only_once() {
    let rig = room_rig("room", Some("uid-room"), &["unused"]);
    rig.start_session_room().await;
    // 只是“疑似”：权限事实仍为已授予 → 不报房间麦权限错误（T-0035：无声≠未授权）。
    rig.caps.room_mic.emit(CaptureEvent::PermissionLost);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !banners(&rig).iter().any(|c| c == "E_LISTEN_ROOM_PERM"),
        "权限未撤销时不得报 E_LISTEN_ROOM_PERM；实际 {:?}",
        banners(&rig)
    );
    assert!(rig.caps.room_mic.is_active(), "疑似失权不停采集");
    // 真撤销：回读确认后报一次并停采集。
    rig.caps
        .perms
        .set_state(PlatformPermKind::Microphone, PermState::Denied);
    rig.caps.room_mic.emit(CaptureEvent::PermissionLost);
    assert!(
        wait_until(5, || {
            banners(&rig)
                .iter()
                .filter(|c| *c == "E_LISTEN_ROOM_PERM")
                .count()
                == 1
        })
        .await,
        "真失权报一次；实际 {:?}",
        banners(&rig)
    );
    assert!(
        wait_until(5, || !rig.caps.room_mic.is_active()).await,
        "真失权后停采集"
    );
    rig.caps.room_mic.emit(CaptureEvent::PermissionLost);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        banners(&rig)
            .iter()
            .filter(|c| *c == "E_LISTEN_ROOM_PERM")
            .count(),
        1,
        "同一次撤销只报一次"
    );
}

#[tokio::test]
async fn hot_switch_waits_for_sentence_boundary_and_keeps_the_inflight_sentence() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["system sentence", "room sentence"])),
        ok_steps(2),
    ));
    rig.start_session().await; // system tap
    assert!(rig.caps.capture.is_active());
    // 说一句话并**停在语音中间**（没有句尾静音）：VAD 尚未收句。
    let mut speech = tone_stream(1, 1000, 0);
    speech.extend(std::iter::repeat_n(0.3, 8_000));
    rig.play(&speech).await;
    // 句中说：切听源先不生效。
    tokio::time::sleep(Duration::from_millis(100)).await; // 让 actor 消化完在途帧
    rig.reconfigure(&room_patch("room", Some("uid-room")));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(rig.caps.capture.is_active(), "句中不得打断系统声音采集");
    assert!(!rig.caps.room_mic.is_active(), "句中不得提前切房间麦");
    // 句尾静音：在途句按原源完成，随后在句边界切到房间麦。
    rig.play(&vec![0.0; 16_000 * 2]).await;
    assert!(
        wait_until(5, || rig.caps.room_mic.is_active()).await,
        "句边界后切到房间麦"
    );
    assert!(!rig.caps.capture.is_active(), "旧源已停");
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "在途句按原源完成、不丢句"
    );
    assert_eq!(rig.sink.finals()[0].raw, Secret("system sentence".into()));
    // 新源（房间麦）同一通路继续出字幕。
    rig.play_room(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "房间麦句进同一条链路"
    );
    assert_eq!(rig.sink.finals()[1].raw, Secret("room sentence".into()));
    rig.state.session_end();
    assert!(wait_until(5, || !rig.caps.room_mic.is_active()).await);
}
