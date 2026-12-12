//! 发言链路的麦克风采集泵（W8）：把平台 [`MicCapture`] 接到发言 actor 的 `Input::MicFrame`。
//!
//! 隐私：**不按键不开麦**。发言 actor 的 `Action::StartCapture/StopCapture` 经 `Notice::Capture(bool)` 驱动本泵——
//! 按住说话（hold/toggle 的录音期、live 的连续期）才 `start`，松开/一键全停/会话结束/取消都会让 actor 发
//! `Capture(false)` 而关麦；本泵另外实现 `PipelineHandle::panic_stop/session_ended` 作为第二道保险（不依赖 actor 是否活着）。
//! 演练模式照常采集（演练只是不让虚拟麦出声，见 `outputs::GatedOutput`），所以这里不看演练标志。
//!
//! 线程模型：平台 `start/stop` 是阻塞调用（开设备、可能弹系统权限框），所以全部在一个专用工作线程上串行执行，
//! 命令经 `std::sync::mpsc` 投递（`Start/Stop/Switch`），保证“按下-松开”的先后顺序不会被乱序。
//! 帧转发与事件监听是两个 tokio 任务，随 `Stop` 一起终止。
//!
//! 错误映射（无声与未授权必须区分，T-0035）：
//! - 开麦返回 `PermissionDenied` → `E_PERM_MIC`；找不到设备 → `E_NO_INPUT_DEVICE`；其他 → `E_INTERNAL`；
//! - 采集中收到 `PermissionLost`（疑似，持续全零）→ 回读权限状态：确实被拒才报 `E_PERM_MIC`，否则只记日志（可能只是静音/硬件静音键）；
//! - 监督层退避用尽（`Snapshot`）→ `E_DEVICE_LOST`。
//!
//! 开麦失败时本泵让发言 actor `Cancel` 当前这一句（否则界面一直显示“录音中”而实际没有音频）。
//! 日志只含错误码标签，不含音频。**真机未验证**（见 README.md「已知限制」）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};

use ptt_core::{Chain, ErrorCode};
use ptt_platform::{
    AudioFrame, CaptureEvent, CaptureHandle, DeviceId, DropCounter, MicCapture, MicOpts, PermKind,
    PermState, PermissionManager, PlatformError,
};
use tokio::task::JoinHandle;

use super::pipeline::PipelineHandle;

/// 泵的出口：帧去发言 actor，失败去错误事件 + 取消当前句。
pub trait MicSink: Send + Sync {
    fn frame(&self, f: &AudioFrame);
    fn failed(&self, code: ErrorCode, tag: &'static str);
}

/// 同一错误的重复上报节流：同一（错误码, 标签）在窗口内只放行第一次。
/// 场景：toggle/live 模式开麦持续失败（权限被拒、设备缺失）时，用户每按一次键都会再失败一次，
/// 每次都弹同一条错误很扰民；不同错误互不影响。节流只管“报错事件”，取消当前句等动作照常执行。
pub struct ErrorThrottle {
    window: std::time::Duration,
    last: Mutex<Option<(ErrorCode, &'static str, std::time::Instant)>>,
}

impl ErrorThrottle {
    /// 默认窗口 5 秒。
    pub const DEFAULT_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);

    pub fn new(window: std::time::Duration) -> Self {
        Self {
            window,
            last: Mutex::new(None),
        }
    }

    /// 现在这条要不要报。
    pub fn allow(&self, code: ErrorCode, tag: &'static str) -> bool {
        self.allow_at(code, tag, std::time::Instant::now())
    }

    pub fn allow_at(&self, code: ErrorCode, tag: &'static str, now: std::time::Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((c, t, at)) = *last {
            if c == code && t == tag && now.saturating_duration_since(at) < self.window {
                return false;
            }
        }
        *last = Some((code, tag, now));
        true
    }
}

