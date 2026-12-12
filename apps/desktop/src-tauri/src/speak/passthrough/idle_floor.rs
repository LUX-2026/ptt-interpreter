//! 空闲底噪写线程（V2-8a-0，G52，D59；spec/audio-pipeline/03 §13）。
//!
//! 虚拟麦"常开"：直通生效（`PassController::wants_mic()`：直通开、未静音、未全停、未被 live/演练/风险暂停、有麦克风与虚拟麦）
//! 且最近 [`GAP_MS`] 内没有真实样本写入时，向写入端补一个 [`BLOCK_MS`] 的 `squelch::idle_block`（默认 −80 dBFS）。
//! 作用有二：①会议软件的噪声门不反复开合；②设备渲染回调持续有数据，`vmic_stats` 的欠载/断流才有判据意义（自测阶段②读它）。
//!
//! 约束：
//! - 底噪写**绕过** `MeteredSink`（直接写内层写入端）：不污染 `out_dbfs`，也不算"真实样本"（否则自己喂自己、永远空闲不了）。
//! - 不读回、不新增任何输入流；不为自测额外启动——是否运行只由直通状态决定。
//! - 写入端打不开（无驱动/设备丢失）退避 [`BACKOFF_MS`]，不刷日志、不改直通状态（那是 `PassEngine` 的职责）。
//! - 线程体是可单独驱动的 [`FloorWorker::tick`]（时间由调用方给），单测不起线程。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ptt_core::ptt_ux::squelch::NoiseSource;

use super::ctrl::PassController;
use super::levels::LevelMeter;
use crate::speak::ports::VirtualMicSink;

/// 检查周期。
pub const TICK_MS: u64 = 20;
/// 一个底噪块的时长（= 检查周期：一直空闲时连续不断流）。
pub const BLOCK_MS: u64 = 20;
/// 最近这么久没有真实写入才算空闲（略大于一个直通帧间隔，避免与真实帧交错）。
pub const GAP_MS: u64 = 30;
/// 写入失败后的退避。
pub const BACKOFF_MS: u64 = 2_000;
/// Single wake-up catch-up cap (4 * 20ms = 80ms) so waking from OS sleep does not flood the ring.
const CATCHUP_MAX_BLOCKS: usize = 4;

/// Wall-clock pacer for [`IdleFloor`]: anchors writes to a fixed 20ms schedule instead of
/// `sleep(20ms)` after each write (which drifts behind real-time and underruns `VmicWriter`).
/// Primes one extra cushion block when entering active idle so the first CoreAudio render callback
/// does not underrun on an empty ring.
pub(crate) struct FloorPacer {
    next_due_ms: Option<u64>,
    primed: bool,
}

impl FloorPacer {
    pub(crate) fn new() -> Self {
        Self {
            next_due_ms: None,
            primed: false,
        }
    }

    /// Run all due ticks at `now_ms` and return how many milliseconds until the next deadline.
    /// One call never writes more than [`CATCHUP_MAX_BLOCKS`] blocks (cushion priming included),
    /// and when the budget runs out at the current instant the next call stays due instead of
    /// skipping that tick.
    pub(crate) fn step(&mut self, worker: &mut FloorWorker, now_ms: u64) -> u64 {
        let mut due = self.next_due_ms.unwrap_or(now_ms);
        if now_ms < due {
            return due - now_ms;
        }
        // Fell at least one catch-up window behind (OS sleep): restart from now and re-prime,
        // otherwise the ring would keep running without its cushion.
        if now_ms.saturating_sub(due) >= TICK_MS * CATCHUP_MAX_BLOCKS as u64 {
            due = now_ms;
            self.primed = false;
        }
        let mut writes = 0usize;
        while now_ms >= due && writes < CATCHUP_MAX_BLOCKS {
            match worker.tick(now_ms) {
                FloorTick::Wrote => {
                    writes += 1;
                    due = due.saturating_add(TICK_MS);
                }
                FloorTick::Inactive | FloorTick::Busy | FloorTick::Backoff => {
                    self.primed = false;
                    self.next_due_ms = Some(now_ms.saturating_add(TICK_MS));
                    return TICK_MS;
                }
            }
        }
        // Prime at most one cushion block, and only when this burst still has budget.
        if writes > 0 && !self.primed && writes < CATCHUP_MAX_BLOCKS {
            self.primed = true;
            if worker.tick(now_ms) != FloorTick::Wrote {
                self.primed = false;
            }
        }
        // `max(now_ms)` keeps a tick that is due right now from being skipped to now + TICK.
        let next = due.max(now_ms);
        self.next_due_ms = Some(next);
        next.saturating_sub(now_ms).max(1)
    }
}

