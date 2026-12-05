//! 直通引擎：麦克风帧 → 单声道 → 重采样到虚拟麦格式 → 10ms 等功率淡入/淡出 → 唯一的虚拟麦写入者。
//!
//! 线程：帧由 `on_frame`（麦克风泵的 tokio 转发任务）经**有界通道**交给专用 worker 线程处理——打开虚拟麦设备是阻塞系统调用，
//! 不能在 tokio 任务里做；队列满就丢帧（直通宁可丢也不累积延迟）。
//!
//! 写入者唯一：本引擎与译音出口（`outputs::GatedOutput`）持有**同一个** `vmic::PcmSink`；两路写入的互斥由状态保证
//! （`PassController::passing()` 为真时才写；译音在 `Translating` 之后才产生），写入端 `VmicWriter` 自身对 `push_pcm24k` 串行加锁。
//! 直通帧不经 EchoGate、不进识别缓冲、不入历史（§14.4）。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ptt_platform::AudioFrame;

use super::ctrl::PassController;
use crate::speak::audio::{downmix_mono, mono_to_interleaved, StreamResampler};
use crate::speak::ports::{SinkKind, SpeakError, VirtualMicSink};

/// 通道容量（帧数；约 1s 的 10~20ms 帧）。
const QUEUE: usize = 64;
/// 淡入/淡出时长（§14.3，10ms）。
const FADE_MS: u32 = 10;
/// 写入失败（设备中途丢失）后的重试退避。
const BACKOFF: Duration = Duration::from_secs(2);
/// 需要预建的常见输入采样率（顺序 = 预建顺序：最常用的先建）。
///
/// `StreamResampler::new` 会同步构建 rubato 的 FFT 计划：本机约 120 ms，共享 macOS runner 上约 250 ms。
/// 输入设备切采样率（蓝牙耳机、外置声卡）时若在音频线程现建，虚拟麦会断流这么久；启动后在后台预建即可
/// 让切换直接命中（§14.6 的 40 ms 预算）。
const PREWARM_RATES: &[u32] = &[
    48_000, 16_000, 44_100, 8_000, 32_000, 24_000, 22_050, 96_000, 88_200,
];

/// 后台预建 `StreamResampler`，建好一个交一个；`None` = 预热线程起不来（回退到同步构建）。
fn spawn_prewarm(out_rate: u32) -> Option<Receiver<(u32, StreamResampler)>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("ptt-rate-prewarm".into())
        .spawn(move || {
            for &rate in PREWARM_RATES {
                match StreamResampler::new(rate, out_rate, 10) {
                    Ok(rs) => {
                        eprintln!("[prewarm] built {rate}->{out_rate}");
                        if tx.send((rate, rs)).is_err() {
                            break; // 引擎已退出
                        }
                    }
                    Err(e) => {
                        eprintln!("[prewarm] failed {rate}->{out_rate}: {e}");
                        tracing::debug!(target: "ptt::app", rate, err = %e, "passthrough: prewarm resampler failed");
                    }
                }
            }
        })
        .ok()?;
    Some(rx)
}

enum Job {
    Frame {
        samples: Arc<[f32]>,
        rate: u32,
        channels: u16,
    },
    /// 预热：提前打开虚拟麦写入端（首字不被开设备延迟吞掉，FT-81）。
    Warm,
    /// 不再直通：冲刷重采样尾巴、重置淡变（麦克风已关/状态已变时没有后续帧来收尾）。
    Settle,
    Shutdown,
}

/// worker 的全部状态与处理逻辑（独立出来便于不起线程直接测试）。
pub(crate) struct Worker {
    ctrl: Arc<PassController>,
    sink: Arc<dyn VirtualMicSink>,
    rs: Option<StreamResampler>,
    /// 后台预建好的重采样器（按输入采样率索引）；切换设备时直接取用。
    ready: HashMap<u32, StreamResampler>,
    /// 预建通道；预热线程退出后 `try_recv` 只返回 `Disconnected`。
    prewarm: Option<Receiver<(u32, StreamResampler)>>,
    /// 预热线程还开着（还会继续交件）。关闭后未命中的采样率只能同步构建。
    prewarm_open: bool,
    /// 已经交付过的输入采样率（交过一次就不会再交）。
    prewarm_seen: HashSet<u32>,
    /// 测试用：命中预建件的次数。
    #[cfg(test)]
    pub(crate) prewarmed_hits: u32,
    /// 淡变位置 0..=1：0 静音，1 全开；增益 `sin(p·π/2)`（等功率）。
    p: f32,
    wrote: bool,
    backoff_until: Option<Instant>,
    last_frame: Option<Instant>,
    /// 最近一次无法重采样的输入采样率（只记一次日志）。
    bad_rate: Option<u32>,
    /// `p>0`（还有声音在淡出）时为真：`on_frame` 据此决定要不要继续送帧。
    live: Arc<AtomicBool>,
    mono: Vec<f32>,
    out: Vec<f32>,
}

