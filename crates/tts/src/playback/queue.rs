//! 播放队列与堆积追赶（T-0024；spec/audio-pipeline.md §5/§7/§8、state-machine「朗读堆积与追赶」「积压阶梯」）。
//!
//! 纯逻辑状态机，不碰设备、不睡眠、不起线程：app 层的 actor 驱动它——
//! `enqueue` → 循环 `next_job`（交给 `EngineRouter::synth`，结果经 `on_synth_done` 回灌）→
//! `next_playable`（交给输出端）→ 输出端播完回调 `on_chunk_played`；事件经 `drain_events` 取走。
//! 时间全部来自注入的 [`Clock`]。
//!
//! 约束（ADR-0008）：**只丢朗读，不丢识别/翻译/字幕**。本队列只会略过朗读并发 `Skipped` 事件；
//! 被略过/失败的句子文本留在 `ReplayCache`，供“未朗读 ▶”补读（`replay`）。
//!
//! 取消粒度=一块：在途的合成块无法打断，结果到达时丢弃；尚未发出的块不再发出；已交给输出端的块由
//! app `sink.clear()`（`CancelEffect::clear_sink`）。

use std::collections::VecDeque;
use std::sync::Arc;

use ptt_core::backlog::BacklogLevel;

use super::clock::Clock;
use super::replay::{ReplayCache, ReplayItem, SkippedText};
use super::types::{
    CancelEffect, ChunkResult, GateEvent, PlayChunk, PlaybackConfig, PlaybackEvent, PlaybackStats,
    SkipReason, SynthJob, Utterance,
};
use crate::engine::{plan_chunks, EngineError, SynthAudio, TextChunk};

/// 块状态：Pending→InFlight→Ready→Handed→Played；任何时刻可能 Dropped。
#[derive(Debug, Clone)]
enum Cs {
    Pending,
    InFlight,
    /// 已合成（音频，播放端拉伸倍率）。
    Ready(SynthAudio, f32),
    /// 已交给输出端，等播完回执。
    Handed,
    Played,
    Dropped,
}

struct Entry {
    utt: Utterance,
    chunks: Vec<TextChunk>,
    st: Vec<Cs>,
    speeds: Vec<f32>,
    enq_ms: u64,
    /// 不再发新块（过期/暂停/失败）。
    aborted: bool,
    /// 有块被丢弃：不算“读完”，不进重播缓存。
    truncated: bool,
    announced: bool,
    /// 来自重播缓存（PCM 已就绪）。
    cached: bool,
    audio_log: Vec<(usize, SynthAudio)>,
    /// 首块合成完成的时刻（抖动缓冲的最长等待从这里算起）。
    first_ready_ms: Option<u64>,
}

impl Entry {
    fn started(&self) -> bool {
        self.st.iter().any(|s| !matches!(s, Cs::Pending))
    }

    fn finished(&self) -> bool {
        self.st
            .iter()
            .all(|s| matches!(s, Cs::Played | Cs::Dropped))
    }

    fn handed_count(&self) -> usize {
        self.st.iter().filter(|s| matches!(s, Cs::Handed)).count()
    }
}

/// `enqueue` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Queued,
    /// 入队即被略过（L5 暂停）；已发 `Skipped`，文本进补读表。
    Skipped(SkipReason),
    /// 清理/归一化后没有可读内容（如纯标点、纯 emoji）：不入队、不发事件，字幕不受影响。
    Empty,
    /// 同 `utt_id` 已在队列。
    Duplicate,
}

