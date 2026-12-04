//! 旁听健康（T-0050A）与补读。

use super::*;

// ───────────── listen_health（T-0050A）：手动时钟，不真等 3/10 秒 ─────────────

use crate::listen::fakes::ManualClock;
use crate::quick::ListenHealth;

fn health_rig(asr: OnceAsrFactory) -> (Rig, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::default());
    let mut o = RigOpts::new(Box::new(asr), ok_steps(4));
    o.clock = Some(clock.clone());
    o.tick = Duration::from_millis(10);
    (Rig::new(o), clock)
}

fn kinds(rig: &Rig) -> Vec<ListenHealth> {
    rig.sink.healths().iter().map(|h| h.kind).collect()
}

/// 给 actor 的定时器几个周期来复核。
async fn settle() {
    tokio::time::sleep(Duration::from_millis(80)).await;
}

/// 推 `secs` 秒（每秒一段、每段前把手动时钟拨快 1 秒）的恒定幅度“底噪”。
async fn play_level(rig: &Rig, clock: &ManualClock, secs: usize, level: f32) {
    for _ in 0..secs {
        clock.advance(1_000);
        rig.play(&vec![level; 16_000]).await;
    }
    settle().await;
}

#[tokio::test]
async fn listen_health_idle_after_3s_only_on_change_and_clears_on_frame() {
    let (rig, clock) = health_rig(script(&[]));
    rig.start_session().await;
    settle().await;
    assert!(kinds(&rig).is_empty(), "刚开始不报");
    clock.advance(2_999);
    settle().await;
    assert!(kinds(&rig).is_empty(), "3 秒以内不报");
    clock.advance(1);
    assert!(
        wait_until(5, || kinds(&rig) == [ListenHealth::Idle]).await,
        "T-09：恰好 3 秒即报"
    );
    clock.advance(20_000);
    settle().await;
    assert_eq!(kinds(&rig), [ListenHealth::Idle], "仍无帧：不重复发");
    // 来一段正常音量（底噪，非语音）→ 恢复
    play_level(&rig, &clock, 1, 0.008).await;
    assert_eq!(kinds(&rig), [ListenHealth::Idle, ListenHealth::Ok]);
    // 事件信封走 AppSink：UiOut::ListenHealth 且 chain=listen
    let evs: Vec<_> = rig
        .emitted()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::ListenHealth(e)) => Some(e),
            _ => None,
        })
        .collect();
    assert_eq!(evs.len(), 2);
    assert_eq!(evs[0].data.kind, ListenHealth::Idle);
    assert!(evs[0].data.since_ms >= 3_000);
    assert_eq!(evs[1].data.since_ms, 0);
    // 同时写进 tray_state.health
    assert_eq!(rig.state.tray_state().health, ListenHealth::Ok);
}

#[tokio::test]
async fn listen_health_peer_not_speaking_with_normal_level_never_alarms() {
    let (rig, clock) = health_rig(script(&[]));
    rig.start_session().await;
    // 60 秒里帧一直在、音量正常（−42 dBFS 底噪，VAD 判非语音）：对方只是没说话。
    play_level(&rig, &clock, 60, 0.008).await;
    assert!(kinds(&rig).is_empty(), "不得报警：{:?}", kinds(&rig));
    assert_eq!(rig.state.tray_state().health, ListenHealth::Ok);
}

#[tokio::test]
async fn listen_health_too_quiet_needs_10s_and_a_normal_frame_clears_it() {
    let (rig, clock) = health_rig(script(&[]));
    rig.start_session().await;
    // 先有 1 秒正常音量（t=1000），之后很小声（−60 dBFS，非全 0）：起点 t=2000。
    play_level(&rig, &clock, 1, 0.008).await;
    play_level(&rig, &clock, 9, 0.001).await;
    assert!(kinds(&rig).is_empty(), "未满 10 秒：{:?}", kinds(&rig));
    play_level(&rig, &clock, 1, 0.001).await; // t=11000：恰 9000
    assert!(kinds(&rig).is_empty());
    play_level(&rig, &clock, 1, 0.001).await; // t=12000：满 10000
    assert_eq!(kinds(&rig), [ListenHealth::TooQuiet]);
    assert!(rig.sink.healths()[0].since_ms >= 10_000);
    play_level(&rig, &clock, 1, 0.008).await;
    assert_eq!(kinds(&rig), [ListenHealth::TooQuiet, ListenHealth::Ok]);
}

#[tokio::test]
async fn listen_health_pause_resets_and_resume_regrants_grace() {
    let (rig, clock) = health_rig(script(&[]));
    rig.start_session().await;
    clock.advance(3_500);
    assert!(wait_until(5, || kinds(&rig) == [ListenHealth::Idle]).await);
    rig.state.listen_pause().expect("pause");
    assert!(wait_until(5, || !rig.caps.capture.is_active()).await);
    assert!(
        wait_until(5, || kinds(&rig) == [ListenHealth::Idle, ListenHealth::Ok]).await,
        "暂停复位：{:?}",
        kinds(&rig)
    );
    // 暂停期间无论多久都不报。
    clock.advance(600_000);
    settle().await;
    assert_eq!(kinds(&rig).len(), 2);
    // 恢复：重新给 3 秒宽限。
    rig.state.listen_resume().expect("resume");
    assert!(wait_until(5, || rig.caps.capture.is_active()).await);
    settle().await;
    clock.advance(2_999);
    settle().await;
    assert_eq!(kinds(&rig).len(), 2, "宽限内不报");
    clock.advance(1);
    assert!(
        wait_until(5, || kinds(&rig).len() == 3).await,
        "T-09：恰好 3 秒即报"
    );
    assert_eq!(kinds(&rig)[2], ListenHealth::Idle);
}

