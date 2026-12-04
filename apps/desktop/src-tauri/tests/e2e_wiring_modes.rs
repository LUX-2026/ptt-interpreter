//! 组合根装配测试·发言两种工作模式（U7b，spec/audio-pipeline.md §15）：真实 `compose` + mock 平台 + 假翻译接口。
//! 模式 A（直说＋按键翻译）/ 模式 B（全自动翻译，含逐句语种旁路与发出前确认窗口）、运行态切换、热键、事件。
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

use std::sync::atomic::Ordering;
use std::time::Duration;

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::wait_until;
use ptt_app::quick_hotkeys::{HK_MUTE, HK_SPEAK_MODE};
use ptt_app::speak::commands as cmds;
use ptt_core::SpeakMode;
use serde_json::json;

fn opts(patch: serde_json::Value, text: &'static str, lang: &'static str) -> Opts {
    Opts {
        patch,
        asr_text: text,
        asr_lang: lang,
        grant_mic: true,
        ..Opts::default()
    }
}

/// `speak_mode_state` 事件序列：(mode, auto_confirm_s)。
fn mode_events(r: &Rig) -> Vec<(String, f64)> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::SpeakModeState(e)) => Some((e.data.mode, e.data.auto_confirm_s)),
            _ => None,
        })
        .collect()
}

fn pass_state(r: &Rig) -> Option<(String, Option<String>)> {
    // 事件只在状态变化时发；N-121 起直通应用一运行就按初始判定常开，没有变化就没有事件，所以无事件时取控制器当前状态。
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::PassthroughState(e)) => Some((e.data.state, e.data.reason)),
            _ => None,
        })
        .next_back()
        .or_else(|| {
            let d =
                ptt_app::ipc_events::PassthroughStateData::from(r.root.state.passthrough_state());
            Some((d.state, d.reason))
        })
}

/// live：经 mock 麦克风送一句话（有声 0.8s + 静音 1.2s（> 0.8s 有效句尾），真实切句器）。
async fn say_one_sentence(r: &Rig) {
    for _ in 0..8 {
        assert!(r.mock.mic.push_samples(vec![0.3; 1_600]));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for _ in 0..12 {
        assert!(r.mock.mic.push_samples(vec![0.0; 1_600]));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn translate_requests(r: &Rig) -> usize {
    // 真实翻译调用只数 POST；预热对 base_url 发 HEAD 只建连（不带 Key/正文，见
    // `genai_backend::warm` 与 `warm_sends_head_without_auth_or_body`），不是翻译调用、不烧配额。
    // 发言开始采集会预热一次，若把 HEAD 计入会把「已是目标语言不翻译」误判成调用过翻译。
    r.srv
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|req| req.method.as_str() == "POST")
        .count()
}

/// 模式 B：不按任何键，会话一开就自动连续监听；说中文 → 翻译 → 克隆声写进虚拟麦；直通强制暂停（live）。
#[tokio::test]
async fn e2e_wiring_mode_b_auto_starts_listening_and_translates_chinese_without_any_key() {
    let r = rig(opts(
        json!({"speak": {"mode": "auto", "confirm": false, "passthrough": "auto"}}),
        "大家好我们开始开会",
        "zh",
    ))
    .await;
    assert!(!r.mock.mic.is_active(), "会话前不开麦");
    r.start_meeting().await;
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "模式 B 会话开始即自动连续采集（无需按键）"
    );
    say_one_sentence(&r).await;
    assert!(
        wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "中文句应被翻译、合成并写进虚拟麦"
    );
    assert!(translate_requests(&r).await >= 1, "中文句走翻译");
    assert!(r.confirm_requests().is_empty(), "无确认窗口时不弹面板");
    assert_eq!(
        pass_state(&r),
        Some(("paused".into(), Some("live".into()))),
        "模式 B 下直通强制暂停（不自环）"
    );
    r.shutdown();
}

/// 模式 B：说英文 → 已是目标语言，不调用翻译，用克隆声合成发出；历史里原文=译文。
#[tokio::test]
async fn e2e_wiring_mode_b_english_sentence_skips_translation_and_is_still_spoken() {
    let r = rig(opts(
        json!({"speak": {"mode": "auto", "confirm": false}}),
        "Let's start the meeting now.",
        "en",
    ))
    .await;
    let sid = r.start_meeting().await;
    assert!(wait_until(8, || r.mock.mic.is_active()).await);
    say_one_sentence(&r).await;
    assert!(
        wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "英文句也要用克隆声合成发出"
    );
    assert_eq!(
        translate_requests(&r).await,
        0,
        "已是目标语言：不调用翻译、不烧配额"
    );
    assert!(
        wait_until(8, || {
            r.rows(sid, ptt_store::ChainKind::Speak)
                .iter()
                .any(|(raw, tr)| {
                    raw == "Let's start the meeting now." && tr.as_deref() == Some(raw.as_str())
                })
        })
        .await,
        "历史记录：原文=译文"
    );
    r.shutdown();
}

/// 模式 B 的发出前确认窗口：句子先进既有确认面板，窗口内虚拟麦无写入，到时自动发出；用户取消则不发声。
#[tokio::test]
async fn e2e_wiring_mode_b_confirm_window_holds_then_auto_sends_and_discard_stays_silent() {
    let r = rig(opts(
        json!({"speak": {"mode": "auto", "confirm": false, "auto_confirm_s": 1.5}}),
        "Let's start the meeting now.",
        "en",
    ))
    .await;
    r.start_meeting().await;
    assert!(wait_until(8, || r.mock.mic.is_active()).await);
    say_one_sentence(&r).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "译文先进确认面板"
    );
    assert_eq!(r.writer.samples.load(Ordering::SeqCst), 0, "窗口内尚未发出");
    assert!(
        wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "不取消就自动发出"
    );

    // 第二句：窗口内取消 → 不发声。（先等第一句播完：live 半双工，播放期间及冷却内麦克风被门控。）
    let mut last = 0;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let now = r.writer.samples.load(Ordering::SeqCst);
        if now == last {
            break;
        }
        last = now;
    }
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let before = r.writer.samples.load(Ordering::SeqCst);
    let n = r.confirm_requests().len();
    say_one_sentence(&r).await;
    assert!(wait_until(8, || r.confirm_requests().len() > n).await);
    cmds::confirm_discard(r.root.speak.as_ref().unwrap(), None);
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        before,
        "取消的句子不得发声"
    );
    r.shutdown();
}

