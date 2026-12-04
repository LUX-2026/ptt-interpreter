//! 组合根装配测试·会前自检（U8 15b，「会前自检」）：真实 `compose`（真实配置服务与权限/虚拟麦/电源服务）+ mock 平台。
//! 探测输入来自平台服务本身（不手传布尔）：改平台状态，自检结果随之改变；探测不到不当通过。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use ptt_app::preflight::{collect, evaluate, Loop};
use ptt_platform::device_events::DeviceInventory;
use ptt_platform::{DeviceId, PermKind, PermState, Transport, VmicState};

fn level(r: &ptt_app::preflight::PreflightReport, id: &str) -> String {
    r.items.iter().find(|i| i.id == id).unwrap().level.clone()
}

#[tokio::test]
async fn e2e_wiring_preflight_reads_real_platform_services() {
    let r = rig(Opts::default()).await;
    // mock 能力表没有系统音频预检；这里按 macOS 真实声明（`system_audio_perm_precheck=true`）取输入

    let cfg = r.root.state.services().config.get();
    let inv = |out_t: Transport| DeviceInventory {
        devices: vec![
            ptt_platform::AudioDevice {
                id: DeviceId("in".into()),
                uid: "in".into(),
                name: "内置麦克风".into(),
                is_input: true,
                is_output: false,
                transport: Transport::BuiltIn,
            },
            ptt_platform::AudioDevice {
                id: DeviceId("out".into()),
                uid: "out".into(),
                name: "输出".into(),
                is_input: false,
                is_output: true,
                transport: out_t,
            },
        ],
        default_input: Some(DeviceId("in".into())),
        default_output: Some(DeviceId("out".into())),
    };

    // 平台状态：麦克风已授权、系统音频被拒、虚拟麦缺失、默认输出是虚拟声卡
    r.mock
        .perms
        .set_state(PermKind::Microphone, PermState::Granted);
    r.mock
        .perms
        .set_state(PermKind::SystemAudio, PermState::Denied);
    r.mock.vmic.set_state(VmicState::Missing);
    let i = collect(
        &r._svc,
        true,
        Some(inv(Transport::Virtual)),
        Some(true),
        None,
    );
    let rep = evaluate(&i, &cfg);
    assert_eq!(level(&rep, "mic_perm"), "ok");
    assert_eq!(level(&rep, "system_audio_perm"), "bad");
    assert_eq!(level(&rep, "virtual_mic"), "bad");
    assert_eq!(level(&rep, "output_device"), "bad");
    assert_eq!(level(&rep, "loopback"), "warn", "没测过回环不能算通过");
    assert_eq!(rep.overall, "bad");

    // 修好：授权、装好虚拟麦、输出改内置、回环通
    r.mock
        .perms
        .set_state(PermKind::SystemAudio, PermState::Granted);
    r.mock.vmic.set_state(VmicState::Present {
        device_id: DeviceId("bh".into()),
    });
    let i = collect(
        &r._svc,
        true,
        Some(inv(Transport::BuiltIn)),
        Some(true),
        Some(Loop::Level(-10.5)),
    );
    let rep = evaluate(&i, &cfg);
    assert_eq!(level(&rep, "system_audio_perm"), "ok");
    assert_eq!(level(&rep, "virtual_mic"), "ok");
    assert_eq!(level(&rep, "output_device"), "ok");
    assert_eq!(level(&rep, "loopback"), "ok");
    assert_eq!(level(&rep, "mic_perm"), "ok");

    // 读不到设备清单：unknown，不是通过
    let rep = evaluate(&collect(&r._svc, true, None, None, None), &cfg);
    assert_eq!(level(&rep, "input_device"), "unknown");
    assert_eq!(level(&rep, "models"), "unknown");
    r.shutdown();
}

// ───────────── 15c 会议检测：默认关闭、只提示、自占用不自触发 ─────────────

use ptt_app::meeting_detect::{tick, Detector, SelfMicGuard};
use ptt_platform::meeting::{MeetingApp, StaticMeetingProbe};
use std::sync::atomic::Ordering;

#[tokio::test]
async fn e2e_wiring_meeting_detect_is_off_by_default_and_never_auto_starts() {
    let r = rig(Opts::default()).await;
    let svc = r.root.state.services();
    let enabled = || svc.config.get().get_bool("meeting_detect.enabled").unwrap();
    assert!(!enabled(), "默认关闭");
    assert_eq!(
        svc.config.get().get_str("meeting_detect.mode"),
        Some("notify"),
        "只提示"
    );
    let probe = StaticMeetingProbe::default();
    probe.set(Some(vec![MeetingApp::Zoom]), Some(true));
    let mut det = Detector::default();
    // 关闭：探针一次都不调用
    for _ in 0..5 {
        assert!(tick(&probe, &mut det, enabled(), false).is_none());
    }
    assert_eq!(probe.calls.load(Ordering::SeqCst), 0);

    // 开启后（真实配置服务落盘）：连续两次判定才提示，且不会自动开始旁听
    svc.config
        .set_patch(&serde_json::json!({"meeting_detect": {"enabled": true}}))
        .unwrap();
    assert!(enabled());
    let own = || r.root.state.snapshot().session_id.is_some();
    assert!(tick(&probe, &mut det, enabled(), own()).is_none());
    assert!(tick(&probe, &mut det, enabled(), own()).is_some());
    assert!(
        r.root.state.snapshot().session_id.is_none(),
        "检测只提示，不得自动开始会话"
    );
    assert!(!r.mock.capture.is_active());

    // 自占用不自触发：持有回环/采集守卫、或本应用会话在跑时都不判定
    let mut det = Detector::default();
    let g = SelfMicGuard::acquire();
    for _ in 0..4 {
        assert!(tick(&probe, &mut det, enabled(), own()).is_none());
    }
    drop(g);
    r.root.state.session_start().unwrap();
    let mut det = Detector::default();
    for _ in 0..4 {
        assert!(tick(&probe, &mut det, enabled(), own()).is_none());
    }
    r.root.state.session_end();
    r.shutdown();
}