pub struct PlaybackQueue {
    cfg: PlaybackConfig,
    clock: Arc<dyn Clock>,
    level: BacklogLevel,
    entries: VecDeque<Entry>,
    /// 在引擎里跑的块（含已被丢弃但还没返回的）：保证“同一时刻只发 max_inflight 个请求”。
    /// `(utt_id, 块序号, 发出时刻)`。超过 `inflight_timeout_ms` 仍未返回的由 `tick` 回收（见 `abandon_inflight`）。
    ///
    /// 风险：key 只有 `(utt_id, 块序号)`，没有请求代数。`max_inflight>1` 时，若某块被放弃回收后其 `utt_id`
    /// 又被重用（`replay` 同一 utt_id 重新合成），旧请求的迟到结果会被当成新请求的结果。默认 `max_inflight=1`
    /// 且放弃只发生在超时之后，实际窗口很小；要彻底消除需给 `SynthJob` 加请求代数（待后续评估）。
    inflight: Vec<(u64, usize, u64)>,
    /// 已交给输出端未播完的块数。
    handed: usize,
    cooldown_until: Option<u64>,
    burst: bool,
    last_rate: f32,
    events: Vec<PlaybackEvent>,
    stats: PlaybackStats,
    replay: ReplayCache,
}

impl PlaybackQueue {
    pub fn new(cfg: PlaybackConfig, clock: Arc<dyn Clock>) -> Self {
        let replay = ReplayCache::new(cfg.replay_n, cfg.skipped_keep);
        Self {
            cfg,
            clock,
            level: BacklogLevel::L0,
            entries: VecDeque::new(),
            inflight: Vec::new(),
            handed: 0,
            cooldown_until: None,
            burst: false,
            last_rate: 1.0,
            events: Vec::new(),
            stats: PlaybackStats::default(),
            replay,
        }
    }

    // ───────────── 查询 ─────────────

    pub fn level(&self) -> BacklogLevel {
        self.level
    }

    /// 朗读队列深度 `q_s`（含正在读的；已被中止但还有块在播放端的不算）。
    pub fn depth(&self) -> usize {
        self.entries.iter().filter(|e| !e.aborted).count()
    }

    /// 朗读滞后 `lag_tts_s`：最老一句从入队到现在的秒数（空队列 0）。供 `BacklogInput` 使用。
    pub fn lag_tts_s(&self) -> f32 {
        let now = self.clock.now_ms();
        self.entries
            .iter()
            .filter(|e| !e.aborted)
            .map(|e| now.saturating_sub(e.enq_ms))
            .max()
            .map_or(0.0, |ms| ms as f32 / 1000.0)
    }

    pub fn is_idle(&self) -> bool {
        self.entries.is_empty() && self.handed == 0 && self.inflight.is_empty()
    }

    /// 回声门控：出声中，或播放结束后仍在 `cooldown_ms` 内。
    pub fn gate_closed(&self) -> bool {
        self.handed > 0 || self.cooldown_until.is_some_and(|t| self.clock.now_ms() < t)
    }

    /// 当前追赶倍率（1.0 = 原速）。
    pub fn current_rate(&self) -> f32 {
        self.plan_rate()
    }

    pub fn stats(&self) -> PlaybackStats {
        self.stats
    }

    pub fn replay_cache(&self) -> &ReplayCache {
        &self.replay
    }

    pub fn drain_events(&mut self) -> Vec<PlaybackEvent> {
        std::mem::take(&mut self.events)
    }

    /// 会话结束：清队列、清重播缓存（不发事件）。
    pub fn reset(&mut self) {
        self.entries.clear();
        self.inflight.clear();
        self.handed = 0;
        self.cooldown_until = None;
        self.burst = false;
        self.last_rate = 1.0;
        self.events.clear();
        self.replay.clear();
    }

    // ───────────── 档位 ─────────────

    fn eff_level(&self) -> BacklogLevel {
        if self.cfg.catchup_enabled {
            self.level
        } else {
            BacklogLevel::L0
        }
    }

    fn paused(&self) -> bool {
        self.eff_level() >= BacklogLevel::L5
    }

    fn plan_rate(&self) -> f32 {
        self.cfg
            .planner
            .plan(self.eff_level(), self.depth() as u32)
            .rate
    }

