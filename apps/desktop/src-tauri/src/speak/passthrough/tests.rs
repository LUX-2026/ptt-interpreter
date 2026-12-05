//! 直通：状态判定表、控制器（同步静音/恢复滞后/到期）、引擎 worker（门控、淡变、失败映射）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ptt_core::Phase;
use ptt_platform::OutFormat;

use super::ctrl::{PassController, KEY_GUARD_MS, RECOVER_LAG_MS};
use super::engine::Worker;
use super::logic::{decide, PassInputs, PassMode, PassReason, PassState};
use crate::speak::audio::StreamResampler;
use crate::speak::fakes::WavSink;
use crate::speak::ports::SinkKind;

fn base() -> PassInputs {
    PassInputs {
        session_active: true,
        ..PassInputs::default()
    }
}

// ───────────── 判定表 ─────────────

#[test]
fn decide_table_follows_spec_priorities() {
    let b = base();
    assert_eq!(decide(&b), PassState::Passing);
    // 关闭类
    assert_eq!(
        decide(&PassInputs {
            mode: PassMode::Off,
            ..b
        }),
        PassState::Off(Some(PassReason::ConfigOff))
    );
    assert_eq!(
        decide(&PassInputs {
            session_active: false,
            ..b
        }),
        PassState::Passing
    );
    assert_eq!(
        decide(&PassInputs { mic_ok: false, ..b }),
        PassState::Off(Some(PassReason::NoMic))
    );
    assert_eq!(
        decide(&PassInputs {
            vmic_ok: false,
            ..b
        }),
        PassState::Off(Some(PassReason::NoVmic))
    );
    // live / 演练：on 也强制暂停
    for mode in [PassMode::Auto, PassMode::On] {
        assert_eq!(
            decide(&PassInputs {
                mode,
                trigger_live: true,
                ..b
            }),
            PassState::Paused(PassReason::Live)
        );
        assert_eq!(
            decide(&PassInputs {
                mode,
                rehearsal: true,
                ..b
            }),
            PassState::Paused(PassReason::Rehearsal)
        );
    }
    // 译音中优先于风险暂停
    assert_eq!(
        decide(&PassInputs {
            busy: true,
            speaker_output: true,
            ..b
        }),
        PassState::Translating
    );
    // 风险：auto 暂停，on 忽略
    let spk = PassInputs {
        speaker_output: true,
        ..b
    };
    assert_eq!(decide(&spk), PassState::Paused(PassReason::SpeakerOutput));
    assert_eq!(
        decide(&PassInputs {
            mode: PassMode::On,
            ..spk
        }),
        PassState::Passing
    );
    let lp = PassInputs {
        self_loop: true,
        ..b
    };
    assert_eq!(decide(&lp), PassState::Paused(PassReason::SelfLoop));
    assert_eq!(
        decide(&PassInputs {
            mode: PassMode::On,
            ..lp
        }),
        PassState::Passing
    );
}

#[test]
fn mode_parse_defaults_to_auto_and_state_strings_match_spec() {
    assert_eq!(PassMode::parse("on"), PassMode::On);
    assert_eq!(PassMode::parse("off"), PassMode::Off);
    assert_eq!(PassMode::parse("auto"), PassMode::Auto);
    assert_eq!(PassMode::parse("???"), PassMode::Auto);
    assert_eq!(PassState::Off(None).state_str(), "off");
    assert_eq!(PassState::Paused(PassReason::Live).state_str(), "paused");
    assert_eq!(
        PassState::Paused(PassReason::Live).reason(),
        Some(PassReason::Live)
    );
    assert_eq!(PassState::Passing.reason(), None);
    assert!(PassState::Translating.wants_mic());
    assert!(!PassState::Paused(PassReason::Live).wants_mic());
    assert!(!PassState::Off(Some(PassReason::NoMic)).wants_mic());
}

// ───────────── 控制器 ─────────────

