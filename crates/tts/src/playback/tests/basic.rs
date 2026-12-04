//! 播放队列测试：基本流程。

use super::*;

// ───────────── 基本流程 ─────────────

#[test]
fn playback_single_utterance_flow_and_events() {
    let (mut q, clock) = mk();
    assert_eq!(q.enqueue(u(1, ONE)), EnqueueOutcome::Queued);
    let j = q.next_job().unwrap();
    assert!(j.is_first && j.is_last && j.speed == 1.0);
    assert!(q.next_playable().is_none(), "合成未完成不能播");
    q.on_synth_done(1, 0, ok(500));
    let p = q.next_playable().unwrap();
    assert!(p.is_utt_first && p.is_utt_last && p.lead_silence_ms == 0 && p.tempo == 1.0);
    assert!(q.gate_closed());
    q.on_chunk_played(1, 0);
    clock.advance(0);
    let evs = q.drain_events();
    assert!(evs.contains(&PlaybackEvent::UtteranceStarted { utt_id: 1 }));
    assert!(evs.contains(&PlaybackEvent::Gate(GateEvent::PlaybackStarted)));
    assert!(evs.contains(&PlaybackEvent::Gate(GateEvent::PlaybackEnded {
        reopen_at_ms: 10_400
    })));
    assert!(evs.contains(&PlaybackEvent::UtteranceDone { utt_id: 1 }));
    assert!(q.is_idle());
}

#[test]
fn playback_chunks_issue_one_at_a_time_in_order() {
    let (mut q, _) = mk();
    q.enqueue(u(1, THREE));
    let j0 = q.next_job().unwrap();
    assert_eq!((j0.chunk_idx, j0.is_first), (0, true));
    assert!(q.next_job().is_none(), "同一时刻只发一个 TTS 请求");
    q.on_synth_done(1, 0, ok(500));
    let j1 = q.next_job().unwrap();
    assert_eq!(j1.chunk_idx, 1);
    q.on_synth_done(1, 1, ok(500));
    // ready_ahead=2：块 0、1 都还没交给播放端时，不再预合成块 2。
    assert!(q.next_job().is_none());
    let _ = q.next_playable().unwrap();
    assert!(q.next_job().is_some());
}

#[test]
fn playback_whole_utterance_plays_chunks_in_order() {
    let (mut q, _) = mk();
    q.enqueue(u(1, THREE));
    q.enqueue(u(2, ONE));
    let order = drain(&mut q);
    assert_eq!(order, vec![(1, 0), (1, 1), (1, 2), (2, 0)]);
}

#[test]
fn playback_out_of_order_results_still_play_in_order() {
    let (mut q, _) = q_with(|c| {
        c.max_inflight = 2;
        c.ready_ahead = 3;
    });
    q.enqueue(u(1, THREE));
    let a = q.next_job().unwrap();
    let b = q.next_job().unwrap();
    assert_eq!((a.chunk_idx, b.chunk_idx), (0, 1));
    q.on_synth_done(1, 1, ok(500)); // 后发先至
    assert!(q.next_playable().is_none(), "块 0 未到，块 1 不能先播");
    q.on_synth_done(1, 0, ok(500));
    assert_eq!(q.next_playable().unwrap().chunk_idx, 0);
    assert_eq!(q.next_playable().unwrap().chunk_idx, 1);
}

#[test]
fn playback_duplicate_and_unknown_results_are_ignored() {
    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    q.next_job().unwrap();
    q.on_synth_done(1, 0, ok(500));
    q.on_synth_done(1, 0, ok(500)); // 重复
    q.on_synth_done(9, 0, ok(500)); // 未知句
    q.on_synth_done(1, 7, ok(500)); // 越界块
    assert_eq!(q.stats().stale_results, 3);
    assert!(q.next_playable().is_some());
    assert!(q.next_playable().is_none(), "重复结果不能让同一块播两次");
    q.on_chunk_played(1, 0);
    q.on_chunk_played(1, 0); // 重复回执
    assert_eq!(q.stats().stale_results, 4);
}

#[test]
fn playback_sink_ahead_limits_handed_chunks() {
    let (mut q, _) = q_with(|c| c.sink_ahead = 1);
    q.enqueue(u(1, THREE));
    for _ in 0..2 {
        if let Some(j) = q.next_job() {
            q.on_synth_done(j.utt_id, j.chunk_idx, ok(500));
        }
    }
    assert!(q.next_playable().is_some());
    assert!(q.next_playable().is_none());
    q.on_chunk_played(1, 0);
    assert!(q.next_playable().is_some());
}

#[test]
fn playback_empty_and_duplicate_enqueue() {
    let (mut q, _) = mk();
    assert_eq!(q.enqueue(u(1, "…… 😀")), EnqueueOutcome::Empty);
    assert_eq!(q.depth(), 0);
    assert_eq!(q.enqueue(u(2, ONE)), EnqueueOutcome::Queued);
    assert_eq!(q.enqueue(u(2, ONE)), EnqueueOutcome::Duplicate);
    assert_eq!(q.depth(), 1);
}