    /// 积压档位变化（来自 `core::backlog::BacklogTracker`）。
    /// L1：加速；L2–L4：另外只读最新（L3/L4 的合并翻译、快模型是翻译侧动作，朗读侧同 L2）；L5：暂停朗读。
    pub fn set_level(&mut self, level: BacklogLevel) {
        self.level = level;
        self.enforce_pause();
        let skipped = self.apply_skip_latest();
        self.reap();
        self.refresh(skipped);
    }

    // ───────────── 入队 ─────────────

    pub fn enqueue(&mut self, utt: Utterance) -> EnqueueOutcome {
        if self.entries.iter().any(|e| e.utt.utt_id == utt.utt_id) {
            return EnqueueOutcome::Duplicate;
        }
        let chunks = plan_chunks(&utt.text, &self.cfg.chunk);
        if chunks.is_empty() {
            return EnqueueOutcome::Empty;
        }
        if self.paused() && !utt.user_initiated {
            self.remember_skipped(&utt);
            self.events.push(PlaybackEvent::Skipped {
                utt_id: utt.utt_id,
                reason: SkipReason::Paused,
            });
            self.refresh(Vec::new());
            return EnqueueOutcome::Skipped(SkipReason::Paused);
        }
        let n = chunks.len();
        self.entries.push_back(Entry {
            utt,
            chunks,
            st: vec![Cs::Pending; n],
            speeds: vec![1.0; n],
            enq_ms: self.clock.now_ms(),
            aborted: false,
            truncated: false,
            announced: false,
            cached: false,
            audio_log: Vec::new(),
            first_ready_ms: None,
        });
        let skipped = self.apply_skip_latest();
        self.refresh(skipped);
        EnqueueOutcome::Queued
    }

    fn enqueue_cached(&mut self, utt_id: u64, audio: Vec<SynthAudio>) -> bool {
        if audio.is_empty() || self.entries.iter().any(|e| e.utt.utt_id == utt_id) {
            return false;
        }
        let n = audio.len();
        self.entries.push_back(Entry {
            utt: Utterance {
                utt_id,
                text: String::new(),
                lang: String::new(),
                voice: None,
                user_initiated: true,
            },
            chunks: (0..n)
                .map(|index| TextChunk {
                    index,
                    text: String::new(),
                    is_first: index == 0,
                    is_last: index + 1 == n,
                })
                .collect(),
            st: audio.into_iter().map(|a| Cs::Ready(a, 1.0)).collect(),
            speeds: vec![1.0; n],
            enq_ms: self.clock.now_ms(),
            aborted: false,
            truncated: false,
            announced: false,
            cached: true,
            audio_log: Vec::new(),
            first_ready_ms: None,
        });
        self.refresh(Vec::new());
        true
    }

    // ───────────── 重播 / 补读 ─────────────

    /// `tts_replay{utt_id}`：有 PCM 就直接重放，否则（被略过/失败的句子）重新合成。用户触发，不被跳过/作废。
    pub fn replay(&mut self, utt_id: u64) -> bool {
        match self.replay.get(utt_id) {
            Some(ReplayItem::Audio { utt_id, chunks }) => self.enqueue_cached(utt_id, chunks),
            Some(ReplayItem::Resynth(s)) => {
                let utt = Utterance {
                    utt_id: s.utt_id,
                    text: s.text,
                    lang: s.lang,
                    voice: s.voice,
                    user_initiated: true,
                };
                let ok = matches!(self.enqueue(utt), EnqueueOutcome::Queued);
                if ok {
                    let _ = self.replay.take_skipped(utt_id);
                }
                ok
            }
            None => false,
        }
    }

    /// 重播最近一句读完的译音。
    pub fn replay_last(&mut self) -> bool {
        match self.replay.last_audio() {
            Some(ReplayItem::Audio { utt_id, chunks }) => self.enqueue_cached(utt_id, chunks),
            _ => false,
        }
    }

    // ───────────── 合成侧 ─────────────