/// 一次检查的结果（测试断言用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloorTick {
    /// 直通没在运行：不写。
    Inactive,
    /// 有真实样本刚写过：让路。
    Busy,
    /// 写了一个底噪块。
    Wrote,
    /// 写失败/退避中。
    Backoff,
}

/// 线程体状态（可单独驱动）。
pub struct FloorWorker {
    ctrl: Arc<PassController>,
    meter: Arc<LevelMeter>,
    sink: Arc<dyn VirtualMicSink>,
    noise: NoiseSource,
    backoff_until: Option<u64>,
    running: Arc<AtomicBool>,
    /// P2-27：底噪块复用缓冲（20ms 一块，不必每块新分配）。
    block: Vec<f32>,
}

impl FloorWorker {
    pub fn new(
        ctrl: Arc<PassController>,
        meter: Arc<LevelMeter>,
        sink: Arc<dyn VirtualMicSink>,
        floor_dbfs: f32,
        running: Arc<AtomicBool>,
    ) -> Self {
        Self {
            ctrl,
            meter,
            sink,
            noise: NoiseSource::new(0x5EED_F100, floor_dbfs),
            backoff_until: None,
            running,
            block: Vec::new(),
        }
    }

    /// 一次检查；`now_ms` = 单调毫秒（只用于退避）。
    pub fn tick(&mut self, now_ms: u64) -> FloorTick {
        if !self.ctrl.wants_mic() {
            self.running.store(false, Ordering::Release);
            return FloorTick::Inactive;
        }
        self.running.store(true, Ordering::Release);
        if self.backoff_until.is_some_and(|t| now_ms < t) {
            return FloorTick::Backoff;
        }
        self.backoff_until = None;
        if self.meter.ms_since_out().is_some_and(|ms| ms < GAP_MS) {
            return FloorTick::Busy;
        }
        // 译音按块（100ms）领先写入：两块之间的间隔 > GAP_MS，只看“最近一次写入”会把底噪块插进还没播完的语音之间，
        // 听起来是“说一段、停一下”的断续（N-863 B 的主因）。已写入但没播完的真实音频还在缓冲里时一律让路。
        if self.meter.ms_queued() > 0 {
            return FloorTick::Busy;
        }
        let fmt = self.sink.format();
        let frames = usize::try_from(u64::from(fmt.sample_rate) * BLOCK_MS / 1000).unwrap_or(0);
        // P2-27：与 `squelch::idle_block` 同一生成式（每帧取一个样本、按声道重复），但写进复用缓冲，
        // 20ms 一块不再次次分配新 Vec。
        let ch = usize::from(fmt.channels.max(1));
        self.block.clear();
        self.block.reserve(frames.saturating_mul(ch));
        for _ in 0..frames {
            let v = self.noise.next_sample();
            self.block.extend(std::iter::repeat_n(v, ch));
        }
        match self.sink.write(&self.block) {
            Ok(()) => FloorTick::Wrote,
            Err(_) => {
                self.backoff_until = Some(now_ms.saturating_add(BACKOFF_MS));
                FloorTick::Backoff
            }
        }
    }
}

