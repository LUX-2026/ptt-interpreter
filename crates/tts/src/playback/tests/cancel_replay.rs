//! 播放队列测试：取消/冷却/重播。

use super::*;

// ───────────── 取消 / 冷却 / 重播 ─────────────

#[test]
fn playback_cancel_granularity_is_one_chunk() {
    let (mut q, _) = mk();
    q.enqueue(u(1, THREE));
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, ok(500));
    let p0 = q.next_playable().unwrap(); // 块 0 在播放端
    let j1 = q.next_job().unwrap(); // 块 1 在引擎里
    assert_eq!(j1.chunk_idx, 1);
    let eff = q.cancel(1);
    assert!(eff.clear_sink, "播放端有块 → 需要清缓冲");
    assert_eq!(eff.inflight_discarded, vec![(1, 1)], "在途块无法打断");
    assert!(q.next_job().is_none(), "引擎还没返回前不再发请求");
    q.on_synth_done(1, 1, ok(500));
    assert_eq!(q.stats().stale_results, 1, "在途块的结果被丢弃");
    assert!(q.next_playable().is_none());
    assert!(q.next_job().is_none(), "块 2 永不发出");
    q.on_chunk_played(p0.utt_id, p0.chunk_idx); // 清缓冲后的迟到回执
    assert!(q
        .drain_events()
        .contains(&PlaybackEvent::Cancelled { utt_id: 1 }));
    assert!(q.is_idle());
    // 取消的句子不进补读表。
    assert!(q.replay_cache().get(1).is_none());
}

#[test]
fn playback_cancel_with_sink_ahead_two_does_not_strand_other_utterances_handed_chunks() {
    // 回归：sink_ahead=2 时 A、B 的块可同时在播放端；cancel(B) 会 sink.clear() 连带清掉 A 的块，
    // A 的“已交付”不能残留（否则 handed 永不归零、next_playable 卡死）。
    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    q.enqueue(u(2, ONE));
    for _ in 0..2 {
        let j = q.next_job().unwrap();
        q.on_synth_done(j.utt_id, j.chunk_idx, ok(500));
    }
    assert!(q.next_playable().is_some());
    assert!(q.next_playable().is_some());
    assert!(q.gate_closed());
    let eff = q.cancel(2);
    assert!(eff.clear_sink);
    // 播放端被清空：不会再有回执，队列自己必须回到空闲并允许后续句子播放。
    assert!(q.is_idle(), "handed 必须归零，A 作被截断处理");
    assert!(q
        .drain_events()
        .iter()
        .any(|e| matches!(e, PlaybackEvent::Gate(GateEvent::PlaybackEnded { .. }))));
    // A 被截断：不算读完（不进重播缓存），文本留在补读表。
    assert!(q.replay_cache().get(1).is_some());
    assert_eq!(q.enqueue(u(3, ONE)), EnqueueOutcome::Queued);
    assert_eq!(drain(&mut q), vec![(3, 0)]);
}

#[test]
fn playback_cancel_all_clears_everything_and_closes_gate_with_cooldown() {
    let (mut q, clock) = mk();
    q.enqueue(u(1, ONE));
    q.enqueue(u(2, ONE));
    let j = q.next_job().unwrap();
    q.on_synth_done(j.utt_id, j.chunk_idx, ok(500));
    q.next_playable().unwrap();
    let eff = q.cancel_all();
    assert!(eff.clear_sink);
    assert_eq!(q.depth(), 0);
    let evs = q.drain_events();
    assert!(evs.contains(&PlaybackEvent::Gate(GateEvent::PlaybackEnded {
        reopen_at_ms: clock.now_ms() + 400
    })));
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e, PlaybackEvent::Cancelled { .. }))
            .count(),
        2
    );
    assert!(q.cancel(99) == CancelEffect::default());
}

#[test]
fn playback_cooldown_keeps_gate_closed_after_playback_and_reopens_on_time() {
    let (mut q, clock) = mk();
    assert!(!q.gate_closed());
    q.enqueue(u(1, ONE));
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, ok(500));
    q.next_playable().unwrap();
    assert!(q.gate_closed());
    q.on_chunk_played(1, 0);
    assert!(q.gate_closed(), "刚播完仍在冷却");
    clock.advance(399);
    assert!(q.gate_closed());
    clock.advance(1);
    assert!(!q.gate_closed());
}

#[test]
fn playback_cooldown_ms_comes_from_config_and_restarting_cancels_reopen() {
    let (mut q, clock) = q_with(|c| c.cooldown_ms = 1_000);
    q.enqueue(u(1, ONE));
    q.enqueue(u(2, ONE));
    for _ in 0..2 {
        let j = q.next_job().unwrap();
        q.on_synth_done(j.utt_id, j.chunk_idx, ok(500));
    }
    q.next_playable().unwrap();
    q.on_chunk_played(1, 0);
    let ended = q
        .drain_events()
        .into_iter()
        .find_map(|e| match e {
            PlaybackEvent::Gate(GateEvent::PlaybackEnded { reopen_at_ms }) => Some(reopen_at_ms),
            _ => None,
        })
        .unwrap();
    assert_eq!(ended, clock.now_ms() + 1_000);
    clock.advance(200); // 冷却期内下一句开播 → 再发 Started，门继续关
    q.next_playable().unwrap();
    assert!(q
        .drain_events()
        .contains(&PlaybackEvent::Gate(GateEvent::PlaybackStarted)));
    clock.advance(5_000);
    assert!(q.gate_closed(), "出声中不会因冷却到期而开门");
}

