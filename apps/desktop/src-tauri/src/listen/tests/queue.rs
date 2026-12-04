//! 旁听朗读队列与回声（U3b）：队列上限/过期/L2 只读最新（X-04、B107、B124）、`tts_skipped` 归因（P3-v2-03-a/b）、
//! 全停锁定期间到句与补读（B90②）、合成失败标“未朗读”。真实 actor + 真实状态机，朗读用 `FakeVoice`（hold = 一直播到被取消）。

use super::*;
use crate::listen::ports::ListenReplay;

fn voice_rig(texts: &[&'static str], hold: bool) -> Rig {
    let mut o = RigOpts::new(Box::new(script(texts)), ok_steps(texts.len()));
    o.output = "both";
    o.voice_hold = hold;
    o.tick = Duration::from_millis(50);
    Rig::new(o)
}

fn patch(rig: &Rig, v: serde_json::Value, key: &str) {
    rig.state.services().config.set_patch(&v).unwrap();
    rig.state.config_changed(vec![key.into()]);
}

fn skipped_reasons(rig: &Rig) -> Vec<&'static str> {
    rig.sink.skipped().into_iter().map(|(_, r)| r).collect()
}

#[tokio::test]
async fn queue_cap_keeps_the_newest_and_marks_dropped_sentences_skipped() {
    let rig = voice_rig(
        &["s1 s1 s1", "s2 s2 s2", "s3 s3 s3", "s4 s4 s4", "s5 s5 s5"],
        true,
    );
    patch(
        &rig,
        serde_json::json!({"pipeline": {"tts_queue_max": 2}}),
        "pipeline.tts_queue_max",
    );
    rig.start_session().await;
    rig.play(&tone_stream(5, 700, 900)).await;
    assert!(wait_until(8, || rig.sink.finals().len() == 5).await);
    assert!(
        wait_until(5, || rig.sink.skipped().len() == 2).await,
        "第 1 句在读（hold），队列上限 2：5 句里被丢掉最旧的 2 句；实际 {:?}",
        rig.sink.skipped()
    );
    let finals = rig.sink.finals();
    let ids: Vec<u64> = finals.iter().map(|f| f.utt_id).collect();
    let skipped = rig.sink.skipped();
    // 丢的是第 2、3 句（最旧的排队句），第 4、5 句留在队列里；归因到各自的 utt_id（P3-v2-03-a）
    assert_eq!(skipped[0], (ids[1], "skip_latest"));
    assert_eq!(skipped[1], (ids[2], "skip_latest"));
    assert_eq!(rig.voice.spoken().len(), 1, "只有第 1 句在读");
    // 同时发 playback_backlog（深度已裁到上限内），IPC 出口把它们映射成 tts_skipped / playback_backlog
    assert!(rig.sink.playback().iter().all(|(depth, _)| *depth <= 2));
    assert!(!rig.sink.playback().is_empty());
    let em = rig.emitted();
    assert_eq!(
        em.iter()
            .filter(|o| matches!(o, Outbound::Ui(UiOut::TtsSkipped(e)) if e.data.reason == "skip_latest"))
            .count(),
        2
    );
    assert!(em
        .iter()
        .any(|o| matches!(o, Outbound::Ui(UiOut::PlaybackBacklog(e)) if (e.data.rate - 1.0).abs() < f32::EPSILON)));
}

#[tokio::test]
async fn level_two_backlog_reads_only_the_latest_sentence() {
    let rig = voice_rig(&["a a a a", "b b b b", "c c c c", "d d d d"], true);
    rig.start_session().await;
    rig.play(&tone_stream(1, 700, 900)).await;
    assert!(wait_until(5, || rig.voice.spoken().len() == 1).await);
    // 积压升到 L2（升档防抖由 BacklogTracker 负责；这里直接回灌档位事件）
    rig.dispatch_listen(Event::BacklogChanged {
        level: BacklogLevel::L2,
    });
    rig.play(&tone_stream(3, 700, 900)).await;
    assert!(wait_until(8, || rig.sink.finals().len() == 4).await);
    assert!(
        wait_until(5, || rig.sink.skipped().len() == 2).await,
        "L2：队列里只留最新一句，更旧的 2 句标未朗读；实际 {:?}",
        rig.sink.skipped()
    );
    assert_eq!(skipped_reasons(&rig), vec!["skip_latest", "skip_latest"]);
    assert_eq!(rig.voice.spoken().len(), 1);
}

