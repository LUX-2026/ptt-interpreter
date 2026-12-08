//! 积压控制的纯逻辑部分（T-0031，ADR-0008）：只丢朗读，识别/翻译/字幕不丢。
//! - [`AsrSpill`]：识别队列满时音频落盘、后台按 seq 补识别（去重、重试、崩溃后续跑、容量上限）。
//! - [`TtsPlanner`]：按 [`BacklogLevel`] 决定朗读倍速/只读最新/作废/暂停。
//! - [`OrderedRelease`]：翻译并发 2、按 seq 上屏，前句超 1.5s 标“译文待补”。
//! - [`TrRepairQueue`]：译文待补队列，空闲后依序补译（≤3 次）。
//! - [`lag_hint`]：字幕落后提示/自动跳转。
//!
//! 时间一律由调用方以毫秒单调时钟传入（测试无需 sleep）。本模块的类型与 Debug 输出只含 seq、
//! 路径与计数，**不含转写/译文文本**（日志规范）。

use crate::backlog::BacklogLevel;
use std::collections::{BTreeMap, BTreeSet};

/// 补识别最大尝试次数，超过标 `failed`（`asr_status`）。
pub const ASR_MAX_ATTEMPTS: u32 = 3;
/// 落盘待补识别条目上限（防磁盘无限增长；超出返回 `Full`，由上层提示而非静默丢弃）。
pub const SPILL_MAX_DEFAULT: usize = 200;
/// 去重集合上限（防长会议无限增长；超出淘汰最小 seq，仍在队列/落盘中的另行判重）。
pub const SEEN_MAX: usize = 4_096;
/// 补译最大重试次数（audio-pipeline §4）。
pub const TR_MAX_RETRIES: u32 = 3;
/// 翻译按序上屏时等待前一句的上限。
pub const ORDER_WAIT_MS: u64 = 1_500;
/// 翻译并发。
pub const TR_CONCURRENCY: usize = 2;

/// 识别状态，与 db.sql `asr_status` 对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrStatus {
    Done,
    Pending,
    Failed,
}

/// `submit` 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Submit {
    /// 进入识别队列，直接识别。
    Queued,
    /// 队列已满：调用方须把音频落盘到 `audio_path`，字幕标“补识别中”，记 perf_warning。
    Spill,
    /// 同 seq 已存在（重复提交），忽略。
    Duplicate,
    /// 落盘条目已达上限；音频仍应落盘保留，但需向用户提示磁盘/积压（不静默丢）。
    Full,
}

#[derive(Debug, Clone)]
struct SpillEntry {
    attempts: u32,
    at_ms: u64,
    status: AsrStatus,
    in_flight: bool,
}

/// 识别队列背压 + 落盘补识别调度。
#[derive(Debug)]
pub struct AsrSpill {
    queue_max: usize,
    spill_max: usize,
    retention_ms: u64,
    live: BTreeSet<u64>,
    spilled: BTreeMap<u64, SpillEntry>,
    seen: BTreeSet<u64>,
}

impl AsrSpill {
    /// `queue_max` 取 `pipeline.asr_queue_max`；`retention_hours` 取 `privacy.audio_retention_hours`。
    pub fn new(queue_max: usize, retention_hours: u64) -> Self {
        Self {
            queue_max: queue_max.max(1),
            spill_max: SPILL_MAX_DEFAULT,
            retention_ms: retention_hours.saturating_mul(3_600_000),
            live: BTreeSet::new(),
            spilled: BTreeMap::new(),
            seen: BTreeSet::new(),
        }
    }

    pub fn with_spill_max(mut self, n: usize) -> Self {
        self.spill_max = n.max(1);
        self
    }

    /// 提交一个待识别段。
    pub fn submit(&mut self, seq: u64, now_ms: u64) -> Submit {
        if self.seen.contains(&seq) || self.live.contains(&seq) || self.spilled.contains_key(&seq) {
            return Submit::Duplicate;
        }
        self.mark_seen(seq);
        // 已有落盘积压时，新段也必须落盘，保证按 seq 顺序补识别、不插队。
        if self.live.len() < self.queue_max && self.pending_count() == 0 {
            self.live.insert(seq);
            return Submit::Queued;
        }
        let full = self.pending_count() >= self.spill_max;
        self.spilled.insert(
            seq,
            SpillEntry {
                attempts: 0,
                at_ms: now_ms,
                status: AsrStatus::Pending,
                in_flight: false,
            },
        );
        if full {
            Submit::Full
        } else {
            Submit::Spill
        }
    }

