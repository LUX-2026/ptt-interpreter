use std::sync::Arc;

use ptt_core::backlog::BacklogLevel;

use super::*;
use crate::engine::{ChunkOptions, EngineError, SynthAudio};
use crate::numeric_norm::ReadingStyle;

const THREE: &str = "第一句话在这里说完了。第二句话也在这里说完了。第三句话在这里说完了。";
const ONE: &str = "第一句话在这里说完了。";

fn q_with(f: impl FnOnce(&mut PlaybackConfig)) -> (PlaybackQueue, Arc<ManualClock>) {
    let clock = ManualClock::new(10_000);
    let mut cfg = PlaybackConfig::new(ChunkOptions::new(ReadingStyle::Cjk));
    f(&mut cfg);
    (PlaybackQueue::new(cfg, clock.clone()), clock)
}

fn mk() -> (PlaybackQueue, Arc<ManualClock>) {
    q_with(|_| {})
}

fn u(id: u64, text: &str) -> Utterance {
    Utterance::new(id, text, "zh")
}

fn audio(ms: usize) -> SynthAudio {
    SynthAudio {
        samples: vec![0.0; 24 * ms],
        sample_rate: 24_000,
    }
}

fn ok(ms: usize) -> Result<ChunkResult, EngineError> {
    Ok(ChunkResult {
        audio: audio(ms),
        native_speed: true,
    })
}

/// 把队列跑到空：合成立即完成（500ms 音频），播放立即播完。返回播放顺序。
fn drain(q: &mut PlaybackQueue) -> Vec<(u64, usize)> {
    let mut played = Vec::new();
    for _ in 0..200 {
        if let Some(j) = q.next_job() {
            q.on_synth_done(j.utt_id, j.chunk_idx, ok(500));
        } else if let Some(p) = q.next_playable() {
            played.push((p.utt_id, p.chunk_idx));
            q.on_chunk_played(p.utt_id, p.chunk_idx);
        } else {
            break;
        }
    }
    played
}

fn skipped(evs: &[PlaybackEvent]) -> Vec<(u64, SkipReason)> {
    evs.iter()
        .filter_map(|e| match e {
            PlaybackEvent::Skipped { utt_id, reason } => Some((*utt_id, *reason)),
            _ => None,
        })
        .collect()
}

mod backlog;
mod basic;
mod cancel_replay;
mod full_expire;
mod jitter_tempo;