#[tokio::test]
async fn queued_sentence_expires_when_a_newer_one_exists_but_the_last_one_still_speaks() {
    let rig = voice_rig(&["x x x x", "y y y y", "z z z z"], true);
    patch(
        &rig,
        // 关掉“只读最新”，单独验证过期（积压档位本身也会因队列深度升到 L2 触发只读最新）
        serde_json::json!({"voice": {"catchup": {"tts_expire_s": 3, "skip_to_latest": false}}}),
        "voice.catchup.tts_expire_s",
    );
    rig.start_session().await;
    rig.play(&tone_stream(3, 700, 900)).await;
    assert!(wait_until(8, || rig.sink.finals().len() == 3).await);
    // 第 1 句在读；第 2、3 句排队。3s 后第 2 句作废（有更新句），第 3 句留着。
    assert!(
        wait_until(8, || rig.sink.skipped().len() == 1).await,
        "排队超 tts_expire_s 且已有更新句：作废；实际 {:?}",
        rig.sink.skipped()
    );
    let ids: Vec<u64> = rig.sink.finals().iter().map(|f| f.utt_id).collect();
    assert_eq!(rig.sink.skipped()[0], (ids[1], "expired"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.sink.skipped().len(),
        1,
        "只剩一句时不再作废（避免静默）"
    );
}

#[tokio::test]
async fn sentence_during_panic_lock_produces_no_subtitle_and_listen_restarts_after_unlock() {
    // 2026-11-29 裁定：全停期间旁听停采集与识别，说话不出字幕、不朗读、不标未朗读；解锁后旁听重新开始。
    let rig = voice_rig(&["one one one", "two two two", "three three three"], true);
    rig.start_session().await;
    rig.play(&tone_stream(1, 700, 900)).await;
    assert!(wait_until(5, || rig.voice.spoken().len() == 1).await);
    rig.state.panic_stop_with(true);
    assert!(wait_until(5, || rig.voice.cancelled.load(Ordering::SeqCst) == 1).await);
    rig.state
        .speak_observe(crate::composition::session::SpeakObs::Ui(
            ptt_core::UiEvent::OutputLocked,
        ));
    rig.play(&tone_stream(1, 700, 900)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.sink.finals().len(), 1, "全停期间不得出字幕");
    assert!(rig.sink.skipped().is_empty(), "全停期间不产生朗读回执");
    assert_eq!(rig.voice.spoken().len(), 1);
    // 解锁后旁听重新开始：新句出字幕并朗读
    rig.state
        .speak_observe(crate::composition::session::SpeakObs::Ui(
            ptt_core::UiEvent::OutputUnlocked,
        ));
    rig.dispatch_listen(Event::ListenResume);
    rig.play(&tone_stream(1, 700, 900)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 2).await);
    assert!(
        wait_until(5, || rig.voice.spoken().len() == 2).await,
        "解锁后旁听朗读恢复"
    );
}

#[tokio::test]
async fn replay_during_listen_pause_is_marked_unspoken_without_growing_backlog() {
    // N-1058②：朗读闸（`PauseListenTts`/`tts_pause`）期间补读不入队。旧行为照样 push 进朗读队列，
    // 队列深度虚增后裁队会发假的 playback_backlog；正确行为是逐次标“未朗读 paused”、队列不增长。
    let rig = voice_rig(&["one one one", "two two two"], true);
    rig.start_session().await;
    rig.play(&tone_stream(1, 700, 900)).await;
    assert!(wait_until(5, || rig.voice.spoken().len() == 1).await);
    let first = rig.sink.finals()[0].utt_id;
    // 队列上限压到 1：任何一次暂停期入队都会立刻触发裁队（旧行为 → playback_backlog）。
    patch(
        &rig,
        serde_json::json!({"pipeline": {"tts_queue_max": 1}}),
        "pipeline.tts_queue_max",
    );
    rig.state.listen_tts_paused(true);
    for _ in 0..3 {
        assert!(rig.pipeline.replay(first), "该句应在补读缓存里");
    }
    assert!(
        wait_until(5, || rig
            .sink
            .skipped()
            .iter()
            .filter(|s| **s == (first, "paused"))
            .count()
            >= 3)
        .await,
        "暂停期每次补读都要标未朗读；实际 {:?}",
        rig.sink.skipped()
    );
    assert!(
        rig.sink.playback().is_empty(),
        "暂停期队列里没有可播项，不得发 playback_backlog；实际 {:?}",
        rig.sink.playback()
    );
    assert_eq!(rig.voice.spoken().len(), 1, "暂停期不得出声");
    rig.state.listen_tts_paused(false);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        rig.voice.spoken().len(),
        1,
        "暂停期补读不入队，恢复后也不自动补播（用户可再点补读）"
    );
}

