//! 发言链路：配置读取、toggle/hold 与 ticker。

use super::*;

#[test]
fn from_config_reads_values_and_hold_fallback_is_independent_of_record_key() {
    let v = serde_json::json!({
        "schema_version": ptt_core::config::SCHEMA_VERSION,
        "speak": {"mode": "hold", "max_record_s": 15, "undo_window_ms": 2000, "confirm": false, "trigger": "toggle"},
        "audio": {"lead_in_ms": 350},
        "lang": {"mine": "ja", "peer": "fr"}
    });
    let conf = Config::from_value(v).expect("valid config");
    let c = SpeakCfg::from_config(&conf);
    assert_eq!(c.step.undo_window_ms, 2000);
    assert!(!c.step.confirm);
    assert_eq!(c.step.trigger, Trigger::Toggle);
    assert_eq!(c.lead_in_ms, 350);
    assert_eq!(&*c.src_lang.0, "ja");
    assert_eq!(&*c.dst_lang.0, "fr");
    // LA-2：`speak.max_record_s` 不再影响长按兜底（松开事件丢失的兜底用 PttTracker 默认值）。
    assert_eq!(
        c.ptt.max_hold_ms,
        ptt_platform::hotkey_logic::PttConfig::default().max_hold_ms
    );
    assert_ne!(c.ptt.max_hold_ms, 15_000);
    // 默认配置（全新安装 speak.mode=off，V2 G01）
    let d = SpeakCfg::from_config(&Config::default());
    assert_eq!(
        d.step.trigger,
        Trigger::Off,
        "默认 off：无论 trigger 取何值都不翻译"
    );
    assert_eq!(d.lead_in_ms, 200);
    assert_eq!(
        d.ptt.max_hold_ms,
        ptt_platform::hotkey_logic::PttConfig::default().max_hold_ms
    );
}

#[tokio::test(start_paused = true)]
async fn la2_no_record_timeout_after_60s() {
    // LA-2（票 48）：即使配置里仍带着 `speak.max_record_s: 10`，录音也不再按它自动结束。
    // 旧实现会在 10 秒时触发 `MaxRecordReached`（横幅 E_REC_TOO_LONG）并把缓冲截在 11 秒。
    let v = serde_json::json!({
        "schema_version": ptt_core::config::SCHEMA_VERSION,
        "speak": {"mode": "hold", "max_record_s": 10, "confirm": true}
    });
    let c = SpeakCfg::from_config(&Config::from_value(v).unwrap());
    let (mut a, mut rx) = mk_actor(c);
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 1_000 }));
    a.handle(Msg::In(tone(60_000)));
    tokio::time::advance(Duration::from_secs(60)).await;
    // 把旧实现的计时器消息（若有）都灌回状态机：不能出现任何自动结束。
    while let Ok(m) = rx.try_recv() {
        a.handle(m);
    }
    assert_eq!(a.st.phase, Phase::Capturing, "按住 60 秒仍在录音");
    assert_eq!(
        a.buf.len(),
        60_000 * crate::speak::ASR_RATE as usize / 1_000,
        "录音缓冲不被时长截断"
    );
    // 松键才结束，并进入确认；生产配置有 250ms 尾音宽限，等它到期再断言。
    a.handle(Msg::In(Input::HotkeyReleased { now_ms: 61_500 }));
    assert_eq!(a.st.phase, Phase::Capturing, "尾音宽限内仍在采集");
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(250)).await;
    tokio::task::yield_now().await;
    while let Ok(m) = rx.try_recv() {
        a.handle(m);
    }
    assert_eq!(a.st.phase, Phase::Recognizing);
}

