//! 平台 mock 测试：能力序列化/错误/麦克风/契约。

use super::*;

#[test]
fn platform_caps_serde_roundtrip_and_shape() {
    let caps = mock_caps();
    let v = serde_json::to_value(&caps).unwrap();
    assert_eq!(v["platform"], "macos");
    assert_eq!(v["tray_kind"], "menu_bar");
    assert_eq!(v["permissions_required"][0], "microphone");
    assert_eq!(v["system_audio_perm_precheck"], false);
    let back: PlatformCaps = serde_json::from_value(v).unwrap();
    assert_eq!(back, caps);
}

#[test]
fn error_display_and_types() {
    assert_eq!(
        PlatformError::PermissionDenied(PermKind::Microphone).to_string(),
        "permission denied: Microphone"
    );
    assert_eq!(
        PlatformError::Unsupported.to_string(),
        "unsupported on this platform"
    );
}

#[test]
fn capture_perms_revoke_linked_and_invalid_stop() {
    let (s, h) = build();
    let mut ev = s.capture.events();
    h.perms.revoke(PermKind::SystemAudio);
    assert_eq!(
        s.capture.start(CaptureOpts::default()).unwrap_err(),
        PlatformError::PermissionDenied(PermKind::SystemAudio)
    );
    assert_eq!(ev.try_recv().unwrap(), CaptureEvent::PermissionLost);
    h.perms.set_state(PermKind::SystemAudio, PermState::Granted);
    let handle = s.capture.start(CaptureOpts::default()).unwrap();
    s.capture.stop(handle.clone()).unwrap();
    assert_eq!(
        s.capture.stop(handle).unwrap_err(),
        PlatformError::Os("invalid handle".into())
    );
}

#[test]
fn capture_device_lost_until_reconnect() {
    let (s, h) = build();
    h.capture.disconnect_device();
    assert_eq!(
        s.capture.start(CaptureOpts::default()).unwrap_err(),
        PlatformError::DeviceLost
    );
    h.capture.reconnect_device();
    assert!(s.capture.start(CaptureOpts::default()).is_ok());
}

#[test]
fn hotkey_duplicate_id_rejected() {
    let (s, _h) = build();
    s.hotkey.register(HotkeyId(1), combo("a")).unwrap();
    assert!(s.hotkey.register(HotkeyId(1), combo("b")).is_err());
}

#[tokio::test]
async fn hotkey_and_perm_channels_recover_after_lag() {
    let (s, h) = build();
    let mut hk = s.hotkey.events();
    s.hotkey.register(HotkeyId(1), combo("a")).unwrap();
    for i in 0..(EVENT_CHANNEL_CAP as u64 + 10) {
        h.hotkey.press(HotkeyId(1), i);
    }
    assert_eq!(recv_event(&mut hk).await, Recv::Snapshot);
    assert!(matches!(recv_event(&mut hk).await, Recv::Event(_)));
    let mut pr = s.perms.events();
    for _ in 0..(EVENT_CHANNEL_CAP + 10) {
        h.perms.revoke(PermKind::Microphone);
    }
    assert_eq!(recv_event(&mut pr).await, Recv::Snapshot);
    assert!(matches!(recv_event(&mut pr).await, Recv::Event(_)));
}

#[test]
fn mic_only_delivers_frames_while_started_and_records_device() {
    let (s, h) = build();
    let mut rx = s.mic.frames();
    assert!(!h.mic.push_samples(vec![0.1; 8]), "没开麦就没有帧");
    let handle = s
        .mic
        .start(MicOpts {
            device: Some(DeviceId("42".into())),
            aec: false,
        })
        .unwrap();
    assert!(h.mic.is_active());
    assert!(h.mic.push_samples(vec![0.1; 8]));
    let f = rx.try_recv().unwrap();
    assert_eq!((f.sample_rate, f.channels), (MIC_FRAME_RATE, 1));
    assert_eq!(f.source, FrameSource::Mic);
    assert!(
        s.mic.start(MicOpts::default()).is_err(),
        "同一时刻只允许一路"
    );
    s.mic.stop(handle).unwrap();
    assert!(!h.mic.is_active());
    assert_eq!((h.mic.start_count(), h.mic.stop_count()), (1, 1));
    assert_eq!(h.mic.devices(), vec![Some(DeviceId("42".into()))]);
}