    /// 下一块要合成的文本；没有（或已达在途/预合成上限、暂停中）返回 `None`。
    pub fn next_job(&mut self) -> Option<SynthJob> {
        self.tick();
        if self.inflight.len() >= self.cfg.max_inflight.max(1) {
            return None;
        }
        let ready = self
            .entries
            .iter()
            .flat_map(|e| e.st.iter())
            .filter(|s| matches!(s, Cs::Ready(..)))
            .count();
        if ready >= self.cfg.ready_ahead.max(1) {
            return None;
        }
        let paused = self.paused();
        let speed = self.cfg.base_speed * self.plan_rate();
        let now = self.clock.now_ms();
        for e in self.entries.iter_mut() {
            if e.aborted || (paused && !e.utt.user_initiated) {
                continue;
            }
            if let Some(idx) = e.st.iter().position(|s| matches!(s, Cs::Pending)) {
                let (Some(st), Some(sp), Some(c)) =
                    (e.st.get_mut(idx), e.speeds.get_mut(idx), e.chunks.get(idx))
                else {
                    continue;
                };
                *st = Cs::InFlight;
                *sp = speed;
                self.inflight.push((e.utt.utt_id, idx, now));
                return Some(SynthJob {
                    utt_id: e.utt.utt_id,
                    chunk_idx: idx,
                    text: c.text.clone(),
                    lang: e.utt.lang.clone(),
                    voice: e.utt.voice.clone(),
                    speed,
                    is_first: c.is_first,
                    is_last: c.is_last,
                });
            }
        }
        None
    }

    /// 回灌合成结果。迟到（句子已取消/作废）、重复、未知的结果只计数并丢弃；乱序的结果按块序号等待、按序播放。
    /// 失败（`Err`）：该句剩余块不再合成，发 `SynthFailed`，文本进补读表。
    pub fn on_synth_done(
        &mut self,
        utt_id: u64,
        chunk_idx: usize,
        res: Result<ChunkResult, EngineError>,
    ) {
        let Some(pos) = self
            .inflight
            .iter()
            .position(|k| (k.0, k.1) == (utt_id, chunk_idx))
        else {
            self.stats.stale_results += 1;
            return;
        };
        self.inflight.remove(pos);
        self.settle_chunk(utt_id, chunk_idx, res);
    }

    /// 放弃一个仍在引擎里跑的块（app 层自己的超时/调用方丢失了结果时调用）：释放在途名额，
    /// 按“合成超时”处理该块（该句剩余块不再合成，发 `SynthFailed{Timeout}`，文本进补读表）。
    /// 之后该块的结果若又到达，按迟到结果计数丢弃。返回是否确有该在途块。
    /// `tick` 会对超过 `inflight_timeout_ms` 的在途块自动调用本方法。`utt_id` 重用的风险见 `inflight` 字段注释。
    pub fn abandon_inflight(&mut self, utt_id: u64, chunk_idx: usize) -> bool {
        let Some(pos) = self
            .inflight
            .iter()
            .position(|k| (k.0, k.1) == (utt_id, chunk_idx))
        else {
            return false;
        };
        self.inflight.remove(pos);
        self.settle_chunk(utt_id, chunk_idx, Err(EngineError::Timeout));
        true
    }