/// 模式 A：按住说中文 → 识别 → 翻译 → 确认面板 → 确认后译音写进虚拟麦；直说期间直通按设置工作；
/// 运行态切到 B 后麦克风自动连续采集、直通暂停，再切回 A 恢复（不重启会话）。
#[tokio::test]
async fn e2e_wiring_mode_a_hold_flow_then_runtime_switch_to_b_and_back() {
    let r = rig(opts(
        json!({"speak": {"passthrough": "auto"}}),
        "大家好我们开始开会",
        "zh",
    ))
    .await;
    r.start_meeting().await;
    assert_eq!(r.root.state.speak_mode_get().mode, "hold", "默认模式 A");

    // —— 模式 A 的按键翻译 ——（直通 auto 使会话中麦克风常开，所以不用 hold_and_speak 的“未按键不开麦”断言）
    assert!(
        wait_until(8, || pass_state(&r).is_some_and(|s| s.0 == "passing")).await,
        "模式 A：直说走原声直通"
    );
    assert!(r.mock.hotkey.press(ptt_app::speak::hotkeys::HK_HOLD, 0));
    for _ in 0..6 {
        r.mock.mic.push_samples(vec![0.3; 1_600]);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(r.mock.hotkey.release(ptt_app::speak::hotkeys::HK_HOLD, 0));
    assert!(
        wait_until(10, || !r.confirm_requests().is_empty()).await,
        "按住说中文 → 确认面板"
    );
    cmds::confirm_send(r.root.speak.as_ref().unwrap(), None, None);
    assert!(
        wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "确认后译音发出"
    );
    assert!(r.wait(r.speak_phase(ptt_app::ipc::PhaseDto::Idle)).await);

    // —— 运行态切到 B ——
    let (d, a) = r.root.state.speak_mode_set(SpeakMode::Auto).unwrap();
    r.emit_applied(&a);
    assert_eq!(d.mode, "auto");
    assert!(
        wait_until(8, || pass_state(&r)
            == Some(("paused".into(), Some("live".into()))))
        .await,
        "切到 B：直通暂停（live）"
    );
    assert_eq!(mode_events(&r).last().map(|m| m.0.as_str()), Some("auto"));
    // 热键 ⌃⌥M 三态循环（V2 G01）：B → 不翻译（直通恢复，原声照常送出）→ A。
    assert!(r.mock.hotkey.press(HK_SPEAK_MODE, 0), "⌃⌥M 必须已注册");
    r.mock.hotkey.release(HK_SPEAK_MODE, 0);
    assert!(
        wait_until(8, || mode_events(&r).last().map(|m| m.0.as_str())
            == Some("off"))
        .await,
        "热键 B→不翻译，事件 speak_mode_state=off"
    );
    assert!(
        wait_until(8, || pass_state(&r).is_some_and(|s| s.0 == "passing")).await,
        "不翻译：直通恢复（原声照常送出）"
    );
    // 再按一次 → 切回 A：事件同步。
    assert!(r.mock.hotkey.press(HK_SPEAK_MODE, 0), "⌃⌥M 必须已注册");
    r.mock.hotkey.release(HK_SPEAK_MODE, 0);
    assert!(
        wait_until(8, || mode_events(&r).last().map(|m| m.0.as_str())
            == Some("hold"))
        .await,
        "热键切回 A，事件 speak_mode_state=hold"
    );
    assert!(
        wait_until(8, || pass_state(&r).is_some_and(|s| s.0 == "passing")).await,
        "切回 A：直通恢复"
    );
    assert_eq!(
        r.root.state.services().config.get().get_str("speak.mode"),
        Some("hold")
    );
    r.shutdown();
}

/// V2-1A（G01/D37）：`speak.mode=off`（真实 `compose()`）→ 无论 `speak.trigger` 取何值都不翻译，直通照常；
/// 按住说话键说一句中文：没有翻译请求、没有确认面板；运行态切到 hold 后同样的操作就会翻译。
#[tokio::test]
async fn e2e_wiring_mode_off_passes_through_and_never_translates_whatever_the_trigger() {
    for trigger in ["hold", "toggle", "live"] {
        let r = rig(opts(
            json!({"speak": {"mode": "off", "trigger": trigger, "passthrough": "auto"}}),
            "大家好我们开始开会",
            "zh",
        ))
        .await;
        r.start_meeting().await;
        assert_eq!(
            r.root.state.speak_mode_get().mode,
            "off",
            "trigger={trigger}"
        );
        assert!(
            wait_until(8, || pass_state(&r).is_some_and(|s| s.0 == "passing")).await,
            "不翻译：原声直通照常（trigger={trigger}）"
        );
        // 按住说话键说一句中文
        r.mock.hotkey.press(ptt_app::speak::hotkeys::HK_HOLD, 0);
        for _ in 0..6 {
            r.mock.mic.push_samples(vec![0.3; 1_600]);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        r.mock.hotkey.release(ptt_app::speak::hotkeys::HK_HOLD, 0);
        say_one_sentence(&r).await;
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(
            translate_requests(&r).await,
            0,
            "mode=off 不翻译（trigger={trigger}）"
        );
        assert!(
            r.confirm_requests().is_empty(),
            "没有确认面板（trigger={trigger}）"
        );
        // （虚拟麦里的样本是直通的原声，不是译音；译音一定要先过确认面板/翻译请求，上面两条已断言为零。）
        if trigger == "hold" {
            // 对照：同一台装配里切到“按键翻译”，同样的操作就会走翻译并出确认面板（证明上面不是链路本身坏了）。
            let (d, a) = r.root.state.speak_mode_set(SpeakMode::Hold).unwrap();
            r.emit_applied(&a);
            assert_eq!(d.mode, "hold");
            assert!(r.mock.hotkey.press(ptt_app::speak::hotkeys::HK_HOLD, 0));
            for _ in 0..6 {
                r.mock.mic.push_samples(vec![0.3; 1_600]);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            assert!(r.mock.hotkey.release(ptt_app::speak::hotkeys::HK_HOLD, 0));
            assert!(
                wait_until(10, || !r.confirm_requests().is_empty()).await,
                "对照：hold 模式下按住说中文 → 确认面板"
            );
        }
        r.shutdown();
    }
}

/// V2-1A（G02）：`hotkeys.mute` 默认空串 = 不注册（⌃⌥M 已是 speak_mode，不得挪用）；设了键位（真实 `compose()`
/// 经热键服务注册）按下 → `cmd.speak.mute_toggle` → 发言静音；再按取消静音；清空后注销。
#[tokio::test]
async fn e2e_wiring_hotkey_mute_is_unset_by_default_and_toggles_speak_mute_when_set() {
    // 默认：不注册
    let r = rig(opts(json!({}), "你好", "zh")).await;
    assert!(
        !r.mock.hotkey.press(HK_MUTE, 0),
        "默认 hotkeys.mute 为空串：不注册任何键"
    );
    assert!(
        !r.root.state.tray_state().hotkeys.contains_key("mute"),
        "未设置时菜单不显示键位文字"
    );
    r.shutdown();
    // 设了键位：注册并生效
    let r = rig(opts(
        json!({"hotkeys": {"mute": "Ctrl+Alt+U"}}),
        "你好",
        "zh",
    ))
    .await;
    let st = &r.root.state;
    assert!(
        r.mock.hotkey.press(HK_MUTE, 0),
        "设了 hotkeys.mute 必须已注册"
    );
    r.mock.hotkey.release(HK_MUTE, 0);
    assert!(
        wait_until(8, || st.tray_state().speak.muted).await,
        "热键经 cmd.speak.mute_toggle 让发言静音"
    );
    assert!(
        st.tray_state().hotkeys.contains_key("mute"),
        "设了键位：菜单显示键位文字"
    );
    assert!(r.mock.hotkey.press(HK_MUTE, 0));
    r.mock.hotkey.release(HK_MUTE, 0);
    assert!(
        wait_until(8, || !st.tray_state().speak.muted).await,
        "再按一次取消静音"
    );
    // 清空 → 注销（经通用 set_config 路径写配置，热键服务随配置重载）
    st.services()
        .config
        .set_patch(&json!({"hotkeys": {"mute": ""}}))
        .unwrap();
    r.shutdown();
}

/// V2-1A（G05）：界面记忆 `ui_state_*` 经真实 `Services::new`（有数据目录）读写 `state.json.ui`：白名单拒未知键、
/// 往返、重启后读回、不进导出（config 里没有这些键）、与 `quick_mru` 同文件互不丢键。
#[tokio::test]
async fn e2e_wiring_ui_state_roundtrips_through_state_json_and_stays_out_of_config_export() {
    let r = rig(Opts {
        bare: true,
        ..opts(json!({}), "你好", "zh")
    })
    .await;
    let svc = r.root.state.services();
    let dir = svc.data_dir.clone().expect("bare 装配有数据目录");
    assert_eq!(svc.ui_state.get(), ptt_core::ui_state::UiState::default());
    // 先让 quick_mru 写一次 state.json，再写 ui：两者都得留下
    svc.quick.touch("scene.a");
    svc.quick.flush();
    let got = svc
        .ui_state
        .set(&json!({"settings_tab": "adv", "close_hint_seen": true, "hints_seen": ["h1"]}))
        .unwrap();
    assert_eq!(got.settings_tab.as_deref(), Some("adv"));
    // 未知键被拒，且不留痕
    let e = svc.ui_state.set(&json!({"tier": "A"})).unwrap_err();
    assert_eq!(e.detail.as_deref(), Some("invalid_key:tier"));
    let text = std::fs::read_to_string(dir.join("state.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["ui"]["settings_tab"], "adv");
    assert!(
        v.get("tier").is_none(),
        "白名单外的键不得借口子写进 state.json"
    );
    assert!(!v["quick_mru"].is_null(), "quick_mru 不被 ui 写入冲掉");
    // “重启”：重新打开服务能读回
    let again =
        ptt_app::composition::ui_state_svc::UiStateService::open(Some(dir.join("state.json")));
    assert_eq!(again.get(), got);
    // 不进 config / 导出
    let exported = svc.config.get().to_json_string();
    for k in [
        "settings_tab",
        "close_hint_seen",
        "wizard_close_hint_seen",
        "last_seen_version",
        "hints_seen",
        "mic_hint_collapsed",
    ] {
        assert!(!exported.contains(k), "config 导出里不得有 ui 记忆键 {k}");
    }
    r.shutdown();
}

/// 切换写盘语义：切到 hold 时旧值 trigger=live/off 同一次写入改回 hold；有效模式兼容旧值 live。
#[tokio::test]
async fn e2e_wiring_mode_set_normalizes_legacy_live_trigger() {
    let r = rig(opts(
        json!({"speak": {"trigger": "live"}}),
        "你好你好你好",
        "zh",
    ))
    .await;
    assert_eq!(
        r.root.state.speak_mode_get().mode,
        "auto",
        "旧值 trigger=live 视为模式 B"
    );
    let (d, _) = r.root.state.speak_mode_set(SpeakMode::Hold).unwrap();
    assert_eq!(d.mode, "hold");
    let cfg = r.root.state.services().config.get();
    assert_eq!(cfg.get_str("speak.trigger"), Some("hold"));
    assert_eq!(cfg.get_str("speak.mode"), Some("hold"));
    r.shutdown();
}

/// U6b N-070：发言模式常驻显示——真实 compose 下，热键 ⌃⌥M 与快捷面板动作（`quick_run` 同一执行器）切换后，
/// `tray_state.speak_mode` 与 `speak_mode_state` 事件两处同步。票 76：原生菜单已删，不再断言菜单勾选。
#[tokio::test]
async fn e2e_wiring_u6b_speak_mode_is_shown_consistently_after_hotkey_and_quick_run() {
    let r = rig(opts(json!({}), "你好你好你好", "zh")).await;
    let st = r.root.state.clone();
    let t0 = st.tray_state();
    assert_eq!(t0.speak_mode, "hold");

    // 热键 ⌃⌥M → B
    assert!(r.mock.hotkey.press(HK_SPEAK_MODE, 0), "⌃⌥M 必须已注册");
    r.mock.hotkey.release(HK_SPEAK_MODE, 0);
    assert!(
        wait_until(8, || st.tray_state().speak_mode == "auto").await,
        "热键后托盘快照同步"
    );
    assert!(
        wait_until(8, || mode_events(&r).last().map(|m| m.0.as_str())
            == Some("auto"))
        .await,
        "事件 speak_mode_state=auto"
    );

    // 快捷面板「按住说话」动作（走 quick_run，与面板/热键同一总线）→ 回到 A，两处仍一致
    let run = st.quick_run("cmd.speak_mode.hold", None);
    assert!(run.result.ok, "{:?}", run.result);
    r.emit_applied(&run.applied);
    assert_eq!(st.tray_state().speak_mode, "hold");
    assert!(
        wait_until(8, || mode_events(&r).last().map(|m| m.0.as_str())
            == Some("hold"))
        .await,
        "事件 speak_mode_state=hold"
    );
    r.shutdown();
}

/// 路径审核 P2：模式 B 下“静音我的发言”会停掉连续监听；用户取消静音（或一键全停后点“恢复输出”）后必须接着听，
/// 否则界面看着是 B、实际不听也无提示。静音/锁定期间仍不得被自动重启。
#[tokio::test]
async fn e2e_wiring_mode_b_resumes_listening_after_unmute_and_after_panic_unlock() {
    let r = rig(opts(
        json!({"speak": {"mode": "auto", "confirm": false}}),
        "大家好我们开始开会",
        "zh",
    ))
    .await;
    r.start_meeting().await;
    assert!(wait_until(8, || r.mock.mic.is_active()).await, "B 自动开始");
    let rt = r.root.speak.as_ref().expect("发言运行时").clone();

    cmds::speak_mute(&rt, true);
    assert!(
        wait_until(8, || !r.mock.mic.is_active()).await,
        "静音：连续监听停止、麦克风关闭"
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!r.mock.mic.is_active(), "静音期间不被自动重启");
    cmds::speak_mute(&rt, false);
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "取消静音后 B 继续连续监听"
    );

    cmds::panic_stop(&rt);
    assert!(
        wait_until(8, || !r.mock.mic.is_active()).await,
        "全停后停止监听"
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!r.mock.mic.is_active(), "全停锁定期间不被自动重启");
    rt.handle.send(ptt_app::speak::Input::OutputUnlock);
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "恢复输出后 B 继续连续监听"
    );
    r.shutdown();
}

/// N-140：模式 B 一键全停（热键，经 AppState 真全停）后不会自动重开听；再按 ⌃⌥X 才恢复连续监听。
#[tokio::test]
async fn e2e_wiring_mode_b_panic_hotkey_stops_listening_until_second_press_resumes() {
    let r = rig(opts(
        json!({"speak": {"mode": "auto", "confirm": false}}),
        "大家好我们开始开会",
        "zh",
    ))
    .await;
    r.start_meeting().await;
    assert!(wait_until(8, || r.mock.mic.is_active()).await, "B 自动开始");
    let hk = ptt_app::speak::hotkeys::HK_PANIC;
    assert!(r.mock.hotkey.press(hk, 0));
    assert!(
        wait_until(8, || !r.mock.mic.is_active()).await,
        "全停后停止监听"
    );
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(!r.mock.mic.is_active(), "全停期间不自动重开");
    assert!(r.mock.hotkey.press(hk, 0));
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "再按 ⌃⌥X：恢复输出并继续连续监听"
    );
    r.shutdown();
}
