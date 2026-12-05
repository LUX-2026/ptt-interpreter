//! 工单 #18 外环验收（spec §11 验收 17–21、26–29、33、34 的核心逻辑侧）。
//! 这些测试只依赖 `ptt_platform::vmic_guide` 的公开纯逻辑接口，不碰系统 API、不 sleep。

use ptt_platform::vmic_guide::{
    ack_after_target_change, confirmation_pending, detect_state, find_target, probe,
    restart_actions, selected_target_missing, suggest_known_virtual_mics, DeviceSide,
    InstallAction, InstallPhase, InstallSession, InstallTick, KnownVirtualMic, RestartKind,
    SelectionVerdict, VirtualMicState, VirtualMicTarget,
};
use ptt_platform::{AudioDevice, DeviceId, PlatformError, Transport};

fn dev(id: &str, uid: &str, name: &str, transport: Transport) -> AudioDevice {
    AudioDevice {
        id: DeviceId(id.into()),
        uid: uid.into(),
        name: name.into(),
        is_input: true,
        is_output: true,
        transport,
    }
}

fn blackhole() -> AudioDevice {
    dev(
        "bh",
        "BlackHole2ch_UID",
        "BlackHole 2ch",
        Transport::Virtual,
    )
}
fn blackhole16() -> AudioDevice {
    dev(
        "bh16",
        "BlackHole16ch_UID",
        "BlackHole 16ch",
        Transport::Virtual,
    )
}
fn loopback() -> AudioDevice {
    dev("lb", "lb-uid", "Loopback Audio", Transport::Virtual)
}
fn vbcable() -> AudioDevice {
    dev("vb", "vb-uid", "VB-Cable", Transport::Other)
}
fn soundflower() -> AudioDevice {
    dev("sf", "sf-uid", "Soundflower (2ch)", Transport::Virtual)
}
fn chinese_virtual() -> AudioDevice {
    dev("zw", "zw-uid", "我的虚拟声卡", Transport::Other)
}
fn physical_output() -> AudioDevice {
    dev("spk", "spk-uid", "MacBook Pro Speakers", Transport::BuiltIn)
}
fn bh_target() -> VirtualMicTarget {
    VirtualMicTarget {
        uid: "BlackHole2ch_UID".into(),
        name: "BlackHole 2ch".into(),
    }
}
fn other_target() -> VirtualMicTarget {
    VirtualMicTarget {
        uid: "lb-uid".into(),
        name: "Loopback Audio".into(),
    }
}

// 验收 19 / 33：uid 优先；配置的 uid 不在清单里时不得按名称冒充就绪。
#[test]
fn v18_18_target_uid_priority_and_missing_uid_is_not_ready() {
    let devices = [
        dev(
            "same-name",
            "different-uid",
            "BlackHole 2ch",
            Transport::Virtual,
        ),
        loopback(),
    ];
    assert_eq!(
        find_target(&bh_target(), &devices, DeviceSide::Output).map(|d| d.id.clone()),
        None,
        "uid 配置了但不存在：不能按同名设备冒充"
    );
    let by_name = VirtualMicTarget {
        uid: String::new(),
        name: "blackhole 2CH".into(),
    };
    assert_eq!(
        find_target(&by_name, &devices, DeviceSide::Output).map(|d| d.id.0.as_str()),
        Some("same-name"),
        "uid 为空时按名称兜底（大小写不敏感）"
    );
    let by_uid = VirtualMicTarget {
        uid: "lb-uid".into(),
        name: "完全不存在的名字".into(),
    };
    assert_eq!(
        find_target(&by_uid, &devices, DeviceSide::Output).map(|d| d.id.0.as_str()),
        Some("lb"),
        "uid 命中优先于名称"
    );
    // BlackHole 名称兜底仍要求 Virtual 传输，同名内置/USB 设备不得冒充。
    for t in [Transport::BuiltIn, Transport::Usb, Transport::Other] {
        let mut d = blackhole();
        d.id = DeviceId("fake".into());
        d.uid = "fake-uid".into();
        d.transport = t;
        assert_eq!(
            find_target(&by_name, &[d], DeviceSide::Output).map(|d| d.id.clone()),
            None,
            "transport={t:?} 的同名设备不得冒充 BlackHole"
        );
    }
}

