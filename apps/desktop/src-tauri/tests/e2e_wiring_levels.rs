//! 组合根装配测试·电平与"检测到你的声音"（V2 G09 `audio_levels` / `levels_watch`、G49 `mic_voiced`）：真实 `compose` + mock 平台。
//! 麦克风帧 → `PassEngine::on_frame` → 电平计；虚拟麦写入经 `MeteredSink`；事件经组合根的 130ms 轮询任务发出。
//! 无订阅不发 `audio_levels`（但 `mic_voiced` 边沿照发）；订阅后 ≤8Hz；`voiced_recent` 静默满 2 秒回 false；`sending` 随直通状态。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::time::{Duration, Instant};

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::{AudioLevelsData, MicVoicedData, UiOut};
use ptt_app::listen::fakes::wait_until;
use ptt_app::speak::hotkeys::HK_HOLD;
use serde_json::json;

fn auto() -> Opts {
    Opts {
        patch: json!({"speak": {"passthrough": "auto"}}),
        grant_mic: true,
        ..Opts::default()
    }
}

fn levels(r: &Rig) -> Vec<AudioLevelsData> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::AudioLevels(e)) => Some(e.data),
            _ => None,
        })
        .collect()
}

fn voiced(r: &Rig) -> Vec<MicVoicedData> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::MicVoiced(e)) => Some(e.data),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn e2e_wiring_levels_no_watch_no_levels_but_voiced_edges_fire_and_fall_after_2s() {
    let r = rig(auto()).await;
    assert!(wait_until(8, || r.mock.mic.is_active()).await);
    // 说话 600ms：无任何订阅
    for _ in 0..6 {
        r.mock.mic.push_samples(vec![0.3; 1_600]);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        wait_until(4, || voiced(&r).first().is_some_and(|v| v.voiced)).await,
        "上沿不依赖订阅"
    );
    assert!(levels(&r).is_empty(), "无订阅不发 audio_levels");
    // 静默：满 2 秒后下沿
    let t0 = Instant::now();
    assert!(
        wait_until(6, || voiced(&r).iter().any(|v| !v.voiced)).await,
        "静默后 mic_voiced 回 false"
    );
    assert!(
        t0.elapsed() >= Duration::from_millis(1_000),
        "不早于静默开始后约 2 秒"
    );
    assert_eq!(
        voiced(&r).iter().filter(|v| v.voiced).count(),
        1,
        "上沿只发一次"
    );
    assert!(levels(&r).is_empty());
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_levels_watch_emits_at_most_8hz_with_sending_orig_and_out_level() {
    let r = rig(auto()).await;
    assert!(wait_until(8, || r.mock.mic.is_active()).await);
    // 经命令层内层（`levels_watch` 只多一步取 `Window::label()`）订阅，而不是直接碰电平计。
    ptt_app::ipc::levels_watch_for(&r.root.state, "overlay", true);
    ptt_app::ipc::levels_watch_for(&r.root.state, "overlay", true); // 同窗口重复 on 只算一个
    assert_eq!(r.root.state.services().levels.get().unwrap().watchers(), 1);
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(2_000) {
        r.mock.mic.push_samples(vec![0.3; 1_600]);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ls = levels(&r);
    assert!(ls.len() >= 6, "订阅后应有事件，实际 {}", ls.len());
    assert!(
        ls.len() <= 17,
        "2 秒内 ≤8Hz（≤16 帧 + 1 容差），实际 {}",
        ls.len()
    );
    let last = ls.last().unwrap();
    assert_eq!(last.sending, "orig", "直通中 sending=orig");
    assert!(last.voiced_recent);
    assert!(
        last.mic_dbfs > -30.0 && last.mic_dbfs <= 0.0,
        "mic {}",
        last.mic_dbfs
    );
    assert!(
        ls.iter().any(|l| l.out_dbfs > -60.0),
        "原声写进虚拟麦后 out_dbfs 有读数"
    );
    // 窗口关闭 → 不再发
    ptt_app::ipc::levels_watch_for(&r.root.state, "overlay", false);
    assert_eq!(r.root.state.services().levels.get().unwrap().watchers(), 0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let n = levels(&r).len();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(levels(&r).len(), n, "退订后不再发");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_levels_sending_follows_orig_then_tr_on_hold_key() {
    let r = rig(auto()).await;
    assert!(wait_until(8, || r.mock.mic.is_active()).await);
    ptt_app::ipc::levels_watch_for(&r.root.state, "overlay", true);
    // 直通中：orig
    assert!(
        wait_until(8, || {
            r.mock.mic.push_samples(vec![0.3; 1_600]);
            levels(&r).last().is_some_and(|l| l.sending == "orig")
        })
        .await,
        "直通中 sending=orig"
    );
    // 按发言键 → 译音链路接手：sending=tr（真实 compose 的状态机/直通控制器）
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        wait_until(8, || levels(&r).last().is_some_and(|l| l.sending == "tr")).await,
        "按住发言键后 sending=tr"
    );
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    r.shutdown();
}