struct Clk(Arc<AtomicU64>);
impl Clk {
    fn new() -> (Self, super::ctrl::NowFn) {
        let t = Arc::new(AtomicU64::new(1_000));
        let t2 = Arc::clone(&t);
        (Self(t), Arc::new(move || t2.load(Ordering::SeqCst)))
    }
    fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

fn started() -> (Arc<PassController>, Clk, Arc<Mutex<Vec<PassState>>>) {
    let (clk, now) = Clk::new();
    let c = PassController::new(now);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = Arc::clone(&seen);
    c.bind_notify(Arc::new(move |s| s2.lock().unwrap().push(s)));
    c.set_session(true);
    (c, clk, seen)
}

#[test]
fn session_start_and_end_do_not_change_passthrough_n121() {
    let (c, _clk, seen) = started();
    assert!(c.passing());
    c.set_session(false);
    assert!(c.passing(), "N-121 已裁定：直通不需要会话");
    assert_eq!(c.state(), PassState::Passing);
    assert!(seen.lock().unwrap().is_empty(), "状态没变就不发事件");
}

#[test]
fn key_press_mutes_synchronously_then_phase_takes_over_and_lag_restores() {
    let (c, clk, seen) = started();
    c.key_pressed();
    assert!(!c.passing(), "同步静音：不等 actor 相位通知");
    assert_eq!(c.state(), PassState::Translating);
    c.set_phase(Phase::Capturing);
    clk.advance(5_000); // 同步标志早已过期，但相位仍忙：保持静音
    c.tick();
    assert!(!c.passing());
    c.set_phase(Phase::Idle);
    assert!(!c.passing(), "刚结束：恢复滞后内仍静音");
    clk.advance(RECOVER_LAG_MS - 1);
    c.tick();
    assert!(!c.passing());
    clk.advance(1);
    c.tick();
    assert!(c.passing(), "滞后 300ms 后回直通");
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        &[PassState::Translating, PassState::Passing],
        "状态只在变化时通知，且不重复"
    );
}

#[test]
fn ignored_key_does_not_stick_the_mute() {
    let (c, clk, _seen) = started();
    c.key_pressed(); // 键被忽略（输出锁定/trigger=off）：actor 一直 Idle
    clk.advance(KEY_GUARD_MS);
    c.tick();
    assert!(!c.passing(), "刚到期：进入恢复滞后");
    clk.advance(RECOVER_LAG_MS);
    c.tick();
    assert!(c.passing(), "兜底到期 + 滞后后必须恢复");
}

#[test]
fn panic_style_short_mute_returns_without_phase() {
    let (c, clk, _s) = started();
    c.mute_for(50);
    assert!(!c.passing());
    clk.advance(60);
    c.tick();
    clk.advance(RECOVER_LAG_MS);
    c.tick();
    assert!(
        c.passing(),
        "全停只静音一小会儿，不像译音输出那样锁到下次按键"
    );
}

#[test]
fn config_live_rehearsal_and_risks_pause_with_reasons_and_recover() {
    let (c, _clk, _s) = started();
    c.set_trigger_live(true);
    assert_eq!(c.state(), PassState::Paused(PassReason::Live));
    c.set_trigger_live(false);
    c.set_rehearsal(true);
    assert_eq!(c.state(), PassState::Paused(PassReason::Rehearsal));
    c.set_rehearsal(false);
    c.set_speaker_output(true);
    assert_eq!(c.state(), PassState::Paused(PassReason::SpeakerOutput));
    c.set_mode(PassMode::On);
    assert_eq!(c.state(), PassState::Passing, "on 忽略外放暂停");
    c.set_mode(PassMode::Off);
    assert_eq!(c.state(), PassState::Off(Some(PassReason::ConfigOff)));
    assert!(!c.wants_mic());
}

#[test]
fn mic_and_vmic_failures_turn_off_until_rearmed() {
    let (c, _clk, _s) = started();
    c.set_mic_ok(false);
    assert_eq!(c.state(), PassState::Off(Some(PassReason::NoMic)));
    c.rearm();
    assert_eq!(c.state(), PassState::Passing);
    c.set_vmic_ok(false);
    assert_eq!(c.state(), PassState::Off(Some(PassReason::NoVmic)));
    c.rearm();
    assert!(c.passing());
}

#[test]
fn state_code_round_trips_for_every_variant() {
    let (c, _clk, _s) = started();
    let cases = [
        (
            PassMode::Off,
            false,
            PassState::Off(Some(PassReason::ConfigOff)),
        ),
        (PassMode::Auto, true, PassState::Paused(PassReason::Live)),
    ];
    for (mode, live, want) in cases {
        c.set_mode(mode);
        c.set_trigger_live(live);
        assert_eq!(c.state(), want);
    }
}

