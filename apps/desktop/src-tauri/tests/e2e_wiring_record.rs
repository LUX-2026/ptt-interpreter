//! 组合根装配测试·常开旁听与记录解耦（V2-1C-a，G07/G19）：真实 `compose` + mock 平台。
//! 应用启动（`listen_boot`）后不开记录也有字幕、库里没有新行；记录只管落库；`speak.mode=off` + 记录开 → “我”的话入库，记录关 → 不识别；
//! 记录起止不打断旁听；`record_set(false)` 回执；旧 `session_start/end` 仍可用。夹具见 common/mod.rs。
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

use std::time::Duration;

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until};
use ptt_store::ChainKind;
use serde_json::json;

fn sessions(r: &Rig) -> usize {
    r.root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_sessions()
        .len()
}

fn record_events(r: &Rig) -> Vec<(bool, Option<u32>)> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::RecordChanged(e)) => Some((e.data.on, e.data.count)),
            _ => None,
        })
        .collect()
}

fn boot(r: &Rig) {
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
}

// ───────────── ① 启动即旁听，不开记录也有字幕、库不新增行 ─────────────

#[tokio::test]
async fn e2e_wiring_record_boot_without_record_has_subtitles_and_creates_no_db_rows() {
    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;
    assert!(!r.mock.capture.is_active(), "boot 之前不采集");
    boot(&r);
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "应用启动即起旁听采集（不 record_set）"
    );
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.translated.as_deref() == Some("Translated text")))
            .await,
        "无记录也出字幕（含译文）"
    );
    assert_eq!(sessions(&r), 0, "没有记录 = 库里没有任何会话行");
    assert!(!r.root.state.record_state().on);
    assert_eq!(r.root.state.snapshot().session_id, None);
    assert!(
        !r.root.state.tray_inputs().meeting_active(),
        "旁听常开不等于在开会：退出不需要确认"
    );
    assert!(r.root.state.activity_active(), "字幕收听开 = 活动中（D57）");
    r.shutdown();
}

// ───────────── ② 记录区间 = 一条历史；记录起止不打断旁听；回执 ─────────────

#[tokio::test]
async fn e2e_wiring_record_interval_saves_one_history_and_keeps_listening() {
    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;
    boot(&r);
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    // 记录开之前的一句：只在内存
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_))))
            .await
    );
    assert_eq!(sessions(&r), 0);

    let (res, a) = r.root.state.record_set(true).unwrap();
    r.emit_applied(&a);
    let rid = res.record_id.expect("开记录返回 record_id");
    assert_eq!(sessions(&r), 1);
    assert!(r.root.state.record_state().on);
    assert!(
        r.root.state.tray_inputs().meeting_active(),
        "记录中退出需确认"
    );
    // 再开一次：幂等
    let (again, _) = r.root.state.record_set(true).unwrap();
    assert_eq!(again.record_id, Some(rid));
    assert_eq!(sessions(&r), 1);
    // 记录开始不重置旁听：采集仍在
    assert!(r.mock.capture.is_active());

    let before = r.finals().len();
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(8, || r.finals().len() > before).await,
        "记录开着继续出字幕"
    );
    assert!(
        wait_until(5, || !r.rows(rid, ChainKind::Listen).is_empty()).await,
        "记录区间内的句子入库"
    );

    let (res, a) = r.root.state.record_set(false).unwrap();
    r.emit_applied(&a);
    assert!(res.count.unwrap() >= 1, "回执：已保存句数");
    assert!(res.duration_s.is_some());
    assert!(!r.root.state.record_state().on);
    assert_eq!(sessions(&r), 1, "历史保留一条");
    // 记录结束后旁听照常：采集不停，字幕继续，库不再增行
    assert!(r.mock.capture.is_active(), "关记录不停旁听");
    let n_rows = r.rows(rid, ChainKind::Listen).len();
    let before = r.finals().len();
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(8, || r.finals().len() > before).await,
        "关记录后字幕继续"
    );
    assert_eq!(r.rows(rid, ChainKind::Listen).len(), n_rows);
    let ev = record_events(&r);
    assert_eq!(ev.first().map(|e| e.0), Some(true));
    assert_eq!(ev.last().map(|e| e.0), Some(false));
    // 再关：幂等，无回执
    let (res, _) = r.root.state.record_set(false).unwrap();
    assert_eq!(
        (res.count, res.duration_s, res.record_id),
        (None, None, None)
    );
    r.shutdown();
}

