//! N-1314：采集启动在途时设备重建（`Action::RebuildDevices → cap_gen++`）不得把链路停在无人推进的状态。
//!
//! 真实触发：冷启动阶段 `devices.*` 配置变更或设备批次到达，状态机发出 `RebuildDevices`；
//! 若此时 actor 还停在 `CapState::Starting`（设备尚未打开、`CaptureStarted` 未处理），
//! `stop_capture` 没有句柄可停、不会发 `CaptureStopped`，也就没有人再发起采集——
//! 迟到的 `CaptureStarted` / `EnginesReady` 因代际过期被丢弃，`listen_ready` 永不到来。
//! 用同一批动作模拟「actor 队列里重建紧跟在启动后面」这一真实交错。

use std::time::Duration;

use ptt_core::{Action, Chain};

use crate::composition::pipeline::PipelineHandle;
use crate::listen::fakes::{ok_steps, wait_until, RepeatAsrFactory, Rig, RigOpts};

fn rig() -> Rig {
    Rig::new(RigOpts::new(
        Box::new(RepeatAsrFactory::scripted(vec![])),
        ok_steps(1),
    ))
}

/// 启动在途 → 设备重建：旧句柄被迟到的 `CaptureStarted` 停掉后，必须重新发起一轮采集。
#[tokio::test]
async fn device_rebuild_during_capture_start_reopens_capture() {
    let rig = rig();
    rig.pipeline.run_actions(
        Chain::Listen,
        &[Action::StartCapture, Action::RebuildDevices],
    );
    // 修复前：迟到的 CaptureStarted 停掉旧 tap 后无人重启，start_count 永远停在 1。
    assert!(
        wait_until(5, || rig.caps.capture.start_count() >= 2
            && rig.caps.capture.is_active())
        .await,
        "设备重建落在启动在途时应重新发起采集；实际 start_count={} active={}",
        rig.caps.capture.start_count(),
        rig.caps.capture.is_active()
    );
    assert!(rig.caps.capture.is_active(), "重启后的采集应保持打开");
}

/// 用户停止（`StopCapture`）落在启动在途：不得自行重启（修复不能把“暂停”也变成自动重开）。
#[tokio::test]
async fn user_stop_during_capture_start_never_reopens_capture() {
    let rig = rig();
    rig.pipeline
        .run_actions(Chain::Listen, &[Action::StartCapture, Action::StopCapture]);
    assert!(
        wait_until(5, || rig.caps.capture.start_count() >= 1).await,
        "启动在途的采集最终应打开过一次再被停止"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!rig.caps.capture.is_active(), "用户停止后不得自行重启采集");
    assert_eq!(rig.caps.capture.start_count(), 1, "用户停止后不得再开设备");
}