    /// 把一块的结果落到所属句子上（在途登记已由调用方移除）。
    fn settle_chunk(
        &mut self,
        utt_id: u64,
        chunk_idx: usize,
        res: Result<ChunkResult, EngineError>,
    ) {
        let now = self.clock.now_ms();
        let Some(e) = self.entries.iter_mut().find(|e| e.utt.utt_id == utt_id) else {
            self.stats.stale_results += 1;
            return;
        };
        if !matches!(e.st.get(chunk_idx), Some(Cs::InFlight)) {
            self.stats.stale_results += 1;
            return;
        }
        match res {
            Ok(r) => {
                let speed = e.speeds.get(chunk_idx).copied().unwrap_or(1.0);
                let tempo = if r.native_speed || (speed - 1.0).abs() < 1e-3 {
                    1.0
                } else {
                    speed
                };
                if let Some(s) = e.st.get_mut(chunk_idx) {
                    *s = Cs::Ready(r.audio, tempo);
                }
                e.first_ready_ms.get_or_insert(now);
            }
            Err(error) => {
                let utt = e.utt.clone();
                e.aborted = true;
                e.truncated = true;
                for (i, s) in e.st.iter_mut().enumerate() {
                    let drop = match s {
                        Cs::Pending | Cs::InFlight => true,
                        Cs::Ready(..) => i > chunk_idx,
                        _ => false,
                    };
                    if drop {
                        *s = Cs::Dropped;
                    }
                }
                if !utt.user_initiated {
                    self.remember_skipped(&utt);
                }
                self.events.push(PlaybackEvent::SynthFailed {
                    utt_id,
                    chunk_idx,
                    error,
                });
            }
        }
        self.reap();
        self.refresh(Vec::new());
    }

    // ───────────── 播放侧 ─────────────

    /// 下一块要交给输出端的音频；没有（或块未到齐、抖动缓冲未满、输出端已有 `sink_ahead` 块在排队）返回 `None`。
    /// 句内严格按块序号，乱序到达的块会等前面的块。
    pub fn next_playable(&mut self) -> Option<PlayChunk> {
        if self.handed >= self.cfg.sink_ahead.max(1) {
            return None;
        }
        let sink_idle = self.handed == 0;
        let now = self.clock.now_ms();
        for ei in 0..self.entries.len() {
            let Some(e) = self.entries.get(ei) else { break };
            // 找本句下一块；遇到未就绪的块就停（后面的句子必须等）。
            let mut found = None;
            for (i, s) in e.st.iter().enumerate() {
                match s {
                    Cs::Played | Cs::Handed | Cs::Dropped => {}
                    Cs::Ready(..) => {
                        found = Some(i);
                        break;
                    }
                    Cs::Pending | Cs::InFlight => return None,
                }
            }
            let Some(idx) = found else { continue };
            let first_hand = !e.announced;
            if sink_idle && first_hand && !e.cached {
                // 抖动缓冲：连续已就绪的时长 ≥ jitter_ms，或本句后面不再有待合成块才开播。
                // 例外（否则会停滞）：总时长为 0 的块无需缓冲；已就绪块数到达 ready_ahead 上限（next_job 不会再发）；
                // 首块就绪后等待超过 jitter_max_wait_ms 强制放行。
                let mut sum = 0u64;
                let mut ready_n = 0usize;
                let mut more_coming = false;
                for s in e.st.get(idx..).unwrap_or(&[]) {
                    match s {
                        Cs::Ready(a, _) => {
                            sum += a.duration_ms();
                            ready_n += 1;
                        }
                        Cs::Pending | Cs::InFlight => {
                            more_coming = true;
                            break;
                        }
                        _ => {}
                    }
                }
                let waited = e.first_ready_ms.map_or(0, |t| now.saturating_sub(t));
                let must_wait = more_coming
                    && sum > 0
                    && sum < self.cfg.jitter_ms
                    && ready_n < self.cfg.ready_ahead.max(1)
                    && waited < self.cfg.jitter_max_wait_ms;
                if must_wait {
                    return None;
                }
            }
            let lead = if first_hand && self.burst {
                self.cfg.gap_ms
            } else {
                0
            };
            let Some(e) = self.entries.get_mut(ei) else {
                break;
            };
            let slot = e.st.get_mut(idx)?;
            let Cs::Ready(audio, tempo) = std::mem::replace(slot, Cs::Handed) else {
                return None;
            };
            let is_last = !e
                .st
                .get(idx + 1..)
                .unwrap_or(&[])
                .iter()
                .any(|s| matches!(s, Cs::Pending | Cs::InFlight | Cs::Ready(..)));
            e.audio_log.push((idx, audio.clone()));
            let utt_id = e.utt.utt_id;
            if first_hand {
                e.announced = true;
                self.events.push(PlaybackEvent::UtteranceStarted { utt_id });
            }
            if self.handed == 0 {
                self.cooldown_until = None;
                self.events
                    .push(PlaybackEvent::Gate(GateEvent::PlaybackStarted));
            }
            self.handed += 1;
            self.burst = true;
            return Some(PlayChunk {
                utt_id,
                chunk_idx: idx,
                audio,
                tempo,
                lead_silence_ms: lead,
                is_utt_first: first_hand,
                is_utt_last: is_last,
            });
        }
        None
    }

