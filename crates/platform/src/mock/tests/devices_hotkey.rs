//! 平台 mock 测试：输出设备/虚拟麦克风/热键。

use super::*;

#[test]
fn output_devices_open_and_missing() {
    let (s, h) = build();
    let devs = s.output.list_devices().unwrap();
    assert_eq!(devs.len(), 2);
    let fmt = OutFormat {
        sample_rate: 48_000,
        channels: 2,
    };
    let st = s.output.open(&DeviceId("builtin".into()), fmt).unwrap();
    assert_eq!(st.format, fmt);
    h.output.remove_device(&DeviceId("builtin".into()));
    assert_eq!(
        s.output.open(&DeviceId("builtin".into()), fmt).unwrap_err(),
        PlatformError::DeviceNotFound("builtin".into())
    );
}

#[tokio::test]
async fn output_device_events_scripted() {
    let (s, h) = build();
    let mut ev = s.output.events();
    let id = DeviceId("usb".into());
    h.output.add_device(AudioDevice {
        id: id.clone(),
        uid: "u".into(),
        name: "USB".into(),
        is_input: false,
        is_output: true,
        transport: Transport::Usb,
    });
    h.output.set_default(&id);
    h.output.remove_device(&id);
    assert_eq!(ev.recv().await.unwrap(), DeviceEvent::Added(id.clone()));
    assert_eq!(
        ev.recv().await.unwrap(),
        DeviceEvent::DefaultChanged(id.clone())
    );
    assert_eq!(ev.recv().await.unwrap(), DeviceEvent::Removed(id));
}

#[tokio::test]
async fn vmic_detect_install_and_in_use() {
    let (s, h) = build();
    assert_eq!(s.vmic.detect().unwrap(), VmicState::Missing);
    assert!(s.vmic.device().is_none());
    assert!(s.vmic.install_guide().needs_admin);
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    s.vmic.install(tx).unwrap();
    assert_eq!(rx.recv().await, Some(0.0));
    assert!(matches!(
        s.vmic.detect().unwrap(),
        VmicState::Present { .. }
    ));
    assert!(s.vmic.device().is_some());
    assert!(!s.vmic.virtual_mic_in_use().unwrap());
    h.vmic.set_in_use(true);
    assert!(s.vmic.virtual_mic_in_use().unwrap());
    h.vmic.set_state(VmicState::Installing);
    assert!(s.vmic.device().is_none());
    assert!(!s.vmic.display_name().is_empty());
}

#[tokio::test]
async fn hotkey_register_press_release() {
    let (s, h) = build();
    let mut ev = s.hotkey.events();
    s.hotkey.register(HotkeyId(1), combo("a")).unwrap();
    assert!(s.hotkey.register(HotkeyId(2), combo("a")).is_err());
    assert!(h.hotkey.press(HotkeyId(1), 10));
    assert!(h.hotkey.release(HotkeyId(1), 20));
    assert!(!h.hotkey.press(HotkeyId(9), 30));
    assert_eq!(
        ev.recv().await.unwrap(),
        HotkeyEvent::Pressed(HotkeyId(1), 10)
    );
    assert_eq!(
        ev.recv().await.unwrap(),
        HotkeyEvent::Released(HotkeyId(1), 20)
    );
    s.hotkey.unregister(HotkeyId(1)).unwrap();
    assert_eq!(h.hotkey.registered(), 0);
    assert!(!h.hotkey.press(HotkeyId(1), 40));
    assert!(matches!(ev.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn hotkey_reserved_and_backend() {
    let s = services();
    let reserved = KeyCombo {
        ctrl: false,
        alt: false,
        shift: false,
        cmd: true,
        key: "q".into(),
    };
    assert!(s.hotkey.is_reserved(&reserved));
    assert!(s.hotkey.register(HotkeyId(1), reserved).is_err());
    assert!(!s.hotkey.is_reserved(&combo("a")));
    assert_eq!(s.hotkey.backend(), HotkeyBackend::Native);
}
