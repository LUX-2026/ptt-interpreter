//! 组合根装配测试·全停与恢复还原（V2-1C-b，G08/G12/G50）：真实 `compose` + mock 平台。
//! 全停 = 停记录 + 快照 `prev{mode,record,listen_visible}`；恢复（命令 / ⌃⌥X 再按 / 下一次说话键 / 打字发送）一次还原；
//! `TrayState.stopped`；全停期间 `selftest_gate` 拒绝；`mute_state` 事件；新 `quick_run` id。夹具见 common/mod.rs。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use ptt_app::composition::quick_svc::QuickHost;
use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until};
use ptt_app::speak::hotkeys::{HK_HOLD, HK_PANIC};
use serde_json::json;

fn boot(r: &Rig) {
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
}

fn mode(r: &Rig) -> String {
    r.root
        .state
        .services()
        .config
        .get()
        .get_str("speak.mode")
        .unwrap_or("?")
        .to_string()
}

/// 可观察的字幕窗宿主：`visible` 随 `toggle_overlay` 翻转。
struct VisHost(AtomicBool);
impl QuickHost for VisHost {
    fn overlay_visible(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    fn toggle_overlay(&self) -> Result<(), String> {
        self.0.fetch_xor(true, Ordering::SeqCst);
        Ok(())
    }
    fn unlock_overlay(&self) -> Result<(), String> {
        Ok(())
    }
}

fn toast_has(r: &Rig, text: &str) -> bool {
    r.has(|o| matches!(o, Outbound::QuickToast(t) if t.text.contains(text)))
}

// ───────────── ① 全停停记录并快照，恢复一次还原 ─────────────

#[tokio::test]
async fn e2e_wiring_stop_panic_stops_record_and_resume_restores_prev_in_one_go() {
    let r = rig(Opts::default()).await; // 夹具默认发言方式 hold
    let host = Arc::new(VisHost(AtomicBool::new(true)));
    r.root.state.services().quick.set_host(host.clone());
    boot(&r);
    let (_, a) = r.root.state.record_set(true).unwrap();
    r.emit_applied(&a);
    assert!(r.root.state.record_state().on);

    let a = r.root.state.panic_stop();
    r.emit_applied(&a);
    assert!(r.wait(is_lock(true)).await, "发言侧宣告锁定");
    assert!(r.root.state.stopped());
    assert!(!r.root.state.record_state().on, "全停额外停记录");
    assert!(r.root.state.tray_state().stopped, "TrayState.stopped");
    assert!(r.root.state.tray_state().pill.stopped);
    assert!(!r.root.state.tray_state().record_on);

    // 全停期间用户改了发言方式、藏了字幕：恢复要还原到全停前
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"speak": {"mode": "off"}}))
        .unwrap();
    host.0.store(false, Ordering::SeqCst);

    let (res, a) = r.root.state.panic_resume();
    r.emit_applied(&a);
    assert!(res.resumed);
    let prev = res.prev.expect("有快照");
    assert_eq!(
        (prev.mode.as_str(), prev.record, prev.listen_visible),
        ("hold", true, true)
    );
    assert!(r.wait(is_lock(false)).await, "恢复后解锁");
    assert!(!r.root.state.stopped());
    assert_eq!(mode(&r), "hold", "发言方式还原");
    assert!(r.root.state.record_state().on, "记录还原（新的一条）");
    assert!(host.0.load(Ordering::SeqCst), "字幕可见性还原");
    // 快照已清：再恢复 = 无事发生
    assert!(!r.root.state.panic_resume().0.resumed);
    r.root.state.session_end();
    r.shutdown();
}

// ───────────── ①b 全停停旁听（2026-11-29 裁定）：停采集与识别、字幕窗保持打开显示已全停、恢复后旁听重新开始 ─────────────

#[tokio::test]
async fn e2e_wiring_stop_full_stop_halts_listen_keeps_subtitle_window_and_restarts_on_resume() {
    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        patch: json!({"listen": {"enabled": true}}),
        ..Opts::default()
    })
    .await;
    let host = Arc::new(VisHost(AtomicBool::new(true)));
    r.root.state.services().quick.set_host(host.clone());
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "旁听应在跑"
    );
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_))))
            .await,
        "全停前旁听应出字幕"
    );
    let subs = |r: &Rig| {
        r.events()
            .iter()
            .filter(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_))))
            .count()
    };
    let before = subs(&r);

    // 全停：停采集、锁定输出；字幕窗不关闭，托盘/胶囊显示已全停
    let a = r.root.state.panic_stop();
    r.emit_applied(&a);
    assert!(r.wait(is_lock(true)).await, "发言侧宣告锁定");
    assert!(
        wait_until(5, || !r.mock.capture.is_active()).await,
        "全停必须停采集"
    );
    assert!(
        r.root.state.tray_state().pill.stopped,
        "字幕窗/胶囊显示已全停"
    );
    assert!(host.0.load(Ordering::SeqCst), "字幕窗保持打开");

    // 全停期间说话：不识别、不出字幕
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(subs(&r), before, "全停期间不得再出字幕");
    assert!(!r.mock.capture.is_active(), "全停期间不得拉起采集");

    // 恢复：按既有规则重新开始旁听，无需用户手动重开
    let (res, a) = r.root.state.panic_resume();
    r.emit_applied(&a);
    assert!(res.resumed);
    assert!(r.wait(is_lock(false)).await, "恢复后解锁");
    assert!(
        wait_until(5, || !r.root.state.tray_state().pill.stopped).await,
        "恢复后胶囊不再显示已全停"
    );
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "恢复后旁听应重新开始采集"
    );
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(8, || subs(&r) > before).await,
        "恢复后旁听应重新出字幕"
    );
    r.root.state.session_end();
    r.shutdown();
}

