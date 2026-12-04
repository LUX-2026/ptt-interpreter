//! 组合根装配测试·写端前置（V2-8a-0：G52 空闲底噪写线程 + G53 `vmic_stats`，D59）：真实 `compose` + mock 平台。
//! 底噪线程只在"直通生效"时写（直通关/静音/全停时停）；`vmic_stats` 随真实写端回调递增，注入欠载/回调中断/设备消失可见。
//! 不读回、不新增输入流（测试里 mock 麦克风只被直通本身打开）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::atomic::Ordering;
use std::time::Duration;

use ptt_app::listen::fakes::wait_until;
use ptt_app::speak::vmic::VmicStats;
use serde_json::json;

fn auto() -> Opts {
    Opts {
        patch: json!({"speak": {"passthrough": "auto"}}),
        grant_mic: true,
        ..Opts::default()
    }
}

fn stats(r: &Rig) -> VmicStats {
    (r.root
        .state
        .services()
        .vmic_stats
        .get()
        .expect("组合根装配了 vmic_stats"))()
}

fn floor(r: &Rig) -> usize {
    r.writer.floor_samples.load(Ordering::SeqCst)
}

#[tokio::test]
async fn e2e_wiring_idle_floor_runs_only_while_passthrough_is_active() {
    let r = rig(auto()).await;
    assert!(
        wait_until(8, || floor(&r) > 0).await,
        "直通生效且没有真实样本：底噪写线程向虚拟麦写底噪"
    );
    assert!(stats(&r).running);
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "底噪不计入真实声音（−80 dBFS 块被夹具单列）"
    );

    // 静音 → 线程停（running=false，不再写）
    r.root.passthrough.set_speak_muted(true);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let frozen = floor(&r);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(floor(&r), frozen, "静音后底噪线程不写");
    assert!(!stats(&r).running);
    r.root.passthrough.set_speak_muted(false);
    assert!(wait_until(8, || floor(&r) > frozen).await, "取消静音后恢复");

    // 全停 → 线程停
    r.root.passthrough.set_panic_locked(true);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let frozen = floor(&r);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(floor(&r), frozen, "全停后底噪线程不写");
    assert!(!stats(&r).running);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_idle_floor_does_not_run_when_passthrough_is_off() {
    let r = rig(Opts {
        grant_mic: true,
        ..Opts::default()
    })
    .await; // 夹具默认直通关
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(floor(&r), 0, "直通关：不写底噪");
    assert!(
        !stats(&r).running,
        "running=false → G23 记 unavailable（无法确认）"
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_vmic_stats_follow_the_real_writer() {
    let r = rig(auto()).await;
    assert!(wait_until(8, || floor(&r) > 0).await);
    let a = stats(&r);
    assert!(a.is_alive && a.running);
    assert_eq!((a.rate_hz, a.channels), (48_000, 2));
    // 正常：回调推进、cb_age 小、欠载 0
    let b = stats(&r);
    assert!(b.callbacks > a.callbacks, "回调计数随写端递增");
    assert_eq!(b.underruns, 0);
    assert!(b.cb_age_ms.is_some_and(|ms| ms < 500));
    // 注入欠载
    r.writer.stats_underruns.store(3, Ordering::SeqCst);
    assert_eq!(stats(&r).underruns, 3, "注入欠载 → underruns 增加");
    // 回调中断：计数不再推进、cb_age 增大
    r.writer.stats_stalled.store(true, Ordering::SeqCst);
    let c = stats(&r);
    let d = stats(&r);
    assert_eq!(c.callbacks, d.callbacks, "停写 → 回调计数不再增加");
    assert!(d.cb_age_ms.is_some_and(|ms| ms >= 500), "cb_age_ms 增大");
    // 设备消失
    r.writer.stats_stalled.store(false, Ordering::SeqCst);
    r.writer.dead.store(true, Ordering::SeqCst);
    assert!(!stats(&r).is_alive, "设备消失 → is_alive=false");
    r.shutdown();
}