impl Worker {
    pub(crate) fn new(
        ctrl: Arc<PassController>,
        sink: Arc<dyn VirtualMicSink>,
        live: Arc<AtomicBool>,
        prewarm: Option<Receiver<(u32, StreamResampler)>>,
    ) -> Self {
        Self {
            ctrl,
            sink,
            rs: None,
            ready: HashMap::new(),
            prewarm_open: prewarm.is_some(),
            prewarm_seen: HashSet::new(),
            prewarm,
            #[cfg(test)]
            prewarmed_hits: 0,
            p: 0.0,
            wrote: false,
            backoff_until: None,
            last_frame: None,
            bad_rate: None,
            live,
            mono: Vec::new(),
            out: Vec::new(),
        }
    }

    pub(crate) fn warm(&mut self) {
        // 空写 = 只触发惰性打开；失败按正常写失败处理（`DriverAbsent` 等 → 状态 Off(no_vmic)）。
        let r = self.sink.write(&[]);
        self.handle_write(r);
    }

    pub(crate) fn settle(&mut self) {
        if self.wrote {
            self.sink.end_utterance();
            self.wrote = false;
        }
        if let Some(r) = self.rs.as_mut() {
            r.reset();
        }
        self.p = 0.0;
        self.live.store(false, Ordering::Release);
    }

    /// 周期收尾：淡出还在进行（刚有帧到）时不打断，免得掐出爆音。
    fn settle_if_stale(&mut self) {
        let fresh = self
            .last_frame
            .is_some_and(|t| t.elapsed() < Duration::from_millis(60));
        if !(self.p > 0.0 && fresh) {
            self.settle();
        }
    }

    fn handle_write(&mut self, r: Result<(), SpeakError>) {
        match r {
            Ok(()) => {}
            Err(SpeakError::Sink(k @ (SinkKind::DriverAbsent | SinkKind::DriverNotLoaded), _)) => {
                tracing::warn!(target: "ptt::app", kind = ?k, "passthrough: virtual mic unavailable, passthrough off (no_vmic)");
                self.ctrl.set_vmic_ok(false);
                self.settle();
            }
            Err(SpeakError::Sink(k @ (SinkKind::DeviceLost | SinkKind::OutputIsVirtual), _)) => {
                tracing::warn!(target: "ptt::app", kind = ?k, "passthrough: virtual mic write failed, retry in 2s");
                self.backoff_until = Some(Instant::now() + BACKOFF);
            }
            Err(SpeakError::Tts(_)) => {}
        }
    }

    pub(crate) fn frame(&mut self, samples: &[f32], rate: u32, channels: u16) {
        self.take_prewarmed();
        self.last_frame = Some(Instant::now());
        let target_on = self.ctrl.passing();
        if !target_on && self.p <= 0.0 {
            self.settle();
            return;
        }
        if self.backoff_until.is_some_and(|t| Instant::now() < t) {
            return;
        }
        self.backoff_until = None;
        let fmt = self.sink.format();
        self.mono.clear();
        self.mono.extend(downmix_mono(samples, channels));
        if self
            .rs
            .as_ref()
            .is_none_or(|r| r.in_rate() != rate || r.out_rate() != fmt.sample_rate)
        {
            // 换采样率：先把旧的重采样器收回缓存（切回来时还能命中），再取新的。
            if let Some(old) = self.rs.take() {
                if old.out_rate() == fmt.sample_rate {
                    self.ready.insert(old.in_rate(), old);
                }
            }
            let prewarmed = self
                .ready
                .remove(&rate)
                .filter(|r| r.out_rate() == fmt.sample_rate);
            self.rs = match prewarmed {
                Some(mut r) => {
                    r.reset();
                    eprintln!("[prewarm] hit {rate}->{}", fmt.sample_rate);
                    #[cfg(test)]
                    {
                        self.prewarmed_hits += 1;
                    }
                    tracing::info!(target: "ptt::app", rate, "passthrough: mic stream rate (prewarmed)");
                    Some(r)
                }
                // 预热线程还没交到这个采样率：**丢掉这一帧**，不在音频线程现建。
                // 现建会让积压的音频灌进设备、把延迟永久抬高（§14.6 只给 40 ms）；
                // 预建线程按常见度顺序交件，通常几十毫秒内就到。
                None if self.prewarm_open
                    && PREWARM_RATES.contains(&rate)
                    && !self.prewarm_seen.contains(&rate) =>
                {
                    eprintln!("[prewarm] wait {rate} open seen={:?}", self.prewarm_seen);
                    tracing::debug!(target: "ptt::app", rate, "passthrough: waiting for prewarmed resampler, frame dropped");
                    return;
                }
                None => {
                    eprintln!(
                        "[prewarm] sync {rate}->{} open={} seen={}",
                        fmt.sample_rate,
                        self.prewarm_open,
                        self.prewarm_seen.contains(&rate)
                    );
                    match StreamResampler::new(rate, fmt.sample_rate, 10) {
                        Ok(r) => {
                            tracing::info!(target: "ptt::app", rate, "passthrough: mic stream rate");
                            Some(r)
                        }
                        Err(_) => {
                            // 此前静默丢帧（整句没声音）：同一输入采样率只记一次。
                            if self.bad_rate != Some(rate) {
                                self.bad_rate = Some(rate);
                                tracing::warn!(target: "ptt::app", rate, "passthrough: cannot resample mic rate, frames dropped");
                            }
                            None
                        }
                    }
                }
            };
        }
        let Some(rs) = self.rs.as_mut() else { return };
        self.out.clear();
        rs.process(&self.mono, &mut self.out);
        if self.out.is_empty() {
            return;
        }
        let step = 1.0 / (fmt.sample_rate / 1000 * FADE_MS).max(1) as f32;
        for s in &mut self.out {
            if target_on {
                self.p = (self.p + step).min(1.0);
            } else {
                self.p = (self.p - step).max(0.0);
            }
            *s *= (self.p * std::f32::consts::FRAC_PI_2).sin();
        }
        let inter = mono_to_interleaved(&self.out, fmt.channels);
        self.live.store(self.p > 0.0, Ordering::Release);
        let r = self.sink.write(&inter);
        self.wrote = true;
        self.handle_write(r);
        if !target_on && self.p <= 0.0 {
            self.settle();
        }
    }

