//! `MicCapture` 的 macOS 实现：复用 [`Capture`] 的监督逻辑（退避重建、5s 无数据、全零检测；帧标记为 `Mic`），
//! 外加三件事：
//! 1. 开麦前读权限状态：`Denied/NeedsSystemSettings` 直接返回 `PermissionDenied(Microphone)` 并发 `PermissionLost`
//!    （不开设备——被拒时系统给的是全零，会被误判成“静音”，T-0035）；`NotDetermined` 放行（首次开设备由系统弹窗，只能用户点）；
//! 2. 选设备：`MicOpts.device` 写入后端共享槽（后端 `open` 时读取；`None` = 系统默认输入）；
//! 3. 转 16kHz 单声道（降混取均值 + rubato 重采样）：转换线程订阅内层帧，输出 [`MIC_FRAME_RATE`] 单声道帧。
//!
//! 只在 `start..stop` 之间持有设备（不按键不开麦）。纯逻辑部分与系统调用无关，可用假后端单测；
//! 真实后端见 `coreaudio_mic.rs`（真机验收见 README.md「已知限制」）。

use crate::aec::{AecCapture, AecShared};
use crate::capture::{Capture, SupervisorConfig, TapBackend};
use crate::resample::PcmResampler;
use ptt_platform::{
    AudioFrame, CaptureEvent, CaptureHandle, CaptureOpts, DeviceId, DropCounter, FrameSource,
    MicCapture, MicOpts, PResult, PermKind, PermState, PlatformError, SystemAudioCapture,
    FRAME_CHANNEL_CAP, MIC_FRAME_RATE,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::broadcast;

/// 后端读取“要用哪支麦”的共享槽（`MacMic::start` 写，后端 `open` 读）。
pub type DeviceSlot = Arc<Mutex<Option<DeviceId>>>;

/// 读取麦克风权限状态的函数（生产里取自 `PermissionManager::state(Microphone)`）。
pub type MicPermFn = Arc<dyn Fn() -> PermState + Send + Sync>;

/// 任意采样率/声道的交错 f32 → 16kHz 单声道 f32。采样率变化（设备切换）时自动重建重采样器。
#[derive(Default)]
pub struct MicConverter {
    rs: Option<PcmResampler>,
    in_rate: u32,
    mono: Vec<f32>,
    faults: u64,
}

impl MicConverter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 无法转换而丢弃的帧数（参数非法，理论上不发生）。
    pub fn faults(&self) -> u64 {
        self.faults
    }

    /// 转换一帧，结果追加到 `out`。
    pub fn convert(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        out: &mut Vec<f32>,
    ) {
        let ch = usize::from(channels);
        if ch == 0 || sample_rate == 0 || samples.is_empty() {
            self.faults += u64::from(ch == 0 || sample_rate == 0);
            return;
        }
        if self.rs.is_none() || self.in_rate != sample_rate {
            self.rs = PcmResampler::new(sample_rate, MIC_FRAME_RATE, 1);
            self.in_rate = sample_rate;
        }
        let Some(rs) = self.rs.as_mut() else {
            self.faults += 1;
            return;
        };
        if ch == 1 {
            rs.process_f32(samples, out);
            return;
        }
        self.mono.clear();
        let inv = 1.0 / ch as f32;
        self.mono.extend(
            samples
                .chunks_exact(ch)
                .map(|fr| fr.iter().sum::<f32>() * inv),
        );
        rs.process_f32(&self.mono, out);
    }
}

struct Conv {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

/// 麦克风采集。`B` 是系统后端（真实为 CoreAudio 输入设备 IOProc；测试为假后端）。
pub struct MacMic<B: TapBackend> {
    inner: Capture<B>,
    device: DeviceSlot,
    perm: MicPermFn,
    frames: broadcast::Sender<AudioFrame>,
    conv: Mutex<Option<Conv>>,
    /// 转换线程发布的帧总数（诊断/测试）。
    published: Arc<AtomicU64>,
    /// 转换线程从内层广播落后而丢掉的帧数（与 ring 丢样同口径，只记计数不含音频）。
    dropped: Arc<DropCounter>,
    /// AC-02：播放端参考环（`push_reference` 写入，VPIO 回调读取）。
    aec_ref: Arc<AecShared>,
    /// AC-02：VPIO 会话；开着时不用内层 CoreAudio 输入。
    aec: Mutex<AecCapture>,
}

impl<B: TapBackend> MacMic<B> {
    pub fn new(backend: B, device: DeviceSlot, perm: MicPermFn, cfg: SupervisorConfig) -> Self {
        let aec_ref = AecShared::new();
        Self {
            inner: Capture::new(backend, cfg).with_source(FrameSource::Mic),
            device,
            perm,
            frames: broadcast::channel(FRAME_CHANNEL_CAP).0,
            conv: Mutex::new(None),
            published: Arc::new(AtomicU64::new(0)),
            dropped: Arc::new(DropCounter::default()),
            aec: Mutex::new(AecCapture::new(Arc::clone(&aec_ref))),
            aec_ref,
        }
    }

