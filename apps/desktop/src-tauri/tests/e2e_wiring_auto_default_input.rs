//! 组合根装配测试·自动切换系统默认输入（v1 卡 16 / A7）：真实 `compose()` + mock 平台模拟系统默认输入变化。
//!
//! 覆盖：开关关=零读写（与现状逐项一致）；进入切虚拟麦、停止还原；听源切 room、关开关、应用退出四条退出路径；
//! 用户手动改默认→放弃不抢；崩溃恢复（默认仍是虚拟麦→还原；原麦不在→`E_AUTO_DEFAULT_RESTORE` 且记录保留）；
//! 绝不把虚拟麦记成原麦。真机跟随（Zoom/Teams）见 README.md「已知限制」。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::Arc;

use ptt_app::composition::pipeline::PipelineHandle;
use ptt_app::composition::platform_events::PlatformLifecycle;
use ptt_platform::mock::MockHandles;
use ptt_platform::{AudioDevice, DeviceId, Transport};
use serde_json::json;

fn input(id: &str, name: &str, t: Transport) -> AudioDevice {
    AudioDevice {
        id: DeviceId(id.into()),
        uid: format!("uid-{id}"),
        name: name.into(),
        is_input: true,
        is_output: false,
        transport: t,
    }
}

/// 播种：内置麦（系统默认）+ 同传箱虚拟麦（BlackHole）。
fn seed_inputs(with_mic: bool) -> Arc<dyn Fn(&MockHandles) + Send + Sync> {
    Arc::new(move |m: &MockHandles| {
        if with_mic {
            m.output
                .add_device(input("mic", "Built-in Mic", Transport::BuiltIn));
        }
        m.output
            .add_device(input("bh", "BlackHole 2ch", Transport::Virtual));
        m.default_input.set_current(Some(DeviceId(if with_mic {
            "mic".into()
        } else {
            "bh".into()
        })));
    })
}

fn auto_patch() -> serde_json::Value {
    json!({
        "devices": {
            "auto_default_input": true,
            "virtual_mic_uid": "uid-bh",
            "virtual_mic": "BlackHole 2ch"
        },
        "link": { "listen": { "source": "system" } }
    })
}

fn cfg_with(patch: serde_json::Value) -> ptt_core::Config {
    ptt_core::Config::from_value(patch).expect("config")
}

#[tokio::test]
async fn e2e_wiring_auto_default_off_reads_and_writes_nothing() {
    let r = rig(Opts {
        before_compose_mock: Some(seed_inputs(true)),
        ..Default::default()
    })
    .await;
    let before = r.mock.default_input.ops();
    // 与现状逐项一致：按住说话/停止都只走既有 PTT 设备逻辑，不碰系统默认输入。
    r.root.pump.note_speak_phase(false, true);
    r.root.pump.note_speak_phase(true, false);
    assert_eq!(
        r.mock.default_input.ops(),
        before,
        "开关关：完全不读写默认输入"
    );
    assert!(r.mock.default_input.sets().is_empty());
    assert_eq!(
        r.mock.default_input.current(),
        Some(DeviceId("mic".into())),
        "默认输入原样"
    );
}

#[tokio::test]
async fn e2e_wiring_auto_default_enter_switches_and_stop_restores() {
    let r = rig(Opts {
        patch: auto_patch(),
        before_compose_mock: Some(seed_inputs(true)),
        ..Default::default()
    })
    .await;
    r.root.pump.note_speak_phase(false, true);
    assert_eq!(
        r.mock.default_input.sets(),
        vec![DeviceId("bh".into())],
        "开始发言 → 切到同传箱麦克风"
    );
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("bh".into())));
    // 接管期间系统默认真的变成虚拟麦：设备策略看到的仍是原麦，发言采集不会被切到虚拟麦回采。
    r.root.pump.on_device_event(
        0,
        ptt_platform::DeviceEvent::DefaultChanged(DeviceId("bh".into())),
    );
    r.root.pump.tick(400);
    assert_ne!(
        r.root.pump.current_mic(),
        Some(DeviceId("bh".into())),
        "接管期间不得把发言采集切到虚拟麦"
    );
    r.root.pump.note_speak_phase(true, false);
    assert_eq!(
        r.mock.default_input.sets(),
        vec![DeviceId("bh".into()), DeviceId("mic".into())],
        "说完 → 按 UID 还原原麦"
    );
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("mic".into())));
}