    fn mark_seen(&mut self, seq: u64) {
        self.seen.insert(seq);
        while self.seen.len() > SEEN_MAX {
            self.seen.pop_first();
        }
    }

    pub fn seen_len(&self) -> usize {
        self.seen.len()
    }

    /// 某落盘条目已尝试补识别的次数（调用方在 `next_catchup` 后持久化，供崩溃恢复带回）。
    pub fn attempts(&self, seq: u64) -> Option<u32> {
        self.spilled.get(&seq).map(|e| e.attempts)
    }

    /// 直接识别完成（队列内的段）。
    pub fn live_done(&mut self, seq: u64) {
        self.live.remove(&seq);
    }

    pub fn live_len(&self) -> usize {
        self.live.len()
    }

    /// 识别队列里最小的 seq（顺序闸门的唯一取值来源，ORD-3）；队列空时为 `None`。
    pub fn live_min(&self) -> Option<u64> {
        self.live.first().copied()
    }

    pub fn pending_count(&self) -> usize {
        self.spilled
            .values()
            .filter(|e| e.status == AsrStatus::Pending)
            .count()
    }

    pub fn status(&self, seq: u64) -> Option<AsrStatus> {
        if self.live.contains(&seq) {
            return Some(AsrStatus::Pending);
        }
        self.spilled.get(&seq).map(|e| e.status)
    }

    /// 空闲（直播队列为空）时取下一个要补识别的 seq（最小 seq 优先，保证顺序）。
    /// 同一时刻只允许一个补识别在途（串行，保序）。
    pub fn next_catchup(&mut self) -> Option<u64> {
        if !self.live.is_empty() || self.spilled.values().any(|e| e.in_flight) {
            return None;
        }
        let seq = self
            .spilled
            .iter()
            .find(|(_, e)| e.status == AsrStatus::Pending)
            .map(|(s, _)| *s)?;
        if let Some(e) = self.spilled.get_mut(&seq) {
            e.in_flight = true;
            e.attempts += 1;
        }
        Some(seq)
    }

    /// 补识别成功：以 `subtitle_final{late:true}` 回填（不走 `subtitle_patch`），条目移除。
    pub fn catchup_done(&mut self, seq: u64) {
        self.spilled.remove(&seq);
    }

    /// 补识别失败：未超次数回到待补（保持 seq 位置），超次数标 failed。返回最终状态。
    pub fn catchup_failed(&mut self, seq: u64) -> Option<AsrStatus> {
        let e = self.spilled.get_mut(&seq)?;
        e.in_flight = false;
        e.status = if e.attempts >= ASR_MAX_ATTEMPTS {
            AsrStatus::Failed
        } else {
            AsrStatus::Pending
        };
        Some(e.status)
    }

    /// 运行期更新阈值（配置热更新；不动已有条目）。
    pub fn set_limits(&mut self, queue_max: usize, retention_hours: u64) {
        self.queue_max = queue_max.max(1);
        self.retention_ms = retention_hours.saturating_mul(3_600_000);
    }

    /// 直接识别失败的段：音频已落盘保留，登记为 `Failed`，等用户“重新识别”（G18）或过保留期清理。
    pub fn park_failed(&mut self, seq: u64, now_ms: u64) {
        self.live.remove(&seq);
        self.mark_seen(seq);
        self.spilled.insert(
            seq,
            SpillEntry {
                attempts: ASR_MAX_ATTEMPTS,
                at_ms: now_ms,
                status: AsrStatus::Failed,
                in_flight: false,
            },
        );
    }

    /// 用户要求重新识别（G18 `asr_retry`）：落盘条目（待补/失败）回到 `Pending`、次数清零，返回 `true`；
    /// 没有这一段（已识别完/已过期/从未落盘）或正在补识别 → `false`。
    pub fn retry(&mut self, seq: u64) -> bool {
        match self.spilled.get_mut(&seq) {
            Some(e) if !e.in_flight => {
                e.status = AsrStatus::Pending;
                e.attempts = 0;
                true
            }
            _ => false,
        }
    }