// ───────────── ③ 旧 session_start/end 仍是 record_set 的包装 ─────────────

#[tokio::test]
async fn e2e_wiring_record_legacy_session_commands_wrap_record_set() {
    let r = rig(Opts::default()).await;
    boot(&r);
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    let (id, _) = r.root.state.session_start().unwrap();
    assert!(r.root.state.record_state().on);
    assert_eq!(r.root.state.record_state().count, 0);
    let e = r.root.state.session_start().unwrap_err();
    assert_eq!(e.detail.as_deref(), Some("session_already_active"));
    let a = r.root.state.session_end();
    r.emit_applied(&a);
    assert!(!r.root.state.record_state().on);
    assert!(r.mock.capture.is_active(), "常开后 session_end 只关记录");
    assert_eq!(sessions(&r), 1);
    // 允许丢弃：仅为消除未使用参数/绑定告警
    let _ = id;
    r.shutdown();
}

// ───────────── ④ speak.mode=off + 记录开 → “我”入库；记录关 → 不识别 ─────────────

fn off_opts() -> Opts {
    Opts {
        asr_text: "我自己说的一句话",
        asr_lang: "zh",
        patch: json!({"speak": {"mode": "off", "passthrough": "auto"}}),
        grant_mic: true,
        ..Opts::default()
    }
}