#[test]
fn mic_denied_permission_is_distinct_error_and_emits_permission_lost() {
    let (s, h) = build();
    let mut ev = s.mic.events();
    h.perms.revoke(PermKind::Microphone);
    assert_eq!(
        s.mic.start(MicOpts::default()).unwrap_err(),
        PlatformError::PermissionDenied(PermKind::Microphone)
    );
    assert_eq!(ev.try_recv().unwrap(), CaptureEvent::PermissionLost);
    assert!(!h.mic.is_active());
    h.mic.fail_next_start(PlatformError::DeviceLost);
    h.perms.set_state(PermKind::Microphone, PermState::Granted);
    assert_eq!(
        s.mic.start(MicOpts::default()).unwrap_err(),
        PlatformError::DeviceLost
    );
    assert!(s.mic.start(MicOpts::default()).is_ok());
}

#[test]
fn mock_passes_platform_contract() {
    let (s, _h) = build();
    let v = crate::contract::check_services(&s);
    assert!(v.is_empty(), "{v:?}");
    // 契约套件必须真能发现违规
    let mut bad = services();
    bad.caps.can_exclude_self_audio = !bad.caps.can_exclude_self_audio;
    bad.caps.modifier_labels.ctrl_alt.clear();
    assert!(crate::contract::check_services(&bad).len() >= 2);
}

#[test]
fn mock_mic_routing_is_settable_and_counts_calls() {
    use crate::{AppMicRoute, AppMicState};
    let (s, h) = build();
    assert_eq!(s.mic_routing.app_mic_routes().unwrap(), Vec::new());
    h.mic_routing.set(Some(vec![AppMicRoute {
        bundle_id: "us.zoom.xos".into(),
        app_name: "Zoom".into(),
        state: AppMicState::Virtual,
    }]));
    let rows = s.mic_routing.app_mic_routes().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, AppMicState::Virtual);
    h.mic_routing.set(None);
    assert_eq!(
        s.mic_routing.app_mic_routes().unwrap_err(),
        PlatformError::Unsupported
    );
    assert_eq!(h.mic_routing.calls(), 3);
}

/// AC2-a：假 AEC 的固定行为——参考帧到达、开关值到达平台、参考成分整帧被衰减 12 dB。
/// 只证明接线与开关传播；真实回声衰减由 AC2-b/AC2-c 与 L3 真机记录证明。
#[test]
fn aec_reference_is_attenuated_and_mode_reaches_platform() {
    let (_s, h) = build();
    let mic = &h.room_mic;
    let handle = mic
        .start(MicOpts {
            device: None,
            aec: true,
        })
        .unwrap();
    assert!(mic.aec_mode(), "开关值必须到达平台（AC2-a 第 2 条）");

    // 20ms 的 24k 参考（480 样本）降到 16k 是 320 样本，正好覆盖一帧 20ms 麦克风（320 样本）。
    // 麦克风帧 = 语音 0.1 + 回声 0.4；衰减后残差 = 0.1 + 0.4·gain。
    let reference = vec![0.4_f32; 480];
    mic.push_reference(&reference);
    assert!(
        mic.reference_frames() > 0,
        "假采集必须收到参考帧（第 1 条）"
    );

    let mut rx = mic.frames();
    assert!(mic.push_samples(vec![0.5_f32; 320]));
    let out = rx.try_recv().unwrap();
    let speech = 0.1_f32;
    let gain = 10.0_f32.powf(crate::mock::MOCK_AEC_ATTEN_DB / 20.0);
    let want = 0.4 * gain;
    for i in [0usize, 160, 319] {
        let residual = out.samples[i] - speech;
        assert!(
            (residual - want).abs() / want < 0.06,
            "第 {i} 个样本的参考成分 {residual} 应≈{want}：参考要覆盖整帧，不能只消开头"
        );
    }
    mic.stop(handle).unwrap();

    // 关着时不收参考、不衰减（旧行为不变）。
    let handle = mic
        .start(MicOpts {
            device: None,
            aec: false,
        })
        .unwrap();
    mic.push_reference(&reference);
    assert_eq!(mic.reference_frames(), 0, "AEC 关：参考被忽略");
    let mut rx = mic.frames();
    assert!(mic.push_samples(vec![0.5_f32; 320]));
    let off = rx.try_recv().unwrap();
    assert!(
        (off.samples[319] - 0.5).abs() < 1e-6,
        "AEC 关时整帧原样（含帧尾）"
    );
    mic.stop(handle).unwrap();
}
