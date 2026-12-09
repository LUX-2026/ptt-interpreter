//! 组合根装配测试·同室收音（ADR-0023）：票 A1 发言互斥；票 A2 房间麦采集（配置 UID 启动、同一字幕链路、
//! 缺失/无权限如实报错且不回落、热切换回到系统声音）；票 A3 `both` 合流去重与噪声门。听源界面（A4）不在本票。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ptt_app::ipc::{Outbound, PhaseDto};
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until};
use ptt_app::listen::ports::{AsrFactory, AsrOut, ListenAsr, VadFactory};
use ptt_app::speak::hotkeys::HK_HOLD;
use ptt_asr::AsrError;
use ptt_audio::{VadEngine, VadError};
use ptt_platform::{DeviceId, PermKind as PlatformPermKind, PermState};
use serde_json::json;

fn busy(reason: &'static str) -> impl Fn(&Outbound) -> bool {
    move |o| matches!(o, Outbound::Ui(UiOut::HotkeyBusy(e)) if e.data.reason == reason)
}

fn error_code(code: &'static str) -> impl Fn(&Outbound) -> bool {
    move |o| matches!(o, Outbound::Error(e) if e.data.code == code)
}

/// 发言用按住说话、直通关，确保麦克风只可能由发言采集打开。
fn speak_patch(source: &str, room_mic: Option<&str>) -> serde_json::Value {
    let mut listen = json!({"source": source});
    if let Some(uid) = room_mic {
        listen["room_mic"] = json!(uid);
    }
    json!({
        "speak": {"mode": "hold", "passthrough": "off"},
        "link": {"listen": listen},
    })
}

async fn rig_with(patch: serde_json::Value) -> Rig {
    common::rig(Opts {
        grant_mic: true,
        patch,
        ..Opts::default()
    })
    .await
}

/// 同室收音的听源补丁（旁听开着，才能断言“同一字幕链路”）。
fn listen_patch(source: &str, room_mic: Option<&str>) -> serde_json::Value {
    let mut listen = json!({"source": source});
    if let Some(uid) = room_mic {
        listen["room_mic"] = json!(uid);
    }
    json!({
        "speak": {"mode": "hold", "passthrough": "off"},
        "listen": {"enabled": true},
        "link": {"listen": listen},
    })
}

fn boot(r: &Rig) {
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
}

#[tokio::test]
async fn e2e_wiring_room_source_rejects_hold_and_never_opens_mic() {
    for (source, mic, reason) in [
        ("room", Some("uid-room"), "room_mic"),
        ("both", Some("uid-room"), "room_mic"),
        ("room", None, "room_mic_unset"),
    ] {
        let r = rig_with(speak_patch(source, mic)).await;
        assert_eq!(
            r.root.config().get_str("link.listen.source"),
            Some(source),
            "配置真值已读入"
        );
        assert!(r.mock.hotkey.press(HK_HOLD, 0), "发言键已注册");
        r.mock.hotkey.release(HK_HOLD, 0);
        assert!(
            r.wait(busy(reason)).await,
            "{source}/{mic:?} 应给 hotkey_busy{{{reason}}}"
        );
        assert!(!r.mock.mic.is_active(), "{source}/{mic:?} 不得开麦");
        assert!(
            matches!(r.last_speak_phase(), None | Some(PhaseDto::Idle)),
            "状态如实：从未离开空闲（last={:?}）",
            r.last_speak_phase()
        );
        assert!(
            !r.has(r.speak_phase(PhaseDto::Capturing)),
            "{source}/{mic:?} 从未进入录音"
        );
        r.shutdown();
    }
}

#[tokio::test]
async fn e2e_wiring_system_source_keeps_speak_working() {
    let r = rig_with(speak_patch("system", None)).await;
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        r.wait(r.speak_phase(PhaseDto::Capturing)).await,
        "system 下照常录音"
    );
    assert!(r.mock.mic.is_active(), "system 下开麦");
    r.mock.hotkey.release(HK_HOLD, 0);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_listen_source_switch_applies_without_restart() {
    let r = rig_with(speak_patch("system", None)).await;
    // 切到房间麦：下一次按键即被拒，不需要重启。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"listen": {"source": "room", "room_mic": "uid-room"}}}))
        .unwrap();
    r.root.state.services().pipeline.configure(&r.root.config());
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    r.mock.hotkey.release(HK_HOLD, 0);
    assert!(r.wait(busy("room_mic")).await, "切到 room 后按发言键被拒");
    assert!(!r.mock.mic.is_active(), "被拒不开麦");
    tokio::time::sleep(Duration::from_millis(400)).await;

    // 切回系统声音：立即恢复原行为。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"listen": {"source": "system"}}}))
        .unwrap();
    r.root.state.services().pipeline.configure(&r.root.config());
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        r.wait(r.speak_phase(PhaseDto::Capturing)).await,
        "切回 system 后恢复录音"
    );
    r.mock.hotkey.release(HK_HOLD, 0);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_off_mode_prompt_is_not_opened_while_room_listening() {
    let mut patch = speak_patch("room", Some("uid-room"));
    patch["speak"]["mode"] = json!("off");
    let r = rig_with(patch).await;
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    r.mock.hotkey.release(HK_HOLD, 0);
    assert!(r.wait(busy("room_mic")).await);
    assert!(
        !r.has(|o| matches!(o, Outbound::Ui(UiOut::SpeakOffPrompt(e)) if e.data.show)),
        "同室收音下不该打开关闭态三选一面板"
    );
    assert!(!r.mock.mic.is_active(), "被拒不开麦");
    r.shutdown();
}

