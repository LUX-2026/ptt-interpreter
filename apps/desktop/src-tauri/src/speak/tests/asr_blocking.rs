//! 发言链路：识别阻塞期间取消与忙碌仍有效。

use super::*;

async fn wait_asr_entered(rel: &crate::speak::fakes::AsrRelease) {
    tokio::time::timeout(WAIT, async {
        let dl = std::time::Instant::now() + Duration::from_secs(5);
        while !rel.entered() {
            assert!(std::time::Instant::now() < dl, "ASR never entered");
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("wait asr entered");
}

#[tokio::test(start_paused = true)]
async fn cancel_is_handled_promptly_while_asr_is_blocking() {
    let (asr, rel) = FakeAsr::new(vec![Ok("你好")]).with_block();
    let mut h = Harness::with_asr(
        cfg(),
        asr,
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_phase(Phase::Recognizing).await;
    wait_asr_entered(&rel).await;
    // 识别仍卡在阻塞线程里，Cancel 必须照样被事件循环处理
    h.h.send(Input::Cancel);
    h.wait_phase(Phase::Idle).await;
    rel.release();
    tokio::time::advance(Duration::from_secs(5)).await;
    h.settle().await;
    assert_eq!(h.tr.calls(), 0, "取消后迟到的识别结果被丢弃");
    assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
}

#[tokio::test(start_paused = true)]
async fn press_while_asr_is_blocking_is_ignored_and_sentence_still_reaches_confirm() {
    let (asr, rel) = FakeAsr::new(vec![Ok("你好")]).with_block();
    let mut h = Harness::with_asr(
        cfg(),
        asr,
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    h.wait_phase(Phase::Recognizing).await;
    wait_asr_entered(&rel).await;
    // 票 06：识别中再按说话 = 忽略并提示「上一句还在处理」，不覆盖、不排队。
    h.press();
    h.wait_for(is_busy(BusyReason::Processing)).await;
    // tokio 定时器仍在走：虚拟时间推进后 sleep 型任务被唤醒
    let t0 = h.clock_ms();
    tokio::time::advance(Duration::from_secs(3)).await;
    assert!(h.clock_ms() >= t0 + 3_000);
    rel.release();
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.settle().await;
    assert_eq!(h.tr.calls(), 1, "阻塞的识别放行后照常翻译");
    tokio::time::advance(Duration::from_secs(60)).await;
    h.settle().await;
    assert!(
        !h.saw(|n| matches!(n, Notice::Ui(UiEvent::Discarded { .. }))),
        "票 11：待确认没有倒计时，不会被时间丢弃"
    );
}