/// 卡 09：松键后 0.25s 内到达的音频仍收进本段（Cicada `SpeakEngine.swift:504-513`）。
#[tokio::test(start_paused = true)]
async fn release_keeps_the_mic_open_for_the_tail_grace() {
    let mut c = cfg();
    c.tail_grace_ms = crate::speak::SPEAK_TAIL_GRACE_MS;
    let (mut a, mut rx) = mk_actor(c);
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 1_000 }));
    a.handle(Msg::In(tone(1_000)));
    assert_eq!(a.buf.len(), 1_000 * 16);
    a.handle(Msg::In(Input::HotkeyReleased { now_ms: 2_000 }));
    assert_eq!(a.st.phase, Phase::Capturing, "松键后仍在采集");
    // 宽限窗口里的尾音（250ms）仍进本段。
    a.handle(Msg::In(tone(250)));
    assert_eq!(a.buf.len(), 1_250 * 16, "尾音被收进本段");
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(250)).await;
    tokio::task::yield_now().await;
    while let Ok(m) = rx.try_recv() {
        a.handle(m);
    }
    assert_eq!(a.st.phase, Phase::Recognizing, "宽限到期才收尾");
    assert_eq!(a.last_pcm.len(), 1_250 * 16, "送识别的音频含尾音");
}

#[tokio::test(start_paused = true)]
async fn la2_locked_recording_survives_60s() {
    let mut c = cfg();
    c.step.tap_to_lock = true;
    let (mut a, mut rx) = mk_actor(c);
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 1_000 }));
    a.handle(Msg::In(tone(1_000)));
    a.handle(Msg::In(Input::HotkeyReleased { now_ms: 1_010 }));
    assert_eq!(a.st.phase, Phase::Locked);
    tokio::time::advance(Duration::from_secs(60)).await;
    while let Ok(m) = rx.try_recv() {
        a.handle(m);
    }
    assert_eq!(a.st.phase, Phase::Locked, "锁定录音 60 秒仍持续");
    // 再按一次（用户主动结束）→ 识别
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 61_500 }));
    assert_eq!(a.st.phase, Phase::Recognizing);
}

#[tokio::test(start_paused = true)]
async fn toggle_first_press_uses_zero_held_and_short_second_tap_is_discarded() {
    let mut c = cfg();
    c.step.trigger = Trigger::Toggle;
    let (mut a, mut rx) = mk_actor(c);
    // 首次按下：Idle → Capturing（held=0，不会被当作“过短”）
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 10_000 }));
    assert_eq!(a.st.phase, Phase::Capturing);
    a.handle(Msg::In(Input::HotkeyReleased { now_ms: 10_010 }));
    a.handle(Msg::In(tone(500)));
    // 200ms 内第二次点按：过短 → 丢弃，回 Idle，不送 ASR
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 10_200 }));
    assert_eq!(a.st.phase, Phase::Idle);
    assert!(a.last_pcm.is_empty() && a.buf.is_empty());
    assert!(rx.try_recv().is_err());
    // 之后再一次完整的开始/结束（1s）：进入识别，且旧起点不残留
    a.handle(Msg::In(Input::HotkeyReleased { now_ms: 10_210 }));
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 50_000 }));
    a.handle(Msg::In(Input::HotkeyReleased { now_ms: 50_010 }));
    a.handle(Msg::In(tone(1000)));
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 51_200 }));
    assert_eq!(a.st.phase, Phase::Recognizing);
}

#[tokio::test(start_paused = true)]
async fn hold_fallback_is_not_capped_by_record_key() {
    // LA-2：长按兜底（松开事件丢失）不再被 `speak.max_record_s` 夹小。
    let mut c = cfg();
    c.ptt.max_hold_ms = 999_999;
    let (mut a, _rx) = mk_actor(c);
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 1_000 }));
    assert_eq!(a.ptt.next_deadline_ms(), Some(1_000 + 999_999));
}

#[tokio::test(start_paused = true)]
async fn tick_synthesizes_release_when_held_too_long() {
    let mut c = cfg();
    c.ptt.max_hold_ms = 10_000;
    let (mut a, _rx) = mk_actor(c);
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 1_000 }));
    a.handle(Msg::In(tone(1000)));
    a.handle(Msg::In(Input::Tick {
        now_ms: 5_000,
        held: None,
    }));
    assert_eq!(a.st.phase, Phase::Capturing);
    a.handle(Msg::In(Input::Tick {
        now_ms: 11_000,
        held: None,
    }));
    assert_eq!(a.st.phase, Phase::Recognizing);
}