    /// 收下后台已建好的重采样器（非阻塞；预热线程结束后关闸）。
    fn take_prewarmed(&mut self) {
        let Some(pr) = self.prewarm.as_ref() else {
            return;
        };
        loop {
            match pr.try_recv() {
                Ok((rate, rs)) => {
                    self.prewarm_seen.insert(rate);
                    self.ready.insert(rate, rs);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.prewarm_open = false;
                    break;
                }
            }
        }
    }

    fn run(mut self, rx: &Receiver<Job>) {
        while let Ok(job) = rx.recv() {
            match job {
                Job::Frame {
                    samples,
                    rate,
                    channels,
                } => self.frame(&samples, rate, channels),
                Job::Warm => self.warm(),
                Job::Settle => self.settle_if_stale(),
                Job::Shutdown => break,
            }
        }
        self.settle();
    }
}

/// 直通引擎：对外只有 `on_frame`/`warm`/`poke`/`shutdown`。
pub struct PassEngine {
    ctrl: Arc<PassController>,
    tx: SyncSender<Job>,
    live: Arc<AtomicBool>,
    /// 电平计（G09/G49）：组合根装配后 `set` 一次；每个麦克风帧都喂它（不论是否直通：声音检测不依赖直通状态）。
    levels: OnceLock<Arc<super::levels::LevelMeter>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl PassEngine {
    /// `sink` 必须是与译音出口共用的那个 `PcmSink`（唯一写入者）。
    pub fn new(ctrl: Arc<PassController>, sink: Arc<dyn VirtualMicSink>) -> Arc<Self> {
        let (tx, rx) = sync_channel(QUEUE);
        let live = Arc::new(AtomicBool::new(false));
        // 后台预建常见输入采样率的重采样器；切换设备时不用在音频线程等 FFT 计划。
        let prewarm = spawn_prewarm(sink.format().sample_rate);
        let w = Worker::new(Arc::clone(&ctrl), sink, Arc::clone(&live), prewarm);
        let thread = std::thread::Builder::new()
            .name("ptt-passthrough".into())
            .spawn(move || w.run(&rx))
            .ok();
        Arc::new(Self {
            ctrl,
            tx,
            live,
            levels: OnceLock::new(),
            thread: Mutex::new(thread),
        })
    }

    /// 麦克风帧入口（任意线程、不阻塞）。不直通且没有淡出尾巴时直接丢弃，不拷贝。
    pub fn on_frame(&self, f: &AudioFrame) {
        if let Some(l) = self.levels.get() {
            l.feed_mic(&f.samples);
        }
        if !self.ctrl.passing() && !self.live.load(Ordering::Acquire) {
            return;
        }
        let job = Job::Frame {
            samples: Arc::clone(&f.samples),
            rate: f.sample_rate,
            channels: f.channels,
        };
        if let Err(TrySendError::Disconnected(_)) = self.tx.try_send(job) {
            tracing::warn!(target: "ptt::app", "passthrough worker gone");
        }
    }

    /// 绑定电平计（只绑一次）。
    pub fn set_levels(&self, m: Arc<super::levels::LevelMeter>) {
        let _ = self.levels.set(m);
    }

    /// 提前打开虚拟麦写入端。
    pub fn warm(&self) {
        let _ = self.tx.try_send(Job::Warm);
    }

    /// 周期调用：已不在直通却还有淡出尾巴/未冲刷的重采样器时让 worker 收尾。
    pub fn poke(&self) {
        if !self.ctrl.passing() {
            let _ = self.tx.try_send(Job::Settle);
        }
    }

    /// 退出并等线程结束。幂等。
    pub fn shutdown(&self) {
        let _ = self.tx.try_send(Job::Shutdown);
        if let Some(t) = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = t.join();
        }
    }
}

impl Drop for PassEngine {
    fn drop(&mut self) {
        let _ = self.tx.try_send(Job::Shutdown);
    }
}
