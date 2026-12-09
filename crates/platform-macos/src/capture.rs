//! SystemAudioCapture 的监督逻辑：与具体 OS 后端（`TapBackend`）解耦，可用假后端单测。
//!
//! 线程模型：`start` 起一个 worker 线程，负责 open → 排空环形缓冲 → 20ms 切帧 → 广播，
//! 并监控设备切换与 5s 无数据，按 `Recovery` 退避重建。实时回调线程（后端内部）只写环的生产端（`RingProducer`）。

use crate::logic::*;
use crate::ring::RingConsumer;
use ptt_platform::{
    AudioFrame, CaptureCaps, CaptureEvent, CaptureHandle, CaptureOpts, FrameSource, PResult,
    PlatformError, SystemAudioCapture, TapCaps, EVENT_CHANNEL_CAP, FRAME_CHANNEL_CAP,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// 一次成功 open 的产物。
pub struct OpenedTap<S> {
    pub session: S,
    pub sample_rate: u32,
    pub channels: u16,
    /// tap 自报的 `mChannelsPerFrame`（C，AC-01 声道探测）。
    pub tap_channels: u16,
    /// 默认输出设备输入域的声道数（N）；读不到 = 0 且 `probe_ok=false`。
    pub mic_channels: u16,
    /// C/N 两项都已读到。
    pub probe_ok: bool,
    /// 环的消费端（生产端由后端的实时回调独占）。
    pub ring: RingConsumer,
    /// 实时回调每次触发 +1；worker 据此判断“有无数据”
    pub callbacks: Arc<AtomicU64>,
}

pub trait TapBackend: Send + 'static {
    type Session: Send + 'static;
    /// 创建 tap+聚合设备并启动 IO。失败须自行回滚已创建的对象，不得 panic。
    fn open(&mut self, opts: &CaptureOpts) -> PResult<OpenedTap<Self::Session>>;
    /// 按逆序销毁（Stop → DestroyIOProc → 销毁聚合设备 → 销毁 tap）。
    fn close(&mut self, session: Self::Session);
    /// 取走“默认输出设备变化”标志。
    fn take_device_changed(&mut self) -> bool;
    /// 取走“时钟设备采样率与本次 open 时不一致”标志（同一设备在 A2DP 44.1k ↔ HFP 16k 间来回切、
    /// 或用户改了设备采样率）。与 `take_device_changed` 的区别：设备没换，只需静默重建（不发 `DeviceChanged`、不弹横幅）。
    /// 默认永不变化（麦克风等固定格式后端）。
    fn take_format_changed(&mut self) -> bool {
        false
    }
    /// 取走“按应用过滤的进程对象集合变了”标志（票 A6）：所选应用开始/停止出声、helper 重启等。
    /// 为真时只需静默重建 tap；默认永不变化（全局 tap / 麦克风后端）。
    fn take_targets_changed(&mut self) -> bool {
        false
    }
    /// 轻量探测 tap 声道事实（AC-01）：不建聚合设备、不起 IOProc，只读 C/N 后销毁临时 tap。
    /// `None` = 本后端不支持轻量探测（调用方保持现状）。
    fn probe_caps(&mut self, _opts: &CaptureOpts) -> Option<TapCaps> {
        None
    }
}

#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    pub poll: Duration,
    pub data_timeout: Duration,
    pub backoff: Vec<Duration>,
    pub perm_zero_window: Duration,
    pub silence_window: Duration,
    /// start() 等待首次建立的上限（含权限弹窗，实测约 4.4s）
    pub start_timeout: Duration,
    /// 退避用尽后的慢轮询间隔（T-04；默认 [`SLOW_RETRY`]，测试可缩短）
    pub slow_retry: Duration,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            poll: Duration::from_millis(5),
            data_timeout: DATA_TIMEOUT,
            backoff: BACKOFF_STEPS.to_vec(),
            perm_zero_window: PERMISSION_ZERO_WINDOW,
            silence_window: SILENCE_WINDOW,
            start_timeout: Duration::from_secs(20),
            slow_retry: SLOW_RETRY,
        }
    }
}

/// 本进程的系统声音采集是否收到过非零样本（真实数据 = 已授权的铁证，优先于私有预检）。
/// 采集停止/退出时清零；只在 `SystemMix` 来源上置位。
static SYSTEM_SIGNAL_SEEN: AtomicBool = AtomicBool::new(false);

/// 真实系统声音数据已在来（权限状态判定的正面证据，见 `MacPermissionManager`）。
pub fn system_signal_seen() -> bool {
    SYSTEM_SIGNAL_SEEN.load(Ordering::Relaxed)
}

struct Running {
    id: u64,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub struct Capture<B: TapBackend> {
    backend: Arc<Mutex<Option<B>>>,
    cfg: SupervisorConfig,
    frames: broadcast::Sender<AudioFrame>,
    events: broadcast::Sender<CaptureEvent>,
    running: Mutex<Option<Running>>,
    /// 串行化 `start`（T-05/A-03）：有界等待孤儿归还 backend 期间**不持有** `running`，
    /// 否则 `stop()` 会被最长 `start_timeout` 的等待拖住。
    starting: Mutex<()>,
    /// `start` 超时后仍未返回的 worker（T-05）：它见过 stop 标志，`open()` 一返回就会退出并把 backend 放回槽位。
    /// 下一次 `start` 先收尸/等它归还，避免“capture backend busy”永远卡死。
    orphan: Mutex<Option<JoinHandle<()>>>,
    next_id: AtomicU64,
    /// 退避用尽后的最后错误（供上层读取；见 `last_error`）
    last_error: Arc<Mutex<Option<PlatformError>>>,
    /// 环形缓冲满而丢弃的样本累计（整帧丢弃；只计数，不含音频内容）
    dropped: Arc<AtomicU64>,
    caps: CaptureCaps,
    /// 最近一次成功 open 的声道探测结果（AC-01）：`get_tap_caps` 读取。
    tap_caps: Arc<Mutex<TapCaps>>,
    /// 发布帧的来源标记（系统声音为 `SystemMix`；麦克风复用同一监督逻辑时为 `Mic`）。
    source: FrameSource,
}

impl<B: TapBackend> Capture<B> {
    pub fn new(backend: B, cfg: SupervisorConfig) -> Self {
        Self {
            backend: Arc::new(Mutex::new(Some(backend))),
            cfg,
            frames: broadcast::channel(FRAME_CHANNEL_CAP).0,
            events: broadcast::channel(EVENT_CHANNEL_CAP).0,
            running: Mutex::new(None),
            starting: Mutex::new(()),
            orphan: Mutex::new(None),
            next_id: AtomicU64::new(1),
            last_error: Arc::new(Mutex::new(None)),
            dropped: Arc::new(AtomicU64::new(0)),
            caps: CaptureCaps {
                exclude_self: true,
                per_app: false,
                sample_rates: Vec::new(),
            },
            tap_caps: Arc::new(Mutex::new(TapCaps::default())),
            source: FrameSource::SystemMix,
        }
    }