/// 底噪写线程句柄。
pub struct IdleFloor {
    running: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl IdleFloor {
    /// 起线程。`now` 为单调毫秒时钟（与直通控制器同源）。
    pub fn spawn(
        ctrl: Arc<PassController>,
        meter: Arc<LevelMeter>,
        sink: Arc<dyn VirtualMicSink>,
        floor_dbfs: f32,
        now: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Arc<Self> {
        let running = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let mut w = FloorWorker::new(ctrl, meter, sink, floor_dbfs, Arc::clone(&running));
        let stop2 = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("ptt-idle-floor".into())
            .spawn(move || {
                let mut pacer = FloorPacer::new();
                while !stop2.load(Ordering::Acquire) {
                    // One clock only: the same injected monotonic millis the pacer schedules on.
                    let mut remaining = pacer.step(&mut w, now());
                    while remaining > 0 && !stop2.load(Ordering::Acquire) {
                        let chunk = remaining.min(TICK_MS);
                        std::thread::sleep(Duration::from_millis(chunk));
                        remaining -= chunk;
                    }
                }
            })
            .ok();
        Arc::new(Self {
            running,
            stop,
            thread: Mutex::new(thread),
        })
    }

    /// 底噪写线程当前是否在"工作态"（直通生效）。`vmic_stats.running` 的来源。
    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// 停线程并等待；幂等。
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = t.join();
        }
        self.running.store(false, Ordering::Release);
    }
}