#[tokio::test]
async fn e2e_wiring_auto_default_never_saves_the_virtual_mic_as_original() {
    let r = rig(Opts {
        patch: auto_patch(),
        before_compose_mock: Some(Arc::new(|m: &MockHandles| {
            m.output
                .add_device(input("bh", "BlackHole 2ch", Transport::Virtual));
            // 系统默认输入本来就是同传箱麦克风：不接管、不记录。
            m.default_input.set_current(Some(DeviceId("bh".into())));
        })),
        ..Default::default()
    })
    .await;
    r.root.pump.note_speak_phase(false, true);
    assert!(r.mock.default_input.sets().is_empty(), "不重复切");
    r.root.pump.note_speak_phase(true, false);
    assert!(
        r.mock.default_input.sets().is_empty(),
        "不把虚拟麦当原麦还原"
    );
}

#[tokio::test]
async fn e2e_wiring_auto_default_manual_change_abandons_and_never_fights_back() {
    let r = rig(Opts {
        patch: auto_patch(),
        before_compose_mock: Some(Arc::new(|m: &MockHandles| {
            m.output
                .add_device(input("mic", "Built-in Mic", Transport::BuiltIn));
            m.output
                .add_device(input("bh", "BlackHole 2ch", Transport::Virtual));
            m.output.add_device(input("usb", "USB Mic", Transport::Usb));
            m.default_input.set_current(Some(DeviceId("mic".into())));
        })),
        ..Default::default()
    })
    .await;
    r.root.pump.note_speak_phase(false, true);
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("bh".into())));
    // 用户自己在系统里把默认输入改成 USB 麦：设备批到达时放弃接管。
    r.mock
        .default_input
        .set_current(Some(DeviceId("usb".into())));
    r.root.pump.on_device_event(
        0,
        ptt_platform::DeviceEvent::DefaultChanged(DeviceId("usb".into())),
    );
    r.root.pump.tick(400);
    r.root.pump.note_speak_phase(true, false);
    assert_eq!(
        r.mock.default_input.sets(),
        vec![DeviceId("bh".into())],
        "放弃后不再强行切回"
    );
    assert_eq!(
        r.mock.default_input.current(),
        Some(DeviceId("usb".into())),
        "用户的改动保留"
    );
}

#[tokio::test]
async fn e2e_wiring_auto_default_four_exits_restore_original() {
    let r = rig(Opts {
        patch: auto_patch(),
        before_compose_mock: Some(seed_inputs(true)),
        ..Default::default()
    })
    .await;

    // 听源切 room → 立即还原（不等发言停止）。
    r.root.pump.note_speak_phase(false, true);
    PlatformLifecycle::new(Arc::clone(&r.root.pump)).configure(&cfg_with(json!({
        "devices": { "auto_default_input": true, "virtual_mic_uid": "uid-bh", "virtual_mic": "BlackHole 2ch" },
        "link": { "listen": { "source": "room" } }
    })));
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("mic".into())));

    // 回到 system、再进入；关闭开关 → 立即还原。
    PlatformLifecycle::new(Arc::clone(&r.root.pump)).configure(&cfg_with(auto_patch()));
    r.root.pump.note_speak_phase(false, true);
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("bh".into())));
    let off = json!({
        "devices": { "auto_default_input": false, "virtual_mic_uid": "uid-bh", "virtual_mic": "BlackHole 2ch" },
        "link": { "listen": { "source": "system" } }
    });
    PlatformLifecycle::new(Arc::clone(&r.root.pump)).configure(&cfg_with(off));
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("mic".into())));

    // 再进入；应用退出 → 还原（真实 `Root::shutdown` 入口）。
    PlatformLifecycle::new(Arc::clone(&r.root.pump)).configure(&cfg_with(auto_patch()));
    r.root.pump.note_speak_phase(false, true);
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("bh".into())));
    r.root.shutdown();
    assert_eq!(
        r.mock.default_input.current(),
        Some(DeviceId("mic".into())),
        "应用退出还原"
    );
}

#[tokio::test]
async fn e2e_wiring_auto_default_crash_recovery_restores_and_clears_record() {
    let data_dir = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let d2 = Arc::clone(&data_dir);
    let r = rig(Opts {
        bare: true,
        patch: auto_patch(),
        // 原麦仍在清单里，但系统默认输入仍指向虚拟麦（上次退出没还原）。
        before_compose_mock: Some(Arc::new(|m: &MockHandles| {
            m.output
                .add_device(input("mic", "Built-in Mic", Transport::BuiltIn));
            m.output
                .add_device(input("bh", "BlackHole 2ch", Transport::Virtual));
            m.default_input.set_current(Some(DeviceId("bh".into())));
        })),
        before_compose: Some(Arc::new(move |s: &ptt_app::composition::Services| {
            let d = s.data_dir.clone().expect("bare rig 有数据目录");
            std::fs::write(
                d.join("state.json"),
                r#"{"tier":"B","auto_default_input":{"uid":"uid-mic","name":"Built-in Mic"}}"#,
            )
            .unwrap();
            *d2.lock().unwrap() = Some(d);
        })),
        ..Default::default()
    })
    .await;
    // 启动时系统默认输入仍是虚拟麦 → 自动还原，并清掉落盘记录（其余键保留）。
    assert_eq!(
        r.mock.default_input.sets(),
        vec![DeviceId("mic".into())],
        "崩溃恢复还原原麦"
    );
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("mic".into())));
    let d = data_dir.lock().unwrap().clone().unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("state.json")).unwrap()).unwrap();
    assert!(v.get("auto_default_input").is_none(), "还原成功即清记录");
    assert_eq!(v["tier"], "B", "其余键原样保留");
}