// 验收 17 / 29 / 33：四态拆分；驱动在盘但设备不可见只对 BlackHole 成立；读取失败单列。
#[test]
fn v18_18_state_split_ready_missing_driver_not_visible_read_failed() {
    let target = bh_target();
    assert_eq!(
        detect_state(&target, &[blackhole()], false),
        VirtualMicState::Ready {
            device_id: DeviceId("bh".into()),
            display_name: "BlackHole 2ch".into(),
        }
    );
    assert_eq!(
        detect_state(&target, &[], true),
        VirtualMicState::DriverOnDiskNotVisible,
        "BlackHole 驱动在盘但设备不可见"
    );
    assert_eq!(
        detect_state(&target, &[], false),
        VirtualMicState::NotInstalled
    );
    // 空目标等同推荐 BlackHole：驱动在盘但设备不可见时状态一致。
    assert_eq!(
        detect_state(&VirtualMicTarget::default(), &[], true),
        VirtualMicState::DriverOnDiskNotVisible
    );
    assert_eq!(
        probe(&target, Err(PlatformError::Os("enum boom".into())), false),
        VirtualMicState::ReadFailed,
        "设备读取失败不得伪装成未安装"
    );
    // 非 BlackHole 目标：即使 BlackHole 驱动在盘，也不能报“驱动在盘但不可见”。
    assert_eq!(
        detect_state(&other_target(), &[blackhole()], true),
        VirtualMicState::NotInstalled
    );
    // 16ch 也是 BlackHole 目标。
    let target16 = VirtualMicTarget {
        uid: String::new(),
        name: "BlackHole 16ch".into(),
    };
    assert_eq!(
        detect_state(&target16, &[blackhole16()], false),
        VirtualMicState::Ready {
            device_id: DeviceId("bh16".into()),
            display_name: "BlackHole 16ch".into(),
        }
    );
    // 只配了 16ch 的 uid（名称为空）也要能识别成 BlackHole，驱动在盘时状态正确。
    let uid16 = VirtualMicTarget {
        uid: "BlackHole16ch_UID".into(),
        name: String::new(),
    };
    assert_eq!(
        detect_state(&uid16, &[], true),
        VirtualMicState::DriverOnDiskNotVisible
    );
    assert_eq!(
        detect_state(&uid16, &[blackhole16()], false),
        VirtualMicState::Ready {
            device_id: DeviceId("bh16".into()),
            display_name: "BlackHole 16ch".into(),
        }
    );
}

// 验收 33：先前显式选过、现在不存在的设备要能和「从未安装」区分。
#[test]
fn v18_33_selected_target_missing_is_distinct_from_never_installed() {
    let selected = other_target();
    let missing = detect_state(&selected, &[], false);
    assert_eq!(missing, VirtualMicState::NotInstalled);
    assert!(
        selected_target_missing(&selected, &missing),
        "非推荐目标不见了 → 应提示「之前选的设备不在了」"
    );
    assert!(
        !selected_target_missing(&VirtualMicTarget::recommended(), &missing),
        "推荐默认缺失属于安装引导，不算先前选择丢失"
    );
    let ready = VirtualMicState::Ready {
        device_id: DeviceId("lb".into()),
        display_name: "Loopback Audio".into(),
    };
    assert!(!selected_target_missing(&selected, &ready));
}

// 验收 20 / 33：冷启动按设备实况重算，不依赖安装器进程或临时状态。
#[test]
fn v18_18_cold_start_recomputes_from_live_devices() {
    let target = bh_target();
    let before = detect_state(&target, &[], true);
    let after = detect_state(&target, &[blackhole()], true);
    assert_eq!(before, VirtualMicState::DriverOnDiskNotVisible);
    assert_eq!(
        after,
        VirtualMicState::Ready {
            device_id: DeviceId("bh".into()),
            display_name: "BlackHole 2ch".into(),
        }
    );
    // 再消失：如实回到不可用，不保留“已就绪”缓存。
    assert_eq!(
        detect_state(&target, &[], true),
        VirtualMicState::DriverOnDiskNotVisible
    );
}

// 验收 18：打开清单的官方下载页；回前台立即查；每 2s 轮询；10 分钟转手动复查。
#[test]
fn v18_18_install_opens_official_url_and_polls_two_seconds_then_manual_recheck() {
    let url = "https://existential.audio/downloads/BlackHole2ch-0.7.1.pkg";
    let mut session = InstallSession::new(bh_target(), url);
    assert_eq!(session.start(0), InstallAction::OpenUrl(url.to_string()));
    assert_eq!(session.phase(), InstallPhase::Waiting);
    assert_eq!(session.tick(1_999), InstallTick::Wait, "未满 2s");
    assert_eq!(session.tick(2_000), InstallTick::CheckNow, "每 2s 轮询");
    assert_eq!(session.tick(3_999), InstallTick::Wait);
    assert_eq!(session.tick(4_000), InstallTick::CheckNow);
    assert_eq!(
        session.foreground(4_500),
        InstallTick::CheckNow,
        "窗口回前台立即查，不等 2s"
    );
    assert_eq!(session.tick(4501), InstallTick::Wait);
    assert_eq!(
        session.tick(599_999),
        InstallTick::CheckNow,
        "10 分钟内仍按 2s 轮询"
    );
    assert_eq!(
        session.tick(600_000),
        InstallTick::ManualRecheck,
        "10 分钟无变化转「我装好了，重新检查」"
    );
    assert_eq!(session.phase(), InstallPhase::ManualRecheck);
    assert_eq!(
        session.recheck(600_001),
        InstallTick::CheckNow,
        "手动复查立即查"
    );
    assert_eq!(session.phase(), InstallPhase::Waiting);
    assert_eq!(session.tick(602_001), InstallTick::CheckNow);
}