impl Default for ErrorThrottle {
    fn default() -> Self {
        Self::new(Self::DEFAULT_WINDOW)
    }
}

/// 取“应该用哪支麦”（`PlatformPump::current_mic`；`None` = 系统默认）。
pub type MicDevice = Arc<dyn Fn() -> Option<DeviceId> + Send + Sync>;

enum Cmd {
    Start,
    Stop,
    /// 设备切换：采集中则按当前选择原地重建（目标在处理时读，见 `switch_device`）。
    Switch,
    Shutdown,
}

/// 开麦错误 → （错误码, 固定标签）。
pub fn map_open_error(e: &PlatformError) -> (ErrorCode, &'static str) {
    match e {
        PlatformError::PermissionDenied(_) => (ErrorCode::PermMic, "mic_permission_denied"),
        PlatformError::DeviceNotFound(_) | PlatformError::DeviceLost => {
            (ErrorCode::NoInputDevice, "mic_device_missing")
        }
        PlatformError::DriverMissing
        | PlatformError::DeviceNotReady
        | PlatformError::Unsupported
        | PlatformError::AecUnavailable
        | PlatformError::Os(_)
        | PlatformError::SystemMtPack
        | PlatformError::SystemMtUnsupported
        | PlatformError::SystemMtUnavailable(_) => (ErrorCode::Internal, "mic_open_failed"),
    }
}

/// 广播滞后（`RecvError::Lagged`）：以前是空分支，真丢帧没有计数也没有日志（票 75，B5）。
/// 现在并入与 ring 丢样同一个 [`DropCounter`]，warn 只含类别与条数——不含音频内容、不含文本。
fn note_lagged(drops: &DropCounter, task: &'static str, n: u64) {
    drops.add(n);
    // 只记类别与数量（日志字段白名单内），不含音频内容、不含文本。
    tracing::warn!(target: "ptt::app", kind = task, count = n, "mic capture lagged");
}

/// 采集帧转发：`Lagged` 计数 + warn 后继续收后面的帧（滞后不是终态，不重建）。
async fn forward_frames(
    mut frames: tokio::sync::broadcast::Receiver<AudioFrame>,
    sink: Arc<dyn MicSink>,
    drops: Arc<DropCounter>,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match frames.recv().await {
            Ok(f) => sink.frame(&f),
            Err(RecvError::Lagged(n)) => {
                note_lagged(&drops, "frames", n);
            }
            Err(RecvError::Closed) => break,
        }
    }
}

/// 采集事件转发（权限撤销 / 降级 / 恢复）。`Lagged` 同样计数 + warn 后继续。
async fn forward_events(
    mut events: tokio::sync::broadcast::Receiver<CaptureEvent>,
    sink: Arc<dyn MicSink>,
    perms: Arc<dyn PermissionManager>,
    tx: mpsc::Sender<Cmd>,
    drops: Arc<DropCounter>,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match events.recv().await {
            Ok(CaptureEvent::PermissionLost) => {
                // 持续全零只是“疑似无权限”：回读真实状态再下结论，静音/硬件静音键不得谎报成权限问题。
                if matches!(
                    perms.state(PermKind::Microphone),
                    PermState::Denied | PermState::NeedsSystemSettings
                ) {
                    sink.failed(ErrorCode::PermMic, "mic_permission_revoked");
                    // 权限确已撤销：本泵自己停采，不依赖发言 actor（自己识别/直通常开麦时没有
                    // Cancel 可发）。`on` 保持原值＝“用户仍需要麦”，权限恢复事件会重新开麦。
                    let _ = tx.send(Cmd::Stop);
                } else {
                    tracing::warn!(target: "ptt::app", "mic delivers silence (permission still granted)");
                }
            }
            // 退避用尽转慢轮询自动重试（T-04）：采集没停，不是终态故障，不上报 E_DEVICE_LOST。
            Ok(CaptureEvent::Snapshot) => {
                tracing::warn!(target: "ptt::app", "mic capture degraded; retrying with slow poll");
            }
            // 降级慢轮询重新打开成功：自动恢复，无需用户操作。
            Ok(CaptureEvent::Recovered) => {
                tracing::info!(target: "ptt::app", "mic capture recovered");
            }
            // Idle 只由系统混音来源发出；麦克风侧无数据仍按 DATA_TIMEOUT 重建。
            // TapCaps 只由系统声音 tap 的探测完成发出，与这里（发言/常开麦）无关。
            Ok(
                CaptureEvent::DeviceChanged
                | CaptureEvent::Silence
                | CaptureEvent::Idle
                | CaptureEvent::TapCaps(_),
            ) => {}
            Err(RecvError::Lagged(n)) => {
                note_lagged(&drops, "events", n);
            }
            Err(RecvError::Closed) => break,
        }
    }
}