    /// 崩溃后续跑：用持久化中 `asr_status=pending` 的 `(seq, 落盘时刻, 已尝试次数)` 重建；在途标记清零，
    /// 次数沿用持久化值（崩溃循环累计到 `ASR_MAX_ATTEMPTS` 即不再重试）。
    /// 返回需标 `asr_status=failed` 的 seq：已超保留期（调用方另需清理音频）或尝试次数已达上限。
    pub fn recover(&mut self, pending: &[(u64, u64, u32)], now_ms: u64) -> Vec<u64> {
        self.live.clear();
        let mut failed = Vec::new();
        for &(seq, at_ms, attempts) in pending {
            self.mark_seen(seq);
            if now_ms.saturating_sub(at_ms) > self.retention_ms || attempts >= ASR_MAX_ATTEMPTS {
                failed.push(seq);
                continue;
            }
            self.spilled.entry(seq).or_insert(SpillEntry {
                attempts,
                at_ms,
                status: AsrStatus::Pending,
                in_flight: false,
            });
        }
        failed
    }

    /// 清理超过保留期的落盘条目，返回其 seq（调用方删音频文件、标 failed）。
    pub fn purge_expired(&mut self, now_ms: u64) -> Vec<u64> {
        let ret = self.retention_ms;
        let dead: Vec<u64> = self
            .spilled
            .iter()
            .filter(|(_, e)| now_ms.saturating_sub(e.at_ms) > ret && !e.in_flight)
            .map(|(s, _)| *s)
            .collect();
        for s in &dead {
            self.spilled.remove(s);
        }
        dead
    }
}

/// 朗读策略（由 [`TtsPlanner::plan`] 给出）。
#[derive(Debug, Clone, PartialEq)]
pub struct TtsPlan {
    /// 朗读倍速（1.0 = 不加速）。
    pub rate: f32,
    /// 只读最新一句（其余标“未朗读 ▶”，可 `tts_replay`）。
    pub latest_only: bool,
}

/// 朗读决策器。`max_rate` 取 `voice.catchup.max_rate`，`expire_ms` 取 `tts_expire_s*1000`。
#[derive(Debug, Clone)]
pub struct TtsPlanner {
    pub max_rate: f32,
    pub expire_ms: u64,
    pub skip_to_latest: bool,
}

impl TtsPlanner {
    pub fn new(max_rate: f32, expire_s: u32, skip_to_latest: bool) -> Self {
        Self {
            max_rate: max_rate.clamp(1.0, 2.0),
            expire_ms: u64::from(expire_s) * 1000,
            skip_to_latest,
        }
    }

    /// 按档位与朗读队列深度给出策略：L1 起 1.1x，每多一句 +0.1x，封顶 `max_rate`。
    pub fn plan(&self, level: BacklogLevel, q_s: u32) -> TtsPlan {
        let rate = if level >= BacklogLevel::L1 && q_s > 1 {
            (1.0 + 0.1 * q_s.min(10) as f32).min(self.max_rate)
        } else if level >= BacklogLevel::L1 {
            1.1_f32.min(self.max_rate)
        } else {
            1.0
        };
        TtsPlan {
            rate,
            latest_only: self.skip_to_latest && level >= BacklogLevel::L2,
        }
    }

    /// 排队超过 `expire_ms` 且已有更新句时不再合成（无更新句则仍朗读，避免静默）。
    pub fn should_drop(&self, queued_ms: u64, has_newer: bool) -> bool {
        has_newer && queued_ms > self.expire_ms
    }

    /// 在朗读队列（按 seq 升序）中选出本次要读的与被跳过的：L2+ 只读最新，其余返回供标“未朗读”。
    pub fn select(&self, level: BacklogLevel, queue: &[u64]) -> (Vec<u64>, Vec<u64>) {
        if self.skip_to_latest && level >= BacklogLevel::L2 && queue.len() > 1 {
            let last = *queue.last().unwrap_or(&0);
            let skipped = queue[..queue.len() - 1].to_vec();
            (vec![last], skipped)
        } else {
            (queue.to_vec(), Vec::new())
        }
    }
}

/// 翻译结果的按序上屏器。
#[derive(Debug, Default)]
pub struct OrderedRelease {
    next: u64,
    started: bool,
    ready: BTreeMap<u64, u64>,
    /// 当前被等待的 seq 及开始等待时刻。
    waiting_since: Option<(u64, u64)>,
    /// 已因超时先行上屏、前句仍待补的 seq。
    skipped: BTreeSet<u64>,
}

