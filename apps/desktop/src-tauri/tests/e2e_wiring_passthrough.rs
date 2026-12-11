//! 组合根装配测试·原声直通（U7，spec/audio-pipeline.md §14）：真实 `compose` + mock 平台。
//! 麦克风帧 → 直通引擎 → 唯一的虚拟麦写入者；按发言键同步静音；译音期间互斥；三态/live/演练/自环/权限；全停恢复。
//! 夹具默认把直通关掉（见 common/mod.rs），本文件经 `Opts.patch` 显式设回 `auto`。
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

use ptt_app::ipc::{ChainTag, Outbound};
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::wait_until;
use ptt_app::speak::commands as cmds;
use ptt_app::speak::hotkeys::{HK_HOLD, HK_PANIC};
use ptt_platform::PermKind;
use serde_json::json;

fn auto() -> Opts {
    Opts {
        patch: json!({"speak": {"passthrough": "auto"}}),
        grant_mic: true,
        ..Opts::default()
    }
}

/// 已发出的 `passthrough_state` 事件序列：(state, reason)。
fn states(r: &Rig) -> Vec<(String, Option<String>)> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::PassthroughState(e)) => {
                assert_eq!(e.chain, ChainTag::Speak, "事件必须在 speak 链路");
                Some((e.data.state, e.data.reason))
            }
            _ => None,
        })
        .collect()
}

fn last_state(r: &Rig) -> Option<String> {
    // 事件只在状态变化时发；N-121 起直通应用一运行就按初始判定常开，没有变化就没有事件，所以无事件时取控制器当前状态。
    states(r).last().map(|s| s.0.clone()).or_else(|| {
        Some(
            ptt_app::ipc_events::PassthroughStateData::from(r.root.state.passthrough_state()).state,
        )
    })
}

async fn wait_state(r: &Rig, want: &str) -> bool {
    wait_until(8, || last_state(r).as_deref() == Some(want)).await
}

/// 持续送 100ms 的麦克风帧（每帧 0.3 常数），共 `n` 帧。
async fn speak_frames(r: &Rig, n: usize) {
    for _ in 0..n {
        r.mock.mic.push_samples(vec![0.3; 1_600]);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn written(r: &Rig) -> usize {
    r.writer.samples.load(Ordering::SeqCst)
}

fn config_changed(r: &Rig, patch: serde_json::Value) {
    r.root.state.services().config.set_patch(&patch).unwrap();
    r.root.state.services().pipeline.configure(&r.root.config());
}

// ───────────── 直通开：麦克风帧进虚拟麦，不进识别 ─────────────

#[tokio::test]
async fn e2e_wiring_passthrough_session_opens_mic_and_original_voice_reaches_virtual_mic() {
    // N-121（2026-11-02 已裁定）：直通不需要会话——应用一运行、不开会话，麦克风就常开、原声就进虚拟麦。
    let r = rig(auto()).await;
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "不开会话：直通生效，麦克风常开（隐私口径见 spec §14.9）"
    );
    assert!(wait_state(&r, "passing").await, "不开会话也应是 passing");
    assert_eq!(
        r.root.state.passthrough_state().state_str(),
        "passing",
        "getter 与事件一致"
    );

    assert!(
        wait_until(8, || {
            r.mock.mic.push_samples(vec![0.3; 1_600]);
            written(&r) > 0
        })
        .await,
        "不开会话、不按键直接说话：原声帧应写进虚拟麦"
    );
    assert!(r.opener.opens.load(Ordering::SeqCst) >= 1);
    assert_eq!(
        r.hp_writer.samples.load(Ordering::SeqCst),
        0,
        "直通只写虚拟麦，不回灌耳机"
    );
    // 不按键：帧不得进识别缓冲（无录音相位、无确认请求）
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(r.confirm_requests().is_empty(), "常开的麦克风帧不进识别");
    assert!(
        !r.has(r.speak_phase(ptt_app::ipc::PhaseDto::Capturing)),
        "不按键不进入录音相位"
    );

    // 会话开始/结束只管记录，不改变直通与麦克风
    r.start_meeting().await;
    r.root.state.session_end();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        r.root.state.passthrough_state().state_str(),
        "passing",
        "会话结束不影响直通"
    );
    assert!(r.mock.mic.is_active(), "会话结束不关麦（直通常开）");
    r.shutdown();
}

