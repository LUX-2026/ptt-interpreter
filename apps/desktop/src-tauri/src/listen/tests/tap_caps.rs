//! AC-01：系统声音 tap 的声道探测完成要公布到前端（`tap_caps` 事件）。
//!
//! 设置页在 `device_changed` 时读一次 `get_tap_caps`，那次读取可能落在重建中途（`probe_ok=false`）；
//! 探测真正完成后必须再发一条事件，否则裁剪开关一直隐藏到重挂页面。

use super::*;
use ptt_platform::TapCaps;

fn tap_events(rig: &Rig) -> Vec<crate::ipc_events::TapCapsEvent> {
    rig.emitted()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::TapCaps(e)) => Some(e),
            _ => None,
        })
        .collect()
}

fn caps_rig() -> Rig {
    Rig::new(RigOpts::new(
        Box::new(OnceAsrFactory::scripted(vec![])),
        ok_steps(1),
    ))
}

#[tokio::test]
async fn probe_completion_reaches_the_ui_event() {
    let rig = caps_rig();
    rig.start_session().await;
    rig.caps.capture.set_tap_caps(TapCaps {
        tap_channels: 4,
        mic_channels: 1,
        probe_ok: true,
    });
    assert!(
        wait_until(5, || !tap_events(&rig).is_empty()).await,
        "探测完成必须发 tap_caps 事件；实际 {:?}",
        rig.sink.tap_caps_events()
    );
    let evs = tap_events(&rig);
    assert_eq!(evs.len(), 1, "一次探测完成只发一条");
    let e = &evs[0];
    assert_eq!(e.kind, "tap_caps");
    assert_eq!(e.chain, crate::ipc::ChainTag::Global);
    assert_eq!(
        (e.data.tap_channels, e.data.mic_channels, e.data.probe_ok),
        (4, 1, true)
    );
}

#[tokio::test]
async fn failed_probe_publishes_the_unsupported_state() {
    let rig = caps_rig();
    rig.start_session().await;
    rig.caps.capture.set_tap_caps(TapCaps {
        tap_channels: 0,
        mic_channels: 0,
        probe_ok: false,
    });
    assert!(
        wait_until(5, || !tap_events(&rig).is_empty()).await,
        "失败的探测同样要公布（保持“当前设备不支持检测”）"
    );
    let evs = tap_events(&rig);
    assert_eq!(evs.len(), 1);
    assert!(
        !evs[0].data.probe_ok,
        "探测失败时前端必须继续隐藏裁剪开关，而不是停在“未知/加载中”"
    );
}