/// 一次上屏动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    /// 正常按序上屏。
    Show(u64),
    /// 前句超时：标“译文待补”。
    MarkPending(u64),
    /// 之前超时的句子完成，原位补回。
    Backfill(u64),
}

impl OrderedRelease {
    pub fn new(first_seq: u64) -> Self {
        Self {
            next: first_seq,
            started: true,
            ..Default::default()
        }
    }

    /// 某句翻译完成（`now_ms` 为完成时刻），返回可上屏动作（按序）。
    pub fn complete(&mut self, seq: u64, now_ms: u64) -> Vec<Release> {
        if !self.started {
            self.next = seq;
            self.started = true;
        }
        if self.skipped.remove(&seq) {
            return vec![Release::Backfill(seq)];
        }
        if seq < self.next {
            return Vec::new(); // 已上屏，重复完成忽略
        }
        self.ready.insert(seq, now_ms);
        self.drain(now_ms)
    }

    /// 周期调用：前一句等待超过 1.5s 则标待补，后一句先上屏。
    pub fn tick(&mut self, now_ms: u64) -> Vec<Release> {
        self.drain(now_ms)
    }

    fn drain(&mut self, now_ms: u64) -> Vec<Release> {
        let mut out = Vec::new();
        loop {
            if self.ready.remove(&self.next).is_some() {
                out.push(Release::Show(self.next));
                self.next += 1;
                self.waiting_since = None;
                continue;
            }
            // next 未就绪；若后面有已完成句则开始/检查等待
            let Some(_) = self.ready.iter().next() else {
                break;
            };
            let since = match self.waiting_since {
                Some((s, t)) if s == self.next => t,
                _ => {
                    self.waiting_since = Some((self.next, now_ms));
                    now_ms
                }
            };
            if now_ms.saturating_sub(since) >= ORDER_WAIT_MS {
                out.push(Release::MarkPending(self.next));
                self.skipped.insert(self.next);
                self.next += 1;
                self.waiting_since = None;
                continue;
            }
            break;
        }
        out
    }
}

/// 译文待补队列：按 seq 依序补译，≤3 次重试，不丢句。
#[derive(Debug, Default)]
pub struct TrRepairQueue {
    items: BTreeMap<u64, u32>,
    in_flight: Option<u64>,
}

impl TrRepairQueue {
    pub fn push(&mut self, seq: u64) {
        self.items.entry(seq).or_insert(0);
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 空闲（无在途新翻译）时取下一个（最小 seq）。
    pub fn next(&mut self, idle: bool) -> Option<u64> {
        if !idle || self.in_flight.is_some() {
            return None;
        }
        let (&seq, n) = self.items.iter_mut().next()?;
        *n += 1;
        self.in_flight = Some(seq);
        Some(seq)
    }

    pub fn done(&mut self, seq: u64) {
        self.items.remove(&seq);
        if self.in_flight == Some(seq) {
            self.in_flight = None;
        }
    }

    /// 失败：返回 true 表示仍会重试；超过 3 次则放弃（保持“译文待补”，句子本身不丢）。
    pub fn failed(&mut self, seq: u64) -> bool {
        if self.in_flight == Some(seq) {
            self.in_flight = None;
        }
        match self.items.get(&seq) {
            Some(&n) if n >= TR_MAX_RETRIES => {
                self.items.remove(&seq);
                false
            }
            Some(_) => true,
            None => false,
        }
    }
}

/// 字幕落后提示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LagHint {
    None,
    /// 显示“字幕落后 N 秒 [跳到最新]”。
    Show(u32),
    /// 自动跳到最新（`subtitle.auto_jump_s`）。
    AutoJump,
}

pub fn lag_hint(lag_sub_s: f32, hint_s: f32, auto_jump_s: f32) -> LagHint {
    if auto_jump_s > 0.0 && lag_sub_s > auto_jump_s {
        LagHint::AutoJump
    } else if lag_sub_s > hint_s {
        LagHint::Show(lag_sub_s.round().max(0.0) as u32)
    } else {
        LagHint::None
    }
}

