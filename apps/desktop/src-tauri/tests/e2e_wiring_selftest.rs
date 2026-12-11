//! 组合根装配测试·自测骨架（V2-8a-1：G22/G23/G46）：真实 `compose` + mock 平台。
//! 自测只读写端指标：**不向虚拟麦写任何新样本**（`CollectWriter` 断言）；直通关/全停 → 阶段② `unverified`；
//! 全停期间 `selftest_start` 返回 `rejected:'stopped'`；运行中不并发；结果存 `state.json selftest.last`。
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
use ptt_app::ipc_selftest::start_inner;
use ptt_app::listen::fakes::wait_until;
use ptt_platform::{DeviceId, VmicState};
use serde_json::json;

/// mock 平台默认没装虚拟麦：自测阶段②要先看到驱动在。
fn present(r: &Rig) {
    r.mock.vmic.set_state(VmicState::Present {
        device_id: DeviceId("vmic".into()),
    });
}

fn auto() -> Opts {
    Opts {
        patch: json!({"speak": {"passthrough": "auto"}}),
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

fn progress(r: &Rig) -> Vec<ptt_app::selftest::SelftestProgressData> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::SelftestProgress(e)) => Some(e.data),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn e2e_wiring_selftest_runs_end_to_end_without_writing_to_the_virtual_mic() {
    let r = rig(auto()).await;
    present(&r);
    assert!(wait_until(8, || r.writer.floor_samples.load(Ordering::SeqCst) > 0).await);
    let started = start_inner(&r.root.state, "manual").unwrap();
    let id = started.run_id.clone().expect("run_id");
    assert!(started.rejected.is_none());
    // 运行中不并发：同一 run_id，joined=true
    let again = start_inner(&r.root.state, "wizard").unwrap();
    assert_eq!((again.run_id, again.joined), (Some(id.clone()), Some(true)));
    assert!(
        wait_until(20, || !done(&r).is_empty()).await,
        "自测应结束并发 selftest_done"
    );
    let d = done(&r).remove(0);
    assert_eq!(d.run_id, id);
    // 写端指标正常（mock 写端回调推进、无欠载）→ ② 不能是 bad
    assert!(
        !d.issues.iter().any(|i| i.id == "loop_broken"),
        "健康的写端不应报 loop_broken：{:?}",
        d.issues
    );
    let out_state = progress(&r)
        .into_iter()
        .rev()
        .find(|p| p.stage == "out")
        .unwrap();
    assert!(
        matches!(out_state.state.as_str(), "ok" | "warn"),
        "{}",
        out_state.state
    );
    assert!(
        out_state
            .detail
            .as_ref()
            .and_then(|d| d.vmic.as_ref())
            .is_some(),
        "② 显示写端指标读数"
    );
    // 结果已存盘：selftest_last_get 读到同一 run
    let last = r
        .root
        .state
        .services()
        .selftest
        .get()
        .unwrap()
        .last()
        .expect("selftest.last");
    assert_eq!(last.done.run_id, id);
    // 结束后可再开新一轮
    let n = start_inner(&r.root.state, "device").unwrap();
    assert_ne!(n.run_id, Some(id));
    assert!(n.joined.is_none());
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_never_writes_samples_while_another_app_uses_the_virtual_mic() {
    // N-990（spec/ipc/18）：体检在空闲时会自己往虚拟麦写一段测试音做回环（见 e2e_wiring_selftest_probes.rs）；
    // 但别的应用（会议软件）正在用虚拟麦时**绝不写**，改读写端指标；直通关 → 底噪线程未运行 → ② 无法确认。
    let r = rig(Opts {
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    present(&r);
    r.mock.vmic.set_in_use(true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (s0, f0) = (
        r.writer.samples.load(Ordering::SeqCst),
        r.writer.floor_samples.load(Ordering::SeqCst),
    );
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_until(20, || !done(&r).is_empty()).await);
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        s0,
        "自测不向虚拟麦写真实样本"
    );
    assert_eq!(
        r.writer.floor_samples.load(Ordering::SeqCst),
        f0,
        "自测不触发底噪写入"
    );
    // 直通关 → 底噪线程未运行 → ② 无法确认（不是失败，也不是通过）
    let d = done(&r).remove(0);
    assert!(
        d.unverified.contains(&"out".to_string()),
        "{:?}",
        d.unverified
    );
    assert!(!d.issues.iter().any(|i| i.id == "loop_broken"));
    let out = progress(&r)
        .into_iter()
        .rev()
        .find(|p| p.stage == "out")
        .unwrap();
    assert_eq!(out.state, "unverified");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_write_side_fault_injection_goes_red_with_loop_broken() {
    let r = rig(auto()).await;
    present(&r);
    assert!(wait_until(8, || r.writer.floor_samples.load(Ordering::SeqCst) > 0).await);
    // 设备消失（写入端 check_alive 失败）
    r.writer.dead.store(true, Ordering::SeqCst);
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_until(20, || !done(&r).is_empty()).await);
    let d = done(&r).remove(0);
    assert!(
        d.issues.iter().any(|i| i.id == "loop_broken"),
        "{:?}",
        d.issues
    );
    assert_eq!(d.verdict, "fail");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_is_rejected_while_stopped() {
    let r = rig(auto()).await;
    present(&r);
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
    // 真实全停入口（G08）：闸门读 `AppState::stopped()`
    let a = r.root.state.panic_stop();
    r.emit_applied(&a);
    assert!(wait_until(8, || r.root.state.stopped()).await);
    let res = start_inner(&r.root.state, "manual").unwrap();
    assert_eq!(res.rejected.as_deref(), Some("stopped"));
    assert!(res.run_id.is_none());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        done(&r).is_empty() && progress(&r).is_empty(),
        "全停期间不跑、不发事件"
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_rejects_unknown_trigger() {
    let r = rig(auto()).await;
    present(&r);
    assert!(start_inner(&r.root.state, "bogus").is_err());
    r.shutdown();
}
