//! 组合根装配测试·流程审计修复（README.md「已知限制」）：真实 `compose()` + 真实配置服务。
//! 窗口/系统通知的最后一跳（`AppHandle`）是真机项；这里锁住“决策 + 真实配置”的接线。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use ptt_app::composition::config_svc::OnboardingUpdate;
use ptt_app::ipc::Outbound;
use ptt_app::ipc_settings;

fn ob(done: bool) -> OnboardingUpdate {
    OnboardingUpdate {
        step: 3,
        done,
        ai_choice: Some("later".into()),
        done_steps: vec![],
        later_steps: vec![],
        guided: Some(done),
        pending: None,
    }
}

/// P1-1：向导完成（done 由 false→true）的那一刻，`onboarding_set` 触发旁听启动与主窗口打开。
#[tokio::test]
async fn e2e_wiring_onboarding_done_boots_listen_and_opens_main() {
    let r = rig(Opts::default()).await;
    let svc = &r.root.state.services().config;
    let before = svc.set_onboarding(&ob(false)).unwrap();

    let after = svc.set_onboarding(&ob(true)).unwrap();
    let fx = ipc_settings::onboarding_effects(
        before.get_bool("onboarding.guided").unwrap_or(false),
        after.get_bool("onboarding.guided").unwrap_or(false),
        before.get_bool("onboarding.done").unwrap_or(false),
        after.get_bool("onboarding.done").unwrap_or(false),
        false,
    );
    assert!(
        fx.listen_boot && fx.open_main,
        "done false→true 触发旁听/主窗口"
    );
    // 重复保存 done=true 幂等：不再触发。
    assert_eq!(
        ipc_settings::onboarding_effects(true, true, true, true, false),
        ipc_settings::OnboardingEffects {
            listen_boot: false,
            open_main: false,
        }
    );
    // 票 35 + 工单 07：完成页「稍后」（不写 done、本次流程走完、写 guided）放行采集并打开主窗口。
    assert_eq!(
        ipc_settings::onboarding_effects(false, true, false, false, true),
        ipc_settings::OnboardingEffects {
            listen_boot: true,
            open_main: true,
        }
    );
    // 本次流程未走完：采集闸保持关着（第 2 步刚授权也不起旁听）。
    assert!(!ipc_settings::onboarding_effects(false, false, false, false, false).listen_boot);
    r.shutdown();
}

/// 2026-11-25（真实配置服务）：磁盘配置缺 `subtitle.enabled` ⇒ 读作 schema 默认 true（字幕窗默认显示，
/// 窗口可见性不再参与采集判定）。
#[tokio::test]
async fn e2e_wiring_missing_subtitle_enabled_defaults_to_on_after_real_load() {
    let r = rig(Opts::default()).await;
    let cfg = r.root.state.services().config.get();
    assert_eq!(cfg.get_bool("subtitle.enabled"), Some(true));
    r.shutdown();
}

// ───────────── P1-3 无窗口反馈：真实 AppState 产生的事件 → 映射/分发决策 ─────────────

use ptt_app::ipc_events::{device_changed_event, selftest_fix_event, UiOut};
use ptt_app::notify_user::{decide, feedback_of, Surfaces, Throttle};
use ptt_app::selftest::SelftestFixData;
use ptt_core::ErrorCode;

const NO_WINDOW: Surfaces = Surfaces {
    overlay_visible: false,
    main_in_front: false,
};

fn fix(id: &str, done: bool, can_revert: Option<bool>) -> SelftestFixData {
    SelftestFixData {
        run_id: "r".into(),
        id: id.into(),
        done,
        message: "麦克风改用了内置麦克风".into(),
        can_revert,
    }
}