struct Active {
    handle: CaptureHandle,
    tasks: Vec<JoinHandle<()>>,
}

struct Worker {
    mic: Arc<dyn MicCapture>,
    perms: Arc<dyn PermissionManager>,
    device: MicDevice,
    sink: Arc<dyn MicSink>,
    rt: tokio::runtime::Handle,
    on: Arc<AtomicBool>,
    /// 确认权限撤销后让本 worker 主动停采（不依赖发言 actor 的 Cancel：自己识别/直通不经过它）。
    tx: mpsc::Sender<Cmd>,
    active: Option<Active>,
    /// 帧/事件/权限事件转发遇到广播滞后的累计丢弃数（与 ring 丢样同口径；只记计数，不含音频或文本）。
    drops: Arc<DropCounter>,
}

impl Worker {
    fn run(mut self, rx: &mpsc::Receiver<Cmd>) {
        while let Ok(cmd) = rx.recv() {
            match cmd {
                Cmd::Start => {
                    let dev = (self.device)();
                    self.start(dev);
                }
                Cmd::Stop => self.stop(),
                Cmd::Switch => {
                    if self.active.is_some() {
                        // 排队期间设备事件可能又改了目标（旧目标已失效）：处理这一刻以闭包读到的当前选择为准。
                        let dev = (self.device)();
                        self.stop();
                        self.start(dev);
                    }
                }
                Cmd::Shutdown => break,
            }
        }
        self.stop();
    }

    fn start(&mut self, device: Option<DeviceId>) {
        if self.active.is_some() {
            return;
        }
        // 先订阅再开设备：不丢第一帧。
        let frames = self.mic.frames();
        let events = self.mic.events();
        match self.mic.start(MicOpts { device, aec: false }) {
            Ok(handle) => {
                tracing::info!(target: "ptt::app", "mic capture started");
                let fwd = self.rt.spawn(forward_frames(
                    frames,
                    Arc::clone(&self.sink),
                    Arc::clone(&self.drops),
                ));
                let (sink, perms) = (Arc::clone(&self.sink), Arc::clone(&self.perms));
                let tx = self.tx.clone();
                let watch = self.rt.spawn(forward_events(
                    events,
                    sink,
                    perms,
                    tx,
                    Arc::clone(&self.drops),
                ));
                self.active = Some(Active {
                    handle,
                    tasks: vec![fwd, watch],
                });
            }
            Err(e) => {
                self.on.store(false, Ordering::Release);
                let (code, tag) = map_open_error(&e);
                tracing::warn!(target: "ptt::app", code = tag, "mic open failed");
                self.sink.failed(code, tag);
            }
        }
    }

    fn stop(&mut self) {
        if let Some(a) = self.active.take() {
            tracing::info!(target: "ptt::app", "mic capture stopped");
            for t in &a.tasks {
                t.abort();
            }
            if self.mic.stop(a.handle).is_err() {
                tracing::warn!(target: "ptt::app", "mic stop reported an error");
            }
        }
    }
}