    /// 改发布帧的来源标记（麦克风采集复用本监督逻辑：退避重建、5s 无数据、全零检测）。
    #[must_use]
    pub fn with_source(mut self, source: FrameSource) -> Self {
        self.source = source;
        self
    }

    /// 声明后端支持按应用采集（`CaptureCaps.per_app`，票 A6）。
    #[must_use]
    pub fn with_per_app(mut self, per_app: bool) -> Self {
        self.caps.per_app = per_app;
        self
    }

    /// 因环形缓冲满而丢弃的样本总数（累计）。
    pub fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// 由包装层（如麦克风的权限预检）直接发一条事件。
    pub(crate) fn emit_event(&self, e: CaptureEvent) {
        let _ = self.events.send(e);
    }

    pub fn last_error(&self) -> Option<PlatformError> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    /// 取 backend；若上一次 start 超时的孤儿 worker 仍卡在 `open()`，有界等待它归还（T-05）。
    fn take_backend(&self) -> PResult<B> {
        self.reap_orphan();
        if let Some(b) = self.backend.lock().map_err(lock_err)?.take() {
            return Ok(b);
        }
        // 孤儿还卡在 OS 调用里：等它返回（最多 start_timeout），不让上层“永远 busy”。
        let deadline = Instant::now() + self.cfg.start_timeout;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            self.reap_orphan();
            if let Some(b) = self.backend.lock().map_err(lock_err)?.take() {
                return Ok(b);
            }
        }
        Err(PlatformError::Os(
            "capture backend busy (previous start still shutting down)".into(),
        ))
    }

    /// 收尸：孤儿 worker 已结束时 join 并清掉句柄（线程本身在见 stop 后自行退出）。
    fn reap_orphan(&self) {
        let Ok(mut g) = self.orphan.lock() else {
            return;
        };
        let finished = g.as_ref().is_some_and(std::thread::JoinHandle::is_finished);
        if finished {
            if let Some(h) = g.take() {
                let _ = h.join();
            }
        }
    }
}

fn lock_err<T>(_: T) -> PlatformError {
    PlatformError::Os("internal lock poisoned".into())
}

impl<B: TapBackend> SystemAudioCapture for Capture<B> {
    fn capabilities(&self) -> CaptureCaps {
        self.caps.clone()
    }

    fn tap_caps(&self) -> TapCaps {
        self.tap_caps.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn probe_tap_caps(&self) -> TapCaps {
        // 采集在跑时 open()/worker 自己会消费设备变更并重探：不抢 backend，界面等 `tap_caps` 事件。
        let Ok(_start) = self.starting.try_lock() else {
            return self.tap_caps();
        };
        if self.running.lock().map(|r| r.is_some()).unwrap_or(true) {
            return self.tap_caps();
        }
        let Ok(mut slot) = self.backend.lock() else {
            return TapCaps::ProbeFailed;
        };
        let Some(mut backend) = slot.take() else {
            return self.tap_caps();
        };
        // 采集未运行时设备变更标志没有 worker 消费（spec 1f）：先取走，旧结论作废后重探。
        let device_changed = backend.take_device_changed();
        if device_changed {
            if let Ok(mut g) = self.tap_caps.lock() {
                *g = TapCaps::Unprobed;
            }
        }
        let current = self.tap_caps();
        // 有三态结论（成功或失败）且设备没变就不再重探：探测失败也是结论，界面显示失败文案。
        if !device_changed && !matches!(current, TapCaps::Unprobed) {
            *slot = Some(backend);
            return current;
        }
        let probed = backend.probe_caps(&CaptureOpts::default());
        *slot = Some(backend);
        drop(slot);
        match probed {
            Some(caps) => {
                if let Ok(mut g) = self.tap_caps.lock() {
                    *g = caps.clone();
                }
                caps
            }
            None => current,
        }
    }

    fn start(&self, opts: CaptureOpts) -> PResult<CaptureHandle> {
        // A-03：有界等待孤儿归还 backend 期间不能占着 `running` 锁，否则 `stop()` 最长被拖 `start_timeout`。
        // 用 `starting` 串行化 start，`running` 只在“检查是否已在跑”和“登记成功句柄”时短暂持有。
        let _start = self.starting.lock().map_err(lock_err)?;
        if self.running.lock().map_err(lock_err)?.is_some() {
            return Err(PlatformError::Os("capture already started".into()));
        }
        let backend = self.take_backend()?;
        if let Ok(mut e) = self.last_error.lock() {
            *e = None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (first_tx, first_rx) = mpsc::channel::<PResult<()>>();
        let mut w = Worker {
            backend,
            cfg: self.cfg.clone(),
            opts: opts.clone(),
            frames: self.frames.clone(),
            events: self.events.clone(),
            stop: stop.clone(),
            last_error: self.last_error.clone(),
            dropped: self.dropped.clone(),
            tap_caps: self.tap_caps.clone(),
            source: self.source,
        };
        let slot = self.backend.clone();
        let thread = std::thread::Builder::new()
            .name("ptt-system-capture".into())
            .spawn(move || {
                // worker panic 也要归还 backend（first_tx 随 panic 被丢弃，start 侧据此返回错误）
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.run(first_tx)));
                if let Ok(mut s) = slot.lock() {
                    *s = Some(w.backend);
                }
            })
            .map_err(|e| PlatformError::Os(format!("spawn capture thread: {e}")))?;
        match first_rx.recv_timeout(self.cfg.start_timeout) {
            Ok(Ok(())) => {
                let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let mut running = self.running.lock().map_err(lock_err)?;
                *running = Some(Running { id, stop, thread });
                Ok(CaptureHandle {
                    id,
                    effective_exclude_self: opts.exclude_self,
                })
            }
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
                Err(PlatformError::Os(
                    "capture worker exited unexpectedly".into(),
                ))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // 不 join：open 可能仍卡在 OS 调用里。线程见 stop 后自行结束并归还 backend；
                // 句柄留作孤儿，下次 start 先收尸（T-05），线程本身不会泄漏。
                stop.store(true, Ordering::Release);
                if let Ok(mut g) = self.orphan.lock() {
                    *g = Some(thread);
                }
                // 锁中毒时只能丢弃句柄（线程仍会自行退出并归还 backend，只是无法 join）。
                Err(PlatformError::Os(
                    "system audio capture start timed out".into(),
                ))
            }
        }
    }

    fn stop(&self, h: CaptureHandle) -> PResult<()> {
        let mut running = self.running.lock().map_err(lock_err)?;
        match running.take() {
            Some(r) if r.id == h.id => {
                r.stop.store(true, Ordering::Release);
                let _ = r.thread.join();
                if self.source == FrameSource::SystemMix {
                    SYSTEM_SIGNAL_SEEN.store(false, Ordering::Relaxed);
                }
                Ok(())
            }
            other => {
                *running = other;
                Err(PlatformError::Os("unknown capture handle".into()))
            }
        }
    }

    fn frames(&self) -> broadcast::Receiver<AudioFrame> {
        self.frames.subscribe()
    }

    fn events(&self) -> broadcast::Receiver<CaptureEvent> {
        self.events.subscribe()
    }
}

