//! 平台 mock 测试：采集/事件通道。

use super::*;

#[test]
fn services_are_complete_and_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<PlatformServices>();
    let s = services();
    assert_eq!(s.caps.platform, PlatformId::Macos);
    assert!(s.dirs.data_dir().ends_with("data"));
}

#[test]
fn capture_start_stop_and_exclude_self() {
    let (s, h) = build();
    let handle = s
        .capture
        .start(CaptureOpts {
            exclude_self: true,
            apps: Vec::new(),
            trim_output_mic_channels: false,
        })
        .unwrap();
    assert!(handle.effective_exclude_self);
    assert!(h.capture.is_active());
    s.capture.stop(handle).unwrap();
    assert!(!h.capture.is_active());
    h.capture.set_exclude_supported(false);
    let handle = s
        .capture
        .start(CaptureOpts {
            exclude_self: true,
            apps: Vec::new(),
            trim_output_mic_channels: false,
        })
        .unwrap();
    assert!(!handle.effective_exclude_self);
    assert!(!s.capture.capabilities().exclude_self);
}

#[tokio::test]
async fn capture_permission_revoked_emits_event_and_blocks_start() {
    let (s, h) = build();
    let mut ev = s.capture.events();
    s.capture.start(CaptureOpts::default()).unwrap();
    h.capture.revoke_permission();
    assert_eq!(ev.recv().await.unwrap(), CaptureEvent::PermissionLost);
    assert!(!h.capture.is_active());
    assert_eq!(
        s.capture.start(CaptureOpts::default()).unwrap_err(),
        PlatformError::PermissionDenied(PermKind::SystemAudio)
    );
    h.capture.grant_permission();
    assert!(s.capture.start(CaptureOpts::default()).is_ok());
}

#[tokio::test]
async fn capture_device_disconnect_event() {
    let (s, h) = build();
    let mut ev = s.capture.events();
    s.capture.start(CaptureOpts::default()).unwrap();
    h.capture.disconnect_device();
    assert_eq!(ev.recv().await.unwrap(), CaptureEvent::DeviceChanged);
    assert!(!h.capture.is_active());
}

#[tokio::test]
async fn lagged_counts_drops_and_never_blocks_producer() {
    let (s, h) = build();
    let mut rx = s.capture.frames();
    for i in 0..200u64 {
        h.capture.push_frame(frame(i));
    }
    let dropped = DropCounter::default();
    let first = recv_frame(&mut rx, &dropped).await.unwrap();
    assert_eq!(dropped.get(), 200 - FRAME_CHANNEL_CAP as u64);
    assert_eq!(first.ts_mono_ns, 200 - FRAME_CHANNEL_CAP as u64);
    h.capture.push_frame(frame(999));
    let mut last = 0;
    for _ in 0..FRAME_CHANNEL_CAP {
        let f = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            recv_frame(&mut rx, &dropped),
        )
        .await
        .expect("recv_frame hung")
        .unwrap();
        last = f.ts_mono_ns;
    }
    assert_eq!(last, 999);
}

#[test]
fn push_frame_without_subscribers_is_fine() {
    let (_s, h) = build();
    h.capture.push_frame(frame(1));
}

#[tokio::test]
async fn recv_frame_returns_none_when_closed() {
    let (tx, mut rx) = broadcast::channel::<u8>(2);
    drop(tx);
    assert!(recv_frame(&mut rx, &DropCounter::default()).await.is_none());
}

#[tokio::test]
async fn event_channel_overflow_collapses_to_snapshot() {
    let (s, h) = build();
    let mut rx = s.perms.events();
    for _ in 0..(EVENT_CHANNEL_CAP + 10) {
        h.perms.revoke(PermKind::Microphone);
    }
    assert_eq!(recv_event(&mut rx).await, Recv::Snapshot);
    assert_eq!(s.perms.state(PermKind::Microphone), PermState::Denied);
    assert!(matches!(recv_event(&mut rx).await, Recv::Event(_)));
}

#[tokio::test]
async fn recv_event_closed() {
    let (tx, mut rx) = broadcast::channel::<u8>(2);
    drop(tx);
    assert_eq!(recv_event(&mut rx).await, Recv::Closed);
}