// ───────────── ② 默认「不翻译」下全停也保持到明确恢复（不再立即解锁） ─────────────

#[tokio::test]
async fn e2e_wiring_stop_in_off_mode_stays_stopped_until_resumed() {
    let r = rig(Opts {
        patch: json!({"speak": {"mode": "off"}}),
        ..Opts::default()
    })
    .await;
    boot(&r);
    let a = r.root.state.panic_stop();
    r.emit_applied(&a);
    assert!(r.wait(is_lock(true)).await);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(r.root.state.stopped(), "off 模式也保持全停，直到恢复");
    // 全停期间自测被拒
    assert_eq!(r.root.state.selftest_gate(), Err("stopped"));
    let (res, a) = r.root.state.panic_resume();
    r.emit_applied(&a);
    assert!(res.resumed);
    assert!(wait_until(5, || !r.root.state.stopped()).await);
    assert_eq!(r.root.state.selftest_gate(), Ok(()));
    r.shutdown();
}

// ───────────── ③ ⌃⌥X 再按 / 下一次说话键 = 恢复并还原 ─────────────

#[tokio::test]
async fn e2e_wiring_stop_second_panic_hotkey_resumes_and_restores_record() {
    let r = rig(Opts::default()).await;
    boot(&r);
    let (_, a) = r.root.state.record_set(true).unwrap();
    r.emit_applied(&a);
    assert!(r.mock.hotkey.press(HK_PANIC, 0));
    assert!(r.wait(is_lock(true)).await);
    assert!(!r.root.state.record_state().on);
    assert!(r.mock.hotkey.press(HK_PANIC, 0), "再按 = 恢复");
    assert!(r.wait(is_lock(false)).await);
    assert!(r.root.state.record_state().on, "⌃⌥X 再按还原记录");
    assert!(toast_has(&r, "恢复"));
    r.root.state.session_end();
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_stop_next_speak_key_resumes_restores_and_toasts() {
    let r = rig(Opts::default()).await;
    boot(&r);
    let (_, a) = r.root.state.record_set(true).unwrap();
    r.emit_applied(&a);
    let a = r.root.state.panic_stop();
    r.emit_applied(&a);
    assert!(r.wait(is_lock(true)).await);
    assert!(!r.root.state.record_state().on);
    // 下一次说话键：发言 actor 自行解锁（既有行为）；还原由锁定钩子完成
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(r.wait(is_lock(false)).await);
    assert!(
        wait_until(5, || r.root.state.record_state().on).await,
        "说话键恢复也一次还原记录"
    );
    assert!(toast_has(&r, "已从全停恢复"), "提示“已从全停恢复”");
    r.mock.hotkey.release(HK_HOLD, 0);
    r.root.state.session_end();
    r.shutdown();
}

// ───────────── ④ quick_run 新 id ─────────────

#[tokio::test]
async fn e2e_wiring_stop_quick_run_new_ids() {
    let r = rig(Opts::default()).await;
    boot(&r);
    // cmd.record.toggle：开 → 关（回执）
    let run = r.root.state.quick_run("cmd.record.toggle", None);
    r.emit_applied(&run.applied);
    assert!(r.root.state.record_state().on);
    assert!(run.result.toast.unwrap().text.contains("开始记录"));
    let run = r.root.state.quick_run("cmd.record.toggle", None);
    r.emit_applied(&run.applied);
    assert!(!r.root.state.record_state().on);
    assert!(run.result.toast.unwrap().text.contains("没有可保存"));
    // cmd.speak_mode.off（既有，登记断言）
    let run = r.root.state.quick_run("cmd.speak_mode.off", None);
    r.emit_applied(&run.applied);
    assert_eq!(mode(&r), "off");
    // cmd.window.prep / diag：打开主窗口 prep 页（diag 带 selftest=run）
    let o = r
        .root
        .state
        .quick_run("cmd.window.prep", None)
        .result
        .open
        .unwrap();
    assert_eq!((o.window.as_str(), o.route.as_str()), ("main", "prep"));
    let o = r
        .root
        .state
        .quick_run("cmd.window.diag", None)
        .result
        .open
        .unwrap();
    assert_eq!(o.route, "prep?selftest=run");
    // cmd.stop.resume：没在全停 → 提示；全停后 → 恢复
    assert!(r
        .root
        .state
        .quick_run("cmd.stop.resume", None)
        .result
        .toast
        .is_some());
    let a = r.root.state.panic_stop();
    r.emit_applied(&a);
    assert!(r.wait(is_lock(true)).await);
    let run = r.root.state.quick_run("cmd.stop.resume", None);
    r.emit_applied(&run.applied);
    assert!(wait_until(5, || !r.root.state.stopped()).await);
    // 旧 cmd.output.unlock 仍可用
    let a = r.root.state.panic_stop();
    r.emit_applied(&a);
    assert!(r.wait(is_lock(true)).await);
    let run = r.root.state.quick_run("cmd.output.unlock", None);
    r.emit_applied(&run.applied);
    assert!(wait_until(5, || !r.root.state.stopped()).await);
    r.shutdown();
}

// ───────────── ⑤ G50 mute_state ─────────────

#[tokio::test]
async fn e2e_wiring_stop_mute_state_event_follows_speak_mute() {
    let r = rig(Opts::default()).await;
    boot(&r);
    r.root.state.speak_mute(true).unwrap();
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::MuteState(e)) if e.data.on))
            .await,
        "静音开 → mute_state{{on:true}}"
    );
    assert!(r.root.state.tray_state().pill.muted);
    r.root.state.speak_mute(false).unwrap();
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::MuteState(e)) if !e.data.on))
            .await
    );
    r.shutdown();
}