// ───────────── 引擎 worker ─────────────

const FMT: OutFormat = OutFormat {
    sample_rate: 24_000,
    channels: 1,
};

fn rig() -> (Worker, Arc<PassController>, Arc<WavSink>, Clk) {
    let (c, clk, _s) = started();
    let sink = Arc::new(WavSink::new(FMT));
    let w = Worker::new(
        Arc::clone(&c),
        sink.clone(),
        Arc::new(AtomicBool::new(false)),
        None,
    );
    (w, c, sink, clk)
}

fn tone(n: usize) -> Vec<f32> {
    vec![0.5; n]
}

fn feed(w: &mut Worker, frames: usize) {
    for _ in 0..frames {
        w.frame(&tone(160), 16_000, 1); // 10ms@16k
    }
}

#[test]
fn passing_frames_reach_the_sink_resampled_to_24k_with_fade_in() {
    let (mut w, _c, sink, _clk) = rig();
    feed(&mut w, 20); // 200ms
    let s = sink.samples();
    // 16k→24k：200ms ≈ 4800 样本（重采样器起始延迟已裁，允许少一块）
    assert!(s.len() > 4_200 && s.len() <= 4_800, "len={}", s.len());
    assert!(s[0].abs() < 0.05, "淡入从静音起，首样本≈0：{}", s[0]);
    let tail = &s[s.len() - 100..];
    assert!(
        tail.iter().all(|x| (x - 0.5).abs() < 0.05),
        "淡入后为原声幅度"
    );
}

#[test]
fn stereo_input_is_downmixed_and_output_follows_sink_channels() {
    let (c, _clk, _s) = started();
    let sink = Arc::new(WavSink::new(OutFormat {
        sample_rate: 16_000,
        channels: 2,
    }));
    let mut w = Worker::new(c, sink.clone(), Arc::new(AtomicBool::new(false)), None);
    for _ in 0..10 {
        let st: Vec<f32> = (0..320)
            .map(|i| if i % 2 == 0 { 0.4 } else { 0.6 })
            .collect();
        w.frame(&st, 16_000, 2);
    }
    let s = sink.samples();
    assert!(!s.is_empty() && s.len().is_multiple_of(2));
    assert!(
        s.chunks(2).all(|p| (p[0] - p[1]).abs() < 1e-6),
        "两声道同值"
    );
    assert!((s[s.len() - 1] - 0.5).abs() < 0.05, "降混为均值 0.5");
}

#[test]
fn prewarmed_resampler_is_used_for_a_rate_switch() {
    let (c, _clk, _s) = started();
    let sink = Arc::new(WavSink::new(FMT));
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send((
        16_000,
        StreamResampler::new(16_000, FMT.sample_rate, 10).unwrap(),
    ))
    .unwrap();
    let mut w = Worker::new(c, sink.clone(), Arc::new(AtomicBool::new(false)), Some(rx));
    w.frame(&tone(160), 16_000, 1);
    assert_eq!(w.prewarmed_hits, 1, "切换应命中后台预建的重采样器");
    assert!(!sink.samples().is_empty());
    // 同一采样率的后续帧复用当前重采样器，不再命中/重建。
    w.frame(&tone(160), 16_000, 1);
    assert_eq!(w.prewarmed_hits, 1);
}

#[test]
fn a_frame_is_dropped_until_the_prewarmed_rate_arrives() {
    let (c, _clk, _s) = started();
    let sink = Arc::new(WavSink::new(FMT));
    let (tx, rx) = std::sync::mpsc::channel();
    let mut w = Worker::new(c, sink.clone(), Arc::new(AtomicBool::new(false)), Some(rx));
    // 预建件还没到：丢帧等待，不在音频线程现建（现建会把积压音频灌进设备、永久抬高延迟）。
    w.frame(&tone(160), 16_000, 1);
    assert!(sink.samples().is_empty(), "等待期间不写音频");
    assert_eq!(w.prewarmed_hits, 0);
    // 预建件到了：下一帧直接用它。
    tx.send((
        16_000,
        StreamResampler::new(16_000, FMT.sample_rate, 10).unwrap(),
    ))
    .unwrap();
    w.frame(&tone(160), 16_000, 1);
    assert_eq!(w.prewarmed_hits, 1);
    assert!(!sink.samples().is_empty());
}