// ───────────── 票 A2：房间麦作为旁听采集源 ─────────────

#[tokio::test]
async fn e2e_wiring_room_listen_opens_configured_device_and_uses_the_same_subtitle_chain() {
    let r = common::rig(Opts {
        grant_mic: true,
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        patch: listen_patch("room", Some("uid-room")),
        ..Opts::default()
    })
    .await;
    boot(&r);
    assert!(
        wait_until(5, || r.mock.room_mic.is_active()).await,
        "听源 room 应按配置启动房间麦"
    );
    assert_eq!(
        r.mock.room_mic.devices(),
        vec![Some(DeviceId("uid-room".into()))],
        "只按配置 UID 打开设备，绝不回落到系统默认输入（票 80）"
    );
    assert!(!r.mock.capture.is_active(), "room 下不得开系统声音 tap");
    assert!(!r.mock.mic.is_active(), "发言麦不得被旁听占用");
    r.play_room_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.translated.as_deref() == Some("Translated text"))).await,
        "房间麦帧走同一条 VAD/识别/翻译/字幕链路"
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_room_listen_aec_switch_reaches_platform_capture() {
    // AC2-a 第 2 条：`link.listen.aec` 必须经 actor 的 MicOpts 真正到达平台采集。
    for (on, want) in [(true, true), (false, false)] {
        let mut patch = listen_patch("room", Some("uid-room"));
        patch["link"]["listen"]["aec"] = json!(on);
        let r = common::rig(Opts {
            grant_mic: true,
            asr_text: "Hello everyone this meeting starts now",
            asr_lang: "en",
            patch,
            ..Opts::default()
        })
        .await;
        boot(&r);
        assert!(
            wait_until(5, || r.mock.room_mic.is_active()).await,
            "aec={on}：听源 room 应按配置启动房间麦"
        );
        assert_eq!(
            r.mock.room_mic.aec_mode(),
            want,
            "aec={on}：开关值必须到达平台采集"
        );
        // 开关两种取值都要真正走到译文定稿：AEC 只改采集链，后面的 VAD/识别/翻译必须照常。
        r.play_room_meeting(&tone_stream(1, 1000, 1000)).await;
        assert!(
            r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.translated.as_deref() == Some("Translated text"))).await,
            "aec={on}：房间麦帧应经同一条链路出译文定稿"
        );
        r.shutdown();
    }
}

#[tokio::test]
async fn e2e_wiring_room_listen_without_device_reports_unset_and_never_opens_any_input() {
    let r = common::rig(Opts {
        grant_mic: true,
        patch: listen_patch("room", None),
        ..Opts::default()
    })
    .await;
    boot(&r);
    assert!(
        r.wait(error_code("E_LISTEN_ROOM_UNSET")).await,
        "未选房间麦应如实报 E_LISTEN_ROOM_UNSET"
    );
    assert_eq!(r.mock.room_mic.start_count(), 0, "绝不以默认输入开设备");
    assert!(!r.mock.room_mic.is_active());
    assert!(!r.mock.capture.is_active(), "也不回落系统声音");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_room_listen_permission_denied_reports_room_perm() {
    let r = common::rig(Opts {
        grant_mic: true,
        patch: listen_patch("room", Some("uid-room")),
        ..Opts::default()
    })
    .await;
    r.mock
        .perms
        .set_state(PlatformPermKind::Microphone, PermState::Denied);
    boot(&r);
    assert!(
        r.wait(error_code("E_LISTEN_ROOM_PERM")).await,
        "麦克风权限被拒应报 E_LISTEN_ROOM_PERM（不是 E_PERM_MIC）"
    );
    assert_eq!(r.mock.room_mic.start_count(), 0, "被拒不开设备");
    assert!(!r.mock.capture.is_active(), "不回落系统声音");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_listen_source_switches_room_to_system_without_restart() {
    let r = common::rig(Opts {
        grant_mic: true,
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        patch: listen_patch("room", Some("uid-room")),
        ..Opts::default()
    })
    .await;
    boot(&r);
    assert!(
        wait_until(5, || r.mock.room_mic.is_active()).await,
        "先跑房间麦"
    );
    // 切回系统声音：没有在途句 → 句边界立即成立，采集重建为系统 tap。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"listen": {"source": "system"}}}))
        .unwrap();
    r.root.state.services().pipeline.configure(&r.root.config());
    assert!(
        wait_until(5, || r.mock.capture.is_active()
            && !r.mock.room_mic.is_active())
        .await,
        "切回 system 后重建为系统 tap 并关掉房间麦"
    );
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.translated.as_deref() == Some("Translated text"))).await,
        "切回系统声音后字幕链路照常"
    );
    r.shutdown();
}