struct Worker<B: TapBackend> {
    backend: B,
    cfg: SupervisorConfig,
    /// 本次采集的完整参数（排除自身 + 按应用过滤）；重建时原样沿用。
    opts: CaptureOpts,
    frames: broadcast::Sender<AudioFrame>,
    events: broadcast::Sender<CaptureEvent>,
    stop: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<PlatformError>>>,
    dropped: Arc<AtomicU64>,
    /// 最近一次成功 open 的 C/N 探测结果（AC-01）。
    tap_caps: Arc<Mutex<TapCaps>>,
    source: FrameSource,
}

struct Live<S> {
    tap: OpenedTap<S>,
    chunker: Chunker,
    last_cb: u64,
    last_progress: Instant,
    healthy: bool,
    /// 系统声音来源已进入“无输出流空闲”（已发过一次 `CaptureEvent::Idle`）。
    idle: bool,
    scratch: Vec<f32>,
    last_dropped: u64,
}

impl<B: TapBackend> Worker<B> {
    fn run(&mut self, first_tx: mpsc::Sender<PResult<()>>) {
        let mut recovery =
            Recovery::new(self.cfg.backoff.clone()).with_slow_retry(self.cfg.slow_retry);
        let mut degraded = false;
        let mut zero = ZeroDetector::new(self.cfg.perm_zero_window, self.cfg.silence_window);
        let epoch = Instant::now();
        let mut live: Option<Live<B::Session>> = match self.open() {
            Ok(l) => {
                let _ = first_tx.send(Ok(()));
                Some(l)
            }
            Err(e) => {
                let _ = first_tx.send(Err(e));
                return;
            }
        };
        let mut retry_at: Option<Instant> = None;

        while !self.stop.load(Ordering::Acquire) {
            if let Some(l) = live.as_mut() {
                // 1. 设备切换：立即重建
                if self.backend.take_device_changed() {
                    self.teardown(&mut live);
                    // 旧设备的 C/N 已失效：重建成功前 `get_tap_caps` 报未探测（AC-01）。
                    if let Ok(mut g) = self.tap_caps.lock() {
                        *g = TapCaps::Unprobed;
                    }
                    let _ = self.events.send(CaptureEvent::DeviceChanged);
                    let d = recovery.on_trigger(Trigger::DeviceChanged);
                    retry_at = self.schedule(d);
                    continue;
                }
                // 1b. 采样率变了（同一设备 A2DP↔HFP 等）：旧 tap 的采样率标注已不对，静默重建，不当作设备丢失。
                if self.backend.take_format_changed() {
                    self.teardown(&mut live);
                    retry_at = Some(Instant::now());
                    continue;
                }
                // 1c. 按应用过滤的进程对象集合变了（应用开始/停止出声、helper 重启）：静默重建。
                if self.backend.take_targets_changed() {
                    self.teardown(&mut live);
                    retry_at = Some(Instant::now());
                    continue;
                }
                // 2. 排空并发布
                let progressed = self.pump(l, &mut zero, epoch);
                let cb = l.tap.callbacks.load(Ordering::Relaxed);
                if cb != l.last_cb || progressed {
                    l.last_cb = cb;
                    l.last_progress = Instant::now();
                    l.idle = false;
                    if !l.healthy {
                        l.healthy = true;
                        recovery.on_healthy();
                    }
                } else if l.last_progress.elapsed() >= self.cfg.data_timeout {
                    // 系统声音：没有输出流时 tap 本来就不来帧（真机探针实测），这是正常空闲，
                    // 保持 tap、不重建、不退避、不放弃；再次来帧即自动退出空闲。
                    if self.source == FrameSource::SystemMix {
                        if !l.idle {
                            l.idle = true;
                            let _ = self.events.send(CaptureEvent::Idle);
                        }
                    } else {
                        self.teardown(&mut live);
                        let d = recovery.on_trigger(Trigger::DataTimeout);
                        if matches!(d, Decision::Degraded) {
                            self.mark_degraded(PlatformError::DeviceLost, &mut degraded);
                        }
                        retry_at = self.schedule(d);
                        continue;
                    }
                }
            } else if self.backend.take_device_changed() {
                // 退避/慢轮询期间设备变化：立即重试并重置退避（拔插耳机、切输出设备是用户主动操作）。
                recovery.on_healthy();
                retry_at = Some(Instant::now());
            } else if retry_at.is_some_and(|t| Instant::now() >= t) {
                match self.open() {
                    Ok(l) => {
                        zero.reset_run();
                        live = Some(l);
                        retry_at = None;
                        // 重新打开成功即算恢复：退避回到 1s 起步；从降级态回来时发一次 Recovered。
                        recovery.on_healthy();
                        if std::mem::replace(&mut degraded, false) {
                            let _ = self.events.send(CaptureEvent::Recovered);
                        }
                        // 恢复了的旧错误不再上报（上层读 `last_error` 判断当前故障）。
                        if let Ok(mut e) = self.last_error.lock() {
                            *e = None;
                        }
                    }
                    Err(e) => {
                        let d = recovery.on_trigger(Trigger::OpenFailed);
                        if matches!(d, Decision::Degraded) {
                            self.mark_degraded(e, &mut degraded);
                        }
                        retry_at = self.schedule(d);
                    }
                }
            }
            std::thread::sleep(self.cfg.poll);
        }
        self.teardown(&mut live);
    }

    fn schedule(&self, d: Decision) -> Option<Instant> {
        match d {
            Decision::RebuildNow => Some(Instant::now()),
            Decision::RebuildAfter(w) => Some(Instant::now() + w),
            // T-04：退避用尽转慢轮询，不再永久放弃；上报只在进入降级时做一次（防日志/事件刷屏）。
            Decision::Degraded => Some(Instant::now() + self.cfg.slow_retry),
        }
    }