// ───────────── 按发言键：同步静音、译音期间互斥、播完恢复 ─────────────

#[tokio::test]
async fn e2e_wiring_passthrough_hold_key_mutes_original_then_translation_then_restores() {
    let r = rig(auto()).await;
    let rt = r.root.speak.as_ref().expect("发言运行时").clone();
    r.start_meeting().await;
    assert!(wait_state(&r, "passing").await);
    assert!(
        wait_until(8, || {
            r.mock.mic.push_samples(vec![0.3; 1_600]);
            written(&r) > 0
        })
        .await
    );

    // 按下：直通同步静音（事件先于/不依赖 actor 相位）
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        wait_state(&r, "translating").await,
        "按发言键 → translating"
    );
    assert!(
        wait_until(5, || r.speak_phase_now()
            == ptt_app::ipc::PhaseDto::Capturing)
        .await
    );
    tokio::time::sleep(Duration::from_millis(150)).await; // 让 10ms 淡出尾巴写完
    let frozen = written(&r);
    speak_frames(&r, 6).await; // 按住期间说话：只进识别，不进虚拟麦
    assert_eq!(written(&r), frozen, "按住期间原声 0 写入虚拟麦（无叠加）");
    assert!(r.mock.mic.is_active(), "松开前麦克风开着（识别要用）");

    // 松开 → 识别/翻译/确认 → 合成出声
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    assert!(wait_until(10, || !r.confirm_requests().is_empty()).await);
    assert_eq!(
        written(&r),
        frozen,
        "确认前虚拟麦仍无写入（等待期间同样静音）"
    );
    cmds::confirm_send(&rt, None, None);
    assert!(
        wait_until(15, || written(&r) > frozen).await,
        "译音写进虚拟麦"
    );
    r.settle_idle().await;

    // 全程只有一次 passing→translating→passing，中途没有“误回 passing”
    assert!(
        wait_state(&r, "passing").await,
        "译音播完 + 恢复滞后后回直通"
    );
    let seq: Vec<String> = states(&r).into_iter().map(|s| s.0).collect();
    let tail: Vec<&str> = seq
        .iter()
        .map(String::as_str)
        .skip_while(|s| *s != "translating")
        .collect();
    assert_eq!(tail, vec!["translating", "passing"], "序列：{seq:?}");
    let before = written(&r);
    assert!(
        wait_until(8, || {
            r.mock.mic.push_samples(vec![0.3; 1_600]);
            written(&r) > before
        })
        .await,
        "恢复后原声重新直通"
    );
    r.shutdown();
}

// ───────────── 三态、live、演练、自环、权限 ─────────────

