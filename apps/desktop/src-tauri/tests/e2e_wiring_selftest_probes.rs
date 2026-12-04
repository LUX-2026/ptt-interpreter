//! 组合根装配测试·体检主动探测（N-990，spec/ipc/18）：真实 `compose` + mock 平台。
//! 零用户动作：麦克风底噪、系统声音回环、虚拟麦回环都由应用自己完成；有会话/别的应用在用虚拟麦时绝不写测试音；
//! 结果以 `items[]` 进 `selftest.last` 与 `selftest_explain`。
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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::{Mutex, MutexGuard};

/// `meeting_detect::self_mic_busy()` 是进程级全局：同二进制里别的用例开麦时它也变真，
/// 并发跑会让主动探测误判“此刻正在使用（busy）”。本文件的用例共享这把锁，逐个跑。
fn serial() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

async fn guard() -> MutexGuard<'static, ()> {
    serial().lock().await
}

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::ipc_selftest::start_inner;
use ptt_app::listen::fakes::wait_until;
use ptt_app::selftest::items::CheckItem;
use ptt_platform::{AudioFrame, DeviceId, FrameSource, PermKind, PermState, VmicState};
use serde_json::json;

fn present(r: &Rig) {
    r.mock.vmic.set_state(VmicState::Present {
        device_id: DeviceId("vmic".into()),
    });
}

/// 直通关（写通道不运行）、麦克风已授权；系统声音已授权。
fn idle() -> Opts {
    Opts {
        grant_mic: true,
        ..Opts::default()
    }
}

fn done(r: &Rig) -> Vec<ptt_app::selftest::SelftestDoneData> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::SelftestDone(e)) => Some(e.data),
            _ => None,
        })
        .collect()
}

fn item<'a>(d: &'a ptt_app::selftest::SelftestDoneData, id: &str) -> &'a CheckItem {
    d.items.iter().find(|i| i.id == id).unwrap_or_else(|| {
        panic!(
            "缺少检查项 {id}：{:?}",
            d.items.iter().map(|i| &i.id).collect::<Vec<_>>()
        )
    })
}

fn noise(n: usize, amp: f32, seed: u32) -> Vec<f32> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((x >> 8) as f32 / 8_388_608.0 - 1.0) * amp
        })
        .collect()
}

/// 模拟“麦克风/虚拟麦输入端”：流一打开就持续送帧（`loud` = 带明显信号）。
fn feed_mic(r: &Rig, loud: bool, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    let mic = Arc::clone(&r.mock.mic);
    std::thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            if mic.is_active() {
                let amp = if loud { 0.3 } else { 0.004 };
                mic.push_samples(noise(1_600, amp, 99));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    })
}