    /// 输出端播完一块的回执。未知/重复的回执只计数。
    pub fn on_chunk_played(&mut self, utt_id: u64, chunk_idx: usize) {
        let ok = self
            .entries
            .iter_mut()
            .find(|e| e.utt.utt_id == utt_id)
            .and_then(|e| e.st.get_mut(chunk_idx))
            .is_some_and(|s| {
                if matches!(s, Cs::Handed) {
                    *s = Cs::Played;
                    true
                } else {
                    false
                }
            });
        if !ok {
            self.stats.stale_results += 1;
            return;
        }
        self.handed = self.handed.saturating_sub(1);
        self.note_drained();
        self.reap();
        self.refresh(Vec::new());
    }

    fn note_drained(&mut self) {
        if self.handed == 0 {
            let at = self.clock.now_ms().saturating_add(self.cfg.cooldown_ms);
            self.cooldown_until = Some(at);
            self.events
                .push(PlaybackEvent::Gate(GateEvent::PlaybackEnded {
                    reopen_at_ms: at,
                }));
        }
    }

    // ───────────── 取消 ─────────────

    /// 取消一句（撤回/打断）。粒度=一块：见模块文档。不进补读表。
    pub fn cancel(&mut self, utt_id: u64) -> CancelEffect {
        let Some(ei) = self.entries.iter().position(|e| e.utt.utt_id == utt_id) else {
            return CancelEffect::default();
        };
        let eff = self.cancel_at(ei);
        self.finish_cancel(&eff);
        eff
    }

    /// 取消全部（一键全停/退出）。
    pub fn cancel_all(&mut self) -> CancelEffect {
        let mut total = CancelEffect::default();
        while !self.entries.is_empty() {
            let eff = self.cancel_at(0);
            total.clear_sink |= eff.clear_sink;
            total.inflight_discarded.extend(eff.inflight_discarded);
        }
        self.finish_cancel(&total);
        total
    }

    fn cancel_at(&mut self, ei: usize) -> CancelEffect {
        let Some(e) = self.entries.remove(ei) else {
            return CancelEffect::default();
        };
        let handed = e.handed_count();
        let mut inflight_discarded: Vec<(u64, usize)> =
            e.st.iter()
                .enumerate()
                .filter(|(_, s)| matches!(s, Cs::InFlight))
                .map(|(i, _)| (e.utt.utt_id, i))
                .collect();
        self.events.push(PlaybackEvent::Cancelled {
            utt_id: e.utt.utt_id,
        });
        if handed == 0 {
            return CancelEffect {
                clear_sink: false,
                inflight_discarded,
            };
        }
        // 播放端有该句的块 → app 要 `sink.clear()`，清的是整个输出缓冲：`sink_ahead>1` 时别的句子
        // 已交付的块也一并被清掉、不会再有播完回执。所以这里把所有 Handed 块标为 Dropped、`handed` 归零，
        // 受牵连的句子按截断处理：剩余块不再发、不算读完、文本进补读表（无 `tts_skipped` 事件：
        // ipc 的 reason 只有 skip_latest/expired/paused，待后续评估）。
        self.handed = 0;
        let mut truncated_utts: Vec<Utterance> = Vec::new();
        for o in self.entries.iter_mut() {
            if o.handed_count() == 0 {
                continue;
            }
            for (i, s) in o.st.iter_mut().enumerate() {
                match s {
                    Cs::Handed | Cs::Pending | Cs::Ready(..) => *s = Cs::Dropped,
                    Cs::InFlight => {
                        inflight_discarded.push((o.utt.utt_id, i));
                        *s = Cs::Dropped;
                    }
                    Cs::Played | Cs::Dropped => {}
                }
            }
            o.aborted = true;
            o.truncated = true;
            if !o.utt.user_initiated && !o.cached {
                truncated_utts.push(o.utt.clone());
            }
        }
        for utt in &truncated_utts {
            self.remember_skipped(utt);
        }
        CancelEffect {
            clear_sink: true,
            inflight_discarded,
        }
    }

