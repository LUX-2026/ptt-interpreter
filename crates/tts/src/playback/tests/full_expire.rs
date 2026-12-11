//! 播放队列测试：队列满/过期。

use super::*;

// ───────────── 队列满 / 过期 ─────────────

#[test]
fn playback_queue_full_skips_to_latest_and_keeps_started_head() {
    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    q.next_job().unwrap(); // 句 1 已开始（在途）
    q.enqueue(u(2, ONE));
    q.enqueue(u(3, ONE));
    assert!(
        skipped(&q.drain_events()).is_empty(),
        "深度 3 未超 queue_max"
    );
    q.enqueue(u(4, ONE)); // 深度 4 > 3
    let evs = q.drain_events();
    assert_eq!(
        skipped(&evs),
        vec![(2, SkipReason::SkipLatest), (3, SkipReason::SkipLatest)]
    );
    assert!(evs.iter().any(|e| matches!(
        e,
        PlaybackEvent::Backlog { skipped, .. } if skipped == &vec![2, 3]
    )));
    assert_eq!(q.depth(), 2);
    q.on_synth_done(1, 0, ok(500));
    let order = drain(&mut q);
    assert_eq!(order, vec![(1, 0), (4, 0)]);
    // 被略过的句子文本保留，可补读。
    assert!(q.replay_cache().get(2).is_some() && q.replay_cache().get(3).is_some());
}

#[test]
fn playback_queue_full_without_skip_to_latest_keeps_everything() {
    let (mut q, _) = q_with(|c| c.planner = ptt_core::catchup::TtsPlanner::new(1.3, 12, false));
    for id in 1..=5 {
        q.enqueue(u(id, ONE));
    }
    assert!(skipped(&q.drain_events()).is_empty());
    assert_eq!(q.depth(), 5);
    assert_eq!(drain(&mut q).len(), 5);
}

#[test]
fn playback_expired_unstarted_dropped_only_when_newer_exists() {
    let (mut q, clock) = mk();
    q.enqueue(u(1, ONE));
    clock.advance(13_000);
    q.tick();
    assert!(skipped(&q.drain_events()).is_empty(), "没有更新句则仍朗读");
    q.enqueue(u(2, ONE));
    q.tick();
    assert_eq!(skipped(&q.drain_events()), vec![(1, SkipReason::Expired)]);
    assert_eq!(drain(&mut q), vec![(2, 0)]);
}

#[test]
fn playback_expired_started_utterance_stops_synthesizing_remaining_chunks() {
    let (mut q, clock) = mk();
    q.enqueue(u(1, THREE));
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, ok(500)); // 块 0 已合成
    q.enqueue(u(2, ONE));
    clock.advance(13_000);
    let j = q.next_job().unwrap(); // tick 触发：句 1 剩余块作废，轮到句 2
    assert_eq!((j.utt_id, j.chunk_idx), (2, 0));
    assert_eq!(skipped(&q.drain_events()), vec![(1, SkipReason::Expired)]);
    q.on_synth_done(2, 0, ok(500));
    let order = drain(&mut q);
    assert_eq!(
        order,
        vec![(1, 0), (2, 0)],
        "已合成的块照读，未合成的不再合成"
    );
}

#[test]
fn playback_expiry_does_not_apply_to_user_initiated() {
    let (mut q, clock) = mk();
    let mut a = u(1, ONE);
    a.user_initiated = true;
    q.enqueue(a);
    q.enqueue(u(2, ONE));
    clock.advance(60_000);
    q.tick();
    assert!(!skipped(&q.drain_events()).iter().any(|(id, _)| *id == 1));
}