impl Drop for IdleFloor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::speak::passthrough::PassMode;
    use crate::speak::ports::SpeakError;
    use ptt_core::ptt_ux::squelch::idle_block;
    use ptt_platform::OutFormat;
    use std::sync::atomic::AtomicU64;

    struct Rec(Mutex<Vec<usize>>, AtomicBool);
    impl VirtualMicSink for Rec {
        fn format(&self) -> OutFormat {
            OutFormat {
                sample_rate: 24_000,
                channels: 1,
            }
        }
        fn write(&self, s: &[f32]) -> Result<(), SpeakError> {
            if self.1.load(Ordering::SeqCst) {
                return Err(SpeakError::Sink(
                    crate::speak::ports::SinkKind::DeviceLost,
                    "x".into(),
                ));
            }
            self.0.lock().unwrap().push(s.len());
            Ok(())
        }
        fn clear(&self) {}
    }

    type Rig = (
        FloorWorker,
        Arc<PassController>,
        Arc<LevelMeter>,
        Arc<Rec>,
        Arc<AtomicU64>,
        Arc<AtomicBool>,
    );

    fn rig() -> Rig {
        let t = Arc::new(AtomicU64::new(1_000));
        let t2 = Arc::clone(&t);
        let now: Arc<dyn Fn() -> u64 + Send + Sync> = Arc::new(move || t2.load(Ordering::SeqCst));
        let ctrl = PassController::new(Arc::clone(&now));
        ctrl.set_mode(PassMode::Auto);
        let meter = LevelMeter::new(now);
        let rec = Arc::new(Rec(Mutex::new(Vec::new()), AtomicBool::new(false)));
        let running = Arc::new(AtomicBool::new(false));
        let w = FloorWorker::new(
            Arc::clone(&ctrl),
            Arc::clone(&meter),
            Arc::clone(&rec) as Arc<dyn VirtualMicSink>,
            -80.0,
            Arc::clone(&running),
        );
        (w, ctrl, meter, rec, t, running)
    }

    #[test]
    fn writes_only_while_passthrough_is_active_and_idle() {
        let (mut w, ctrl, meter, rec, t, running) = rig();
        // 直通生效（默认输入：Auto、麦/虚拟麦可用）：空闲 → 写 20ms（24k → 480 样本）
        assert_eq!(w.tick(1_000), FloorTick::Wrote);
        assert_eq!(rec.0.lock().unwrap().as_slice(), &[480]);
        assert!(running.load(Ordering::SeqCst));
        // 真实样本刚写过 → 让路
        meter.feed_out(&[0.1; 8]);
        assert_eq!(w.tick(1_000), FloorTick::Busy);
        t.fetch_add(GAP_MS + 1, Ordering::SeqCst);
        assert_eq!(w.tick(1_031), FloorTick::Wrote);
        // 静音 → 不运行
        ctrl.set_speak_muted(true);
        assert_eq!(w.tick(1_100), FloorTick::Inactive);
        assert!(!running.load(Ordering::SeqCst));
        ctrl.set_speak_muted(false);
        // 全停 → 不运行
        ctrl.set_panic_locked(true);
        assert_eq!(w.tick(1_200), FloorTick::Inactive);
        ctrl.set_panic_locked(false);
        // 直通关闭 → 不运行
        ctrl.set_mode(PassMode::Off);
        assert_eq!(w.tick(1_300), FloorTick::Inactive);
        // 无麦克风 → 不运行
        ctrl.set_mode(PassMode::Auto);
        ctrl.set_mic_ok(false);
        assert_eq!(w.tick(1_400), FloorTick::Inactive);
        ctrl.set_mic_ok(true);
        assert_eq!(w.tick(1_500), FloorTick::Wrote);
    }

    /// N-863（用户真机反馈 B：对方听到的合成声断续）：译音按 100ms 块写入、块与块之间间隔 > GAP_MS，
    /// 旧逻辑只看“最近一次写入”，会在语音块之间插进 20ms 底噪块 → 一段语音一段静音。已写入未播完时必须让路。
    #[test]
    fn never_inserts_floor_blocks_between_queued_speech_blocks() {
        let (mut w, _ctrl, meter, rec, t, _running) = rig();
        // 译音写入 100ms（24k 单声道 2400 样本），随后每 20ms 一次检查，直到这一块播完
        meter.feed_out_dur(&[0.1; 2_400], 100);
        let t0 = t.load(Ordering::SeqCst);
        for step in 1..=4u64 {
            t.store(t0 + step * 20, Ordering::SeqCst);
            assert_eq!(w.tick(t0 + step * 20), FloorTick::Busy, "第 {step} 次检查");
        }
        assert!(
            rec.0.lock().unwrap().is_empty(),
            "语音块之间没有任何底噪写入"
        );
        // 播完（>100ms）且没有后续块 → 才恢复底噪
        t.store(t0 + 101, Ordering::SeqCst);
        assert_eq!(w.tick(t0 + 101), FloorTick::Wrote);
        // 打断后排队作废，立即恢复
        meter.feed_out_dur(&[0.1; 2_400], 100);
        meter.clear_queued();
        t.store(t0 + 200, Ordering::SeqCst);
        assert_eq!(meter.ms_queued(), 0);
    }

    /// P2-27：底噪块写进复用缓冲——同配置连续 tick 不再扩容量；内容与 `squelch::idle_block` 生成式一致。
    #[test]
    fn floor_block_buffer_is_reused_across_ticks() {
        let (mut w, _ctrl, _meter, _rec, _t, _running) = rig();
        assert_eq!(w.tick(1_000), FloorTick::Wrote);
        // 与官方生成式逐样本一致（确定性噪声源，同一 seed/电平）。
        let mut n = NoiseSource::new(0x5EED_F100, -80.0);
        assert_eq!(w.block, idle_block(&mut n, 480, 1), "底噪块内容不得变化");
        let cap = w.block.capacity();
        assert!(cap >= 480, "首块应备足容量，实际 {cap}");
        for step in 1..=10u64 {
            assert_eq!(w.tick(1_000 + step * TICK_MS), FloorTick::Wrote);
            assert_eq!(
                w.block.capacity(),
                cap,
                "第 {step} 次 tick 不得重新分配底噪缓冲"
            );
        }
    }

    #[test]
    fn write_failure_backs_off_then_retries() {
        let (mut w, _ctrl, _meter, rec, _t, running) = rig();
        rec.1.store(true, Ordering::SeqCst);
        assert_eq!(w.tick(1_000), FloorTick::Backoff);
        let n = rec.0.lock().unwrap().len();
        assert_eq!(w.tick(1_500), FloorTick::Backoff, "退避期内不重试");
        assert_eq!(rec.0.lock().unwrap().len(), n);
        assert!(
            running.load(Ordering::SeqCst),
            "仍处于工作态，指标会如实反映设备错误"
        );
        rec.1.store(false, Ordering::SeqCst);
        assert_eq!(w.tick(1_000 + BACKOFF_MS), FloorTick::Wrote);
    }

    #[test]
    fn floor_level_is_about_minus_80_dbfs_and_never_silent_zero() {
        let (mut w, ..) = rig();
        let mut n = NoiseSource::new(1, -80.0);
        let blk = idle_block(&mut n, 4_800, 1);
        let db = crate::speak::passthrough::levels::rms_dbfs(&blk);
        assert!((db + 80.0).abs() < 1.5, "{db}");
        let _ = &mut w;
    }

    #[test]
    fn pacer_catches_up_under_timer_jitter_and_keeps_buffer_ahead() {
        let (mut w, _ctrl, _meter, rec, t, _running) = rig();
        let mut pacer = FloorPacer::new();
        let mut now_ms = 1_000u64;
        // Simulate OS timer jitter: wake up every 23ms (slower than 20ms) for 1500ms.
        while now_ms < 2_500 {
            t.store(now_ms, Ordering::SeqCst);
            let wait = pacer.step(&mut w, now_ms);
            // Simulate actual sleep overshooting by 3ms on every wake-up.
            now_ms += wait + 3;
        }
        let blocks = rec.0.lock().unwrap().len();
        let written_ms = blocks as u64 * BLOCK_MS;
        let elapsed_ms = now_ms - 1_000;
        assert!(
            written_ms >= elapsed_ms,
            "idle floor fell behind real-time under 3ms sleep jitter: written={written_ms}ms elapsed={elapsed_ms}ms"
        );
    }

    #[test]
    fn pacer_never_writes_more_than_the_catchup_budget_in_one_step() {
        let (mut w, _ctrl, _meter, rec, t, _running) = rig();
        let mut pacer = FloorPacer::new();
        t.store(1_000, Ordering::SeqCst);
        let _ = pacer.step(&mut w, 1_000);
        let before = rec.0.lock().unwrap().len();
        // 59ms behind stays inside the catch-up window (no reset).
        t.store(1_079, Ordering::SeqCst);
        let _ = pacer.step(&mut w, 1_079);
        let after = rec.0.lock().unwrap().len();
        assert!(
            after - before <= CATCHUP_MAX_BLOCKS,
            "one burst wrote {} blocks",
            after - before
        );
        // A full OS-sleep stall (>= one catch-up window) restarts and re-primes a cushion.
        t.store(1_500, Ordering::SeqCst);
        let _ = pacer.step(&mut w, 1_500);
        let stalled = rec.0.lock().unwrap().len();
        assert_eq!(
            stalled - after,
            2,
            "stall should restart and re-prime one block"
        );
    }

    #[test]
    fn pacer_resets_schedule_after_busy_and_reprimes_on_resume() {
        let (mut w, _ctrl, meter, rec, t, _running) = rig();
        let mut pacer = FloorPacer::new();
        t.store(1_000, Ordering::SeqCst);
        let _ = pacer.step(&mut w, 1_000);
        // Entering active idle primes 1 extra cushion block (2 blocks total).
        assert_eq!(rec.0.lock().unwrap().len(), 2);

        // Real speech arrives at t=1_020 -> pacer yields without accumulating debt.
        t.store(1_020, Ordering::SeqCst);
        meter.feed_out(&[0.1; 8]);
        let wait = pacer.step(&mut w, 1_020);
        assert_eq!(wait, TICK_MS);
        assert_eq!(rec.0.lock().unwrap().len(), 2);

        // Still within GAP_MS at 1_040 -> Busy.
        t.store(1_040, Ordering::SeqCst);
        let wait = pacer.step(&mut w, 1_040);
        assert_eq!(wait, TICK_MS);
        assert_eq!(rec.0.lock().unwrap().len(), 2);

        // After GAP_MS elapses, resuming idle at due=1_060 re-primes 2 blocks.
        t.store(1_060, Ordering::SeqCst);
        let _ = pacer.step(&mut w, 1_060);
        assert_eq!(rec.0.lock().unwrap().len(), 4);
    }
}