#[tokio::test]
async fn e2e_wiring_probe_mic_path_is_tested_without_any_voice_and_closes_the_stream() {
    let _serial = guard().await;
    let r = rig(idle()).await;
    present(&r);
    let stop = Arc::new(AtomicBool::new(false));
    let feeder = feed_mic(&r, false, Arc::clone(&stop));
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_until(30, || !done(&r).is_empty()).await);
    stop.store(true, Ordering::Release);
    feeder.join().unwrap();
    let d = done(&r).remove(0);
    let m = item(&d, "env.mic_path");
    assert_eq!(
        (m.state.as_str(), m.reason.as_str(), m.proof.as_str()),
        ("pass", "frames_ok", "probe"),
        "{m:?}"
    );
    assert!(!r.mock.mic.is_active(), "探测完必须关掉麦克风");
    assert!(r.mock.mic.start_count() >= 1);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_probe_vmic_loopback_writes_a_short_tone_only_when_idle_and_reads_it_back() {
    let _serial = guard().await;
    let r = rig(idle()).await;
    present(&r);
    let (s0, f0) = (
        r.writer.samples.load(Ordering::SeqCst),
        r.writer.floor_samples.load(Ordering::SeqCst),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let feeder = feed_mic(&r, true, Arc::clone(&stop));
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_until(30, || !done(&r).is_empty()).await);
    stop.store(true, Ordering::Release);
    feeder.join().unwrap();
    let d = done(&r).remove(0);
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst) - s0,
        24 * 600,
        "只写了一段 0.6 秒的测试音"
    );
    assert_eq!(
        r.writer.floor_samples.load(Ordering::SeqCst),
        f0,
        "不碰底噪线程"
    );
    let v = item(&d, "env.vmic_path");
    assert_eq!(
        (v.state.as_str(), v.reason.as_str(), v.proof.as_str()),
        ("pass", "loopback_ok", "probe"),
        "{v:?}"
    );
    assert!(
        !d.unverified.contains(&"out".to_string()),
        "{:?}",
        d.unverified
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_probe_vmic_silent_readback_goes_red_loop_broken() {
    let _serial = guard().await;
    let r = rig(idle()).await;
    present(&r);
    // 没人往输入端送帧 = 写进去的测试音没有收回
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_until(30, || !done(&r).is_empty()).await);
    let d = done(&r).remove(0);
    assert!(
        d.issues.iter().any(|i| i.id == "loop_broken"),
        "{:?}",
        d.issues
    );
    assert_eq!(d.verdict, "fail");
    assert_eq!(item(&d, "env.vmic_path").reason, "silent_readback");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_probe_never_writes_a_tone_while_another_app_uses_the_virtual_mic() {
    let _serial = guard().await;
    let r = rig(idle()).await;
    present(&r);
    r.mock.vmic.set_in_use(true); // 会议软件正在读虚拟麦
    let s0 = r.writer.samples.load(Ordering::SeqCst);
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_until(30, || !done(&r).is_empty()).await);
    let d = done(&r).remove(0);
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        s0,
        "别的应用在用虚拟麦时，绝不往里写测试音"
    );
    let v = item(&d, "env.vmic_path");
    assert_eq!((v.state.as_str(), v.reason.as_str()), ("na", "in_use"));
    assert!(d.unverified.contains(&"out".to_string()));
    assert!(!d.issues.iter().any(|i| i.id == "loop_broken"));
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_probe_system_capture_loopback_hears_its_own_tone() {
    let _serial = guard().await;
    let r = rig(idle()).await;
    present(&r);
    r.mock
        .perms
        .set_state(PermKind::SystemAudio, PermState::Granted);
    // 模拟系统：默认只有极轻的底噪；一旦应用往“默认输出写入端”放了测试音，就把测试音（1kHz）送回系统声音采集。
    let stop = Arc::new(AtomicBool::new(false));
    let (cap, hp, st) = (
        Arc::clone(&r.mock.capture),
        Arc::clone(&r.hp_writer),
        Arc::clone(&stop),
    );
    let feeder = std::thread::spawn(move || {
        let mut tone_at: Option<std::time::Instant> = None;
        let mut n = 0usize;
        while !st.load(Ordering::Acquire) {
            if tone_at.is_none() && hp.samples.load(Ordering::SeqCst) > 0 {
                tone_at = Some(std::time::Instant::now());
            }
            let loud = tone_at.is_some_and(|t| t.elapsed() < Duration::from_millis(450));
            let mono: Vec<f32> = (0..2_400)
                .map(|i| {
                    let t = (n + i) as f32 / 48_000.0;
                    let tone = if loud {
                        (2.0 * std::f32::consts::PI * 1_000.0 * t).sin() * 0.04
                    } else {
                        0.0
                    };
                    tone + noise(1, 0.0005, (n + i) as u32)[0]
                })
                .collect();
            n += 2_400;
            let samples: Vec<f32> = mono.iter().flat_map(|v| [*v, *v]).collect();
            cap.push_frame(AudioFrame {
                samples: samples.into(),
                sample_rate: 48_000,
                channels: 2,
                ts_mono_ns: 0,
                source: FrameSource::SystemMix,
            });
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let stop2 = Arc::new(AtomicBool::new(false));
    let mic_feeder = feed_mic(&r, true, Arc::clone(&stop2));
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_until(40, || !done(&r).is_empty()).await);
    stop.store(true, Ordering::Release);
    stop2.store(true, Ordering::Release);
    feeder.join().unwrap();
    mic_feeder.join().unwrap();
    let d = done(&r).remove(0);
    let c = item(&d, "env.capture_path");
    assert_eq!(
        (c.state.as_str(), c.reason.as_str(), c.proof.as_str()),
        ("pass", "loopback_ok", "probe"),
        "{c:?}"
    );
    assert!(
        r.hp_writer.samples.load(Ordering::SeqCst) >= 24 * 280,
        "应经默认输出写入端放了一段测试音"
    );
    assert!(!r.mock.capture.is_active(), "探测完必须停掉采集");
    // 结果同时进 selftest.last 与 explain（状态与诊断页的数据来源）
    let svc = r.root.state.services().selftest.get().unwrap();
    assert_eq!(svc.last().unwrap().done.items, d.items);
    assert_eq!(svc.explain().items, d.items);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_probe_system_capture_silence_is_need_you_not_a_demand_to_play_audio() {
    let _serial = guard().await;
    let r = rig(idle()).await;
    present(&r);
    r.mock
        .perms
        .set_state(PermKind::SystemAudio, PermState::Granted);
    // 系统只送静音帧（授权没生效的典型表现）。
    let stop = Arc::new(AtomicBool::new(false));
    let (cap, st) = (Arc::clone(&r.mock.capture), Arc::clone(&stop));
    let feeder = std::thread::spawn(move || {
        while !st.load(Ordering::Acquire) {
            cap.push_frame(AudioFrame {
                samples: vec![0.0f32; 4_800].into(),
                sample_rate: 48_000,
                channels: 2,
                ts_mono_ns: 0,
                source: FrameSource::SystemMix,
            });
            std::thread::sleep(Duration::from_millis(40));
        }
    });
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_until(40, || !done(&r).is_empty()).await);
    stop.store(true, Ordering::Release);
    feeder.join().unwrap();
    let d = done(&r).remove(0);
    let c = item(&d, "env.capture_path");
    assert_eq!(
        (c.state.as_str(), c.reason.as_str()),
        ("need_you", "tone_not_heard")
    );
    assert!(c.message.contains("移除再重新添加"));
    assert_eq!(item(&d, "auth.system_audio").reason, "not_effective");
    assert!(d.issues.iter().any(|i| i.id == "need_restart_app"));
    // 任何一条文案都不得要求用户去播放声音/说话
    for i in &d.items {
        assert!(
            !i.message.contains("播放一段") && !i.message.contains("请说话"),
            "{}",
            i.id
        );
    }
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_probe_items_cover_a_b_c_and_never_leak_secrets() {
    let _serial = guard().await;
    let r = rig(idle()).await;
    present(&r);
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_until(30, || !done(&r).is_empty()).await);
    let d = done(&r).remove(0);
    let cats: std::collections::BTreeSet<&str> =
        d.items.iter().map(|i| i.category.as_str()).collect();
    assert_eq!(
        cats.into_iter().collect::<Vec<_>>(),
        vec!["auth", "env", "setup"]
    );
    // C：会议软件里选 BlackHole 无法自动检测 → 需你确认 + 一步说明，不改变 verdict
    let m = item(&d, "setup.meeting_mic");
    assert_eq!((m.state.as_str(), m.proof.as_str()), ("need_you", "hint"));
    let all = serde_json::to_string(&d).unwrap();
    assert!(!all.contains("sk-"), "不得含密钥");
    // 允许丢弃：测试装配返回值不参与断言
    let _ = json!({});
    r.shutdown();
}