    fn finish_cancel(&mut self, eff: &CancelEffect) {
        if eff.clear_sink && self.handed == 0 {
            self.note_drained();
        }
        self.reap();
        self.refresh(Vec::new());
    }

    // ───────────── 时间推进 / 过期 ─────────────

    /// 周期调用（或每次 `next_job` 自动调用）：排队超过 `tts_expire_s` 且已有更新句的朗读作废。
    /// 未开始的整句略过；已开始的句子不再合成剩余块（已合成的照读）。用户触发的不受影响。
    pub fn tick(&mut self) {
        // 回收超时仍未返回的在途块（与追赶开关无关：否则引擎卡死会永远占着在途名额）。
        let now = self.clock.now_ms();
        let timeout = self.cfg.inflight_timeout_ms;
        let stuck: Vec<(u64, usize)> = self
            .inflight
            .iter()
            .filter(|k| now.saturating_sub(k.2) >= timeout)
            .map(|k| (k.0, k.1))
            .collect();
        for (utt_id, idx) in stuck {
            self.abandon_inflight(utt_id, idx);
        }
        if !self.cfg.catchup_enabled {
            return;
        }
        let mut i = 0;
        let mut changed = false;
        while i < self.entries.len() {
            let has_newer = self.entries.iter().skip(i + 1).any(|e| !e.aborted);
            let Some(e) = self.entries.get(i) else { break };
            let expired = !e.utt.user_initiated
                && !e.aborted
                && self
                    .cfg
                    .planner
                    .should_drop(now.saturating_sub(e.enq_ms), has_newer);
            if !expired {
                i += 1;
                continue;
            }
            if e.started() {
                changed |= self.abort_entry(i, SkipReason::Expired);
                i += 1;
            } else {
                self.skip_entry(i, SkipReason::Expired);
                changed = true;
            }
        }
        if changed {
            self.reap();
            self.refresh(Vec::new());
        }
    }

    // ───────────── 内部：略过 / 中止 / 清理 ─────────────

    fn remember_skipped(&mut self, utt: &Utterance) {
        self.replay.record_skipped(SkippedText {
            utt_id: utt.utt_id,
            text: utt.text.clone(),
            lang: utt.lang.clone(),
            voice: utt.voice.clone(),
        });
    }

    /// 整句略过（尚未开始的句子）：移出队列。
    fn skip_entry(&mut self, i: usize, reason: SkipReason) {
        if let Some(e) = self.entries.remove(i) {
            self.remember_skipped(&e.utt);
            self.events.push(PlaybackEvent::Skipped {
                utt_id: e.utt.utt_id,
                reason,
            });
        }
    }