#[tokio::test]
async fn listen_health_session_end_resets() {
    let (rig, clock) = health_rig(script(&[]));
    rig.start_session().await;
    // 空闲宽限起点（`active_at`）是 actor 处理“采集/引擎就绪”那一刻读的手动时钟：这两步是异步的。
    // 旧写法先一次拨到 4 秒再等 Idle——若 actor 尚未就绪，起点会被顶到 4000，Idle 永远等不到
    //（2026-11-26 合入 main 后的 L2 并发红就是这一次序）。改成在同一个 5 秒预算里逐次推进时钟，
    // 直到它报出 Idle；断言仍是“沉默到阈值只报一次 Idle”，不假设拨表与就绪的先后。
    assert!(
        wait_until(5, || {
            if kinds(&rig) == [ListenHealth::Idle] {
                return true;
            }
            clock.advance(1_000);
            false
        })
        .await,
        "沉默未报 Idle 或事件序列不符：{:?}",
        kinds(&rig)
    );
    rig.state.session_end();
    assert!(
        wait_until(5, || kinds(&rig) == [ListenHealth::Idle, ListenHealth::Ok]).await,
        "会话结束复位：{:?}",
        kinds(&rig)
    );
    assert_eq!(rig.state.tray_state().health, ListenHealth::Ok);
}

#[tokio::test]
async fn listen_health_asr_down_after_three_failures_and_clears_on_success() {
    let asr = OnceAsrFactory::scripted(vec![
        Err("boom"),
        Err("boom"),
        Err("boom"),
        Ok("hello again friends"),
    ]);
    let (rig, _clock) = health_rig(asr);
    rig.start_session().await;
    rig.play(&tone_stream(3, 1000, 1000)).await;
    assert!(
        wait_until(5, || kinds(&rig) == [ListenHealth::AsrDown]).await,
        "连续 3 次失败：{:?}",
        kinds(&rig)
    );
    assert_eq!(rig.state.tray_state().health, ListenHealth::AsrDown);
    // 之后一次成功 → 恢复
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || kinds(&rig)
            == [ListenHealth::AsrDown, ListenHealth::Ok])
        .await,
        "{:?}",
        kinds(&rig)
    );
}

#[tokio::test]
async fn listen_health_sharing_hidden_reported_while_session_lives_and_reset_after() {
    let (rig, clock) = health_rig(script(&[]));
    // 没有会话：不报。
    rig.pipeline.set_sharing_hidden(true);
    settle().await;
    assert!(kinds(&rig).is_empty());
    rig.start_session().await;
    assert!(wait_until(5, || kinds(&rig) == [ListenHealth::SharingHidden]).await);
    assert_eq!(rig.state.tray_state().health, ListenHealth::SharingHidden);
    // 保持有帧，避免 idle 抢占。
    play_level(&rig, &clock, 1, 0.008).await;
    rig.pipeline.set_sharing_hidden(false);
    assert!(
        wait_until(5, || kinds(&rig)
            == [ListenHealth::SharingHidden, ListenHealth::Ok])
        .await
    );
}

// ───────────── 翻译健康（R10：连续 2 句最终失败 → 降级；成功一句清零） ─────────────

#[tokio::test]
async fn two_final_translate_failures_mark_translate_broken_and_one_success_clears() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["one", "two", "three"])),
        vec![
            Step::err(TranslateError::new(TrKind::Auth)),
            Step::err(TranslateError::new(TrKind::Auth)),
            Step::ok("好了"),
        ],
    ));
    rig.start_session().await;
    for i in 0..2 {
        rig.play(&tone_stream(1, 1000, 1000)).await;
        assert!(wait_until(5, || rig.sink.finals().len() == i + 1).await);
    }
    assert!(
        wait_until(5, || rig.sink.healths().iter().any(|h| h.translate_broken)).await,
        "连续 2 句最终失败 → 降级"
    );
    let broken = rig
        .sink
        .healths()
        .into_iter()
        .find(|h| h.translate_broken)
        .expect("有降级事件");
    assert_eq!(
        broken.tr_fail_streak, 2,
        "计数在 listen actor，事件携带事实"
    );
    // 一句翻译成功即自动恢复（不弹「已恢复」；事实清零）
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 3).await);
    assert!(
        wait_until(5, || {
            rig.sink
                .healths()
                .last()
                .is_some_and(|h| !h.translate_broken && h.tr_fail_streak == 0)
        })
        .await,
        "成功一句清零并恢复"
    );
}

/// T-0056：旁听句可经 `tts_replay` 补读——命中补读缓存 → 重新排队朗读；未知句 → false；会话结束清空。
#[tokio::test]
async fn listen_sentence_can_be_replayed_until_session_ends() {
    use crate::listen::ports::ListenReplay;
    let mut o = RigOpts::new(Box::new(script(&["one one one"])), ok_steps(1));
    o.output = "both";
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.voice.spoken().len() == 1).await,
        "首次朗读"
    );
    let utt = rig.sink.finals()[0].utt_id;
    assert!(!rig.pipeline.replay(utt + 999), "未知句不在补读缓存");
    assert!(rig.pipeline.replay(utt), "旁听句应可补读");
    assert!(
        wait_until(5, || rig.voice.spoken().len() == 2).await,
        "补读 = 再朗读一遍"
    );
    assert_eq!(rig.voice.spoken()[0], rig.voice.spoken()[1]);
    let _ = rig.state.session_end();
    assert!(
        wait_until(5, || !rig.pipeline.replay(utt)).await,
        "会话结束后补读缓存清空"
    );
}