#[tokio::test]
async fn panic_marks_queued_sentences_unspoken() {
    let rig = voice_rig(&["p1 p1 p1", "p2 p2 p2", "p3 p3 p3"], true);
    rig.start_session().await;
    rig.play(&tone_stream(3, 700, 900)).await;
    assert!(wait_until(8, || rig.sink.finals().len() == 3).await);
    assert!(wait_until(5, || rig.voice.spoken().len() == 1).await);
    rig.state.panic_stop_with(true);
    let ids: Vec<u64> = rig.sink.finals().iter().map(|f| f.utt_id).collect();
    assert!(
        wait_until(5, || {
            let s = rig.sink.skipped();
            s.contains(&(ids[1], "paused")) && s.contains(&(ids[2], "paused"))
        })
        .await,
        "全停清掉的排队句要标未朗读；实际 {:?}",
        rig.sink.skipped()
    );
}

#[tokio::test]
async fn synthesis_failure_marks_the_sentence_unspoken_with_its_own_id() {
    let mut o = RigOpts::new(Box::new(script(&["fail me please"])), ok_steps(1));
    o.output = "both";
    o.voice_fail = true;
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 700, 900)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    let utt = rig.sink.finals()[0].utt_id;
    assert!(
        wait_until(5, || rig.sink.skipped().contains(&(utt, "failed"))).await,
        "合成/播放失败要标未朗读（failed）；实际 {:?}",
        rig.sink.skipped()
    );
}

#[tokio::test]
async fn subtitle_only_mode_never_emits_tts_skipped() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["quiet mode here"])),
        ok_steps(1),
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 700, 900)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        rig.sink.skipped().is_empty(),
        "不朗读的模式没有“未朗读”可言"
    );
}

/// N-1127（Q98/G10）：试听优先——打断当前朗读、试听期间到句不略过，试听结束按原顺序续播。
#[tokio::test]
async fn preview_yield_stops_current_and_resumes_interrupted_and_new_sentences() {
    let rig = voice_rig(&["one one one", "two two two", "three three three"], true);
    rig.start_session().await;
    rig.play(&tone_stream(1, 700, 900)).await;
    assert!(wait_until(5, || rig.voice.spoken().len() == 1).await);

    // 试听打断正在朗读的那句（不是只清排队）。
    rig.pipeline.preview_paused(true);
    assert!(
        wait_until(5, || rig.voice.cancelled.load(Ordering::SeqCst) == 1).await,
        "试听开始必须停掉当前朗读"
    );
    assert_eq!(rig.voice.spoken().len(), 1, "试听期间不得叠播");

    // 试听期间到句：排队，不标 tts_skipped{paused}。
    rig.play(&tone_stream(2, 700, 900)).await;
    assert!(wait_until(8, || rig.sink.finals().len() == 3).await);
    assert!(
        rig.sink.skipped().is_empty(),
        "试听期间到句不略过；实际 {:?}",
        rig.sink.skipped()
    );
    assert_eq!(rig.voice.spoken().len(), 1, "试听期间不得出声");

    // 试听结束：被打断那句放回队首续播，随后是试听期间到的新句。
    rig.pipeline.preview_paused(false);
    assert!(
        wait_until(5, || rig.voice.spoken().len() == 2).await,
        "试听结束应续播被打断的句子"
    );
    // 朗读文本是译文（`ok_steps` 把第 N 句译成「译文N」）。
    assert_eq!(rig.voice.spoken()[0], "译文1");
    assert_eq!(rig.voice.spoken()[1], "译文1");
    // 放行续播的句，确认队列里的新句也按序播出（不丢句）。
    rig.voice.release.notify_one();
    assert!(
        wait_until(5, || rig.voice.spoken().len() == 3).await,
        "被打断句播完后应继续试听期间到的新句"
    );
    assert_eq!(rig.voice.spoken()[2], "译文2");
    rig.voice.release.notify_one();
    assert!(wait_until(5, || rig.voice.spoken().len() == 4).await);
    assert_eq!(rig.voice.spoken()[3], "译文3");
    rig.voice.release.notify_one();
}