#[tokio::test]
async fn e2e_wiring_auto_default_recovery_failure_reports_and_keeps_record() {
    let data_dir = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let d2 = Arc::clone(&data_dir);
    let r = rig(Opts {
        bare: true,
        patch: auto_patch(),
        // 原麦已不在：只有同传箱麦克风，默认输入指向它。
        before_compose_mock: Some(seed_inputs(false)),
        before_compose: Some(Arc::new(move |s: &ptt_app::composition::Services| {
            let d = s.data_dir.clone().expect("bare rig 有数据目录");
            std::fs::write(
                d.join("state.json"),
                r#"{"auto_default_input":{"uid":"uid-mic","name":"Built-in Mic"}}"#,
            )
            .unwrap();
            *d2.lock().unwrap() = Some(d);
        })),
        ..Default::default()
    })
    .await;
    assert!(
        r.has_error(0, "E_AUTO_DEFAULT_RESTORE"),
        "还原失败要给用户可见错误"
    );
    let d = data_dir.lock().unwrap().clone().unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("state.json")).unwrap()).unwrap();
    assert!(
        v.get("auto_default_input").is_some(),
        "失败保留记录，下次启动继续尝试"
    );
}

/// 运行期四出口还原失败（原麦不存在 / 写回失败）不打扰用户：不发错误事件，只保留记录供下次启动。
/// 改反「仅启动恢复上报」→ 本用例红；启动恢复失败用例（上一条）仍须绿。
#[tokio::test]
async fn e2e_wiring_auto_default_runtime_restore_failure_is_silent_and_keeps_record() {
    // ① 原麦不存在（gone）：设备批刷新缓存清单后停止发言。
    let dir_a = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let d_a = Arc::clone(&dir_a);
    let r = rig(Opts {
        bare: true,
        patch: auto_patch(),
        before_compose_mock: Some(seed_inputs(true)),
        before_compose: Some(Arc::new(move |s: &ptt_app::composition::Services| {
            *d_a.lock().unwrap() = s.data_dir.clone();
        })),
        ..Default::default()
    })
    .await;
    r.root.pump.note_speak_phase(false, true);
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("bh".into())));
    let from = r.events().len();
    r.mock.output.remove_device(&DeviceId("mic".into()));
    r.root.pump.on_device_event(
        0,
        ptt_platform::DeviceEvent::Removed(DeviceId("mic".into())),
    );
    r.root.pump.tick(400);
    r.root.pump.note_speak_phase(true, false);
    assert!(
        !r.has_error(from, "E_AUTO_DEFAULT_RESTORE"),
        "运行期原麦不存在：不发错误事件"
    );
    assert_eq!(
        r.mock.default_input.current(),
        Some(DeviceId("bh".into())),
        "不猜、不动设备"
    );
    let d = dir_a.lock().unwrap().clone().expect("bare rig 有数据目录");
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("state.json")).unwrap()).unwrap();
    assert!(
        v.get("auto_default_input").is_some(),
        "运行期失败保留记录供下次启动重试"
    );

    // ② 写回失败（set_failed）：下一次写入报错。
    let dir_b = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let d_b = Arc::clone(&dir_b);
    let r = rig(Opts {
        bare: true,
        patch: auto_patch(),
        before_compose_mock: Some(seed_inputs(true)),
        before_compose: Some(Arc::new(move |s: &ptt_app::composition::Services| {
            *d_b.lock().unwrap() = s.data_dir.clone();
        })),
        ..Default::default()
    })
    .await;
    r.root.pump.note_speak_phase(false, true);
    assert_eq!(r.mock.default_input.current(), Some(DeviceId("bh".into())));
    let from = r.events().len();
    r.mock.default_input.fail_next(true);
    r.root.pump.note_speak_phase(true, false);
    assert!(
        !r.has_error(from, "E_AUTO_DEFAULT_RESTORE"),
        "运行期写回失败：不发错误事件"
    );
    assert_eq!(
        r.mock.default_input.current(),
        Some(DeviceId("bh".into())),
        "写回失败时默认输入保持原样（仍指向虚拟麦）"
    );
    let d = dir_b.lock().unwrap().clone().expect("bare rig 有数据目录");
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("state.json")).unwrap()).unwrap();
    assert!(
        v.get("auto_default_input").is_some(),
        "运行期写回失败也保留记录"
    );
}