#[test]
fn playback_synth_error_aborts_utterance_and_can_be_replayed() {
    let (mut q, _) = mk();
    q.enqueue(u(1, THREE));
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, ok(500));
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, Err(EngineError::Timeout));
    let evs = q.drain_events();
    assert!(evs.iter().any(|e| matches!(
        e,
        PlaybackEvent::SynthFailed {
            utt_id: 1,
            chunk_idx: 1,
            error: EngineError::Timeout
        }
    )));
    assert!(q.next_job().is_none(), "失败的句子不再合成剩余块");
    // 已合成的块 0 仍可播；句子不算读完，不进“已读”缓存，但文本在补读表里。
    assert_eq!(drain(&mut q), vec![(1, 0)]);
    assert!(!evs
        .iter()
        .any(|e| matches!(e, PlaybackEvent::UtteranceDone { .. })));
    assert!(q.replay(1));
    assert_eq!(drain(&mut q), vec![(1, 0), (1, 1), (1, 2)]);
}

#[test]
fn playback_replay_last_plays_cached_pcm_without_synthesizing() {
    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    drain(&mut q);
    assert!(q.replay_cache().get(1).is_some());
    assert!(q.replay_last());
    assert!(q.next_job().is_none(), "重播直接用缓存 PCM，不再合成");
    let p = q.next_playable().unwrap();
    assert_eq!(p.audio, audio(500));
    q.on_chunk_played(p.utt_id, p.chunk_idx);
    assert_eq!(q.replay_cache().audio_len(), 1, "重播不重复入缓存");
    // 没有缓存时返回 false。
    let (mut empty, _) = mk();
    assert!(!empty.replay_last() && !empty.replay(5));
}

#[test]
fn playback_replay_of_skipped_is_exempt_from_skipping() {
    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    q.next_job().unwrap();
    q.enqueue(u(2, ONE));
    q.enqueue(u(3, ONE));
    q.enqueue(u(4, ONE)); // 2、3 被略过
    q.drain_events();
    q.set_level(BacklogLevel::L2);
    q.on_synth_done(1, 0, ok(500));
    assert!(q.replay(2));
    q.enqueue(u(5, ONE)); // 新句到来也不能把用户补读的句子跳掉
    let ev = q.drain_events();
    assert!(!skipped(&ev).iter().any(|(id, _)| *id == 2), "{ev:?}");
    let order = drain(&mut q);
    assert!(order.contains(&(2, 0)), "{order:?}");
}

#[test]
fn playback_replay_cache_capacity_evicts_oldest_and_reset_clears() {
    let (mut q, _) = q_with(|c| c.replay_n = 2);
    for id in 1..=3 {
        q.enqueue(u(id, ONE));
        drain(&mut q);
    }
    assert_eq!(q.replay_cache().audio_len(), 2);
    assert!(q.replay_cache().get(1).is_none());
    assert!(q.replay_cache().get(3).is_some());
    q.reset();
    assert_eq!(q.replay_cache().audio_len(), 0);
    assert!(q.is_idle());
}

#[test]
fn playback_replay_cache_keeps_bounded_skipped_texts() {
    let mut c = ReplayCache::new(2, 2);
    for id in 1..=3 {
        c.record_skipped(SkippedText {
            utt_id: id,
            text: "占位".into(),
            lang: "zh".into(),
            voice: None,
        });
    }
    assert_eq!(c.skipped_len(), 2);
    assert!(c.get(1).is_none());
    assert!(matches!(c.get(3), Some(ReplayItem::Resynth(_))));
    assert!(c.take_skipped(3).is_some() && c.take_skipped(3).is_none());
}

#[test]
fn playback_debug_output_never_contains_text() {
    let (mut q, _) = mk();
    let utt = u(1, "绝密内容不可外泄。");
    assert!(!format!("{utt:?}").contains("绝密"));
    q.enqueue(utt);
    let j = q.next_job().unwrap();
    assert!(!format!("{j:?}").contains("绝密"));
    q.set_level(BacklogLevel::L5);
    assert!(!format!("{:?}", q.drain_events()).contains("绝密"));
    let s = SkippedText {
        utt_id: 1,
        text: "绝密".into(),
        lang: "zh".into(),
        voice: None,
    };
    assert!(!format!("{s:?}").contains("绝密"));
}

#[test]
fn playback_skip_reason_maps_to_ipc_strings() {
    assert_eq!(SkipReason::SkipLatest.ipc_reason(), "skip_latest");
    assert_eq!(SkipReason::Expired.ipc_reason(), "expired");
    assert_eq!(SkipReason::Paused.ipc_reason(), "paused");
}