/// 麦克风采集泵。`set_capture(true/false)` 是唯一的开关入口。
pub struct MicPump {
    tx: Mutex<mpsc::Sender<Cmd>>,
    on: Arc<AtomicBool>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// 应用已常开旁听（`live_started`）：记录结束不再连带关麦。
    live: AtomicBool,
    /// 工作线程起不来时用它回调失败（C-05：不能再 `.ok()` 吞掉，否则麦克风永不打开且不报错）。
    sink: Arc<dyn MicSink>,
    /// 帧/事件转发累计丢弃数（诊断；只含计数）。
    drops: Arc<DropCounter>,
}

impl MicPump {
    /// 必须能拿到 tokio 运行时句柄（帧转发任务跑在上面）。
    pub fn new(
        mic: Arc<dyn MicCapture>,
        perms: Arc<dyn PermissionManager>,
        device: MicDevice,
        sink: Arc<dyn MicSink>,
        rt: tokio::runtime::Handle,
    ) -> Arc<Self> {
        Self::build(mic, perms, device, sink, rt, |w, rx| {
            std::thread::Builder::new()
                .name("ptt-mic-pump".into())
                .spawn(move || w.run(&rx))
        })
    }

    /// 线程创建方式可注入（测试用：模拟 OS 拒绝建线程）。
    #[cfg(test)]
    fn new_with_spawner<F>(
        mic: Arc<dyn MicCapture>,
        perms: Arc<dyn PermissionManager>,
        device: MicDevice,
        sink: Arc<dyn MicSink>,
        rt: tokio::runtime::Handle,
        spawn: F,
    ) -> Arc<Self>
    where
        F: FnOnce(Worker, mpsc::Receiver<Cmd>) -> std::io::Result<std::thread::JoinHandle<()>>,
    {
        Self::build(mic, perms, device, sink, rt, spawn)
    }

