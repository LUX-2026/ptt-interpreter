//! 播放队列测试：积压级别 L1–L5。

use super::*;

// ───────────── 积压级别 L1–L5 ─────────────

#[test]
fn playback_l1_accelerates_up_to_max_rate_and_reports_backlog() {
    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    q.enqueue(u(2, ONE));
    q.drain_events();
    q.set_level(BacklogLevel::L1);
    let evs = q.drain_events();
    assert!(evs.iter().any(|e| matches!(
        e,
        PlaybackEvent::Backlog { depth: 2, rate, .. } if (*rate - 1.2).abs() < 1e-3
    )));
    q.enqueue(u(3, ONE));
    assert!((q.current_rate() - 1.3).abs() < 1e-3, "封顶 max_rate");
    let j = q.next_job().unwrap();
    assert!((j.speed - 1.3).abs() < 1e-3);
    // 降回 L0 → 倍率恢复并通知。
    q.set_level(BacklogLevel::L0);
    assert!(q.drain_events().iter().any(|e| matches!(
        e,
        PlaybackEvent::Backlog { rate, .. } if (*rate - 1.0).abs() < 1e-3
    )));
}

#[test]
fn playback_l2_to_l4_read_only_the_latest_and_never_touch_started_head() {
    for level in [BacklogLevel::L2, BacklogLevel::L3, BacklogLevel::L4] {
        let (mut q, _) = mk();
        q.enqueue(u(1, ONE));
        q.next_job().unwrap();
        q.enqueue(u(2, ONE));
        q.enqueue(u(3, ONE));
        q.drain_events();
        q.set_level(level);
        assert_eq!(
            skipped(&q.drain_events()),
            vec![(2, SkipReason::SkipLatest)],
            "{level:?}"
        );
        // 之后进来的新句同样只留最新。
        q.enqueue(u(4, ONE));
        assert_eq!(
            skipped(&q.drain_events()),
            vec![(3, SkipReason::SkipLatest)]
        );
    }
}

#[test]
fn playback_l5_pauses_speech_but_user_replay_still_works() {
    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    q.enqueue(u(2, ONE));
    q.drain_events();
    q.set_level(BacklogLevel::L5);
    assert_eq!(
        skipped(&q.drain_events()),
        vec![(1, SkipReason::Paused), (2, SkipReason::Paused)]
    );
    assert_eq!(q.depth(), 0);
    // 暂停期间新句直接略过（不排队、不合成）。
    assert_eq!(
        q.enqueue(u(3, ONE)),
        EnqueueOutcome::Skipped(SkipReason::Paused)
    );
    assert!(q.next_job().is_none());
    // 补读：用户触发，L5 下也读。
    assert!(q.replay(1));
    assert_eq!(drain(&mut q), vec![(1, 0)]);
    // 恢复后正常。
    q.set_level(BacklogLevel::L4);
    assert_eq!(q.enqueue(u(4, ONE)), EnqueueOutcome::Queued);
}

#[test]
fn playback_l5_drops_unplayed_chunks_of_started_utterance() {
    let (mut q, _) = mk();
    q.enqueue(u(1, THREE));
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, ok(500));
    let p = q.next_playable().unwrap(); // 块 0 已交给播放端
    let _in_flight = q.next_job().unwrap(); // 块 1 在途
    q.set_level(BacklogLevel::L5);
    assert_eq!(skipped(&q.drain_events()), vec![(1, SkipReason::Paused)]);
    assert!(q.next_job().is_none());
    q.on_synth_done(1, 1, ok(500)); // 迟到结果被丢弃
    assert_eq!(q.stats().stale_results, 1);
    assert!(q.next_playable().is_none());
    q.on_chunk_played(p.utt_id, p.chunk_idx);
    assert!(q.is_idle());
}

#[test]
fn playback_catchup_disabled_ignores_levels_and_expiry() {
    let (mut q, clock) = q_with(|c| c.catchup_enabled = false);
    for id in 1..=5 {
        q.enqueue(u(id, ONE));
    }
    q.set_level(BacklogLevel::L5);
    clock.advance(120_000);
    q.tick();
    assert!(skipped(&q.drain_events()).is_empty());
    assert_eq!(q.depth(), 5);
    assert_eq!(q.current_rate(), 1.0);
    assert_eq!(drain(&mut q).len(), 5);
}

#[test]
fn playback_depth_and_lag_feed_backlog_inputs() {
    let (mut q, clock) = mk();
    assert_eq!(q.lag_tts_s(), 0.0);
    q.enqueue(u(1, ONE));
    clock.advance(3_000);
    q.enqueue(u(2, ONE));
    clock.advance(2_000);
    assert_eq!(q.depth(), 2);
    assert!((q.lag_tts_s() - 5.0).abs() < 1e-3);
}