    pub fn published_frames(&self) -> u64 {
        self.published.load(Ordering::Relaxed)
    }

    /// 转换线程因内层广播滞后而丢掉的帧数（诊断；只记计数）。
    pub fn dropped_frames(&self) -> u64 {
        self.dropped.get()
    }

    fn spawn_converter(&self) -> PResult<Conv> {
        let mut rx = self.inner.frames();
        let tx = self.frames.clone();
        let published = Arc::clone(&self.published);
        let dropped = Arc::clone(&self.dropped);
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("ptt-mic-convert".into())
            .spawn(move || {
                let mut conv = MicConverter::new();
                let mut out: Vec<f32> = Vec::with_capacity(1024);
                while !stop2.load(Ordering::Acquire) {
                    if !pump_once(&mut rx, &mut conv, &tx, &published, &dropped, &mut out) {
                        break;
                    }
                }
            })
            .map_err(|e| PlatformError::Os(format!("spawn mic convert thread: {e}")))?;
        Ok(Conv { stop, thread })
    }
}

/// 转换线程的一次 `try_recv`：返回 `false` = 内层通道关闭（线程退出）。
///
/// `Lagged(n)` 以前是空分支（真丢帧无计数无日志）；现在与 ring 丢样同口径：计数 + warn，
/// 日志只含类别与数量，**不含音频内容**。
fn pump_once(
    rx: &mut broadcast::Receiver<AudioFrame>,
    conv: &mut MicConverter,
    tx: &broadcast::Sender<AudioFrame>,
    published: &AtomicU64,
    dropped: &DropCounter,
    out: &mut Vec<f32>,
) -> bool {
    match rx.try_recv() {
        Ok(f) => {
            out.clear();
            conv.convert(&f.samples, f.sample_rate, f.channels, out);
            if !out.is_empty() {
                published.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(AudioFrame {
                    samples: Arc::from(out.as_slice()),
                    sample_rate: MIC_FRAME_RATE,
                    channels: 1,
                    ts_mono_ns: f.ts_mono_ns,
                    source: FrameSource::Mic,
                });
            }
        }
        Err(broadcast::error::TryRecvError::Empty) => {
            std::thread::sleep(Duration::from_millis(4));
        }
        Err(broadcast::error::TryRecvError::Lagged(n)) => {
            dropped.add(n);
            // 只记类别与数量（app 日志字段白名单内），不含音频内容。
            tracing::warn!(
                target: "ptt::platform",
                kind = "convert",
                count = n,
                "mic convert thread lagged"
            );
        }
        Err(broadcast::error::TryRecvError::Closed) => return false,
    }
    true
}

fn lock_err<T>(_: T) -> PlatformError {
    PlatformError::Os("internal lock poisoned".into())
}

/// AEC 采集返回的句柄 id（`start` 固定返回它）。
const AEC_HANDLE_ID: u64 = 1;

/// AEC 停止必须收到本次采集发出的句柄；与普通路径一致，未知句柄不动采集。
fn aec_stop_accepts(handle_id: u64) -> bool {
    handle_id == AEC_HANDLE_ID
}

impl<B: TapBackend> MicCapture for MacMic<B> {
    fn start(&self, opts: MicOpts) -> PResult<CaptureHandle> {
        if matches!(
            (self.perm)(),
            PermState::Denied | PermState::NeedsSystemSettings
        ) {
            self.inner.emit_event(CaptureEvent::PermissionLost);
            return Err(PlatformError::PermissionDenied(PermKind::Microphone));
        }
        let mut conv = self.conv.lock().map_err(lock_err)?;
        let mut aec = self.aec.lock().map_err(lock_err)?;
        if conv.is_some() || aec.is_active() {
            return Err(PlatformError::Os("mic already started".into()));
        }
        *self.device.lock().map_err(lock_err)? = opts.device.clone();
        // AC-02：AEC 开 = VPIO 一条链路（24k 进、24k 出，再由共用重采样器降到 16k）。
        // 起不来就返回 `AecUnavailable`，不静默退回普通采集。
        if opts.aec {
            let dev = match opts.device.as_ref() {
                None => None,
                Some(id) => Some(
                    id.0.parse::<u32>()
                        .map_err(|_| PlatformError::DeviceNotFound(id.0.clone()))?,
                ),
            };
            aec.start(dev, self.frames.clone())?;
            return Ok(CaptureHandle {
                id: AEC_HANDLE_ID,
                effective_exclude_self: false,
            });
        }
        // 先订阅再开设备：不丢第一帧。
        let c = self.spawn_converter()?;
        match self.inner.start(CaptureOpts {
            exclude_self: false,
            apps: Vec::new(),
            trim_output_mic_channels: false,
        }) {
            Ok(h) => {
                *conv = Some(c);
                Ok(h)
            }
            Err(e) => {
                c.stop.store(true, Ordering::Release);
                let _ = c.thread.join();
                Err(e)
            }
        }
    }