// 验收 21 / 29：三种重启分开，应用只做自己的重启；音频服务只给命令不执行；电脑只引导。
#[test]
fn v18_21_three_restart_actions_are_separated() {
    let acts = restart_actions();
    assert_eq!(acts.len(), 3);
    let app = acts
        .iter()
        .find(|a| a.kind == RestartKind::App)
        .expect("app restart");
    assert!(app.app_can_execute && app.command.is_none());
    let audio = acts
        .iter()
        .find(|a| a.kind == RestartKind::AudioService)
        .expect("audio service restart");
    assert!(!audio.app_can_execute);
    assert_eq!(audio.command, Some("sudo killall coreaudiod"));
    let computer = acts
        .iter()
        .find(|a| a.kind == RestartKind::Computer)
        .expect("computer restart");
    assert!(!computer.app_can_execute && computer.command.is_none());
}

// 验收 28：已知虚拟麦只给建议，不自动选；名称含「虚拟」也识别。
#[test]
fn v18_28_known_virtual_mics_are_suggestions_only() {
    let devices = [
        blackhole(),
        loopback(),
        vbcable(),
        soundflower(),
        chinese_virtual(),
        physical_output(),
    ];
    let found: Vec<(KnownVirtualMic, &str)> = suggest_known_virtual_mics(&devices)
        .into_iter()
        .map(|s| (s.known, s.device.name.as_str()))
        .collect();
    assert!(found.contains(&(KnownVirtualMic::BlackHole, "BlackHole 2ch")));
    assert!(found.contains(&(KnownVirtualMic::Loopback, "Loopback Audio")));
    assert!(found.contains(&(KnownVirtualMic::VbCable, "VB-Cable")));
    assert!(found.contains(&(KnownVirtualMic::Soundflower, "Soundflower (2ch)")));
    assert!(found
        .iter()
        .any(|(k, name)| *k == KnownVirtualMic::NameContainsVirtual && name.contains("虚拟")));
    assert!(
        found
            .iter()
            .all(|(_, name)| *name != "MacBook Pro Speakers"),
        "物理输出不得被建议成虚拟麦"
    );
}

// 验收 19：物理输出被拦截（模块给判定，文案由 #21 接）。
#[test]
fn v18_19_physical_output_is_rejected() {
    assert_eq!(
        ptt_platform::vmic_guide::selection_verdict(&physical_output()),
        SelectionVerdict::PhysicalOutput
    );
    for d in [blackhole(), loopback(), vbcable(), chinese_virtual()] {
        assert_eq!(
            ptt_platform::vmic_guide::selection_verdict(&d),
            SelectionVerdict::VirtualMic
        );
    }
    // 物理输出即使被改名成品牌名，也不得被当成虚拟麦。
    let fake = dev("fake", "fake-uid", "BlackHole 2ch", Transport::BuiltIn);
    assert_eq!(
        ptt_platform::vmic_guide::selection_verdict(&fake),
        SelectionVerdict::PhysicalOutput
    );
    let by_name = VirtualMicTarget {
        uid: String::new(),
        name: "BlackHole 2ch".into(),
    };
    assert_eq!(find_target(&by_name, &[fake], DeviceSide::Output), None);
}

// 验收 27 / 34：设备可用且未确认 → 待确认；确认后不再出现；设备消失不重置；换设备置回 false。
#[test]
fn v18_27_34_ack_is_one_shot_and_resets_only_on_target_change() {
    let ready = VirtualMicState::Ready {
        device_id: DeviceId("bh".into()),
        display_name: "BlackHole 2ch".into(),
    };
    assert!(confirmation_pending(&ready, false), "可用且未确认 → 待确认");
    assert!(!confirmation_pending(&ready, true), "确认后不再出现");
    assert!(!confirmation_pending(&VirtualMicState::NotInstalled, false));
    // 设备消失：ack 本身不变；再次可用时不重复提示。
    assert!(!confirmation_pending(&VirtualMicState::NotInstalled, true));
    assert!(!confirmation_pending(&ready, true));
    // 换设备才置回 false；同一目标保持不变。
    assert!(ack_after_target_change(&bh_target(), &bh_target(), true));
    assert!(!ack_after_target_change(
        &bh_target(),
        &other_target(),
        true
    ));
    assert!(!ack_after_target_change(
        &bh_target(),
        &other_target(),
        false
    ));
    // uid-only 与 name-only 无法证明是同一台设备，不得保持 ack。
    let uid_only = VirtualMicTarget {
        uid: "BlackHole2ch_UID".into(),
        name: String::new(),
    };
    let name_only = VirtualMicTarget {
        uid: String::new(),
        name: "BlackHole 2ch".into(),
    };
    assert!(!ack_after_target_change(&uid_only, &name_only, true));
}
