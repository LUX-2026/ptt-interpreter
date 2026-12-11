//! TPB-1 接线（issue #109）：`TtsHub` 的本地 TTS 线程数必须来自装配时的 `tune_snapshot`，
//! 不能让装配调用方另填一个常数。用 16 核 B 档造出非 4 的取值（8）：有人把装配改成硬编码 4 时这里必红。
//!
//! 走真实的 `compose()`（与生产同一路径）；测试只断言装配产物，不需要启动旁听。

mod common;
use common::*;
use serde_json::json;

#[tokio::test]
async fn tts_threads_come_from_the_tune_snapshot_at_assembly() {
    // 16 核 B 档：listen 2、speak 4、TTS 初始 clamp(16,2,8)=8；
    // 总额（8+2+4+草稿+标点）不超过 16，两档让位都不触发。
    let hardware = ptt_capability::HardwareInfo {
        cores: 16,
        ..hw(ptt_capability::Chip::AppleSilicon, 24)
    };
    let r = rig(Opts {
        hardware,
        patch: json!({"perf": {"tier_override": "B"}}),
        ..Opts::default()
    })
    .await;

    let expected =
        ptt_app::composition::root::tune_snapshot(r.root.state.services(), &hardware).tts_threads;
    assert_eq!(
        expected, 8,
        "16 核 B 档的调参快照应是 8 线程（非 4，才能区分硬编码）"
    );
    assert_eq!(
        r.root.tts.threads(),
        expected,
        "TtsHub 的线程数必须与装配时的 Tune.tts_threads 一致"
    );
    r.shutdown();
}
