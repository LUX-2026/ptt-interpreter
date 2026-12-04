//! 组合根装配测试·系统/故障暂停旁听的来源（N-301）：真实 `compose` + mock 平台。
//! 唤醒后设备一直没恢复（恢复超时 `E_DEVICE_LOST`）→ 旁听被标为“系统暂停”（自测自动修复可恢复）；
//! 用户自己暂停的旁听不被改标；设备清单读不到默认设备 = 夹具里的“设备迟迟不回来”。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

/// UX-8（2026-11-11）：旁听默认关；这些 e2e 用例沿用“显式开启旁听”的旧路径。
async fn rig(opts: Opts) -> Rig {
    let mut opts = opts;
    let mut patch = opts.patch.clone();
    if let Some(obj) = patch.as_object_mut() {
        let listen = obj.entry("listen").or_insert_with(|| serde_json::json!({}));
        if let Some(l) = listen.as_object_mut() {
            l.insert("enabled".into(), serde_json::json!(true));
        }
    }
    opts.patch = patch;
    common::rig(opts).await
}

use ptt_platform::PowerEvent;

fn opts() -> Opts {
    Opts {
        grant_mic: true,
        ..Opts::default()
    }
}

fn drive_wake_timeout(r: &Rig) {
    r.root.pump.on_power_event(0, PowerEvent::Sleep);
    r.root.pump.on_power_event(1_000, PowerEvent::Wake);
    for t in (3_000..=40_000).step_by(500) {
        r.root.pump.tick(t);
    }
}

#[tokio::test]
async fn e2e_wiring_fault_pause_wake_recovery_timeout_marks_listen_paused_by_system() {
    let r = rig(opts()).await;
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
    assert!(r.root.state.selftest_listen().0, "旁听在跑");
    assert!(!r.root.state.selftest_listen_paused_by_system());
    drive_wake_timeout(&r);
    assert!(r.root.state.selftest_listen().1, "旁听已被系统暂停");
    assert!(
        r.root.state.selftest_listen_paused_by_system(),
        "标为系统暂停，自测自动修复才会恢复它"
    );
    // 自动修复用的恢复路径可真正恢复
    let a = r.root.state.listen_resume().unwrap();
    r.emit_applied(&a);
    assert!(!r.root.state.selftest_listen().1);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_fault_pause_does_not_touch_a_user_pause() {
    let r = rig(opts()).await;
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
    let a = r.root.state.listen_pause().unwrap();
    r.emit_applied(&a);
    drive_wake_timeout(&r);
    assert!(r.root.state.selftest_listen().1);
    assert!(
        !r.root.state.selftest_listen_paused_by_system(),
        "用户暂停保持“用户暂停”（D55：绝不被自动恢复）"
    );
    r.shutdown();
}