    fn build<F>(
        mic: Arc<dyn MicCapture>,
        perms: Arc<dyn PermissionManager>,
        device: MicDevice,
        sink: Arc<dyn MicSink>,
        rt: tokio::runtime::Handle,
        spawn: F,
    ) -> Arc<Self>
    where
        F: FnOnce(Worker, mpsc::Receiver<Cmd>) -> std::io::Result<std::thread::JoinHandle<()>>,
    {
        let (tx, rx) = mpsc::channel();
        let on = Arc::new(AtomicBool::new(false));
        let drops = Arc::new(DropCounter::default());
        let w = Worker {
            mic,
            perms: Arc::clone(&perms),
            device,
            sink: Arc::clone(&sink),
            rt: rt.clone(),
            on: Arc::clone(&on),
            tx: tx.clone(),
            active: None,
            drops: Arc::clone(&drops),
        };
        let thread = match spawn(w, rx) {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::error!(target: "ptt::app", err = %e, "mic pump thread spawn failed");
                sink.failed(ErrorCode::Internal, "mic_pump_spawn_failed");
                None
            }
        };
        // 权限恢复事件：撤销时本泵自己停采（见 `Worker::start` 的 `PermissionLost` 分支），
        // 用户仍需要麦（`on` 仍为 true）就重新打开——不依赖下一次按键/直通轮询（自己识别场景没有按键）。
        {
            let mut events = perms.events();
            let on = Arc::clone(&on);
            let tx = tx.clone();
            let drops = Arc::clone(&drops);
            rt.spawn(async move {
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    match events.recv().await {
                        Ok(ptt_platform::PermEvent::Changed(
                            PermKind::Microphone,
                            PermState::Granted,
                        )) => {
                            if on.load(Ordering::Acquire) {
                                let _ = tx.send(Cmd::Start);
                            }
                        }
                        Ok(_) => {}
                        Err(RecvError::Lagged(n)) => {
                            note_lagged(&drops, "perm_events", n);
                        }
                        Err(RecvError::Closed) => break,
                    }
                }
            });
        }
        Arc::new(Self {
            tx: Mutex::new(tx),
            on,
            thread: Mutex::new(thread),
            live: AtomicBool::new(false),
            sink,
            drops,
        })
    }

    /// 投递命令；返回 worker 是否还活着。
    fn send(&self, c: Cmd) -> bool {
        self.tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(c)
            .is_ok()
    }

    /// 投递失败（worker 起不来/已退出）：记日志并回调失败，不再静默丢命令（C-05）。
    fn deliver(&self, c: Cmd) -> bool {
        if self.send(c) {
            true
        } else {
            tracing::error!(target: "ptt::app", "mic pump worker unavailable");
            self.sink
                .failed(ErrorCode::Internal, "mic_pump_unavailable");
            false
        }
    }

    /// 请求开/关麦（异步执行；开设备在工作线程上）。
    pub fn set_capture(&self, on: bool) {
        self.on.store(on, Ordering::Release);
        let cmd = if on { Cmd::Start } else { Cmd::Stop };
        if !self.deliver(cmd) {
            // 命令没送到：别让 `is_on()` 谎报“麦开着”。
            self.on.store(false, Ordering::Release);
        }
    }

    /// 设备切换（`DeviceAction::SwitchMic`）：采集中按新设备重建。
    ///
    /// 目标参数只为调用方语义保留：worker 在处理切换时读当前选择（`device` 闭包），
    /// 这样排队期间又被设备事件改过的旧目标不会覆盖新选择。
    pub fn switch_device(&self, _dev: Option<DeviceId>) {
        self.deliver(Cmd::Switch);
    }

    /// 当前是否被要求开着（测试/诊断；开设备失败时会回落为 false）。
    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::Acquire)
    }

    /// 帧/事件/权限事件转发累计丢弃数（诊断；只含计数，不含音频或文本）。
    pub fn dropped(&self) -> u64 {
        self.drops.get()
    }

    /// 退出：关麦并结束工作线程。幂等。
    pub fn shutdown(&self) {
        self.on.store(false, Ordering::Release);
        // 退出路径：worker 可能已退出；此时投递失败无需上报（功能正在关闭）。
        let _ = self.send(Cmd::Shutdown);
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

impl Drop for MicPump {
    fn drop(&mut self) {
        self.on.store(false, Ordering::Release);
        // Drop 里不回调 `sink.failed`：正在销毁，上报没有消费者；投递失败可安全忽略。
        let _ = self
            .tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(Cmd::Shutdown);
    }
}

/// 第二道保险：一键全停/会话结束时无条件关麦（即使发言 actor 已不在）。
impl PipelineHandle for MicPump {
    fn run_actions(&self, _chain: Chain, _actions: &[ptt_core::Action]) {}

    fn panic_stop(&self) {
        self.set_capture(false);
    }

    fn session_started(&self, _session_id: u64) {}

    fn live_started(&self) {
        self.live.store(true, Ordering::Release);
    }

    fn session_ended(&self, _session_id: u64) {
        // 常开后记录结束不等于麦克风该关（直通/发言各自由仲裁决定）；未 boot 的旧路径保持“会话结束关麦”。
        if !self.live.load(Ordering::Acquire) {
            self.set_capture(false);
        }
    }

    fn configure(&self, _cfg: &ptt_core::Config) {}
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use ptt_platform::mock;
    use std::io::Write;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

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

    fn frame(i: u64) -> AudioFrame {
        AudioFrame {
            samples: Arc::from(vec![0.1_f32; 8].as_slice()),
            sample_rate: 16_000,
            channels: 1,
            ts_mono_ns: i,
            source: ptt_platform::FrameSource::Mic,
        }
    }

    fn capture_logs() -> (Buf, impl tracing::Subscriber) {
        let buf = Buf::default();
        let sub = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(buf.clone())
            .finish();
        (buf, sub)
    }

    /// 票 75（B5）：帧转发以前把 `Lagged` 直接吞掉；现在计数 + warn，随后继续转发最新帧。
    #[test]
    fn lagged_frames_are_counted_and_warned_without_payload() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (buf, sub) = capture_logs();
        let rec = Arc::new(Rec::default());
        let drops = Arc::new(DropCounter::default());
        let drops_check = Arc::clone(&drops);
        tracing::subscriber::with_default(sub, || {
            rt.block_on(async {
                let (tx, rx) = tokio::sync::broadcast::channel(1);
                for i in 0..3 {
                    tx.send(frame(i)).unwrap();
                }
                let fwd = tokio::spawn(forward_frames(
                    rx,
                    rec.clone() as Arc<dyn MicSink>,
                    drops.clone(),
                ));
                drop(tx); // 合成结束：让转发任务读完并退出
                fwd.await.unwrap();
            });
        });
        assert_eq!(drops_check.get(), 2, "capacity 1 时 3 帧里最早 2 帧被丢");
        assert_eq!(
            rec.frames.load(Ordering::SeqCst),
            1,
            "滞后不是终态：后面的帧仍转发"
        );
        let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("WARN"), "丢帧必须 warn 级：{log}");
        assert!(log.contains("mic capture lagged"), "{log}");
        assert!(log.contains("count=2"), "日志要含丢帧数：{log}");
        assert!(!log.contains("samples"), "不得记录音频内容：{log}");
    }

    /// 票 75（B5）：采集事件转发同样不再静默吞 `Lagged`。
    #[test]
    fn lagged_events_are_counted_and_warned() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (buf, sub) = capture_logs();
        let rec = Arc::new(Rec::default());
        let drops = Arc::new(DropCounter::default());
        let drops_check = Arc::clone(&drops);
        let (svc, _mock) = mock::build();
        let perms = Arc::clone(&svc.perms);
        let (tx, rx) = std::sync::mpsc::channel();
        tracing::subscriber::with_default(sub, || {
            rt.block_on(async move {
                let (etx, erx) = tokio::sync::broadcast::channel(1);
                for e in [
                    CaptureEvent::DeviceChanged,
                    CaptureEvent::Silence,
                    CaptureEvent::Recovered,
                ] {
                    etx.send(e).unwrap();
                }
                let watch = tokio::spawn(forward_events(
                    erx,
                    rec.clone() as Arc<dyn MicSink>,
                    perms,
                    tx,
                    drops.clone(),
                ));
                drop(etx);
                watch.await.unwrap();
            });
        });
        let _ = rx;
        assert_eq!(
            drops_check.get(),
            2,
            "capacity 1 时 3 个事件里最早 2 个被丢"
        );
        let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(
            log.contains("WARN") && log.contains("mic capture lagged"),
            "{log}"
        );
    }

    #[derive(Default)]
    struct Rec {
        frames: AtomicUsize,
        failures: Mutex<Vec<(ErrorCode, &'static str)>>,
    }
    impl MicSink for Rec {
        fn frame(&self, _f: &AudioFrame) {
            self.frames.fetch_add(1, Ordering::SeqCst);
        }
        fn failed(&self, code: ErrorCode, tag: &'static str) {
            self.failures.lock().unwrap().push((code, tag));
        }
    }

    #[test]
    fn same_error_is_suppressed_within_window_but_not_different_or_later_ones() {
        let t = ErrorThrottle::new(Duration::from_secs(5));
        let t0 = Instant::now();
        let k = (ErrorCode::PermMic, "mic_permission_denied");
        assert!(t.allow_at(k.0, k.1, t0), "第一次放行");
        assert!(
            !t.allow_at(k.0, k.1, t0 + Duration::from_secs(1)),
            "5s 内重复不报"
        );
        assert!(!t.allow_at(k.0, k.1, t0 + Duration::from_millis(4_999)));
        assert!(
            t.allow_at(
                ErrorCode::NoInputDevice,
                "mic_device_missing",
                t0 + Duration::from_secs(2)
            ),
            "不同错误照常报"
        );
        assert!(
            t.allow_at(k.0, k.1, t0 + Duration::from_secs(3)),
            "中间换过别的错误后，原错误再次放行（只记最近一条）"
        );
        assert!(
            t.allow_at(k.0, k.1, t0 + Duration::from_secs(9)),
            "过了窗口再报"
        );
    }

    fn wait(what: &str, mut f: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < deadline, "timeout: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// C-05：工作线程起不来时，旧实现 `.ok()` 吞掉错误——之后 `set_capture(true)` 全部石沉大海，
    /// 麦克风永不打开且不报错。现在必须回调 `sink.failed`，后续命令也不能静默。
    #[test]
    fn spawn_failure_is_reported_and_later_commands_are_not_silent() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (svc, _mock) = mock::build();
        let rec = Arc::new(Rec::default());
        let pump = MicPump::new_with_spawner(
            svc.mic.clone(),
            svc.perms.clone(),
            Arc::new(|| None),
            rec.clone(),
            rt.handle().clone(),
            |_w, _rx| Err(std::io::Error::other("thread limit")),
        );
        let fails = rec.failures.lock().unwrap().clone();
        assert!(
            fails.iter().any(|(_, t)| *t == "mic_pump_spawn_failed"),
            "线程起不来必须回调失败：{fails:?}"
        );
        assert!(!pump.is_on());
        pump.set_capture(true);
        assert!(
            rec.failures
                .lock()
                .unwrap()
                .iter()
                .any(|(_, t)| *t == "mic_pump_unavailable"),
            "worker 不在时 set_capture 不得静默：{:?}",
            rec.failures.lock().unwrap()
        );
        assert!(!pump.is_on(), "发不出去的命令不得让 on 停在 true");
        pump.shutdown();
    }

    struct Rig {
        pump: Arc<MicPump>,
        mock: mock::MockHandles,
        rec: Arc<Rec>,
        dev: Arc<Mutex<Option<DeviceId>>>,
        _rt: tokio::runtime::Runtime,
    }

    fn rig() -> Rig {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (svc, mock) = mock::build();
        let rec = Arc::new(Rec::default());
        let dev: Arc<Mutex<Option<DeviceId>>> = Arc::new(Mutex::new(None));
        let d2 = Arc::clone(&dev);
        let pump = MicPump::new(
            svc.mic.clone(),
            svc.perms.clone(),
            Arc::new(move || d2.lock().unwrap().clone()),
            rec.clone(),
            rt.handle().clone(),
        );
        Rig {
            pump,
            mock,
            rec,
            dev,
            _rt: rt,
        }
    }

    #[test]
    fn capture_opens_only_between_start_and_stop_and_forwards_frames() {
        let r = rig();
        assert!(!r.mock.mic.is_active(), "未按键不开麦");
        r.pump.set_capture(true);
        wait("mic open", || r.mock.mic.is_active());
        wait("frame delivered", || {
            r.mock.mic.push_samples(vec![0.2; 320]);
            r.rec.frames.load(Ordering::SeqCst) > 0
        });
        r.pump.set_capture(false);
        wait("mic closed", || !r.mock.mic.is_active());
        assert!(
            !r.mock.mic.push_samples(vec![0.2; 320]),
            "松开后设备不再出帧"
        );
        assert_eq!((r.mock.mic.start_count(), r.mock.mic.stop_count()), (1, 1));
        r.pump.shutdown();
    }

    #[test]
    fn start_uses_current_device_and_switch_rebuilds_on_new_device_only_while_open() {
        let r = rig();
        *r.dev.lock().unwrap() = Some(DeviceId("11".into()));
        // 没在采集：Switch 不开麦（不按键不开麦）
        r.pump.switch_device(Some(DeviceId("22".into())));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(r.mock.mic.start_count(), 0);
        r.pump.set_capture(true);
        wait("open", || r.mock.mic.is_active());
        // 真实调用方先改 DeviceManager 再发 Switch；闭包此时读到新目标。
        *r.dev.lock().unwrap() = Some(DeviceId("22".into()));
        r.pump.switch_device(Some(DeviceId("22".into())));
        wait("rebuilt", || r.mock.mic.start_count() == 2);
        assert_eq!(
            r.mock.mic.devices(),
            vec![Some(DeviceId("11".into())), Some(DeviceId("22".into()))]
        );
        assert!(r.mock.mic.is_active());
        r.pump.panic_stop();
        wait("closed by panic", || !r.mock.mic.is_active());
        r.pump.shutdown();
    }

    #[test]
    fn switch_uses_the_latest_device_when_a_queued_target_goes_stale() {
        let r = rig();
        *r.dev.lock().unwrap() = Some(DeviceId("11".into()));
        r.pump.set_capture(true);
        wait("open", || r.mock.mic.is_active());
        // 设备事件先落到 33，随后才处理更早排队的 22：不得开回已失效的 22。
        *r.dev.lock().unwrap() = Some(DeviceId("33".into()));
        r.pump.switch_device(Some(DeviceId("22".into())));
        wait("rebuilt", || r.mock.mic.start_count() == 2);
        assert_eq!(
            r.mock.mic.devices().last(),
            Some(&Some(DeviceId("33".into()))),
            "处理切换时必须读当前选择，而不是排队时的旧目标"
        );
        r.pump.shutdown();
    }

    #[test]
    fn denied_permission_maps_to_perm_mic_not_silence_and_leaves_mic_closed() {
        let r = rig();
        r.mock.perms.revoke(PermKind::Microphone);
        r.pump.set_capture(true);
        wait("failure reported", || {
            !r.rec.failures.lock().unwrap().is_empty()
        });
        assert_eq!(
            r.rec.failures.lock().unwrap()[0],
            (ErrorCode::PermMic, "mic_permission_denied")
        );
        assert!(!r.mock.mic.is_active());
        wait("on flag reset", || !r.pump.is_on());
        r.pump.shutdown();
    }

    #[test]
    fn open_errors_are_mapped_per_kind() {
        let table = [
            (
                PlatformError::PermissionDenied(PermKind::Microphone),
                ErrorCode::PermMic,
            ),
            (
                PlatformError::DeviceNotFound("x".into()),
                ErrorCode::NoInputDevice,
            ),
            (PlatformError::DeviceLost, ErrorCode::NoInputDevice),
            (PlatformError::Os("boom".into()), ErrorCode::Internal),
        ];
        for (e, want) in table {
            assert_eq!(map_open_error(&e).0, want, "{e:?}");
        }
    }

    #[test]
    fn permission_lost_event_only_reports_when_permission_really_denied() {
        let r = rig();
        r.pump.set_capture(true);
        wait("open", || r.mock.mic.is_active());
        // 权限仍有效（只是静音）：不得报权限错误
        r.mock
            .perms
            .set_state(PermKind::Microphone, PermState::Granted);
        r.mock.mic.emit(CaptureEvent::PermissionLost);
        std::thread::sleep(Duration::from_millis(100));
        assert!(r.rec.failures.lock().unwrap().is_empty());
        // 真被撤销：报 E_PERM_MIC
        r.mock.perms.revoke(PermKind::Microphone);
        r.mock.mic.emit(CaptureEvent::PermissionLost);
        wait("revoked reported", || {
            !r.rec.failures.lock().unwrap().is_empty()
        });
        assert_eq!(
            r.rec.failures.lock().unwrap()[0],
            (ErrorCode::PermMic, "mic_permission_revoked")
        );
        r.pump.shutdown();
    }
}
