//! N-050：发言首字丢帧——直通让麦克风常开时，按键前到达的帧先留在前导环，按下发言键时并进本次录音。

use super::*;

/// 未采集时送 500ms：前导环只留最近 300ms（16kHz = 4800 样本）；按下后并入录音，后续帧照常追加。
#[tokio::test(start_paused = true)]
async fn frames_before_capture_are_prepended_and_capped_to_300ms() {
    let (mut a, _rx) = mk_actor(cfg());

    a.handle(Msg::In(tone(500)));
    assert!(!a.capturing);
    assert_eq!(a.pre_roll.len(), 4_800, "只留最近 300ms");
    assert!(a.buf.is_empty(), "未采集不进录音缓冲");

    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 1_000 }));
    assert!(a.capturing);
    assert!(a.pre_roll.is_empty(), "前导环已并入录音");
    assert_eq!(a.buf.len(), 4_800, "按键前的 300ms 进本次录音");

    a.handle(Msg::In(tone(100)));
    assert_eq!(a.buf.len(), 6_400, "按下后的帧照常追加（+100ms）");
}

/// 麦克风关过一段时间（帧停止）后再按发言键：旧音频不得并进本次录音。
#[tokio::test(start_paused = true)]
async fn stale_pre_roll_is_dropped_after_mic_was_closed() {
    let (mut a, _rx) = mk_actor(cfg());

    a.handle(Msg::In(tone(300)));
    assert!(!a.pre_roll.is_empty());
    tokio::time::advance(Duration::from_secs(2)).await;

    a.handle(Msg::In(Input::HotkeyPressed { now_ms: 3_000 }));
    assert!(a.capturing);
    assert!(a.pre_roll.is_empty());
    assert!(a.buf.is_empty(), "超过 500ms 没有新帧 → 前导环丢弃");
}

/// 采集开始前到达的帧不算“麦克风就绪”（直通常开时不得提前显示录音中）。
#[tokio::test(start_paused = true)]
async fn pre_roll_frames_do_not_mark_mic_ready() {
    let (mut a, _rx) = mk_actor(cfg());

    a.handle(Msg::In(tone(200)));
    assert!(!a.mic_ready_sent);
    assert!(a.buf.is_empty());
}