    /// 进入降级态：记下最后错误并发一次 Snapshot（订阅者据此读 `last_error`）。
    fn mark_degraded(&mut self, e: PlatformError, degraded: &mut bool) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = Some(e);
        }
        if !*degraded {
            *degraded = true;
            // 事件不可丢语义：订阅者收到 Snapshot 后应读取最新状态（last_error）
            let _ = self.events.send(CaptureEvent::Snapshot);
        }
    }

    fn open(&mut self) -> PResult<Live<B::Session>> {
        // 清掉 start 前/退避期间累积的设备变化标志，避免拆掉刚建好的 tap
        let _ = self.backend.take_device_changed();
        let tap = self.backend.open(&self.opts)?;
        // 探测结果如实落盘：`probe_ok=false`（读不到 N）时设置页隐藏裁剪开关。
        let caps = if tap.probe_ok {
            TapCaps::Probed {
                tap_channels: tap.tap_channels,
                mic_channels: tap.mic_channels,
            }
        } else {
            TapCaps::ProbeFailed
        };
        if let Ok(mut g) = self.tap_caps.lock() {
            *g = caps.clone();
        }
        // 探测完成即公布（成功与失败都发）：设备变更后在设置页发起的那次 `get_tap_caps` 可能落在
        // 重建中途读到 `probe_ok=false`，没有这条事件，成功的探测结果要等重挂页面才看得到（AC-01）。
        let _ = self.events.send(CaptureEvent::TapCaps(caps));
        let keep = if self.opts.trim_output_mic_channels
            && tap.probe_ok
            && tap.tap_channels > tap.mic_channels
        {
            crate::logic::select_output_channels(tap.tap_channels, tap.mic_channels)
        } else {
            0..usize::from(tap.channels)
        };
        let chunker = Chunker::with_keep(tap.sample_rate, tap.channels, keep);
        Ok(Live {
            last_cb: tap.callbacks.load(Ordering::Relaxed),
            tap,
            chunker,
            last_progress: Instant::now(),
            healthy: false,
            idle: false,
            scratch: vec![0.0; 4096],
            last_dropped: 0,
        })
    }

    fn teardown(&mut self, live: &mut Option<Live<B::Session>>) {
        if let Some(l) = live.take() {
            self.backend.close(l.tap.session);
        }
    }

    /// 排空环形缓冲并广播帧；返回是否读到数据。
    fn pump(&self, l: &mut Live<B::Session>, zero: &mut ZeroDetector, epoch: Instant) -> bool {
        let mut any = false;
        let d = l.tap.ring.dropped_samples();
        if d > l.last_dropped {
            self.dropped
                .fetch_add(d - l.last_dropped, Ordering::Relaxed);
            // 丢样总数经 `self.dropped` 累计，由上层读取并经 tracing 上报；这里不直接输出。
            l.last_dropped = d;
        }
        loop {
            let n = l.tap.ring.pop_slice(&mut l.scratch);
            if n == 0 {
                break;
            }
            any = true;
            let (rate, ch) = (l.chunker.sample_rate(), l.chunker.channels());
            let (frames, events) = (&self.frames, &self.events);
            let source = self.source;
            l.chunker.push(&l.scratch[..n], |chunk| {
                if source == FrameSource::SystemMix && !is_all_zero(chunk) {
                    SYSTEM_SIGNAL_SEEN.store(true, Ordering::Relaxed);
                }
                match zero.feed(chunk, FRAME_MS as u64) {
                    // 语义为“疑似无权限”（空闲全零不可区分），由 UI 二次确认
                    ZeroVerdict::PermissionSuspected => {
                        let _ = events.send(CaptureEvent::PermissionLost);
                    }
                    ZeroVerdict::Silence => {
                        let _ = events.send(CaptureEvent::Silence);
                    }
                    ZeroVerdict::None => {}
                }
                // 无订阅者时 send 返回 Err，属正常
                let _ = frames.send(AudioFrame {
                    samples: Arc::from(chunk),
                    sample_rate: rate,
                    channels: ch,
                    ts_mono_ns: epoch.elapsed().as_nanos() as u64,
                    source: self.source,
                });
            });
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::{ring, RingProducer};
    use std::collections::VecDeque;

    /// 测试喂数据用的（环生产端, 回调计数）。
    type Fed = (Arc<Mutex<RingProducer>>, Arc<AtomicU64>);

    struct Shared {
        opens: AtomicU64,
        closes: AtomicU64,
        device_changed: AtomicBool,
        /// 预置的 open 结果：false=失败
        plan: Mutex<VecDeque<bool>>,
        /// 最近一次 open 的 ring/callbacks，供测试喂数据
        last: Mutex<Option<Fed>>,
        open_times: Mutex<Vec<Instant>>,
        /// 每次 open 的 exclude_self 入参
        excludes: Mutex<Vec<bool>>,
        /// open 时是否已见到未消费的 device_changed（应恒为 false）
        stale_flag_seen: AtomicBool,
        /// 采样率变化标志（`take_format_changed` 取走）。
        format_changed: AtomicBool,
        /// 下一次 open 阻塞到 `release_open` 收到消息（T-05：模拟 open 卡在 OS 调用里）。
        block_open: AtomicBool,
        release_open: Mutex<Option<mpsc::Receiver<()>>>,
        /// 预置的声道探测（AC-01）：tap 声道 / 设备输入声道 / 是否探测成功。
        probe: Mutex<(u16, u16, bool)>,
        /// 轻量探测（AC-01）：每次 `probe_caps` 调用计数。
        probes: AtomicU64,
        /// 预置的轻量探测结果；队列空 = 后端不支持（返回 `None`）。
        probe_plan: Mutex<VecDeque<Option<TapCaps>>>,
    }

    impl Default for Shared {
        fn default() -> Self {
            Self {
                opens: AtomicU64::new(0),
                closes: AtomicU64::new(0),
                device_changed: AtomicBool::new(false),
                plan: Mutex::new(VecDeque::new()),
                last: Mutex::new(None),
                open_times: Mutex::new(Vec::new()),
                excludes: Mutex::new(Vec::new()),
                stale_flag_seen: AtomicBool::new(false),
                format_changed: AtomicBool::new(false),
                block_open: AtomicBool::new(false),
                release_open: Mutex::new(None),
                // 既有用例默认立体声、C==N（不裁剪）；AC-01 用例自行改写。
                probe: Mutex::new((2, 2, true)),
                probes: AtomicU64::new(0),
                probe_plan: Mutex::new(VecDeque::new()),
            }
        }
    }

    struct Fake(Arc<Shared>);

    impl TapBackend for Fake {
        type Session = ();
        fn open(&mut self, opts: &CaptureOpts) -> PResult<OpenedTap<()>> {
            self.0.opens.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut e) = self.0.excludes.lock() {
                e.push(opts.exclude_self);
            }
            if self.0.device_changed.load(Ordering::SeqCst) {
                self.0.stale_flag_seen.store(true, Ordering::SeqCst);
            }
            if let Ok(mut t) = self.0.open_times.lock() {
                t.push(Instant::now());
            }
            if self.0.block_open.swap(false, Ordering::SeqCst) {
                let rx = self.0.release_open.lock().ok().and_then(|mut g| g.take());
                if let Some(rx) = rx {
                    // 允许丢弃：测试内假 socket 读写，连接状态由后续断言检查
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
            }
            let ok = self
                .0
                .plan
                .lock()
                .map(|mut p| p.pop_front().unwrap_or(true))
                .unwrap_or(false);
            if !ok {
                return Err(PlatformError::Os("fake open failed".into()));
            }
            let (producer, consumer) = ring(48_000 * 2);
            let producer = Arc::new(Mutex::new(producer));
            let cbs = Arc::new(AtomicU64::new(0));
            if let Ok(mut l) = self.0.last.lock() {
                *l = Some((producer, cbs.clone()));
            }
            let (tap_channels, mic_channels, probe_ok) = *self
                .0
                .probe
                .lock()
                .map_err(|_| PlatformError::Os("probe lock".into()))?;
            Ok(OpenedTap {
                session: (),
                sample_rate: 48_000,
                channels: tap_channels,
                tap_channels,
                mic_channels,
                probe_ok,
                ring: consumer,
                callbacks: cbs,
            })
        }
        fn close(&mut self, _s: ()) {
            self.0.closes.fetch_add(1, Ordering::SeqCst);
        }
        fn take_device_changed(&mut self) -> bool {
            self.0.device_changed.swap(false, Ordering::SeqCst)
        }
        fn take_format_changed(&mut self) -> bool {
            self.0.format_changed.swap(false, Ordering::SeqCst)
        }
        fn probe_caps(&mut self, _opts: &CaptureOpts) -> Option<TapCaps> {
            self.0.probes.fetch_add(1, Ordering::SeqCst);
            self.0
                .probe_plan
                .lock()
                .ok()
                .and_then(|mut p| p.pop_front())
                .flatten()
        }
    }

    fn fast_cfg() -> SupervisorConfig {
        SupervisorConfig {
            poll: Duration::from_millis(2),
            data_timeout: Duration::from_millis(150),
            backoff: vec![
                Duration::from_millis(20),
                Duration::from_millis(40),
                Duration::from_millis(80),
            ],
            perm_zero_window: Duration::from_millis(100),
            silence_window: Duration::from_millis(60),
            start_timeout: Duration::from_secs(5),
            slow_retry: Duration::from_millis(60),
        }
    }

    fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < deadline, "timeout waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn feed(sh: &Shared, v: f32, samples: usize) {
        let g = sh.last.lock().ok().and_then(|g| g.clone());
        let (ring, cbs) = g.expect("opened");
        if let Ok(mut r) = ring.lock() {
            r.push_slice(&vec![v; samples]);
        }
        cbs.fetch_add(1, Ordering::Relaxed);
    }

    fn make(sh: &Arc<Shared>) -> Capture<Fake> {
        Capture::new(Fake(sh.clone()), fast_cfg())
    }

    /// 麦克风来源（沿用“超时=故障，重建/退避”的语义）。
    fn make_mic(sh: &Arc<Shared>) -> Capture<Fake> {
        Capture::new(Fake(sh.clone()), fast_cfg()).with_source(FrameSource::Mic)
    }

    #[test]
    fn start_failure_returns_error_not_panic_and_allows_retry() {
        let sh = Arc::new(Shared::default());
        sh.plan.lock().unwrap().push_back(false);
        let cap = make(&sh);
        assert!(cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .is_err());
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        assert!(h.effective_exclude_self);
        cap.stop(h).unwrap();
        assert_eq!(sh.opens.load(Ordering::SeqCst), 2);
        assert_eq!(sh.closes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn double_start_rejected_and_stop_unknown_handle_rejected() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        assert!(cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .is_err());
        let bogus = CaptureHandle {
            id: h.id + 99,
            effective_exclude_self: true,
        };
        assert!(cap.stop(bogus).is_err());
        cap.stop(h).unwrap();
    }

    #[test]
    fn publishes_20ms_native_frames() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let mut rx = cap.frames();
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        feed(&sh, 0.25, 1920 * 2 + 100);
        wait_until("2 frames", || rx.len() >= 2);
        let f = rx.try_recv().unwrap();
        assert_eq!(
            (f.sample_rate, f.channels, f.samples.len()),
            (48_000, 2, 1920)
        );
        assert_eq!(f.source, FrameSource::SystemMix);
        cap.stop(h).unwrap();
    }

    /// 回归（用户真机：蓝牙耳机 A2DP↔HFP 切换，聚合设备采样率 44.1k→16k，tap 仍按旧采样率标注，数据被当成 3 倍速，永远出不了字幕）：
    /// 采样率变化必须静默重建采集（重新读采样率），且不是“设备丢失”（不发 DeviceChanged 事件，免得弹横幅）。
    #[test]
    fn format_change_rebuilds_silently_without_device_changed_event() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let mut ev = cap.events();
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        // 数据一直在来（排除“5s 无数据”类触发），只有采样率标志能引起重建。
        feed(&sh, 0.25, 1920);
        std::thread::sleep(Duration::from_millis(30));
        sh.format_changed.store(true, Ordering::SeqCst);
        wait_until("rebuild", || {
            if sh.opens.load(Ordering::SeqCst) < 2 {
                feed(&sh, 0.25, 1920);
            }
            sh.opens.load(Ordering::SeqCst) == 2
        });
        assert_eq!(sh.closes.load(Ordering::SeqCst), 1);
        assert!(
            !matches!(ev.try_recv(), Ok(CaptureEvent::DeviceChanged)),
            "采样率变化不是设备丢失，不得发 DeviceChanged"
        );
        cap.stop(h).unwrap();
    }

    #[test]
    fn device_change_rebuilds_immediately_and_emits_event() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let mut ev = cap.events();
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        sh.device_changed.store(true, Ordering::SeqCst);
        wait_until("rebuild", || sh.opens.load(Ordering::SeqCst) == 2);
        assert_eq!(sh.closes.load(Ordering::SeqCst), 1);
        wait_until("DeviceChanged event", || {
            matches!(ev.try_recv(), Ok(CaptureEvent::DeviceChanged))
        });
        cap.stop(h).unwrap();
    }

    #[test]
    fn stale_device_changed_flag_before_open_is_cleared() {
        let sh = Arc::new(Shared::default());
        sh.device_changed.store(true, Ordering::SeqCst); // start 前已置位
        let cap = make(&sh);
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        // 不应因旧标志而拆掉刚建好的 tap
        assert_eq!(sh.opens.load(Ordering::SeqCst), 1);
        assert_eq!(sh.closes.load(Ordering::SeqCst), 0);
        cap.stop(h).unwrap();
    }

    #[test]
    fn flag_set_during_backoff_is_cleared_before_reopen() {
        let sh = Arc::new(Shared::default());
        let cap = make_mic(&sh);
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        // 不喂数据 → 超时 → 退避期间置位设备变化标志
        wait_until("closed after timeout", || {
            sh.closes.load(Ordering::SeqCst) >= 1
        });
        sh.device_changed.store(true, Ordering::SeqCst);
        wait_until("reopen", || sh.opens.load(Ordering::SeqCst) >= 2);
        assert!(!sh.stale_flag_seen.load(Ordering::SeqCst));
        cap.stop(h).unwrap();
    }

    #[test]
    fn frames_have_monotonic_ts_and_intact_content_and_exclude_self_passthrough() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let mut rx = cap.frames();
        let h = cap
            .start(CaptureOpts {
                exclude_self: false,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        assert_eq!(sh.excludes.lock().unwrap().as_slice(), &[false]);
        // L=1.0 R=-1.0 交错，3 帧(20ms)
        let data: Vec<f32> = (0..1920 * 3)
            .map(|i| if i % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        let (ring, cbs) = sh.last.lock().unwrap().clone().unwrap();
        ring.lock().unwrap().push_frames(&data, 2);
        cbs.fetch_add(1, Ordering::Relaxed);
        wait_until("3 frames", || rx.len() >= 3);
        let mut last_ts = 0;
        for k in 0..3 {
            let f = rx.try_recv().unwrap();
            assert!(f.samples.chunks(2).all(|c| c == [1.0, -1.0]));
            if k > 0 {
                assert!(f.ts_mono_ns >= last_ts);
            }
            last_ts = f.ts_mono_ns;
        }
        cap.stop(h).unwrap();
    }

    #[test]
    fn noninterleaved_planes_path_yields_aligned_frames() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let mut rx = cap.frames();
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        let l = vec![0.5f32; 1920];
        let r = vec![-0.5f32; 1920];
        let (ring, cbs) = sh.last.lock().unwrap().clone().unwrap();
        assert_eq!(ring.lock().unwrap().push_planes(&[&l, &r]), 1920);
        cbs.fetch_add(1, Ordering::Relaxed);
        wait_until("frame", || !rx.is_empty());
        let f = rx.try_recv().unwrap();
        assert!(f.samples.chunks(2).all(|c| c == [0.5, -0.5]));
        cap.stop(h).unwrap();
    }

    #[test]
    fn silence_after_signal_emits_event_via_worker() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let mut ev = cap.events();
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        feed(&sh, 0.3, 1920 * 2); // 先有信号
        std::thread::sleep(Duration::from_millis(20));
        feed(&sh, 0.0, 1920 * 6); // 120ms 全零 > silence_window(60ms)
        wait_until("silence event", || {
            matches!(ev.try_recv(), Ok(CaptureEvent::Silence))
        });
        cap.stop(h).unwrap();
    }

    #[test]
    fn ring_overflow_is_accumulated_in_dropped_counter() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        let (ring, cbs) = sh.last.lock().unwrap().clone().unwrap();
        // 容量 96000：一次写 96001+ 个样本触发丢弃
        ring.lock().unwrap().push_frames(&vec![0.1; 96_000 + 10], 2);
        cbs.fetch_add(1, Ordering::Relaxed);
        wait_until("dropped counted", || cap.dropped_samples() == 10);
        cap.stop(h).unwrap();
    }

    /// 不喂数据 → 150ms 后超时，退避 20ms 后重建（麦克风：无数据=故障）。
    ///
    /// N-1061：必须等 `open_times` 落够 2 条，而不是等 `opens >= 2`。
    /// `Fake::open` 先自增 `opens`（见上）再 push `open_times`，并发负载下测试线程
    /// 可能在 push 之前就读到只含 1 条的快照 → "index out of bounds: the len is 1"。
    /// 等待的是“将要读取的那份数据”，而不是它的前置计数器。
    #[test]
    fn data_timeout_triggers_rebuild_with_backoff() {
        let sh = Arc::new(Shared::default());
        let cap = make_mic(&sh);
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        let waited = Instant::now();
        while sh.open_times.lock().map(|t| t.len()).unwrap_or(0) < 2 {
            // 诊断：超时发生在哪一步（而非只报 “timeout waiting for …”）。
            assert!(
                waited.elapsed() < Duration::from_secs(5),
                "timeout waiting for rebuild after data timeout: waited_ms={} opens={} closes={} \
                 open_times={:?} data_timeout_ms={} backoff={:?}",
                waited.elapsed().as_millis(),
                sh.opens.load(Ordering::SeqCst),
                sh.closes.load(Ordering::SeqCst),
                sh.open_times.lock().map(|t| t.clone()).unwrap_or_default(),
                fast_cfg().data_timeout.as_millis(),
                fast_cfg().backoff,
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let waited_ms = waited.elapsed().as_millis();
        let t = sh.open_times.lock().unwrap().clone();
        let gap = t[1].duration_since(t[0]);
        assert!(
            gap >= Duration::from_millis(150 + 20),
            "rebuild gap {}ms < 170ms: waited_ms={} opens={} closes={} open_times={:?} \
             data_timeout_ms={} backoff={:?}",
            gap.as_millis(),
            waited_ms,
            sh.opens.load(Ordering::SeqCst),
            sh.closes.load(Ordering::SeqCst),
            t,
            fast_cfg().data_timeout.as_millis(),
            fast_cfg().backoff,
        );
        cap.stop(h).unwrap();
    }

    #[test]
    fn system_mix_without_data_reports_idle_and_keeps_tap_open() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let mut ev = cap.events();
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        // 没有输出流时 tap 不出帧（真机探针 A3）：应报 idle，且不重建、不关闭、不放弃
        wait_until("idle event", || {
            matches!(ev.try_recv(), Ok(CaptureEvent::Idle))
        });
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(sh.opens.load(Ordering::SeqCst), 1, "idle 不得重建 tap");
        assert_eq!(sh.closes.load(Ordering::SeqCst), 0, "idle 不得拆掉 tap");
        assert!(cap.last_error().is_none(), "idle 不是故障");
        // 再次来帧即退出空闲；之后再次静默可再报一次 idle（每个空闲期一次）
        feed(&sh, 0.2, 1920 * 2);
        wait_until("idle again", || {
            matches!(ev.try_recv(), Ok(CaptureEvent::Idle))
        });
        assert_eq!(sh.opens.load(Ordering::SeqCst), 1);
        cap.stop(h).unwrap();
    }

    /// T-04：退避用尽不再永久放弃——只上报一次 Snapshot + `last_error`，之后转慢轮询；
    /// 设备恢复后自动重建并清掉错误。慢轮询不得退化成快速重试（耗电/刷日志）。
    #[test]
    fn repeated_open_failures_degrade_to_slow_retry_and_recover() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let mut ev = cap.events();
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        // 之后所有重建都失败（足够多，确保观察窗口内一直在慢轮询）
        sh.plan.lock().unwrap().extend([false; 200]);
        sh.device_changed.store(true, Ordering::SeqCst);
        wait_until("degraded", || cap.last_error().is_some());
        // 1 次首次 + 设备切换后 1 次立即 + 3 次退避重试 = 5 次后才进入降级
        let opens_at_degrade = sh.opens.load(Ordering::SeqCst);
        assert!(opens_at_degrade >= 5, "opens={opens_at_degrade}");
        let mut snapshots = 0;
        while let Ok(e) = ev.try_recv() {
            if e == CaptureEvent::Snapshot {
                snapshots += 1;
            }
        }
        assert_eq!(snapshots, 1, "进入降级只上报一次，不刷事件");
        // 观察 240ms（slow_retry=60ms）：应继续重试（约 4 次），但不是每 2ms 一次的快自旋。
        std::thread::sleep(Duration::from_millis(240));
        let retried = sh.opens.load(Ordering::SeqCst) - opens_at_degrade;
        assert!(retried >= 2, "慢轮询仍在重试（retried={retried}）");
        assert!(
            retried <= 20,
            "慢轮询不得退化成快速重试（retried={retried}）"
        );
        // 设备恢复：下一次慢轮询成功后清掉 last_error，并发一次 `Recovered`（A-01：上层据此自动清提示）。
        sh.plan.lock().unwrap().push_front(true);
        wait_until("recovered", || cap.last_error().is_none());
        let mut recovered = 0;
        while let Ok(e) = ev.try_recv() {
            if e == CaptureEvent::Recovered {
                recovered += 1;
            }
        }
        assert_eq!(recovered, 1, "降级恢复只上报一次 Recovered");
        cap.stop(h).unwrap();
    }

    /// T-05：start 超时后孤儿 worker 卡在 open()；它返回时必须归还 backend、线程结束（不泄漏），
    /// 后续 start 能重新建立而不是永远“capture backend busy”。
    #[test]
    fn start_timeout_orphan_returns_backend_and_allows_restart() {
        let sh = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        sh.block_open.store(true, Ordering::SeqCst);
        *sh.release_open.lock().unwrap() = Some(rx);
        let mut cfg = fast_cfg();
        cfg.start_timeout = Duration::from_millis(100);
        let cap = Capture::new(Fake(sh.clone()), cfg);
        let e = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap_err();
        assert!(format!("{e:?}").contains("timed out"), "{e:?}");
        // 孤儿仍卡着：第二次 start 有界等待后返回错误（不 panic，也不无限阻塞）。
        let t0 = Instant::now();
        let e2 = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap_err();
        assert!(format!("{e2:?}").contains("busy"), "{e2:?}");
        assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
        // 放行 open：孤儿见 stop 后退出并归还 backend。
        tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match cap.start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            }) {
                Ok(h) => {
                    cap.stop(h).unwrap();
                    break;
                }
                Err(e) => {
                    assert!(Instant::now() < deadline, "orphan never returned: {e:?}");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        assert_eq!(sh.opens.load(Ordering::SeqCst), 2, "首次(卡住)+重启");
    }

    /// T-05/A-03：孤儿 worker 在**第二次 start 的有界等待窗口内**归还 backend 时，这次 start 必须直接成功，
    /// 不得报 `capture backend busy`。旧实现（不等、立即 busy）在此必红——这是本条修复唯一能区分新旧的行为。
    #[test]
    fn start_waits_within_timeout_for_orphan_to_return_backend() {
        let sh = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        sh.block_open.store(true, Ordering::SeqCst);
        *sh.release_open.lock().unwrap() = Some(rx);
        let mut cfg = fast_cfg();
        cfg.start_timeout = Duration::from_millis(400);
        let cap = Capture::new(Fake(sh.clone()), cfg);
        let e = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap_err();
        assert!(format!("{e:?}").contains("timed out"), "{e:?}");
        // 第二次 start 进入有界等待后 100ms 放行 open：worker 见 stop 后退出并把 backend 放回槽位。
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            // 允许丢弃：事件/消息发送，接收端已退出时不视为失败
            let _ = tx.send(());
        });
        let t0 = Instant::now();
        let started = cap.start(CaptureOpts {
            exclude_self: true,
            apps: Vec::new(),
            trim_output_mic_channels: false,
        });
        assert!(
            started.is_ok(),
            "孤儿在 start_timeout 内归还 backend 时 start 必须成功，实际报错：{:?}",
            started.err()
        );
        let Ok(h) = started else {
            return;
        };
        assert!(
            t0.elapsed() < Duration::from_millis(400),
            "等待超出 start_timeout：{:?}",
            t0.elapsed()
        );
        cap.stop(h).unwrap();
        assert_eq!(sh.opens.load(Ordering::SeqCst), 2, "首次(卡住)+重启");
    }

    /// T-05/A-03：`start` 的有界等待不得占着 `running` 锁——否则同一进程里的 `stop()` 会被拖住。
    /// 构造：孤儿 worker 卡在 open()，`start` 进入等待；另一线程在此期间 `stop()` 一个旧句柄，
    /// 必须在远短于 `start_timeout` 的时间内返回（快速失败），而不是被等待窗口拖住。
    #[test]
    fn start_bounded_wait_does_not_block_stop() {
        let sh = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        sh.block_open.store(true, Ordering::SeqCst);
        *sh.release_open.lock().unwrap() = Some(rx);
        let mut cfg = fast_cfg();
        cfg.start_timeout = Duration::from_millis(800);
        let cap = Arc::new(Capture::new(Fake(sh.clone()), cfg));
        let e = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap_err();
        assert!(format!("{e:?}").contains("timed out"), "{e:?}");
        // 第二次 start 会等满 start_timeout（800ms）；等待期间 stop() 必须立即返回。
        let c2 = cap.clone();
        let starter = std::thread::spawn(move || {
            c2.start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
        });
        std::thread::sleep(Duration::from_millis(100));
        let t0 = Instant::now();
        let e = cap
            .stop(CaptureHandle {
                id: 999,
                effective_exclude_self: true,
            })
            .unwrap_err();
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "stop() 被 start() 的有界等待拖住：{:?}（{e:?}）",
            t0.elapsed()
        );
        // 放行后第二次 start 仍能成功（孤儿归还 backend）。
        tx.send(()).unwrap();
        let h = starter.join().unwrap().expect("孤儿归还后 start 应成功");
        cap.stop(h).unwrap();
    }

    #[test]
    fn all_zero_from_start_reports_permission_lost() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        let mut ev = cap.events();
        let h = cap
            .start(CaptureOpts {
                exclude_self: true,
                apps: Vec::new(),
                trim_output_mic_channels: false,
            })
            .unwrap();
        feed(&sh, 0.0, 1920 * 8); // 160ms 全零
        wait_until("permission event", || {
            matches!(ev.try_recv(), Ok(CaptureEvent::PermissionLost))
        });
        cap.stop(h).unwrap();
    }

    #[test]
    fn stop_joins_and_allows_restart() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);
        for _ in 0..2 {
            let h = cap
                .start(CaptureOpts {
                    exclude_self: true,
                    apps: Vec::new(),
                    trim_output_mic_channels: false,
                })
                .unwrap();
            cap.stop(h).unwrap();
        }
        assert_eq!(sh.closes.load(Ordering::SeqCst), 2);
    }

    fn feed_raw(sh: &Shared, data: &[f32]) {
        let g = sh.last.lock().ok().and_then(|g| g.clone());
        let (ring, cbs) = g.expect("opened");
        if let Ok(mut r) = ring.lock() {
            r.push_slice(data);
        }
        cbs.fetch_add(1, Ordering::Relaxed);
    }

    fn start_with_trim(cap: &Capture<Fake>, trim: bool) -> CaptureHandle {
        cap.start(CaptureOpts {
            exclude_self: true,
            apps: Vec::new(),
            trim_output_mic_channels: trim,
        })
        .expect("start")
    }

    /// AC1-a：C=4、N=1 时丢掉第 0 个麦克风声道，其余声道逐样本不变；探测结果经 `tap_caps` 可读。
    #[test]
    fn trims_leading_mic_channels_and_keeps_rest_sample_exact() {
        let sh = Arc::new(Shared::default());
        *sh.probe.lock().unwrap() = (4, 1, true);
        let cap = make(&sh);
        let mut rx = cap.frames();
        let h = start_with_trim(&cap, true);
        let mut data = Vec::new();
        for _ in 0..(1920 + 50) {
            data.extend([0.9_f32, 0.1, 0.2, 0.3]);
        }
        feed_raw(&sh, &data);
        wait_until("trimmed frame", || !rx.is_empty());
        let f = rx.try_recv().unwrap();
        assert_eq!(f.channels, 3, "裁掉 1 个麦克风声道后应为 3 声道");
        assert_eq!(f.samples.len() % 3, 0);
        assert!(
            f.samples
                .as_chunks::<3>()
                .0
                .iter()
                .all(|fr| *fr == [0.1, 0.2, 0.3]),
            "只丢第 0 声道，其余必须逐样本一致"
        );
        assert_eq!(
            cap.tap_caps(),
            TapCaps::Probed {
                tap_channels: 4,
                mic_channels: 1,
            }
        );
        cap.stop(h).unwrap();
    }

    /// AC-01：每次打开 tap 后都公布一次探测结果（成功与失败都发）；设置页靠这条事件刷新
    /// 裁剪开关，而不是只看 `device_changed` 时那次可能落在重建中途的读取。
    #[test]
    fn probe_completion_is_published_on_open() {
        for (probe, expected) in [
            (
                (4, 1, true),
                TapCaps::Probed {
                    tap_channels: 4,
                    mic_channels: 1,
                },
            ),
            ((2, 0, false), TapCaps::ProbeFailed),
        ] {
            let sh = Arc::new(Shared::default());
            *sh.probe.lock().unwrap() = probe;
            let cap = make(&sh);
            let mut ev = cap.events();
            let h = start_with_trim(&cap, true);
            // open 在 `start` 返回前完成，事件已进广播缓冲。
            let mut got = None;
            wait_until("tap_caps event", || {
                while let Ok(e) = ev.try_recv() {
                    if let CaptureEvent::TapCaps(c) = e {
                        got = Some(c);
                        return true;
                    }
                }
                false
            });
            let c = got.expect("open 后必须公布探测结果");
            assert_eq!(c, expected, "公布的就是本次实测结果（失败也如实公布）");
            cap.stop(h).unwrap();
        }
    }

    /// AC-01：设置页打开时的轻量探测不启动采集、不打开 tap；已有结论（成功或失败）直接返回，不重探。
    #[test]
    fn light_probe_returns_conclusion_without_starting_capture() {
        let sh = Arc::new(Shared::default());
        let cap = make(&sh);

        // 未探测且 Fake 未预置探测结果（probe_caps 返回 None）：如实停在 Unprobed，界面继续显示「检测中」。
        assert_eq!(cap.probe_tap_caps(), TapCaps::Unprobed);
        assert_eq!(sh.opens.load(Ordering::SeqCst), 0, "轻量探测不得启动采集");

        // 失败也是结论：再打开设置页不重探。
        *cap.tap_caps.lock().unwrap() = TapCaps::ProbeFailed;
        assert_eq!(cap.probe_tap_caps(), TapCaps::ProbeFailed);
        assert_eq!(sh.opens.load(Ordering::SeqCst), 0);

        // 成功结论直接返回。
        let probed = TapCaps::Probed {
            tap_channels: 4,
            mic_channels: 1,
        };
        *cap.tap_caps.lock().unwrap() = probed.clone();
        assert_eq!(cap.probe_tap_caps(), probed);
        assert_eq!(sh.opens.load(Ordering::SeqCst), 0);
    }

    /// AC-01/PR #154：采集未运行时收到设备变更，没有 worker 去消费标志；再次轻量探测必须让旧结论作废、
    /// 重新探测（spec 1f「设备变更后旧结论作废」），而不是返回上一台设备的结论。
    #[test]
    fn light_probe_reprobes_after_device_change_when_not_capturing() {
        let sh = Arc::new(Shared::default());
        let first = TapCaps::Probed {
            tap_channels: 2,
            mic_channels: 2,
        };
        let second = TapCaps::Probed {
            tap_channels: 4,
            mic_channels: 1,
        };
        sh.probe_plan
            .lock()
            .unwrap()
            .extend([Some(first.clone()), Some(second.clone())]);
        let cap = make(&sh);

        assert_eq!(cap.probe_tap_caps(), first);
        assert_eq!(sh.probes.load(Ordering::SeqCst), 1);

        // 采集未运行：设备变更标志没有 worker 消费。
        sh.device_changed.store(true, Ordering::SeqCst);
        assert_eq!(
            cap.probe_tap_caps(),
            second,
            "设备变更后必须重探，不得返回上一台设备的结论"
        );
        assert_eq!(
            sh.probes.load(Ordering::SeqCst),
            2,
            "设备变更后 Fake 的 probe 调用计数必须加一"
        );
        assert!(
            !sh.device_changed.load(Ordering::SeqCst),
            "探测必须取走设备变更标志，避免下次误判"
        );
        assert_eq!(sh.opens.load(Ordering::SeqCst), 0, "轻量探测不得启动采集");
    }

    /// AC1-a：C == N 与 N == 0 时即便开关打开也不裁剪。
    #[test]
    fn does_not_trim_when_tap_channels_do_not_exceed_mic_channels() {
        for probe in [(2, 2, true), (2, 0, true)] {
            let sh = Arc::new(Shared::default());
            *sh.probe.lock().unwrap() = probe;
            let cap = make(&sh);
            let mut rx = cap.frames();
            let h = start_with_trim(&cap, true);
            let mut data = Vec::new();
            for _ in 0..(1920 + 50) {
                data.extend([0.5_f32, -0.5]);
            }
            feed_raw(&sh, &data);
            wait_until("untrimmed frame", || !rx.is_empty());
            let f = rx.try_recv().unwrap();
            assert_eq!(f.channels, 2, "probe={probe:?} 不应裁剪");
            assert!(f
                .samples
                .as_chunks::<2>()
                .0
                .iter()
                .all(|fr| *fr == [0.5, -0.5]));
            cap.stop(h).unwrap();
        }
    }

    /// AC1-a 反向：开关关闭时输出与基线逐字节一致（仍 4 声道）。
    #[test]
    fn switch_off_is_byte_identical_to_baseline() {
        let sh = Arc::new(Shared::default());
        *sh.probe.lock().unwrap() = (4, 1, true);
        let cap = make(&sh);
        let mut rx = cap.frames();
        let h = start_with_trim(&cap, false);
        let mut data = Vec::new();
        for _ in 0..(1920 + 50) {
            data.extend([0.9_f32, 0.1, 0.2, 0.3]);
        }
        feed_raw(&sh, &data);
        wait_until("untrimmed frame", || !rx.is_empty());
        let f = rx.try_recv().unwrap();
        assert_eq!(f.channels, 4);
        assert!(f
            .samples
            .as_chunks::<4>()
            .0
            .iter()
            .all(|fr| *fr == [0.9, 0.1, 0.2, 0.3]));
        cap.stop(h).unwrap();
    }
}
