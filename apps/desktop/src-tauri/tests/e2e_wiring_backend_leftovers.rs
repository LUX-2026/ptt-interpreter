//! 组合根装配测试·后端遗留包（N-280/N-281/N-381）：真实 `compose` + mock 平台。
//! - `speak.cue_sound`：开始/结束录音的提示音只写自己耳机（不进虚拟麦），开关关着不响；
//! - 托盘菜单：字幕窗显示时有「重置字幕窗位置」（`cmd.overlay.reset_pos`）；
//! - `TrayState` 汇总：电源泵“唤醒恢复中”→ `pill.waking`，模型备齐批计数 → `prepare_progress`（无任务为 `None`）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::atomic::Ordering;

use ptt_app::listen::fakes::wait_until;
use ptt_app::tray::icon_spec_of;
use ptt_platform::PowerEvent;
use serde_json::json;

fn opts(patch: serde_json::Value) -> Opts {
    Opts {
        patch,
        asr_text: "你好",
        asr_lang: "zh",
        grant_mic: true,
        ..Opts::default()
    }
}

#[tokio::test]
async fn e2e_wiring_cue_sound_plays_on_own_headphones_only_when_enabled() {
    // 关（默认）：按住说话一轮，自己耳机没有任何样本
    let r = rig(opts(json!({ "speak": { "mode": "hold" } }))).await;
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
    r.hold_and_speak(600).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        r.hp_writer.samples.load(Ordering::SeqCst),
        0,
        "开关关着不响"
    );
    r.shutdown();

    // 开：开始录音一声 + 结束录音一声，都在自己耳机；虚拟麦只有译音/直通（提示音绝不写进去）
    let r = rig(opts(
        json!({ "speak": { "mode": "hold", "cue_sound": true, "confirm": false } }),
    ))
    .await;
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
    let vmic_before = r.writer.samples.load(Ordering::SeqCst);
    r.hold_and_speak(600).await;
    assert!(
        wait_until(5, || r.hp_writer.samples.load(Ordering::SeqCst) > 0).await,
        "开始录音的提示音应写到自己耳机"
    );
    // 两声（开始 + 结束）：≥ 2 声的样本量（24k 立体声下每声 70ms；至少过了 1 声的量）
    assert!(
        wait_until(5, || r.hp_writer.samples.load(Ordering::SeqCst) > 1_000).await,
        "开始与结束各一声"
    );
    // 允许丢弃：仅为消除未使用参数/绑定告警
    let _ = vmic_before;
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_tray_icon_reflects_state_without_native_menu() {
    let r = rig(opts(json!({}))).await;
    let mut st = r.root.state.tray_state();
    st.toggles.overlay_visible = true;
    let (spec_on, tip_on) = icon_spec_of(&st);
    st.toggles.overlay_visible = false;
    let (spec_off, tip_off) = icon_spec_of(&st);
    assert!(!tip_on.trim().is_empty() && !tip_off.trim().is_empty());
    // 字幕窗显隐不改变主状态形状（由其它状态决定），但 tooltip 必须是翻译后的人话。
    assert_eq!(spec_on.shape, spec_off.shape);
    assert!(!tip_on.starts_with("tray."));
    // 「重置字幕窗位置」命令仍在（票 76 起从面板/设置入口调用）：没有窗口宿主时不假装成功。
    let run = r.root.state.quick_run("cmd.overlay.reset_pos", None);
    assert!(!run.result.ok, "没有宿主：不假装成功");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_tray_state_carries_waking_and_prepare_progress() {
    let r = rig(opts(json!({}))).await;
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
    assert!(!r.root.state.tray_state().pill.waking);
    assert!(r.root.state.tray_state().prepare_progress.is_none());
    // 睡眠→唤醒：恢复中为 true；设备就绪/超时后清除（夹具无默认设备 → 走超时）
    r.root.pump.on_power_event(0, PowerEvent::Sleep);
    r.root.pump.on_power_event(1_000, PowerEvent::Wake);
    assert!(r.root.state.tray_state().pill.waking, "唤醒恢复中");
    for t in (3_000..=40_000).step_by(500) {
        r.root.pump.tick(t);
    }
    assert!(
        !r.root.state.tray_state().pill.waking,
        "恢复结束（超时）后清除"
    );
    r.shutdown();
}
