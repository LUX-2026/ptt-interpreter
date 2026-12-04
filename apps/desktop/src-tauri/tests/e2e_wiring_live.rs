//! 组合根装配测试·live 连续发言：开关麦、切句→翻译→朗读进虚拟麦、写麦失败停一直说（WC-5）。夹具见 common/mod.rs。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::atomic::Ordering;
use std::time::Duration;

use ptt_app::ipc::Outbound;
use ptt_app::listen::fakes::wait_until;
use ptt_app::speak::hotkeys::HK_TOGGLE;
use serde_json::json;

#[tokio::test]
async fn e2e_wiring_live_mode_opens_mic_on_toggle_and_closes_on_second_toggle() {
    let r = rig(Opts {
        patch: json!({"speak": {"trigger": "live"}}),
        ..Opts::default()
    })
    .await;
    assert!(!r.mock.mic.is_active());
    assert!(r.mock.hotkey.press(HK_TOGGLE, 0));
    r.mock.hotkey.release(HK_TOGGLE, 0);
    assert!(
        wait_until(5, || r.mock.mic.is_active()).await,
        "live 开启后连续采集"
    );
    assert!(r.mock.mic.push_samples(vec![0.3; 1_600]));
    assert!(r.mock.hotkey.press(HK_TOGGLE, 0));
    r.mock.hotkey.release(HK_TOGGLE, 0);
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "live 关闭后必须关麦"
    );
    r.shutdown();
}

impl Rig {
    /// live：经 mock 麦克风送一句话（有声 0.8s + 静音 1.2s（> 0.8s 有效句尾），真实 `LazyCutter`/`EnergyVad` 切句）。
    async fn live_say_one_sentence(&self) {
        for _ in 0..8 {
            assert!(self.mock.mic.push_samples(vec![0.3; 1_600]));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for _ in 0..12 {
            assert!(self.mock.mic.push_samples(vec![0.0; 1_600]));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn live_start(&self) {
        assert!(self.mock.hotkey.press(HK_TOGGLE, 0));
        self.mock.hotkey.release(HK_TOGGLE, 0);
        assert!(
            wait_until(5, || self.mock.mic.is_active()).await,
            "live 开启后连续采集"
        );
    }
}

/// U2（X-19/X-17 装配）：真实 compose 下 live 一句话 → 切句 → 识别 → 翻译 → 合成 → 写进虚拟麦；不弹确认面板。
#[tokio::test]
async fn e2e_wiring_live_sentence_is_cut_translated_and_spoken_into_virtual_mic() {
    let r = rig(Opts {
        patch: json!({"speak": {"trigger": "live", "confirm": false}}),
        ..Opts::default()
    })
    .await;
    r.live_start().await;
    r.live_say_one_sentence().await;
    assert!(
        wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "live 句应被合成并写进虚拟麦"
    );
    assert!(r.confirm_requests().is_empty(), "live 无确认面板");
    r.shutdown();
}

/// WC-5（票 15，取代旧的 X-03「出横幅、采集继续」装配口径）：虚拟麦写不进去 → **一直说自动停**、
/// 发一次 `speak_mic_state{state:"failed"}`；原声也出不去，不再假装在送（后续句不会被尝试写麦）。
#[tokio::test]
async fn e2e_wiring_live_vmic_failure_stops_live_and_tells_user_it_failed() {
    let r = rig(Opts {
        patch: json!({"speak": {"trigger": "live", "confirm": false}, "pipeline": {"tts_queue_max": 1}}),
        ..Opts::default()
    })
    .await;
    // N-230：启动预热（N-121 批）已把虚拟麦写入端提前打开，仅让下一次 open 失败打不到它——
    // 须同时让已打开的写入端失效（真机等价：设备被拔/采样率变化），写前校验才会走“重开→失败”的路径。
    r.writer.dead.store(true, Ordering::SeqCst);
    r.opener.fail.store(true, Ordering::SeqCst);
    r.live_start().await;
    // 送一句话（有声 + 静音切句）；写麦失败会停采集，所以不再断言每次 push 都被接收。
    for i in 0..20 {
        let pcm = if i < 8 { 0.3 } else { 0.0 };
        if !r.mock.mic.push_samples(vec![pcm; 1_600]) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        wait_until(15, || {
            r.has(|o| {
                matches!(o, Outbound::Ui(ptt_app::ipc_events::UiOut::SpeakMicState(e)) if e.data.state == "failed")
            })
        })
        .await,
        "写麦失败必须落到 speak_mic_state{{state:\"failed\"}}，不得静默"
    );
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "虚拟麦写不进去时一直说必须自动停（不是标一下就继续）"
    );
    // 已停：不会再为后续句尝试写麦（原声也出不去，不假装在送）。
    let opens_after_failure = r.opener.opens.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        r.opener.opens.load(Ordering::SeqCst),
        opens_after_failure,
        "一直说已停：不该再有写麦尝试"
    );
    r.shutdown();
}