/// 翻译待处理合并：把短句（<12 字、间隔<1.5s、同说话人）分组，只返回 seq 分组，不含文本。
#[derive(Debug, Clone, Copy)]
pub struct MergeItem {
    pub seq: u64,
    pub chars: u32,
    pub start_ms: u64,
    pub gap_prev_ms: u64,
    pub speaker: u32,
}

pub fn merge_groups(items: &[MergeItem], max_group: usize) -> Vec<Vec<u64>> {
    let mut groups: Vec<Vec<u64>> = Vec::new();
    let mut last: Option<&MergeItem> = None;
    for it in items {
        let short = it.chars < 12;
        let joinable = match (last, groups.last()) {
            (Some(p), Some(g)) => {
                short
                    && p.chars < 12
                    && it.gap_prev_ms < 1_500
                    && p.speaker == it.speaker
                    && g.len() < max_group.max(1)
            }
            _ => false,
        };
        if joinable {
            if let Some(g) = groups.last_mut() {
                g.push(it.seq);
            }
        } else {
            groups.push(vec![it.seq]);
        }
        last = Some(it);
    }
    groups
}

/// 保留未用的队列辅助（预留给翻译并发调度：最多 [`TR_CONCURRENCY`] 个在途）。
pub fn can_start_translate(in_flight: usize) -> bool {
    in_flight < TR_CONCURRENCY
}

#[cfg(test)]
mod tests {
    use super::*;
    use BacklogLevel::*;

    #[test]
    fn park_failed_then_retry_goes_back_to_pending() {
        let mut a = AsrSpill::new(2, 24);
        a.submit(1, 0);
        a.park_failed(1, 5);
        assert_eq!(a.status(1), Some(AsrStatus::Failed));
        assert_eq!(a.next_catchup(), None);
        assert!(a.retry(1));
        assert_eq!(a.next_catchup(), Some(1));
        // 补识别在途时不可再次重试；没有的段不可重试
        assert!(!a.retry(1));
        assert!(!a.retry(99));
        a.catchup_done(1);
        assert!(!a.retry(1));
    }

    #[test]
    fn asr_spills_when_full_and_keeps_order() {
        let mut a = AsrSpill::new(2, 24);
        assert_eq!(a.submit(1, 0), Submit::Queued);
        assert_eq!(a.submit(2, 0), Submit::Queued);
        assert_eq!(a.submit(3, 10), Submit::Spill);
        assert_eq!(a.submit(4, 20), Submit::Spill);
        assert_eq!(a.submit(2, 30), Submit::Duplicate);
        assert_eq!(a.submit(3, 30), Submit::Duplicate);
        // 直播队列未空：不补识别
        assert_eq!(a.next_catchup(), None);
        a.live_done(1);
        a.live_done(2);
        assert_eq!(a.next_catchup(), Some(3));
        // 串行：在途时不再给
        assert_eq!(a.next_catchup(), None);
        a.catchup_done(3);
        assert_eq!(a.next_catchup(), Some(4));
        a.catchup_done(4);
        assert_eq!(a.next_catchup(), None);
        assert_eq!(a.pending_count(), 0);
    }

    #[test]
    fn new_segment_after_spill_does_not_jump_queue() {
        let mut a = AsrSpill::new(2, 24);
        a.submit(1, 0);
        a.submit(2, 0);
        a.submit(3, 0); // spill
        a.live_done(1);
        a.live_done(2);
        // 有落盘积压时，新段也落盘，避免乱序
        assert_eq!(a.submit(4, 5), Submit::Spill);
        assert_eq!(a.next_catchup(), Some(3));
    }

    #[test]
    fn asr_retry_then_failed() {
        let mut a = AsrSpill::new(1, 24);
        a.submit(1, 0);
        a.submit(2, 0);
        a.live_done(1);
        for i in 1..=ASR_MAX_ATTEMPTS {
            assert_eq!(a.next_catchup(), Some(2));
            let st = a.catchup_failed(2).unwrap();
            if i < ASR_MAX_ATTEMPTS {
                assert_eq!(st, AsrStatus::Pending);
            } else {
                assert_eq!(st, AsrStatus::Failed);
            }
        }
        assert_eq!(a.next_catchup(), None);
        assert_eq!(a.status(2), Some(AsrStatus::Failed));
    }