// ───────────── 票 A3：both 合流去重与自适应噪声门 ─────────────

/// 计数识别引擎：噪声门用例证明“一个识别请求都没发”，去重用例证明“房间副本真的进了识别才被摘除”。
struct CountAsr {
    text: &'static str,
    calls: Arc<AtomicU32>,
}

impl ListenAsr for CountAsr {
    fn transcribe(&mut self, _: &[f32], _: u32) -> Result<AsrOut, AsrError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(AsrOut {
            text: self.text.into(),
            lang: None,
        })
    }
}

struct CountAsrFactory {
    text: &'static str,
    calls: Arc<AtomicU32>,
}

impl AsrFactory for CountAsrFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
        Ok(Box::new(CountAsr {
            text: self.text,
            calls: Arc::clone(&self.calls),
        }))
    }
}

/// 门限很低的 VAD：没有噪声门时 0.003 的环境底噪也会被判成语音（用来证明门真的生效）。
struct QuietVad;

impl VadEngine for QuietVad {
    fn frame_len(&self) -> usize {
        512
    }
    fn probability(&mut self, frame: &[f32]) -> Result<f32, VadError> {
        let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
        Ok(if rms > 0.002 { 0.95 } else { 0.02 })
    }
}

struct QuietVadFactory;

impl VadFactory for QuietVadFactory {
    fn create(&self) -> Result<Box<dyn VadEngine + Send>, VadError> {
        Ok(Box::new(QuietVad))
    }
}

#[tokio::test]
async fn e2e_wiring_both_legs_hearing_the_same_sentence_show_it_once_and_store_it_once() {
    let calls = Arc::new(AtomicU32::new(0));
    let r = common::rig(Opts {
        grant_mic: true,
        asr: Some(Arc::new(CountAsrFactory {
            text: "Hello everyone this meeting starts now",
            calls: Arc::clone(&calls),
        })),
        patch: listen_patch("both", Some("uid-both")),
        ..Opts::default()
    })
    .await;
    boot(&r);
    assert!(
        wait_until(5, || r.mock.capture.is_active()
            && r.mock.room_mic.is_active())
        .await,
        "both 应同时起系统声音主腿与房间麦影子腿"
    );
    let sid = r.root.state.session_start().unwrap().0;
    // 同一句话先由系统腿听到、再由房间腿听到。
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_))))
            .await,
        "系统腿先出定稿"
    );
    r.play_room_meeting(&tone_stream(1, 1000, 1000)).await;
    // 等过房间腿的去重保持窗口（Cicada EchoMatch HOLD=2.5s）与翻译返回。
    tokio::time::sleep(Duration::from_millis(3000)).await;
    assert!(
        calls.load(Ordering::SeqCst) >= 2,
        "房间副本必须真的走过识别、再去重摘除（实际 {} 次识别）",
        calls.load(Ordering::SeqCst)
    );
    assert_eq!(
        r.listen_finals().len(),
        1,
        "两路同句只能有一条可见定稿；实际 {:?}",
        r.listen_finals()
    );
    assert_eq!(
        r.rows(sid, ptt_store::ChainKind::Listen).len(),
        1,
        "被抑制的房间副本不得落库；实际 {:?}",
        r.rows(sid, ptt_store::ChainKind::Listen)
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_both_room_noise_under_the_adaptive_gate_never_reaches_asr() {
    let calls = Arc::new(AtomicU32::new(0));
    let r = common::rig(Opts {
        grant_mic: true,
        asr: Some(Arc::new(CountAsrFactory {
            text: "room noise",
            calls: Arc::clone(&calls),
        })),
        vad: Some(Arc::new(QuietVadFactory)),
        patch: listen_patch("both", Some("uid-both")),
        ..Opts::default()
    })
    .await;
    boot(&r);
    assert!(
        wait_until(5, || r.mock.capture.is_active()
            && r.mock.room_mic.is_active())
        .await,
        "both 应同时起两条腿"
    );
    // 5s 稳态底噪（RMS 0.003）：自适应门限（热身 0.004 → 2×0.003=0.006）把它整段置零。
    r.play_room_meeting(&vec![0.003; 16_000 * 5]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0, "噪声不得触发识别");
    assert!(
        r.listen_finals().is_empty(),
        "噪声不得产生字幕；实际 {:?}",
        r.listen_finals()
    );
    // 门限之上的房间语音照常识别（证明链路没被门整体堵死）。
    r.play_room_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || !r.listen_finals().is_empty()).await,
        "门限之上的语音必须放行；实际 {:?}",
        r.listen_finals()
    );
    assert!(calls.load(Ordering::SeqCst) >= 1);
    r.shutdown();
}