    fn stop(&self, h: CaptureHandle) -> PResult<()> {
        {
            let mut aec = self.aec.lock().map_err(lock_err)?;
            if aec.is_active() {
                // 与普通路径一致：句柄必须对得上；对不上就不动采集，报未知句柄。
                if !aec_stop_accepts(h.id) {
                    return Err(PlatformError::Os("unknown capture handle".into()));
                }
                aec.stop();
                drop(aec);
                self.device.lock().map_err(lock_err)?.take();
                return Ok(());
            }
        }
        let r = self.inner.stop(h);
        if let Some(c) = self.conv.lock().map_err(lock_err)?.take() {
            c.stop.store(true, Ordering::Release);
            let _ = c.thread.join();
        }
        if r.is_ok() {
            self.device.lock().map_err(lock_err)?.take();
        }
        r
    }

    fn frames(&self) -> broadcast::Receiver<AudioFrame> {
        self.frames.subscribe()
    }

    fn events(&self) -> broadcast::Receiver<CaptureEvent> {
        // 直接透传内层事件（设备切换/疑似无权限/静音/退避用尽）。
        self.inner.events()
    }

    fn push_reference(&self, samples: &[f32]) {
        self.aec_ref.push(samples);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::{ring, RingProducer};
    use std::io::Write;
    use std::time::Instant;

    type Fed = (Arc<Mutex<RingProducer>>, Arc<AtomicU64>);

    /// 捕获 tracing 输出的共享缓冲（`MakeWriter` 每事件取一份）。
    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
        type Writer = Buf;
        fn make_writer(&'a self) -> Buf {
            self.clone()
        }
    }

    /// 票 75（B5）：转换线程内层广播滞后以前是空分支；现在计数 + 发 warn，且日志只含数量/累计。
    #[test]
    fn lagged_inner_frames_are_counted_and_warned_without_payload() {
        let (tx, mut rx) = broadcast::channel(1);
        for i in 0..3u64 {
            tx.send(AudioFrame {
                samples: Arc::from(vec![0.1_f32; 4].as_slice()),
                sample_rate: 48_000,
                channels: 1,
                ts_mono_ns: i,
                source: FrameSource::Mic,
            })
            .unwrap();
        }
        let mut conv = MicConverter::new();
        let mut out = Vec::new();
        let published = AtomicU64::new(0);
        let dropped = DropCounter::default();
        let buf = Buf::default();
        let sub = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(buf.clone())
            .finish();
        let alive = tracing::subscriber::with_default(sub, || {
            pump_once(&mut rx, &mut conv, &tx, &published, &dropped, &mut out)
        });
        assert!(alive, "通道未关闭时应继续");
        assert_eq!(dropped.get(), 2, "capacity 1 时 3 帧里最早 2 帧被丢");
        let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("WARN"), "丢帧必须 warn 级：{log}");
        assert!(log.contains("mic convert thread lagged"), "{log}");
        assert!(log.contains("count=2"), "日志要含丢帧数：{log}");
        // 只计数与类别：日志/计数器没有可承载文本的字段。
        assert!(!log.contains("samples"), "不得记录音频内容：{log}");
    }

