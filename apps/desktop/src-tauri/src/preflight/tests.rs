use super::*;
use ptt_platform::{DeviceId, NetworkKind};

fn cfg_with_key() -> Config {
    Config::from_value(serde_json::json!({
        "llm": {"backends": {"deepseek": {"api_key": "sk-test"}}}
    }))
    .unwrap()
}

fn dev(name: &str, t: Transport) -> Option<DeviceBrief> {
    Some(DeviceBrief {
        name: name.into(),
        transport: t,
    })
}

fn healthy() -> Inputs {
    Inputs {
        mic: Some(PermState::Granted),
        system_audio: Some(PermState::Granted),
        vmic: Some(VmicState::Present {
            device_id: DeviceId("bh".into()),
        }),
        vmic_name: "BlackHole 2ch".into(),
        input: dev("MacBook 麦克风", Transport::BuiltIn),
        output: dev("MacBook 扬声器", Transport::BuiltIn),
        inventory_known: true,
        network: Some(NetworkPath {
            online: true,
            kind: NetworkKind::Wifi,
        }),
        models_ok: Some(true),
        loopback: Some(Loop::Level(-10.5)),
    }
}

fn level<'a>(r: &'a PreflightReport, id: &str) -> &'a PreflightItem {
    r.items.iter().find(|i| i.id == id).unwrap()
}

#[test]
fn all_good_is_green_with_fixed_order_and_info_item() {
    let r = evaluate(&healthy(), &cfg_with_key());
    assert_eq!(r.overall, "ok");
    let ids: Vec<_> = r.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "mic_perm",
            "system_audio_perm",
            "virtual_mic",
            "input_device",
            "output_device",
            "ai",
            "models",
            "network",
            "hotkeys",
            "loopback",
            "meeting_app"
        ]
    );
    let m = level(&r, "meeting_app");
    assert_eq!(m.level, "info");
    assert_eq!(m.fix.as_ref().unwrap().kind, "copy");
    assert_eq!(
        m.fix.as_ref().unwrap().arg.as_deref(),
        Some("BlackHole 2ch")
    );
}

#[test]
fn permissions_map_to_the_right_fix() {
    let mut i = healthy();
    i.mic = Some(PermState::NotDetermined);
    i.system_audio = Some(PermState::Denied);
    let r = evaluate(&i, &cfg_with_key());
    assert_eq!(level(&r, "mic_perm").level, "warn");
    assert_eq!(
        level(&r, "mic_perm").fix.as_ref().unwrap().kind,
        "request_perm"
    );
    assert_eq!(level(&r, "system_audio_perm").level, "bad");
    assert_eq!(
        level(&r, "system_audio_perm").fix.as_ref().unwrap().kind,
        "open_settings"
    );
    assert_eq!(r.overall, "bad");
}

#[test]
fn undetectable_is_unknown_and_never_green() {
    let mut i = healthy();
    i.system_audio = None;
    i.vmic = None;
    i.models_ok = None;
    i.network = None;
    i.inventory_known = false;
    i.input = None;
    i.output = None;
    let r = evaluate(&i, &cfg_with_key());
    for id in [
        "system_audio_perm",
        "virtual_mic",
        "models",
        "network",
        "input_device",
        "output_device",
    ] {
        assert_eq!(level(&r, id).level, "unknown", "{id}");
    }
    assert_eq!(r.overall, "warn");
}

#[test]
fn devices_virtual_output_is_bad_bluetooth_is_warn_missing_is_bad() {
    let mut i = healthy();
    i.output = dev("BlackHole 2ch", Transport::Virtual);
    i.input = dev("AirPods", Transport::Bluetooth);
    let r = evaluate(&i, &cfg_with_key());
    assert_eq!(level(&r, "output_device").level, "bad");
    assert_eq!(level(&r, "input_device").level, "warn");
    // 默认输入是虚拟声卡不算坏（用户可能有意）
    let mut j = healthy();
    j.input = dev("BlackHole 2ch", Transport::Virtual);
    assert_eq!(
        level(&evaluate(&j, &cfg_with_key()), "input_device").level,
        "ok"
    );
    let mut k = healthy();
    k.output = None;
    assert_eq!(
        level(&evaluate(&k, &cfg_with_key()), "output_device").level,
        "bad"
    );
}

#[test]
fn loopback_states() {
    let c = cfg_with_key();
    let mut i = healthy();
    i.loopback = None;
    let r = evaluate(&i, &c);
    assert_eq!(level(&r, "loopback").level, "warn");
    assert_eq!(
        level(&r, "loopback").fix.as_ref().unwrap().kind,
        "run_loopback"
    );
    i.loopback = Some(Loop::Level(-55.0));
    assert_eq!(level(&evaluate(&i, &c), "loopback").level, "warn");
    i.loopback = Some(Loop::Silent);
    assert_eq!(level(&evaluate(&i, &c), "loopback").level, "bad");
    i.loopback = Some(Loop::NoDevice);
    let r = evaluate(&i, &c);
    assert_eq!(
        level(&r, "loopback").fix.as_ref().unwrap().kind,
        "open_wizard"
    );
}

#[test]
fn missing_key_models_vmic_and_offline_give_direct_fixes() {
    let mut i = healthy();
    i.models_ok = Some(false);
    i.vmic = Some(VmicState::Missing);
    i.network = Some(NetworkPath {
        online: false,
        kind: NetworkKind::Other,
    });
    let r = evaluate(&i, &Config::from_value(serde_json::json!({})).unwrap());
    assert_eq!(
        level(&r, "ai").fix.as_ref().unwrap().arg.as_deref(),
        Some("settings/ai")
    );
    assert_eq!(
        level(&r, "models").fix.as_ref().unwrap().arg.as_deref(),
        Some("settings/models")
    );
    assert_eq!(
        level(&r, "virtual_mic").fix.as_ref().unwrap().kind,
        "open_wizard"
    );
    assert_eq!(level(&r, "network").level, "warn", "离线只影响云端翻译");
}