/// 经 mock 麦克风送一句话（有声 0.8s + 静音 1.2s（> 0.8s 有效句尾），真实切句器切句）。
async fn mic_says_one_sentence(r: &Rig) {
    for _ in 0..8 {
        r.mock.mic.push_samples(vec![0.3; 1_600]);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for _ in 0..12 {
        r.mock.mic.push_samples(vec![0.0; 1_600]);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn e2e_wiring_record_off_mode_recognizes_my_own_speech_only_while_recording() {
    let r = rig(off_opts()).await;
    boot(&r);
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "直通常开麦克风"
    );
    // 记录关：说话不识别、不入库
    mic_says_one_sentence(&r).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(r.root.self_rec.saved(), 0, "记录关时不识别");
    assert_eq!(sessions(&r), 0);

    // 记录开：说话 → “我”入历史（本地识别、不翻译）
    let (res, a) = r.root.state.record_set(true).unwrap();
    r.emit_applied(&a);
    let rid = res.record_id.unwrap();
    mic_says_one_sentence(&r).await;
    assert!(
        wait_until(8, || r.root.self_rec.saved() >= 1).await,
        "记录开 + 不翻译：我的话入库"
    );
    let mine = r.rows(rid, ChainKind::Speak);
    assert_eq!(mine[0].0, "我自己说的一句话");
    assert_eq!(mine[0].1, None, "不翻译");
    let reqs = r.srv.received_requests().await.unwrap();
    assert!(reqs.is_empty(), "不上云、不翻译：0 次翻译请求");
    {
        let st = r.root.state.services().store.lock().unwrap();
        let speakers = st.list_speakers(i64::try_from(rid).unwrap());
        assert!(speakers.iter().any(|s| s.label == "我"), "说话人“我”");
    }

    // 记录关：不再识别
    let n = r.root.self_rec.saved();
    let (_, a) = r.root.state.record_set(false).unwrap();
    r.emit_applied(&a);
    mic_says_one_sentence(&r).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(r.root.self_rec.saved(), n, "记录关后不识别");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_record_translate_mode_does_not_run_self_recognition() {
    // 有效发言方式不是 off（按键翻译）：直通旁路不识别（发言走按键链路，不在这里重复记）。
    let mut o = off_opts();
    o.patch = json!({"speak": {"mode": "hold", "passthrough": "auto"}});
    let r = rig(o).await;
    boot(&r);
    assert!(wait_until(8, || r.mock.mic.is_active()).await);
    let (_, a) = r.root.state.record_set(true).unwrap();
    r.emit_applied(&a);
    mic_says_one_sentence(&r).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(r.root.self_rec.saved(), 0);
    r.shutdown();
}

// ───────────── ⑤ 防睡眠挂“活动中”（D57） ─────────────

#[tokio::test]
async fn e2e_wiring_record_prevent_sleep_follows_activity_not_session() {
    let r = rig(Opts {
        patch: json!({"speak": {"mode": "off"}}),
        ..Opts::default()
    })
    .await;
    assert!(!r.root.pump.idle_assertion_held(), "启动前不干预");
    boot(&r);
    assert!(
        wait_until(5, || r.root.pump.idle_assertion_held()).await,
        "字幕收听开 = 活动中：不开记录也防睡眠"
    );
    let a = r.root.state.listen_pause().unwrap();
    r.emit_applied(&a);
    assert!(
        wait_until(5, || !r.root.pump.idle_assertion_held()).await,
        "暂停字幕收听、记录关、不翻译 = 不活动：释放"
    );
    // 开记录 = 活动中
    let (_, a) = r.root.state.record_set(true).unwrap();
    r.emit_applied(&a);
    assert!(wait_until(5, || r.root.pump.idle_assertion_held()).await);
    let (_, a) = r.root.state.record_set(false).unwrap();
    r.emit_applied(&a);
    assert!(wait_until(5, || !r.root.pump.idle_assertion_held()).await);
    r.shutdown();
}

// ───────────── ⑥ 清除/卸载守卫：只有记录开∨翻译开才拒；仅字幕收听时自动暂停、做完恢复 ─────────────

#[tokio::test]
async fn e2e_wiring_record_cleanup_is_refused_only_while_recording_or_translating() {
    let r = rig(Opts {
        patch: json!({"speak": {"mode": "off"}}),
        ..Opts::default()
    })
    .await;
    boot(&r);
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    assert!(r.root.state.activity_active(), "字幕收听开 = 活动中");
    assert!(!r.root.state.cleanup_busy(), "仅字幕收听：不拒绝清理");
    // 自动暂停 → 清理 → 恢复
    let a = r
        .root
        .state
        .cleanup_pause_begin()
        .expect("收听在跑时应暂停");
    r.emit_applied(&a);
    assert_eq!(
        r.root.state.tray_inputs().listen,
        ptt_app::tray::ListenMode::Paused
    );
    assert!(
        r.root.state.cleanup_pause_begin().is_none(),
        "已暂停：不重复暂停（也不会被它恢复）"
    );
    let a = r.root.state.listen_resume().unwrap();
    r.emit_applied(&a);
    assert_eq!(
        r.root.state.tray_inputs().listen,
        ptt_app::tray::ListenMode::On
    );
    // 记录开 → 拒
    let (_, a) = r.root.state.record_set(true).unwrap();
    r.emit_applied(&a);
    assert!(r.root.state.cleanup_busy());
    let (_, a) = r.root.state.record_set(false).unwrap();
    r.emit_applied(&a);
    assert!(!r.root.state.cleanup_busy());
    // 翻译开（发言方式不是不翻译）→ 拒
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"speak": {"mode": "hold"}}))
        .unwrap();
    assert!(r.root.state.cleanup_busy());
    r.shutdown();
}

// ───────────── R-02：字幕开关不隐式开始记录（记录只由「开始记录」动作开启） ─────────────

#[tokio::test]
async fn e2e_wiring_turning_subtitle_on_does_not_start_record() {
    // 旁听默认关（UX-8）：不走本文件的 `rig` 包装（它会强制开旁听）。
    let r = common::rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;
    boot(&r);
    assert!(!r.root.state.record_state().on, "起始：记录关");
    assert_eq!(sessions(&r), 0);

    // 字幕关着时把字幕打开（翻译字幕 + 显示字幕）。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"listen": {"enabled": true}, "subtitle": {"enabled": true}}))
        .unwrap();
    let applied = r
        .root
        .state
        .config_changed(vec!["listen.enabled".into(), "subtitle.enabled".into()]);
    assert!(
        !applied
            .events
            .iter()
            .any(|o| matches!(o, Outbound::Ui(UiOut::RecordChanged(_)))),
        "字幕切换不得发出 record_changed（R-02）"
    );

    assert!(
        !r.root.state.record_state().on,
        "只开字幕，记录状态必须仍为关（R-02）"
    );
    assert_eq!(
        r.root.state.snapshot().session_id,
        None,
        "不得隐式建记录会话"
    );
    assert_eq!(sessions(&r), 0, "库里不得出现新记录行");
    r.shutdown();
}