#[tokio::test]
async fn e2e_wiring_windowless_feedback_covers_busy_device_fix_and_llm_timeout() {
    let r = rig(Opts::default()).await;
    let st = &r.root.state;

    // LLM 超时横幅（真实 error_out 产出的 Outbound::Error）：没窗口 + 会议中 → 系统通知
    let timeout = st.error_out(ErrorCode::TrTimeout, None);
    let fb = feedback_of(&timeout).expect("翻译超时要让用户知道");
    assert!(fb.body.contains("翻译接口"), "{fb:?}");
    let mut th = Throttle::default();
    let d = decide(&mut th, &fb, NO_WINDOW, true, 10);
    assert!(d.system_notification);
    // 翻译没配（向导“稍后”）：会中无窗口也要告知，文案指向设置→翻译；同类 45 秒去重
    let unconf = st.error_out(ErrorCode::TrUnconfigured, None);
    let fb = feedback_of(&unconf).expect("翻译没配要让用户知道");
    assert!(
        fb.body.contains("设置") && fb.body.contains("翻译"),
        "{fb:?}"
    );
    let mut th = Throttle::default();
    assert!(decide(&mut th, &fb, NO_WINDOW, true, 1).system_notification);
    let again = decide(&mut th, &fb, NO_WINDOW, true, 2);
    assert!(!again.system_notification, "45 秒内不重复");
    // 即时类错误（没听清）不打扰
    assert!(feedback_of(&st.error_out(ErrorCode::AsrEmpty, None)).is_none());

    // 热键被忽略（UiOut::HotkeyBusy）：用与应用内 toast 同一句白话
    let busy = st.global_out(|env| {
        UiOut::HotkeyBusy(ptt_app::ipc_events::HotkeyBusyEvent::new(
            env,
            ptt_app::ipc_events::HotkeyBusyData {
                reason: "muted".into(),
            },
        ))
    });
    let fb = feedback_of(&busy).expect("静音挡住按键要让用户知道");
    assert!(fb.body.contains("静音"));

    // 设备：拔掉才提醒，插上不吵
    let removed =
        st.global_out(|e| device_changed_event(e, vec![], vec!["dev1".into()], None, None));
    let added = st.global_out(|e| device_changed_event(e, vec!["dev2".into()], vec![], None, None));
    assert!(feedback_of(&removed).is_some());
    assert!(feedback_of(&added).is_none());
    // 真实装配：mock 平台插上一个输入设备 → 平台事件泵 → `device_changed` 到总线。
    // 字幕窗的 device-lost 提示靠这条事件；只走 `global_out` 构造不算接线（票 08 验收 P1）。
    r.mock.output.add_device(ptt_platform::AudioDevice {
        id: ptt_platform::DeviceId("e2e-mic".into()),
        uid: "uid-e2e-mic".into(),
        name: "E2E Mic".into(),
        is_input: true,
        is_output: false,
        transport: ptt_platform::Transport::Usb,
    });
    assert!(
        r.wait(|o| matches!(
            o,
            Outbound::Ui(UiOut::DeviceChanged(e)) if e.data.added.iter().any(|id| id == "e2e-mic")
        ))
        .await,
        "真实平台设备事件要经 compose 送到 device_changed"
    );

    // 自动修复：done=false 不报；回落且原设备回来了 → 带 [改回]，且会议外也提醒
    let progress = st.global_out(|e| selftest_fix_event(e, fix("models_repair", false, None)));
    assert!(feedback_of(&progress).is_none());
    let back =
        st.global_out(|e| selftest_fix_event(e, fix("device_fallback_notice", true, Some(true))));
    let fb = feedback_of(&back).unwrap();
    assert!(fb.revert && fb.body.contains("改回"), "{fb:?}");
    let mut th = Throttle::default();
    assert!(
        fb.always && decide(&mut th, &fb, NO_WINDOW, false, 1).system_notification,
        "改回提示不限会议中"
    );
    r.shutdown();
}

/// 票 76 已定口径：系统原生托盘菜单从未展示，整层删除；图标与 tooltip 仍按真实 `tray_state` 派生。
/// 真实配置 → 真实 `tray_state()` → `icon_spec_of`；tooltip 必须是已翻译的人话（不是 i18n 键名）。
#[tokio::test]
async fn e2e_wiring_tray_icon_and_tooltip_still_follow_state_without_native_menu() {
    use ptt_app::tray::icon_spec_of;
    let r = rig(Opts::default()).await;
    let svc = &r.root.state.services().config;
    svc.set_onboarding(&ob(false)).unwrap();
    let st = r.root.state.tray_state();
    assert!(!st.onboarding.done);
    let (_spec, tip) = icon_spec_of(&st);
    assert!(!tip.trim().is_empty(), "tooltip 不能为空");
    assert!(
        !tip.starts_with("tray."),
        "tooltip 必须走翻译，不能是 i18n 键名：{tip}"
    );
    r.shutdown();
}

/// P2-2：设置里“显示字幕”由关→开才触发立即显示；关→关、开→开、别的键变化都不触发。经真实配置服务取新旧配置。
/// （2026-11-07 起默认开，先显式关掉再打开来覆盖这条转换。）
#[tokio::test]
async fn e2e_wiring_settings_subtitle_switch_on_triggers_show() {
    let r = rig(Opts::default()).await;
    let svc = &r.root.state.services().config;
    let off = svc
        .set_patch(&serde_json::json!({"subtitle": {"enabled": false}}))
        .unwrap();
    let on = svc
        .set_patch(&serde_json::json!({"subtitle": {"enabled": true}}))
        .unwrap();
    let keys = vec!["subtitle.enabled".to_string()];
    assert!(ipc_settings::subtitle_switch_turned_on(&keys, &off, &on));
    assert!(
        !ipc_settings::subtitle_switch_turned_on(&keys, &on, &on),
        "已开→开：不触发"
    );
    assert!(
        !ipc_settings::subtitle_switch_turned_on(&keys, &on, &off),
        "开→关：不触发（走收起分支）"
    );
    assert!(
        !ipc_settings::subtitle_switch_turned_on(&["subtitle.size".to_string()], &off, &on),
        "别的键：不触发"
    );
    r.shutdown();
}
