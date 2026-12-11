//! 播放队列测试：抖动缓冲/句间静音/倍速。

use super::*;

// ───────────── 抖动缓冲 / 句间静音 / 倍速 ─────────────

#[test]
fn playback_jitter_buffer_waits_until_enough_audio_or_utterance_complete() {
    let (mut q, _) = mk();
    q.enqueue(u(1, THREE));
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, ok(50)); // 50ms < 120ms，后面还有块
    assert!(q.next_playable().is_none());
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, ok(100)); // 累计 150ms
    assert!(q.next_playable().is_some());

    // 整句只有一块且很短：不用等。
    let (mut q2, _) = mk();
    q2.enqueue(u(1, ONE));
    let j = q2.next_job().unwrap();
    q2.on_synth_done(1, j.chunk_idx, ok(30));
    assert!(q2.next_playable().is_some());
}

#[test]
fn playback_jitter_buffer_never_stalls_on_zero_length_chunk_or_missing_followups() {
    // 回归：总时长为 0 的块 / 后续块迟迟不来，不得让首句永远不开播。
    let (mut q, _) = mk();
    q.enqueue(u(1, THREE));
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, ok(0)); // 0ms 块，后面还有块
    assert!(q.next_playable().is_some(), "总时长 0 视为无需缓冲");

    // 后续块迟迟不来：首块就绪后超过 jitter_max_wait_ms 强制放行。
    let (mut q2, clock2) = mk();
    q2.enqueue(u(1, THREE));
    let j = q2.next_job().unwrap();
    q2.on_synth_done(1, j.chunk_idx, ok(50));
    assert!(q2.next_playable().is_none());
    clock2.advance(499);
    assert!(q2.next_playable().is_none());
    clock2.advance(1);
    assert!(q2.next_playable().is_some());

    // 已就绪块数到达 ready_ahead 上限（next_job 不再发后续块）：不能等。
    let (mut q3, _) = mk();
    q3.enqueue(u(1, THREE));
    for _ in 0..2 {
        let j = q3.next_job().unwrap();
        q3.on_synth_done(1, j.chunk_idx, ok(30)); // 共 60ms < 120ms
    }
    assert!(q3.next_job().is_none());
    assert!(q3.next_playable().is_some());
}

#[test]
fn playback_abandon_inflight_frees_slot_fails_chunk_and_late_result_is_stale() {
    let (mut q, _) = mk();
    q.enqueue(u(1, THREE));
    q.enqueue(u(2, ONE));
    let j = q.next_job().unwrap();
    assert!(q.next_job().is_none(), "名额被占");
    assert!(!q.abandon_inflight(9, 0));
    assert!(q.abandon_inflight(j.utt_id, j.chunk_idx));
    assert!(q.drain_events().iter().any(|e| matches!(
        e,
        PlaybackEvent::SynthFailed {
            error: EngineError::Timeout,
            ..
        }
    )));
    // 名额已释放，轮到下一句；放弃的块迟到结果被丢弃。
    let j2 = q.next_job().unwrap();
    assert_eq!(j2.utt_id, 2);
    q.on_synth_done(1, 0, ok(500));
    assert_eq!(q.stats().stale_results, 1);
    // 该句文本进补读表。
    assert!(q.replay_cache().get(1).is_some());
}

#[test]
fn playback_tick_reclaims_inflight_after_timeout() {
    let (mut q, clock) = q_with(|c| c.inflight_timeout_ms = 5_000);
    q.enqueue(u(1, ONE));
    q.enqueue(u(2, ONE));
    let _ = q.next_job().unwrap();
    clock.advance(4_999);
    assert!(q.next_job().is_none());
    clock.advance(1);
    let j = q.next_job().unwrap();
    assert_eq!(j.utt_id, 2, "引擎卡死超时后回收名额，不再永久占用");
}

#[test]
fn playback_gap_silence_only_between_utterances() {
    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    q.enqueue(u(2, ONE));
    let mut leads = Vec::new();
    for _ in 0..20 {
        if let Some(j) = q.next_job() {
            q.on_synth_done(j.utt_id, j.chunk_idx, ok(500));
        } else if let Some(p) = q.next_playable() {
            leads.push(p.lead_silence_ms);
            q.on_chunk_played(p.utt_id, p.chunk_idx);
        } else {
            break;
        }
    }
    assert_eq!(leads, vec![0, 120]);
}

#[test]
fn playback_tempo_only_when_engine_lacks_native_speed() {
    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    q.set_level(BacklogLevel::L1);
    let j = q.next_job().unwrap();
    assert!((j.speed - 1.1).abs() < 1e-3, "L1 起 1.1x");
    q.on_synth_done(
        1,
        0,
        Ok(ChunkResult {
            audio: audio(500),
            native_speed: false,
        }),
    );
    assert!((q.next_playable().unwrap().tempo - 1.1).abs() < 1e-3);

    let (mut q, _) = mk();
    q.enqueue(u(1, ONE));
    q.set_level(BacklogLevel::L1);
    let j = q.next_job().unwrap();
    q.on_synth_done(1, j.chunk_idx, ok(500));
    assert_eq!(q.next_playable().unwrap().tempo, 1.0);
}