#[tokio::test]
async fn e2e_wiring_passthrough_off_on_auto_switch_via_config_and_one_click_off() {
    let r = rig(auto()).await;
    r.start_meeting().await;
    assert!(wait_state(&r, "passing").await);

    // 一键关闭 = speak.passthrough=off（等同旧行为：不写虚拟麦、不再常开麦克风）
    config_changed(&r, json!({"speak": {"passthrough": "off"}}));
    assert!(wait_state(&r, "off").await);
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "关闭后回到“按住才开”"
    );
    let n = written(&r);
    for _ in 0..5 {
        r.mock.mic.push_samples(vec![0.3; 1_600]);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(written(&r), n, "off：0 写入");

    // 自环风险：auto 暂停并给原因；on 强制开启忽略
    config_changed(&r, json!({"speak": {"passthrough": "auto"}}));
    assert!(wait_state(&r, "passing").await, "恢复自动");
    r.root.state.services().echo_gate.set_listen_self_loop(true);
    assert!(
        wait_until(5, || states(&r).last().is_some_and(
            |s| s.0 == "paused" && s.1.as_deref() == Some("self_loop")
        ))
        .await
    );
    config_changed(&r, json!({"speak": {"passthrough": "on"}}));
    assert!(wait_state(&r, "passing").await, "on 忽略自环风险的自动暂停");
    r.root
        .state
        .services()
        .echo_gate
        .set_listen_self_loop(false);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_passthrough_live_trigger_and_rehearsal_pause_it_and_mic_stays_closed() {
    let r = rig(auto()).await;
    r.start_meeting().await;
    assert!(wait_state(&r, "passing").await);

    // 演练：不得出声给会议
    r.root
        .state
        .services()
        .rehearsal
        .store(true, Ordering::SeqCst);
    assert!(
        wait_until(5, || states(&r).last().is_some_and(
            |s| s.0 == "paused" && s.1.as_deref() == Some("rehearsal")
        ))
        .await
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let n = written(&r);
    speak_frames(&r, 3).await;
    assert_eq!(written(&r), n, "演练中直通 0 写入");
    r.root
        .state
        .services()
        .rehearsal
        .store(false, Ordering::SeqCst);
    assert!(wait_state(&r, "passing").await);

    // live：连续监听无法区分哪些话要翻译 → 强制暂停，麦克风不为直通开
    config_changed(&r, json!({"speak": {"trigger": "live", "confirm": true}}));
    assert!(
        wait_until(5, || states(&r)
            .last()
            .is_some_and(|s| s.0 == "paused" && s.1.as_deref() == Some("live")))
        .await
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_passthrough_without_mic_permission_is_off_with_reason_and_does_not_hammer() {
    // 收回麦克风权限会让后台的 onboarding 重算把 `onboarding.done` 写回 false
    // （spec/ipc/05-wizard-auto.md §34：done = 四项地基全通过，权限/设备事件后重算），
    // 于是 F5 引导门先关、直通只会报 config_off，永远走不到 no_mic。用户侧的等价场景是
    // 「本次已走完引导、运行中权限掉了」：按 spec 的 done-degraded 口径放行本次采集，
    // 才能验证运行中掉权限时的 no_mic 与开麦限流。
    ptt_app::onboarding_runtime::mark_flow_finished();
    let r = rig(Opts {
        grant_mic: false,
        ..auto()
    })
    .await;
    r.mock.perms.revoke(PermKind::Microphone);
    let from = r.events().len();
    r.start_meeting().await;
    // 判定要在 100ms 轮询周期 + 一次开麦失败内完成；10s 足够，超时消息带已见状态便于定位。
    assert!(
        wait_until(10, || states(&r)
            .last()
            .is_some_and(|s| s.0 == "off" && s.1.as_deref() == Some("no_mic")))
        .await,
        "没有麦克风权限 → off/no_mic；10s 后已见状态：{:?}；当前 passthrough={:?} onboarding.done={:?} mic_starts={}",
        states(&r),
        r.root.config().get_str("speak.passthrough"),
        r.root.config().get_bool("onboarding.done"),
        r.mock.mic.start_count()
    );
    // 同一次开麦失败分两条事件上报：`SpeakMicSink::failed` 先 `set_mic_ok(false)`（同步发出上面的状态事件），
    // 再经 `SpeakEvents::error` 发出 `E_PERM_MIC`。两者之间要取配置/状态锁并构造事件，CI 并行跑测试时这段
    // 间隔会被调度放大到毫秒级（run 48071190577 的偶发红），所以错误事件必须像本文件其它错误断言一样单独等，
    // 不能紧跟状态事件的出现立刻断言。
    assert!(
        wait_until(5, || r.has_error(from, "E_PERM_MIC")).await,
        "给出权限错误（限流后至少一次）：5s 后已见事件：{:?}",
        r.errors_since(from)
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        r.mock.mic.start_count() <= 2,
        "失败后不得每个轮询周期都重试开麦：{}",
        r.mock.mic.start_count()
    );
    assert!(!r.mock.mic.is_active());
    r.shutdown();
}

// ───────────── 全停 = 真全停（N-140，用户 2026-11-02 裁定）：原声也停、麦克风释放、手动恢复前不回直通 ─────────────

fn is_paused(r: &Rig, reason: &str) -> bool {
    states(r)
        .last()
        .is_some_and(|s| s.0 == "paused" && s.1.as_deref() == Some(reason))
}

/// 全停后直说英文（未按键）不得恢复；再按 ⌃⌥X 才恢复，原声与麦克风一并回来。
#[tokio::test]
async fn e2e_wiring_passthrough_panic_stop_pauses_original_voice_and_second_hotkey_resumes() {
    let r = rig(auto()).await;
    r.start_meeting().await;
    assert!(wait_state(&r, "passing").await);
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    speak_frames(&r, 3).await;
    assert!(written(&r) > 0, "全停前原声直通");

    assert!(r.mock.hotkey.press(HK_PANIC, 0));
    assert!(r.wait(is_lock(true)).await, "全停：译音输出锁定");
    assert!(
        wait_until(5, || is_paused(&r, "panic")).await,
        "全停：直通 paused(panic)，不是短静音后自行恢复"
    );
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "全停后释放麦克风"
    );
    // 超过恢复滞后与按键兜底：仍不得自行回 passing；直接说话（未按键）原声 0 写入
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let n = written(&r);
    speak_frames(&r, 4).await;
    assert_eq!(written(&r), n, "全停中直说英文：原声 0 写入虚拟麦");
    assert!(is_paused(&r, "panic"), "没有手动恢复就一直保持");
    assert!(!r.mock.mic.is_active(), "直说不会把麦克风重新打开");

    // 再按 ⌃⌥X = 恢复
    assert!(r.mock.hotkey.press(HK_PANIC, 0));
    assert!(r.wait(is_lock(false)).await, "第二次 ⌃⌥X：解除输出锁定");
    assert!(wait_state(&r, "passing").await, "恢复后回直通");
    assert!(
        wait_until(5, || r.mock.mic.is_active()).await,
        "恢复后麦克风重开"
    );
    let n = written(&r);
    assert!(
        wait_until(8, || {
            r.mock.mic.push_samples(vec![0.3; 1_600]);
            written(&r) > n
        })
        .await,
        "恢复后原声再次进入虚拟麦"
    );
    r.shutdown();
}

/// “恢复输出”按钮（`output_unlock`，= `cmd.output.unlock`）同样恢复原声直通。
#[tokio::test]
async fn e2e_wiring_passthrough_panic_stop_resumed_by_output_unlock_button() {
    let r = rig(auto()).await;
    r.start_meeting().await;
    assert!(wait_state(&r, "passing").await);
    assert!(r.mock.hotkey.press(HK_PANIC, 0));
    assert!(wait_until(5, || is_paused(&r, "panic")).await);
    assert!(r.root.state.output_unlock(), "发言运行时在，按钮可用");
    assert!(r.wait(is_lock(false)).await);
    assert!(wait_state(&r, "passing").await, "按钮恢复后回直通");
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    r.shutdown();
}

/// 模式 A：全停后下一次按发言键 = 解除锁定并开始新一句（原声随即走“译音中”，松开后回直通）。
#[tokio::test]
async fn e2e_wiring_passthrough_panic_stop_resumed_by_next_hold_key() {
    let r = rig(auto()).await;
    r.start_meeting().await;
    assert!(wait_state(&r, "passing").await);
    assert!(r.mock.hotkey.press(HK_PANIC, 0));
    assert!(wait_until(5, || is_paused(&r, "panic")).await);
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(r.wait(is_lock(false)).await, "按发言键先解除锁定");
    assert!(
        wait_state(&r, "translating").await,
        "解除后按住期间是译音中（原声静音）"
    );
    assert!(
        wait_until(5, || r.speak_phase_now()
            == ptt_app::ipc::PhaseDto::Capturing)
        .await
    );
    speak_frames(&r, 6).await;
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    assert!(wait_until(10, || !r.confirm_requests().is_empty()).await);
    cmds::confirm_discard(r.root.speak.as_ref().expect("发言运行时"), None);
    assert!(
        wait_until(15, || last_state(&r).as_deref() == Some("passing")).await,
        "这一句结束后回直通"
    );
    r.shutdown();
}

/// 路径审核 P2：“静音我的发言”必须同时让原声不进会议（否则用户以为已静音，原声却照常发出）。
#[tokio::test]
async fn e2e_wiring_passthrough_speak_mute_silences_original_voice_and_releases_mic() {
    let r = rig(auto()).await;
    r.start_meeting().await;
    assert!(wait_state(&r, "passing").await);
    speak_frames(&r, 3).await;
    assert!(written(&r) > 0, "未静音时原声直通");

    cmds::speak_mute(r.root.speak.as_ref().expect("发言运行时"), true);
    assert!(
        wait_until(5, || {
            states(&r)
                .last()
                .is_some_and(|s| s.0 == "paused" && s.1.as_deref() == Some("muted"))
        })
        .await,
        "静音 → paused(muted)"
    );
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "静音期间不为直通开麦"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let n = written(&r);
    speak_frames(&r, 3).await;
    assert_eq!(written(&r), n, "静音中原声 0 写入虚拟麦");

    cmds::speak_mute(r.root.speak.as_ref().expect("发言运行时"), false);
    assert!(wait_state(&r, "passing").await, "取消静音后恢复直通");
    r.shutdown();
}