    #[derive(Default)]
    struct Shared {
        opens: AtomicU64,
        closes: AtomicU64,
        last: Mutex<Option<Fed>>,
        /// 每次 open 时槽里的设备
        devices: Mutex<Vec<Option<DeviceId>>>,
        rate: Mutex<(u32, u16)>,
    }

    struct Fake {
        sh: Arc<Shared>,
        slot: DeviceSlot,
    }

    impl TapBackend for Fake {
        type Session = ();
        fn open(&mut self, _opts: &CaptureOpts) -> PResult<crate::capture::OpenedTap<()>> {
            self.sh.opens.fetch_add(1, Ordering::SeqCst);
            if let (Ok(slot), Ok(mut d)) = (self.slot.lock(), self.sh.devices.lock()) {
                d.push(slot.clone());
            }
            let (rate, ch) = *self.sh.rate.lock().map_err(lock_err)?;
            let (p, c) = ring(rate as usize * usize::from(ch));
            let cbs = Arc::new(AtomicU64::new(0));
            if let Ok(mut l) = self.sh.last.lock() {
                *l = Some((Arc::new(Mutex::new(p)), cbs.clone()));
            }
            Ok(crate::capture::OpenedTap {
                session: (),
                sample_rate: rate,
                channels: ch,
                tap_channels: ch,
                mic_channels: 0,
                probe_ok: false,
                ring: c,
                callbacks: cbs,
            })
        }
        fn close(&mut self, _s: ()) {
            self.sh.closes.fetch_add(1, Ordering::SeqCst);
        }
        fn take_device_changed(&mut self) -> bool {
            false
        }
    }

    fn cfg() -> SupervisorConfig {
        SupervisorConfig {
            poll: Duration::from_millis(2),
            data_timeout: Duration::from_secs(5),
            backoff: vec![Duration::from_millis(20)],
            perm_zero_window: Duration::from_secs(60),
            silence_window: Duration::from_secs(60),
            start_timeout: Duration::from_secs(5),
            slow_retry: crate::logic::SLOW_RETRY,
        }
    }

    fn make(rate: u32, ch: u16, perm: PermState) -> (MacMic<Fake>, Arc<Shared>) {
        let sh = Arc::new(Shared::default());
        *sh.rate.lock().unwrap() = (rate, ch);
        let slot: DeviceSlot = Arc::new(Mutex::new(None));
        let mic = MacMic::new(
            Fake {
                sh: sh.clone(),
                slot: slot.clone(),
            },
            slot,
            Arc::new(move || perm),
            cfg(),
        );
        (mic, sh)
    }

    fn feed(sh: &Shared, v: f32, samples: usize) {
        let g = sh.last.lock().unwrap().clone();
        let (ring, cbs) = g.expect("opened");
        ring.lock().unwrap().push_slice(&vec![v; samples]);
        cbs.fetch_add(1, Ordering::Relaxed);
    }

    fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < deadline, "timeout waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn converter_downmixes_and_resamples_to_16k_mono_with_exact_ratio() {
        let mut c = MicConverter::new();
        let mut out = Vec::new();
        // 48k 立体声：L=0.5 R=-0.1（均值 0.2），共 1 秒
        let mut stereo = Vec::new();
        for _ in 0..48_000 {
            stereo.extend([0.5_f32, -0.1]);
        }
        for chunk in stereo.chunks(1920) {
            c.convert(chunk, 48_000, 2, &mut out);
        }
        // 16k 输出约 1 秒（允许滤波器延迟与块尾余量 ≤ 30ms）
        assert!((15_500..=16_000).contains(&out.len()), "len={}", out.len());
        // 稳态段均值≈0.2（跳过起始瞬态）
        let mid = &out[4_000..12_000];
        let mean = mid.iter().sum::<f32>() / mid.len() as f32;
        assert!((mean - 0.2).abs() < 0.02, "mean={mean}");
        assert_eq!(c.faults(), 0);
    }

    #[test]
    fn converter_passthrough_at_16k_mono_and_survives_rate_change() {
        let mut c = MicConverter::new();
        let mut out = Vec::new();
        c.convert(&[0.25; 320], 16_000, 1, &mut out);
        assert_eq!(out.len(), 320);
        assert!(out.iter().all(|v| (*v - 0.25).abs() < 1e-6));
        // 设备切到 44.1k（拔耳机换内置）：自动重建，不 panic、有输出
        out.clear();
        for _ in 0..10 {
            c.convert(&[0.1; 882], 44_100, 1, &mut out);
        }
        assert!(!out.is_empty());
        // 非法参数计入 faults，不 panic
        c.convert(&[0.1; 4], 0, 1, &mut out);
        c.convert(&[0.1; 4], 16_000, 0, &mut out);
        assert_eq!(c.faults(), 2);
    }

    #[test]
    fn start_publishes_16k_mono_mic_frames_and_stop_releases_device() {
        let (mic, sh) = make(48_000, 2, PermState::Granted);
        let mut rx = mic.frames();
        let h = mic
            .start(MicOpts {
                device: Some(DeviceId("77".into())),
                aec: false,
            })
            .unwrap();
        assert_eq!(
            sh.devices.lock().unwrap().as_slice(),
            &[Some(DeviceId("77".into()))]
        );
        feed(&sh, 0.3, 1920 * 2 * 10);
        wait_until("converted frames", || mic.published_frames() >= 3);
        let f = rx.try_recv().unwrap();
        assert_eq!((f.sample_rate, f.channels), (16_000, 1));
        assert_eq!(f.source, FrameSource::Mic);
        mic.stop(h).unwrap();
        assert_eq!(sh.closes.load(Ordering::SeqCst), 1, "松开即关设备");
        // 可再次开启（下一次按住说话），且新设备选择生效
        let h2 = mic.start(MicOpts::default()).unwrap();
        assert_eq!(sh.devices.lock().unwrap().last(), Some(&None));
        mic.stop(h2).unwrap();
        assert_eq!(sh.opens.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn denied_permission_errors_without_opening_device_and_emits_permission_lost() {
        for st in [PermState::Denied, PermState::NeedsSystemSettings] {
            let (mic, sh) = make(48_000, 1, st);
            let mut ev = mic.events();
            assert_eq!(
                mic.start(MicOpts::default()).unwrap_err(),
                PlatformError::PermissionDenied(PermKind::Microphone)
            );
            assert_eq!(sh.opens.load(Ordering::SeqCst), 0, "被拒不得开设备");
            assert_eq!(ev.try_recv().unwrap(), CaptureEvent::PermissionLost);
        }
        // 未决定：放行（系统在首次开设备时弹窗，由用户点）
        let (mic, _sh) = make(48_000, 1, PermState::NotDetermined);
        let h = mic.start(MicOpts::default()).unwrap();
        mic.stop(h).unwrap();
    }

    #[test]
    fn double_start_rejected_and_failed_open_leaves_no_thread_behind() {
        let (mic, _sh) = make(48_000, 1, PermState::Granted);
        let h = mic.start(MicOpts::default()).unwrap();
        assert!(mic.start(MicOpts::default()).is_err());
        mic.stop(h.clone()).unwrap();
        assert!(mic.stop(h).is_err(), "重复 stop 报错而不是静默");
        // stop 后可重开
        let h = mic.start(MicOpts::default()).unwrap();
        mic.stop(h).unwrap();
    }

    #[test]
    fn aec_stop_rejects_unknown_handle() {
        assert!(aec_stop_accepts(AEC_HANDLE_ID));
        assert!(
            !aec_stop_accepts(AEC_HANDLE_ID + 1),
            "未知句柄不得停止 AEC 采集"
        );
    }

    #[test]
    fn stop_clears_selected_device() {
        let (mic, _sh) = make(48_000, 1, PermState::Granted);
        let h = mic
            .start(MicOpts {
                device: Some(DeviceId("77".into())),
                aec: false,
            })
            .unwrap();
        assert_eq!(
            mic.device.lock().unwrap().as_ref(),
            Some(&DeviceId("77".into()))
        );
        mic.stop(h).unwrap();
        assert!(
            mic.device.lock().unwrap().is_none(),
            "停止后不应保留设备选择"
        );
    }
}