    #[test]
    fn spill_cap_reports_full_but_still_tracks() {
        let mut a = AsrSpill::new(1, 24).with_spill_max(2);
        a.submit(1, 0);
        assert_eq!(a.submit(2, 0), Submit::Spill);
        assert_eq!(a.submit(3, 0), Submit::Spill);
        assert_eq!(a.submit(4, 0), Submit::Full);
        assert_eq!(a.pending_count(), 3); // 音频不丢
    }

    #[test]
    fn crash_recovery_resumes_in_order_and_expires() {
        let mut a = AsrSpill::new(3, 1); // 保留 1h
        let hour = 3_600_000;
        let expired = a.recover(
            &[(7, 10 * hour, 0), (5, 10 * hour, 0), (2, 0, 0)],
            10 * hour + 1000,
        );
        assert_eq!(expired, vec![2]);
        assert_eq!(a.pending_count(), 2);
        assert_eq!(a.next_catchup(), Some(5));
        a.catchup_done(5);
        assert_eq!(a.next_catchup(), Some(7));
        // 恢复后重复提交已见过的 seq 被去重
        assert_eq!(a.submit(5, 11 * hour), Submit::Duplicate);
    }

    #[test]
    fn crash_loop_attempts_persist_and_mark_failed_after_three() {
        let mut a = AsrSpill::new(3, 1);
        // 第 1、2 次崩溃：带回持久化次数，递增后仍可重试
        assert!(a.recover(&[(5, 0, 1)], 10).is_empty());
        assert_eq!(a.attempts(5), Some(1));
        assert_eq!(a.next_catchup(), Some(5));
        assert_eq!(a.attempts(5), Some(2));
        // 第 3 次崩溃后重启：次数已达上限，不再重试并返回 failed 列表
        let mut b = AsrSpill::new(3, 1);
        assert_eq!(b.recover(&[(5, 0, 3), (6, 0, 2)], 10), vec![5]);
        assert_eq!(b.pending_count(), 1);
        assert_eq!(b.next_catchup(), Some(6));
        assert_eq!(b.attempts(6), Some(3));
    }

    #[test]
    fn recover_returns_expired_for_failed_marking() {
        let mut a = AsrSpill::new(3, 1);
        assert_eq!(
            a.recover(&[(1, 0, 0), (2, 5_000_000, 0)], 3_700_000),
            vec![1]
        );
        assert_eq!(a.status(1), None);
        assert_eq!(a.status(2), Some(AsrStatus::Pending));
    }

    #[test]
    fn seen_set_is_bounded_and_live_duplicates_still_rejected() {
        let mut a = AsrSpill::new(usize::MAX, 1);
        for seq in 0..(SEEN_MAX as u64 + 500) {
            assert_eq!(a.submit(seq, 0), Submit::Queued);
            a.live_done(seq);
        }
        assert!(a.seen_len() <= SEEN_MAX);
        // 被淘汰的最小 seq 已完成：不再占内存；仍在队列中的旧 seq 仍判重
        let mut b = AsrSpill::new(2, 1);
        assert_eq!(b.submit(1, 0), Submit::Queued);
        for seq in 2..(SEEN_MAX as u64 + 10) {
            b.submit(seq, 0);
            b.live_done(seq);
        }
        assert_eq!(b.submit(1, 0), Submit::Duplicate);
    }

    #[test]
    fn purge_expired_by_injected_clock() {
        let mut a = AsrSpill::new(1, 1);
        a.submit(1, 0);
        a.submit(2, 100);
        a.submit(3, 200);
        assert!(a.purge_expired(3_600_100).is_empty()); // 恰为保留期，不清
        assert_eq!(a.purge_expired(3_600_101), vec![2]);
        assert_eq!(a.purge_expired(3_700_000), vec![3]);
        assert_eq!(a.pending_count(), 0);
    }

    #[test]
    fn tts_plan_per_level() {
        let p = TtsPlanner::new(1.3, 12, true);
        assert_eq!(p.plan(L0, 0).rate, 1.0);
        let l1 = p.plan(L1, 2);
        assert!((l1.rate - 1.2).abs() < 1e-6 && !l1.latest_only);
        assert!((p.plan(L1, 9).rate - 1.3).abs() < 1e-6);
        assert!(p.plan(L2, 3).latest_only);
        assert!(p.plan(L4, 3).latest_only);
        // LD-1：L5 不再暂停朗读（唯一暂停口径是未念 >20 句）。
        assert!(p.plan(L5, 3).latest_only);
        let off = TtsPlanner::new(1.3, 12, false);
        assert!(!off.plan(L3, 5).latest_only);
    }