    /// 已开始的句子：丢掉还没合成的块。返回是否真的丢了东西。
    /// 过期只丢 Pending（在途与已就绪的照常）；暂停丢掉一切没交给输出端的块（在途结果到达时丢弃）。
    fn abort_entry(&mut self, i: usize, reason: SkipReason) -> bool {
        let Some(e) = self.entries.get_mut(i) else {
            return false;
        };
        let mut dropped = false;
        for s in e.st.iter_mut() {
            let drop = matches!(
                (&*s, reason),
                (Cs::Pending, _) | (Cs::InFlight | Cs::Ready(..), SkipReason::Paused)
            );
            if drop {
                *s = Cs::Dropped;
                dropped = true;
            }
        }
        if !dropped {
            return false;
        }
        e.aborted = true;
        e.truncated = true;
        let utt = e.utt.clone();
        self.remember_skipped(&utt);
        self.events.push(PlaybackEvent::Skipped {
            utt_id: utt.utt_id,
            reason,
        });
        true
    }

    /// L5：暂停朗读，仅字幕。用户触发的补读不受影响。
    fn enforce_pause(&mut self) {
        if !self.paused() {
            return;
        }
        let mut i = 0;
        while i < self.entries.len() {
            let Some(e) = self.entries.get(i) else { break };
            if e.utt.user_initiated || e.aborted {
                i += 1;
            } else if e.started() {
                self.abort_entry(i, SkipReason::Paused);
                i += 1;
            } else {
                self.skip_entry(i, SkipReason::Paused);
            }
        }
    }

    /// 只读最新：L2 起（以及队列深度超过 `queue_max`，按 L2 处理）略过尚未开始的旧句，只留最新一句。
    /// 正在读/正在合成的句子不打断。`skip_to_latest=false` 或追赶关闭时不跳句（也不因队列满丢任何句）。
    fn apply_skip_latest(&mut self) -> Vec<u64> {
        if !self.cfg.catchup_enabled || !self.cfg.planner.skip_to_latest {
            return Vec::new();
        }
        let overflow = self.depth() > self.cfg.queue_max.max(1);
        let level = if overflow {
            self.level.max(BacklogLevel::L2)
        } else {
            self.level
        };
        if level < BacklogLevel::L2 || level >= BacklogLevel::L5 {
            return Vec::new();
        }
        let cands: Vec<u64> = self
            .entries
            .iter()
            .filter(|e| !e.aborted && !e.utt.user_initiated && !e.started())
            .map(|e| e.utt.utt_id)
            .collect();
        let (_keep, skipped) = self.cfg.planner.select(level, &cands);
        for id in &skipped {
            if let Some(i) = self.entries.iter().position(|e| e.utt.utt_id == *id) {
                self.skip_entry(i, SkipReason::SkipLatest);
            }
        }
        skipped
    }

    /// 移除已结束的句子：整句读完 → `UtteranceDone` + 进重播缓存。
    fn reap(&mut self) {
        let mut i = 0;
        while i < self.entries.len() {
            if !self.entries.get(i).is_some_and(Entry::finished) {
                i += 1;
                continue;
            }
            let Some(mut e) = self.entries.remove(i) else {
                break;
            };
            let all_played = e.st.iter().all(|s| matches!(s, Cs::Played));
            if all_played && !e.truncated && !e.aborted {
                if !e.cached {
                    e.audio_log.sort_by_key(|(i, _)| *i);
                    let chunks = e.audio_log.into_iter().map(|(_, a)| a).collect();
                    self.replay.record_audio(e.utt.utt_id, chunks);
                }
                self.events.push(PlaybackEvent::UtteranceDone {
                    utt_id: e.utt.utt_id,
                });
            }
        }
        if self.entries.is_empty() && self.handed == 0 {
            self.burst = false;
        }
    }

    /// 深度/档位变化后：倍率变了或有句子被跳过 → 发 `Backlog`。
    fn refresh(&mut self, skipped: Vec<u64>) {
        let rate = self.plan_rate();
        if skipped.is_empty() && (rate - self.last_rate).abs() < 1e-3 {
            return;
        }
        self.last_rate = rate;
        self.events.push(PlaybackEvent::Backlog {
            depth: self.depth(),
            rate,
            skipped,
        });
    }
}