/// 票 06 / LA-2：平台报告键仍按着时，正常长按超过 `max_hold_ms` 也不得结束录音。
#[tokio::test(start_paused = true)]
async fn platform_held_key_is_not_ended_by_max_hold() {
    let mut c = cfg();
    c.ptt.max_hold_ms = 10_000;
    let (mut a, _rx) = mk_actor(c);
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 1_000 }));
    a.handle(Msg::In(tone(60_000)));
    a.handle(Msg::In(Input::Tick {
        now_ms: 61_000,
        held: Some(true),
    }));
    assert_eq!(a.st.phase, Phase::Capturing, "真实按住不因上限结束");
    a.handle(Msg::In(Input::HotkeyReleased { now_ms: 61_100 }));
    assert_eq!(a.st.phase, Phase::Recognizing);
}

/// 票 06：真实松开事件丢失时，平台按住态查询把它补回来（非合成松开，不报「已自动结束录音」）。
#[tokio::test(start_paused = true)]
async fn platform_release_resync_recovers_lost_release_without_hotkey_lost() {
    let mut c = cfg();
    c.ptt.max_hold_ms = 10_000;
    let (mut a, _rx) = mk_actor(c);
    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 1_000 }));
    a.handle(Msg::In(tone(1000)));
    a.handle(Msg::In(Input::Tick {
        now_ms: 2_000,
        held: Some(false),
    }));
    assert_eq!(a.st.phase, Phase::Recognizing);
    // 松开态重同步后，下一次按下按新手势受理（不会被永久 awaiting_real_release 吞掉）。
    assert!(matches!(
        a.ptt.on_pressed(3_000),
        Some(ptt_platform::hotkey_logic::PttSignal::Pressed)
    ));
}

#[tokio::test(start_paused = true)]
async fn ticker_emits_ticks_at_interval_and_stops_with_receiver() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let start = tokio::time::Instant::now();
    let task = ticker(
        tx,
        Duration::from_millis(100),
        move || u64::try_from(start.elapsed().as_millis()).unwrap_or(0),
        || None,
    );
    let mut got = Vec::new();
    for _ in 0..3 {
        match tokio::time::timeout(WAIT, rx.recv()).await {
            Ok(Some(Msg::In(Input::Tick { now_ms, .. }))) => got.push(now_ms),
            _ => panic!("expected a tick"),
        }
    }
    assert_eq!(got, vec![100, 200, 300]);
    drop(rx);
    tokio::time::timeout(WAIT, task)
        .await
        .expect("ticker stops when the chain is gone")
        .unwrap();
}

/// N-026：`hotwords.mine` 在发言识别后校正（同音字替换），确认面板与翻译都用校正后的原文。
#[tokio::test(start_paused = true)]
async fn mine_hotwords_correct_recognized_text_before_confirm() {
    let v = serde_json::json!({
        "schema_version": ptt_core::config::SCHEMA_VERSION,
        "speak": {"mode": "hold"},
        "hotwords": {"mine": [{"term": "科大讯飞", "on": true}]}
    });
    let conf = Config::from_value(v).unwrap();
    let c = SpeakCfg::from_config(&conf);
    assert_eq!(c.hotwords.len(), 1);
    let mut h = Harness::new(
        c,
        vec![Ok("我们用课大训飞的产品")],
        vec![Step::ok("We use iFlytek")],
        FakeSynth::new(24_000, 200),
    );
    h.speak(1000);
    let n = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    let Notice::ConfirmRequest { src, .. } = n else {
        unreachable!()
    };
    assert!(src.0.contains("科大讯飞"), "热词应被校正到提示面板的原文");
}

#[test]
fn hotwords_disabled_or_off_entries_are_ignored() {
    let v = serde_json::json!({
        "schema_version": ptt_core::config::SCHEMA_VERSION,
        "hotwords": {"enabled": true, "mine": [
            {"term": "甲", "on": true}, {"term": "乙", "on": false}, {"term": "  "}]}
    });
    let c = Config::from_value(v).unwrap();
    assert_eq!(
        crate::speak::parse_hotwords(&c, "mine"),
        vec![("甲".to_string(), String::new())]
    );
    let v = serde_json::json!({
        "schema_version": ptt_core::config::SCHEMA_VERSION, "hotwords": {"enabled": false, "mine": [{"term": "甲"}]}
    });
    assert!(crate::speak::parse_hotwords(&Config::from_value(v).unwrap(), "mine").is_empty());
}