    #[test]
    fn tts_select_and_expire() {
        let p = TtsPlanner::new(1.3, 12, true);
        let (read, skipped) = p.select(L2, &[3, 4, 5]);
        assert_eq!((read, skipped), (vec![5], vec![3, 4]));
        let (read, skipped) = p.select(L1, &[3, 4]);
        assert_eq!((read, skipped), (vec![3, 4], vec![]));
        assert!(!p.should_drop(12_000, true));
        assert!(p.should_drop(12_001, true));
        assert!(!p.should_drop(60_000, false));
    }

    #[test]
    fn ordered_release_in_order_and_zero_reorder() {
        let mut o = OrderedRelease::new(1);
        assert!(o.complete(2, 0).is_empty());
        assert_eq!(o.tick(1_000), vec![]);
        assert_eq!(
            o.complete(1, 1_200),
            vec![Release::Show(1), Release::Show(2)]
        );
    }

    #[test]
    fn ordered_release_timeout_marks_pending_then_backfills() {
        let mut o = OrderedRelease::new(1);
        assert!(o.complete(2, 0).is_empty());
        assert_eq!(o.tick(1_499), vec![]);
        assert_eq!(
            o.tick(1_500),
            vec![Release::MarkPending(1), Release::Show(2)]
        );
        assert_eq!(o.complete(1, 5_000), vec![Release::Backfill(1)]);
        // 重复完成忽略
        assert!(o.complete(2, 6_000).is_empty());
    }

    #[test]
    fn repair_queue_order_retry_and_giveup() {
        let mut q = TrRepairQueue::default();
        q.push(5);
        q.push(3);
        q.push(3);
        assert_eq!(q.len(), 2);
        assert_eq!(q.next(false), None);
        assert_eq!(q.next(true), Some(3));
        assert_eq!(q.next(true), None);
        assert!(q.failed(3));
        assert_eq!(q.next(true), Some(3));
        assert!(q.failed(3));
        assert_eq!(q.next(true), Some(3));
        assert!(!q.failed(3)); // 第 3 次失败放弃
        assert_eq!(q.next(true), Some(5));
        q.done(5);
        assert!(q.is_empty());
    }

    #[test]
    fn lag_hint_thresholds() {
        assert_eq!(lag_hint(6.0, 6.0, 20.0), LagHint::None);
        assert_eq!(lag_hint(7.4, 6.0, 20.0), LagHint::Show(7));
        assert_eq!(lag_hint(21.0, 6.0, 20.0), LagHint::AutoJump);
    }

    #[test]
    fn merge_short_groups() {
        let it = |seq, chars, gap, sp| MergeItem {
            seq,
            chars,
            start_ms: 0,
            gap_prev_ms: gap,
            speaker: sp,
        };
        let g = merge_groups(
            &[
                it(1, 5, 0, 1),
                it(2, 6, 800, 1),
                it(3, 6, 800, 2),
                it(4, 30, 100, 2),
                it(5, 4, 100, 2),
            ],
            3,
        );
        assert_eq!(g, vec![vec![1, 2], vec![3], vec![4], vec![5]]);
        assert!(can_start_translate(1) && !can_start_translate(2));
    }

    #[test]
    fn debug_output_carries_no_text() {
        let mut a = AsrSpill::new(1, 24);
        a.submit(1, 0);
        let s = format!("{a:?} {:?}", TrRepairQueue::default());
        assert!(!s.to_lowercase().contains("text"));
    }

    /// 合成慢翻译：翻译丢句数=0、乱序率=0。
    #[test]
    fn synthetic_slow_translation_no_loss_no_reorder() {
        let mut o = OrderedRelease::new(1);
        let mut shown = Vec::new();
        // 完成顺序打乱：3,1,2,5,4
        for (t, s) in [(100, 3), (300, 1), (500, 2), (700, 5), (900, 4)] {
            for r in o.complete(s, t) {
                if let Release::Show(x) = r {
                    shown.push(x);
                }
            }
        }
        assert_eq!(shown, vec![1, 2, 3, 4, 5]);
    }
}