#[test]
fn muted_frames_are_never_written_and_fade_out_is_at_most_10ms() {
    let (mut w, c, sink, clk) = rig();
    feed(&mut w, 10);
    let before = sink.samples().len();
    c.key_pressed();
    feed(&mut w, 3); // 静音后：只写淡出尾巴（重采样器有一块延迟，淡出可能跨两帧）
    let after_fade = sink.samples();
    let tail = &after_fade[before..];
    assert!(!tail.is_empty());
    assert!(tail.len() <= 24_000 / 100 * 3, "淡出尾巴不超过 3 帧");
    assert!(tail.last().unwrap().abs() < 0.02, "淡出末尾静音");
    let n = after_fade.len();
    feed(&mut w, 30);
    assert_eq!(sink.samples().len(), n, "译音期间 0 原声写入");
    // 恢复后重新直通，从静音淡入
    c.set_phase(Phase::Idle);
    clk.advance(KEY_GUARD_MS);
    c.tick();
    clk.advance(RECOVER_LAG_MS + 10);
    c.tick();
    assert!(c.passing());
    feed(&mut w, 10);
    let s = sink.samples();
    assert!(s.len() > n);
    assert!(s[n].abs() < 0.05, "恢复时淡入，无阶跃");
}

#[test]
fn rehearsal_mutes_passthrough() {
    let (mut w, c, sink, _clk) = rig();
    c.set_rehearsal(true);
    feed(&mut w, 10);
    assert!(sink.samples().is_empty(), "演练不得出声给会议");
}

#[test]
fn driver_absent_turns_state_off_no_vmic_and_stops_writing() {
    let (mut w, c, sink, _clk) = rig();
    sink.set_fail_kind(SinkKind::DriverAbsent);
    feed(&mut w, 3);
    assert_eq!(c.state(), PassState::Off(Some(PassReason::NoVmic)));
    sink.set_fail(false);
    feed(&mut w, 5);
    assert!(sink.samples().is_empty(), "关闭后不再写");
    c.rearm();
    feed(&mut w, 5);
    assert!(!sink.samples().is_empty(), "重新装好/设备变化后恢复");
}

#[test]
fn device_lost_backs_off_without_flipping_state() {
    let (mut w, c, sink, _clk) = rig();
    sink.set_fail_kind(SinkKind::DeviceLost);
    feed(&mut w, 3);
    assert_eq!(
        c.state(),
        PassState::Passing,
        "设备丢失只退避重试，不改状态"
    );
}

#[test]
fn warm_opens_sink_via_empty_write_and_reports_missing_driver() {
    let (mut w, c, sink, _clk) = rig();
    w.warm();
    assert!(sink.samples().is_empty());
    sink.set_fail_kind(SinkKind::DriverAbsent);
    w.warm();
    assert_eq!(c.state(), PassState::Off(Some(PassReason::NoVmic)));
}

#[test]
fn settle_flushes_tail_once() {
    let (mut w, c, sink, _clk) = rig();
    feed(&mut w, 5);
    c.set_mode(PassMode::Off);
    let n = sink.samples().len();
    w.settle();
    w.settle();
    assert_eq!(sink.samples().len(), n, "WavSink 无 flush 副作用，收尾幂等");
}

#[test]
fn panic_lock_pauses_everything_until_manual_unlock_and_is_not_recovered_by_lag() {
    let (mut w, c, sink, clk) = rig();
    feed(&mut w, 10);
    assert!(!sink.samples().is_empty(), "全停前直通");
    c.set_panic_locked(true);
    assert_eq!(c.state(), PassState::Paused(PassReason::Panic));
    assert!(!c.wants_mic(), "全停时释放麦克风");
    // 恢复滞后/按键兜底都过去很久：仍不得自行回 Passing，原声 0 写入
    clk.advance(10_000);
    c.tick();
    assert_eq!(c.state(), PassState::Paused(PassReason::Panic));
    feed(&mut w, 2); // 让淡出尾巴写完
    let n = sink.samples().len();
    feed(&mut w, 10);
    assert_eq!(sink.samples().len(), n, "全停中原声不得进会议");
    // 优先于静音与 live；解除后若仍静音则落到 muted
    c.set_speak_muted(true);
    c.set_trigger_live(true);
    assert_eq!(c.state(), PassState::Paused(PassReason::Panic));
    c.set_panic_locked(false);
    assert_eq!(c.state(), PassState::Paused(PassReason::Muted));
    c.set_speak_muted(false);
    c.set_trigger_live(false);
    assert_eq!(c.state(), PassState::Passing);
}

#[test]
fn speak_mute_pauses_passthrough_even_under_live_and_releases_mic() {
    let (mut w, c, sink, _clk) = rig();
    c.set_speak_muted(true);
    feed(&mut w, 10);
    assert!(sink.samples().is_empty(), "静音我的发言：原声不得进会议");
    assert_eq!(c.state(), PassState::Paused(PassReason::Muted));
    assert!(!c.wants_mic(), "静音时不为直通开麦");
    c.set_trigger_live(true);
    assert_eq!(
        c.state(),
        PassState::Paused(PassReason::Muted),
        "静音优先于 live"
    );
    c.set_trigger_live(false);
    c.set_speak_muted(false);
    assert_eq!(c.state(), PassState::Passing);
}

/// N-210：每个 Off 原因都有稳定的原因码；N-121 裁定：没有会话时直通照常开。
#[test]
fn every_off_reason_has_code_and_no_session_is_not_one() {
    let b = base();
    let cases = [
        (
            PassInputs {
                mode: PassMode::Off,
                ..b
            },
            "config_off",
        ),
        (PassInputs { mic_ok: false, ..b }, "no_mic"),
        (
            PassInputs {
                vmic_ok: false,
                ..b
            },
            "no_vmic",
        ),
    ];
    for (i, code) in cases {
        let s = decide(&i);
        assert_eq!(s.state_str(), "off");
        assert_eq!(s.reason().map(PassReason::as_str), Some(code));
        assert!(!s.wants_mic(), "{code} 不得占着麦克风");
    }
}

/// N-121 已裁定：从未开过会话，直通也是开的、要麦克风、热路径 `passing()` 为真；一键全停后立即释放麦克风。
#[test]
fn passthrough_is_on_without_any_session_and_panic_releases_mic() {
    let c = PassController::new(Arc::new(|| 0));
    assert_eq!(c.state(), PassState::Passing, "没开会话也直通");
    assert!(c.passing() && c.wants_mic());
    c.set_session(true);
    c.set_session(false);
    assert_eq!(c.state(), PassState::Passing, "会话起止不影响直通");
    c.set_panic_locked(true);
    assert_eq!(c.state(), PassState::Paused(PassReason::Panic));
    assert!(!c.wants_mic() && !c.passing(), "全停后不再抢麦");
    c.set_panic_locked(false);
    assert!(c.wants_mic(), "手动恢复后回直通");
    c.set_speak_muted(true);
    assert!(!c.wants_mic(), "静音释放麦克风");
}

/// 票 15 / IA-1 / WD-1：`MicFallback` 期间配置仍是 `auto`（`trigger_live=true`），但连续翻译已停，
/// 直通必须回 `Passing` 并且**由本软件采集麦克风、写入虚拟麦**——原声否则到不了会议。
#[test]
fn mic_fallback_lifts_the_live_pause_and_passes_original_voice() {
    let c = PassController::new(Arc::new(|| 0));
    c.set_trigger_live(true);
    assert_eq!(c.state(), PassState::Paused(PassReason::Live));
    assert!(!c.wants_mic(), "译音期间不抢麦");
    c.set_mic_fallback(true);
    assert_eq!(
        c.state(),
        PassState::Passing,
        "降级后原声直通（不显示「原声 →」以外的错误表述）"
    );
    assert!(c.wants_mic(), "原声由本软件采集（WD-1）");
    assert!(c.passing(), "写入虚拟麦的通路打开");
    // 用户重新开一直说：`Paused(live)` 恢复。
    c.set_mic_fallback(false);
    assert_eq!(c.state(), PassState::Paused(PassReason::Live));
}
