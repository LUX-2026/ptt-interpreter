//! e2e_wiring_* 各主题测试共用的夹具：rig（真实 `compose` + mock 平台 + 假翻译接口）、假引擎、公共 helper。
//! 只放夹具，不放用例；单个主题文件特有的小替身留在该文件里。
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_app::composition::platform_events::DeviceFeed;
use ptt_app::composition::root::{compose, Emit, Engines, Root, RootDeps};
use ptt_app::composition::tts_wiring::TtsLayout;
use ptt_app::composition::Services;
use ptt_app::ipc::{Applied, ChainTag, Outbound, PhaseDto};
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until, EnergyVadFactory, LangAsr};
use ptt_app::listen::ports::{AsrFactory, AsrOut, ListenAsr, SpeakerTagger, VadFactory};
use ptt_app::speak::hotkeys::HK_HOLD;
use ptt_models::roots::ModelRoots;
use ptt_platform::mock::{self, MockHandles};
use ptt_platform::{
    AudioFrame, FrameSource, HotkeyId, PResult, PermKind, PermState, PlatformError,
    PlatformServices, VirtualMicOpener, VirtualMicWriter,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// ───────────── 测试替身 ─────────────

/// 每次 `create` 都新造一个恒返回同一文本的识别引擎（旁听与发言各自一份，互不抢占）。
pub struct ConstAsr {
    pub text: &'static str,
    pub lang: &'static str,
}

impl AsrFactory for ConstAsr {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        Ok(Box::new(LangAsr {
            text: self.text.into(),
            lang: self.lang,
        }))
    }
}

/// fake 虚拟麦：记录收到的 24k s16 样本数；可选逐块录音（带到达时刻，供闭环测试还原“虚拟麦实际播出的时间线”）。
#[derive(Default)]
pub struct CollectWriter {
    pub samples: AtomicUsize,
    /// 置位后 `check_alive` 失败（模拟已打开的设备流中途失效，N-230：启动预热后只靠 opener 失败注入已不够）。
    pub dead: AtomicBool,
    recording: AtomicBool,
    chunks: Mutex<Vec<(std::time::Instant, Vec<i16>)>>,
    /// 生产者送入的每一块：（送入时刻，名义时长 ms）。与 `chunks`（写入端）配对计算写入滞后。
    /// 只记被采集端真正收下的块；送帧线程自身的调度抖动会同时推后送入与写入，做差时抵消。
    pushes: Mutex<Vec<(std::time::Instant, u64)>>,
    /// 空闲底噪（G52，−80 dBFS ≈ ±5）写入的样本数：不计入 `samples`/录音（那些只统计真实声音）。
    pub floor_samples: AtomicUsize,
    /// 写端统计注入（G53）：模拟设备渲染回调（每次读 `stats` 推进 5 次；`stalled` 置位则回调不再推进、`cb_age_ms` 报 900）。
    pub stats_cb: std::sync::atomic::AtomicU64,
    pub stats_underruns: std::sync::atomic::AtomicU64,
    pub stats_stalled: AtomicBool,
}

impl CollectWriter {
    pub fn start_recording(&self) {
        self.chunks.lock().unwrap().clear();
        self.pushes.lock().unwrap().clear();
        self.recording.store(true, Ordering::SeqCst);
    }

    /// 记下生产者送入一块音频的时刻与名义时长（由送帧线程在 `push_frame` 被收下后调用）。
    pub fn note_push(&self, at: std::time::Instant, dur_ms: u64) {
        self.pushes.lock().unwrap().push((at, dur_ms));
    }

    /// 期望区间内“到达写入端的数据时长 / 区间总时长”（只看写没写，不看内容）。
    pub fn written_ratio(&self, t0: std::time::Instant, spans: &[(u64, u64)]) -> f32 {
        let want: u64 = spans.iter().map(|(a, b)| b.saturating_sub(*a)).sum();
        let mut got = 0u64;
        for (at, pcm) in self.chunks.lock().unwrap().iter() {
            let ms = at.saturating_duration_since(t0).as_millis() as u64;
            if spans.iter().any(|(a, b)| ms >= *a && ms < *b) {
                got += pcm.len() as u64 / 24;
            }
        }
        if want == 0 {
            1.0
        } else {
            (got as f32 / want as f32).min(1.0)
        }
    }

    /// 期望区间内实际写入的音频时长（毫秒，24k 单声道折算，只统计到达时刻落在区间内的块）。
    /// 与 [`Self::written_ratio`] 同口径，但不除以墙钟时长，供调用方按“实际送入的时长”做分母。
    pub fn written_ms_in(&self, t0: std::time::Instant, spans: &[(u64, u64)]) -> u64 {
        let mut got = 0u64;
        for (at, pcm) in self.chunks.lock().unwrap().iter() {
            let ms = at.saturating_duration_since(t0).as_millis() as u64;
            if spans.iter().any(|(a, b)| ms >= *a && ms < *b) {
                got += pcm.len() as u64 / 24;
            }
        }
        got
    }

    /// 小于此值的空档视为送帧调度抖动（不是真的没写），见 [`Self::timeline`]。
    pub const JITTER_GAP_MS: usize = 100;

    /// E-19：`timeline` 会把小于一块（100 ms）的空档并入连续音频——那些空档不能静默消失。
    /// 返回（被并入的空档个数，其中最长者 ms）。调用方据此断言“抖动确实很小”，而不是把任意碎片都当连续。
    pub fn sub_block_gaps(&self, t0: std::time::Instant) -> (usize, u64) {
        let max_jitter = Self::JITTER_GAP_MS * 24;
        let (mut count, mut worst) = (0usize, 0usize);
        let mut cursor = 0usize;
        for (at, pcm) in self.chunks.lock().unwrap().iter() {
            let arrive = (at.saturating_duration_since(t0).as_micros() as usize * 24) / 1000;
            let gap = arrive.saturating_sub(cursor);
            if gap > 0 && gap <= max_jitter {
                count += 1;
                worst = worst.max(gap);
            }
            cursor = if gap <= max_jitter { cursor } else { arrive } + pcm.len();
        }
        // worst 是 24 kHz 采样数；换成毫秒要除以 24000，不是 24。
        (count, (worst as u64 * 1000) / 24_000)
    }

    /// C-04/R2：写端“未写时长”——到达时间跨度减去实际写入音频时长（毫秒，按 24k 单声道折算）。
    /// 内容可以是静音（mock 系统朗读），所以不看幅度，只看写端有没有断流；>150ms 即视为可听断续。
    pub fn write_stall_ms(&self) -> u64 {
        let chunks = self.chunks.lock().unwrap();
        let (Some((first, _)), Some((last, _))) = (chunks.first(), chunks.last()) else {
            return 0;
        };
        let span = last.saturating_duration_since(*first).as_millis() as u64;
        let covered: u64 = chunks.iter().map(|(_, p)| p.len() as u64 / 24).sum();
        span.saturating_sub(covered)
    }

    /// 写端断流判定阈值（A-02/E-19）：与 [`Self::JITTER_GAP_MS`]（时间线**合并**阈值，100ms）分开，
    /// 这是“人耳听得出托音”的门槛。两者是不同问题：前者决定怎么画时间线，后者决定要不要判红。
    pub const STALL_GAP_MS: u64 = 150;

    /// 暂停/全停后允许继续写出的最大尾音（24k 单声道采样数），即 [`Self::STALL_GAP_MS`]。
    /// 用“音频时长上限”而不是“某个墙钟时刻的精确样本数”比较：在飞的一块可能因调度晚到，
    /// 但只要总泄漏不超过 150 ms 就仍属正常收尾；真的没停会随等待时间线性增长并超限。
    pub const TAIL_LEAK_SAMPLES: usize = Self::STALL_GAP_MS as usize * 24;

    /// A-02/E-19：统计写端**全部**空档，不设上限（与 [`Self::sub_block_gaps`] 相反，后者只看 <100ms 的抖动）。
    /// 返回（达到/超过 [`Self::STALL_GAP_MS`] 的断流次数，最长空档 ms）。150ms、2s 的托音都必须被它数出来。
    pub fn write_stalls(&self, t0: std::time::Instant) -> (usize, u64) {
        let (mut count, mut worst) = (0usize, 0u64);
        let mut cursor = 0usize;
        for (at, pcm) in self.chunks.lock().unwrap().iter() {
            let arrive = (at.saturating_duration_since(t0).as_micros() as usize * 24) / 1000;
            let gap = arrive.saturating_sub(cursor);
            if gap > 0 {
                let gap_ms = (gap as u64 * 1000) / 24_000;
                worst = worst.max(gap_ms);
                if gap_ms >= Self::STALL_GAP_MS {
                    count += 1;
                }
            }
            cursor = cursor.max(arrive) + pcm.len();
        }
        (count, worst)
    }

    /// A-02/E-19：与 [`Self::write_stalls`] 同一口径（扫描**全部**空档、不设上限），但只统计**整段落在**
    /// 期望连续有声区间（`spans`，与 [`Self::written_ratio`] 同一组区间）内的空档。
    /// 按键翻译/键入发言期间直通本就暂停——那是设计内的静音，不是断流；`spans` 两端已留余量
    /// （100–500ms），真正发生在连续段内的托音整段落在区间里，不会被漏判。
    pub fn write_stalls_in(&self, t0: std::time::Instant, spans: &[(u64, u64)]) -> (usize, u64) {
        let (mut count, mut worst) = (0usize, 0u64);
        let mut cursor = 0usize;
        for (at, pcm) in self.chunks.lock().unwrap().iter() {
            let arrive = (at.saturating_duration_since(t0).as_micros() as usize * 24) / 1000;
            let gap = arrive.saturating_sub(cursor);
            if gap > 0 {
                let (start_ms, end_ms) = (cursor as u64 / 24, arrive as u64 / 24);
                if spans.iter().any(|(a, b)| start_ms >= *a && end_ms <= *b) {
                    let gap_ms = (gap as u64 * 1000) / 24_000;
                    worst = worst.max(gap_ms);
                    if gap_ms >= Self::STALL_GAP_MS {
                        count += 1;
                    }
                }
            }
            cursor = cursor.max(arrive) + pcm.len();
        }
        (count, worst)
    }

    /// issue #34：按**生产者送入时刻**衡量写端滞后，而不是拿“写入时长”去比“墙钟时间”。
    ///
    /// 对每个期望连续有声区间，按时间顺序走一遍“送入 / 写入”事件：
    /// - `per_block`：某块音频被完整写入的时刻 − 该块被送入的时刻，取最大值；
    /// - `cumulative`：任一时刻“已送入但还没写出”的音频时长（积压），取最大值；
    /// - `worst_push_ms`：产生 `per_block` 的那一块的送入时刻（相对 t0），用于定位是哪次切换/哪段出的问题。
    ///
    /// 送帧线程被调度晚一次会同时推后送入与写入，两个量都不受影响；写端真的卡住
    /// （送入在继续、写入停了）时积压会直线上升。返回（per_block_ms，cumulative_ms，worst_push_ms）。
    pub fn write_lags(&self, t0: std::time::Instant, spans: &[(u64, u64)]) -> (u64, u64, u64) {
        let pushes = self.pushes.lock().unwrap().clone();
        let chunks = self.chunks.lock().unwrap().clone();
        let (mut max_lag, mut max_backlog, mut worst_at) = (0u64, 0u64, 0u64);
        for &(a, b) in spans {
            // (本地毫秒, 是否写入, 时长 ms, 绝对时刻)；同一毫秒先处理写入。
            let mut events: Vec<(u64, bool, u64, std::time::Instant)> = Vec::new();
            for (at, dur) in &pushes {
                let ms = at.saturating_duration_since(t0).as_millis() as u64;
                if ms >= a && ms < b {
                    events.push((ms, false, *dur, *at));
                }
            }
            for (at, pcm) in &chunks {
                let ms = at.saturating_duration_since(t0).as_millis() as u64;
                if ms >= a && ms < b {
                    events.push((ms, true, pcm.len() as u64 / 24, *at));
                }
            }
            events.sort_by_key(|(ms, is_write, _, _)| (*ms, *is_write));
            let mut written = 0u64;
            let mut pushed = 0u64;
            // 尚未写完的送入块：（该块结束时的累计音频位置 ms，送入时刻）。
            let mut pending: std::collections::VecDeque<(u64, std::time::Instant)> =
                std::collections::VecDeque::new();
            for (_, is_write, dur, at) in events {
                if is_write {
                    written += dur;
                    while let Some(&(end, pushed_at)) = pending.front() {
                        if end > written {
                            break;
                        }
                        pending.pop_front();
                        let lag = at.saturating_duration_since(pushed_at).as_millis() as u64;
                        if lag > max_lag {
                            max_lag = lag;
                            worst_at = pushed_at.saturating_duration_since(t0).as_millis() as u64;
                        }
                    }
                } else {
                    pushed += dur;
                    pending.push_back((pushed, at));
                }
                max_backlog = max_backlog.max(pushed.saturating_sub(written));
            }
        }
        (max_lag, max_backlog, worst_at)
    }

    /// 只按**音频位置**拼接写入端收到的真实声音（忽略块到达的墙钟间隔），且只取 `spans`
    /// （期望原声连续有声的区间）内的块。
    ///
    /// 闭环连续性分析要看“有没有丢/断”，而不是“送帧线程这次晚没晚”；把块按内容首尾相接，
    /// 生产者调度抖动就不会被误判成静音缺口。翻译/键入等设计内暂停不在区间内，拼接时也不会
    /// 混进它们写入的静音。真正的写端卡顿由 [`Self::write_lags`] 判红。
    pub fn audio_timeline(&self, t0: std::time::Instant, spans: &[(u64, u64)]) -> Vec<f32> {
        let chunks = self.chunks.lock().unwrap();
        let mut out = Vec::new();
        for (at, pcm) in chunks.iter() {
            let ms = at.saturating_duration_since(t0).as_millis() as u64;
            if spans.iter().any(|(a, b)| ms >= *a && ms < *b) {
                out.extend(pcm.iter().map(|s| f32::from(*s) / f32::from(i16::MAX)));
            }
        }
        out
    }
    pub fn record_chunk_at(&self, at: std::time::Instant, pcm: Vec<i16>) {
        self.chunks.lock().unwrap().push((at, pcm));
    }

    /// 还原播出时间线（24k 单声道 f32）：块在到达时刻开始播，前一块没播完就接在其后（环形缓冲语义），没数据的时段 = 静音。
    /// 到达时刻来自 tokio 任务（测试送帧用定时器，不是设备时钟）：每块的采样数刚好等于它的名义时长，
    /// 而送帧任务每次唤醒都比上次晚一点（处理耗时累积），于是按到达时刻排布会在**几乎每个块边界**
    /// 插入几十个样本的空档。真实设备写端有环形缓冲，这点抖动不会造成断流；而在时间线里它会变成
    /// 相位缺口——300Hz×100ms 恰好是整数周期，缺口落在过零点，幅度上完全看不出来，`tone_fraction`
    /// 却被判成“不是这个音”（N-1053 的 flaky）。故小于一块（100ms）的空档视为送帧抖动并入连续音频，
    /// 只有更大的空档才是真正没写（直通暂停/译音），照原样留静音。
    pub fn timeline(&self, t0: std::time::Instant, total_ms: u64) -> Vec<f32> {
        let total = (total_ms * 24) as usize;
        let mut out = vec![0f32; total];
        let max_jitter = Self::JITTER_GAP_MS * 24;
        let mut cursor = 0usize;
        for (at, pcm) in self.chunks.lock().unwrap().iter() {
            let arrive = (at.saturating_duration_since(t0).as_micros() as usize * 24) / 1000;
            let start = if arrive.saturating_sub(cursor) <= max_jitter {
                cursor
            } else {
                arrive
            };
            for (i, s) in pcm.iter().enumerate() {
                if let Some(o) = out.get_mut(start + i) {
                    *o = f32::from(*s) / f32::from(i16::MAX);
                }
            }
            cursor = start + pcm.len();
        }
        out
    }
}

impl VirtualMicWriter for CollectWriter {
    fn push_pcm24k(&self, pcm: &[i16]) -> usize {
        // 底噪块（恰好 20ms = 480 样本、非全零、全部样本 ≤ 64 ≈ −54 dBFS）只计 `floor_samples`，不进真实声音统计。
        if pcm.len() == 480
            && pcm.iter().any(|s| *s != 0)
            && pcm.iter().all(|s| s.unsigned_abs() <= 64)
        {
            self.floor_samples.fetch_add(pcm.len(), Ordering::SeqCst);
            return 0;
        }
        self.samples.fetch_add(pcm.len(), Ordering::SeqCst);
        if self.recording.load(Ordering::SeqCst) && !pcm.is_empty() {
            self.chunks
                .lock()
                .unwrap()
                .push((std::time::Instant::now(), pcm.to_vec()));
        }
        0
    }
    fn flush(&self) -> usize {
        0
    }
    fn check_alive(&self) -> PResult<()> {
        if self.dead.load(Ordering::SeqCst) {
            return Err(PlatformError::DeviceLost);
        }
        Ok(())
    }
    fn stats(&self) -> Option<ptt_platform::WriterStats> {
        let stalled = self.stats_stalled.load(Ordering::SeqCst);
        let cb = if stalled {
            self.stats_cb.load(Ordering::SeqCst)
        } else {
            self.stats_cb.fetch_add(5, Ordering::SeqCst) + 5
        };
        Some(ptt_platform::WriterStats {
            callbacks: cb,
            underruns: self.stats_underruns.load(Ordering::SeqCst),
            cb_age_ms: (cb > 0).then_some(if stalled { 900 } else { 3 }),
            rate_hz: 48_000,
            channels: 2,
        })
    }
}

pub struct CollectOpener {
    pub w: Arc<CollectWriter>,
    pub opens: AtomicUsize,
    /// 置位后 `open` 报设备丢失（模拟虚拟麦写不进去，live 名额泄漏回归用）。
    pub fail: AtomicBool,
}

impl VirtualMicOpener for CollectOpener {
    fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(PlatformError::DeviceLost);
        }
        Ok(self.w.clone())
    }
}

pub struct Rig {
    pub root: Root,
    pub events: Arc<Mutex<Vec<Outbound>>>,
    pub writer: Arc<CollectWriter>,
    pub opener: Arc<CollectOpener>,
    /// 自己耳机（默认输出）写入端：演练监听与旁听朗读共用（T-0056）。
    pub hp_writer: Arc<CollectWriter>,
    /// 耳机输出打开端：`fail` 可模拟云端译音写设备失败（票 06 `E_LINK_AUDIO`）。
    pub hp_opener: Arc<CollectOpener>,
    pub mock: MockHandles,
    pub srv: MockServer,
    pub _svc: PlatformServices,
    pub _tmp: Option<tempfile::TempDir>,
}

/// 装配前初始化钩子（票 23：术语表真值在会话库，云腿在 `compose` 时快照，须在装配前播种）。
pub type BeforeCompose = Arc<dyn Fn(&Services) + Send + Sync>;
/// 装配前对 mock 平台做的最后一次初始化（票 16：播种输入设备与系统默认输入）。
pub type BeforeComposeMock = Arc<dyn Fn(&MockHandles) + Send + Sync>;

pub struct Opts {
    pub asr_text: &'static str,
    pub asr_lang: &'static str,
    /// 预置一个占用 ⌃⌥2 的外部注册（制造热键冲突）。
    pub conflict_phrase_2: bool,
    pub patch: serde_json::Value,
    /// 自定义识别引擎工厂（缺省 = 恒返回 `asr_text` 的 `ConstAsr`）。
    pub asr: Option<Arc<dyn AsrFactory>>,
    /// 自定义 VAD 工厂（缺省 = `EnergyVadFactory`；A3 噪声门用例需要更低的触发阈值）。
    pub vad: Option<Arc<dyn VadFactory>>,
    /// 说话人标注器（缺省 = 不标注；AC-03 用延迟标注入例验证定稿不等标注）。
    pub tagger: Option<Arc<dyn SpeakerTagger>>,
    /// 草稿（流式）工厂（缺省 = 无草稿通道）。
    pub draft: Option<Arc<dyn ptt_app::listen::ports::DraftFactory>>,
    /// 与草稿工厂共享的运行时调参（缺省自建一个；`compose` 会绑定真实读数）。
    pub tune: Option<Arc<ptt_app::listen::draft::RuntimeTune>>,
    /// 全新安装：不预置翻译后端/密钥，配置保持出厂默认（“空配置、无 key”）。
    pub bare: bool,
    /// 真实临时 config 目录（票 12：`ConfigService::open` 落盘，模拟首启/重启）；`None` = 仅内存。
    /// 给本字段时按 `bare` 处理（不预置后端与 `onboarding.done`）。
    pub config_dir: Option<PathBuf>,
    /// 模型根目录（缺省 = 不存在的路径）。
    pub model_root: Option<PathBuf>,
    /// 应用数据目录（缺省 = 无；TTS 日志等在这里）。
    pub data_dir: Option<PathBuf>,
    /// 装配前就把麦克风权限置为已授予（让缺项横幅的“权限”优先级不盖住“模型”）。
    pub grant_mic: bool,
    /// 本机硬件（决定克隆声是否启用；缺省 = 16GB Apple 芯片 = A 档）。
    pub hardware: ptt_capability::HardwareInfo,
    /// 打开自测自动触发（G27）。缺省关闭：自动自测的翻译往返会打到各用例的假翻译接口上，干扰它们按请求内容/次数的断言；
    /// 只有专测自动触发的用例（e2e_wiring_selftest_fix.rs）打开。
    pub auto_selftest: bool,
    /// 平台能力表改用**真实** `platform::services().caps`（其余服务仍是 mock，免得测试去注册真实全局热键/碰系统音频）。
    pub real_caps: bool,
    /// 云端腿连接器工厂（卡 04b 装配测试注入假传输；缺省 = 不建云腿，生产 = WebSocket）。
    pub cloud_connector: Option<ptt_app::composition::cloud::ConnectorMaker>,
    /// 假翻译接口的固定回复正文（缺省 `"Translated text"`）；票 10 用它回 `{translation, fixes}` JSON。
    pub translate_reply: Option<&'static str>,
    /// 假翻译接口的回复延迟（缺省立即回复）；票 16 用它制造“睡前翻译仍在途”。
    pub translate_delay: Option<Duration>,
    /// 装配前对服务做的最后一次初始化（例如把术语写进会话库；云腿在 `compose` 时快照词表）。
    pub before_compose: Option<BeforeCompose>,
    /// 装配前对 mock 平台做的最后一次初始化（票 16：播种输入设备与系统默认输入）。
    pub before_compose_mock: Option<BeforeComposeMock>,
}

pub fn hw(chip: ptt_capability::Chip, gb: u64) -> ptt_capability::HardwareInfo {
    ptt_capability::HardwareInfo {
        chip,
        cores: 8,
        ram_bytes: gb << 30,
        os: ptt_capability::OsVersion::MIN_SUPPORTED,
    }
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            asr_text: "大家好我们开始开会",
            asr_lang: "zh",
            conflict_phrase_2: false,
            patch: json!({}),
            asr: None,
            vad: None,
            tagger: None,
            draft: None,
            tune: None,
            bare: false,
            config_dir: None,
            model_root: None,
            data_dir: None,
            grant_mic: false,
            hardware: hw(ptt_capability::Chip::AppleSilicon, 16),
            real_caps: false,
            auto_selftest: false,
            cloud_connector: None,
            translate_reply: None,
            translate_delay: None,
            before_compose: None,
            before_compose_mock: None,
        }
    }
}

/// 按音频内容挑文本的识别引擎：均值接近 0（会议系统声音的正弦）→ 对方文本；明显为正（测试里麦克风送的常数 0.3）→ 我的文本。
/// 让旁听与发言在同一个工厂下说出不同的话（避免被串音检测当成同一句）。
pub struct MeanAsr {
    pub sys: &'static str,
    pub mic: &'static str,
}

pub struct MeanEngine {
    pub sys: &'static str,
    pub mic: &'static str,
}

impl ListenAsr for MeanEngine {
    fn transcribe(&mut self, pcm: &[f32], _sr: u32) -> Result<AsrOut, ptt_asr::AsrError> {
        // 只对非零样本取均值：发言识别前会补零到 1.25s（audio-pipeline §2c），零样本不得拉低麦克风常数的均值。
        let nz = pcm.iter().filter(|s| **s != 0.0).count().max(1);
        let mean = pcm.iter().sum::<f32>() / nz as f32;
        let (text, lang) = if mean > 0.15 {
            (self.mic, "<|zh|>")
        } else {
            (self.sys, "<|en|>")
        };
        Ok(AsrOut {
            text: text.into(),
            lang: Some(lang.to_string()),
        })
    }
}

impl AsrFactory for MeanAsr {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        Ok(Box::new(MeanEngine {
            sys: self.sys,
            mic: self.mic,
        }))
    }
}

/// 可开关的识别引擎工厂：模型“缺失”时 `create` 失败，补齐后成功（模拟用户在设置里下载完模型）。
pub struct SwitchAsr {
    pub present: Arc<AtomicBool>,
}

impl AsrFactory for SwitchAsr {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        if self.present.load(Ordering::SeqCst) {
            Ok(Box::new(LangAsr {
                text: "Hello everyone this meeting starts now".into(),
                lang: "en",
            }))
        } else {
            Err(ptt_asr::AsrError::ModelUnavailable("missing".into()))
        }
    }
}

pub fn ok_body(text: &str) -> String {
    json!({
        "id": "x", "object": "chat.completion", "model": "m-1",
        "choices": [{"index": 0, "finish_reason": "stop",
            "message": {"role": "assistant", "content": text}}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8}
    })
    .to_string()
}

pub async fn rig(o: Opts) -> Rig {
    // 本地假翻译接口（真实 genai 后端打它）。
    let srv = MockServer::start().await;
    let reply = o.translate_reply.unwrap_or("Translated text");
    let template =
        ResponseTemplate::new(200).set_body_raw(ok_body(reply).into_bytes(), "application/json");
    let template = match o.translate_delay {
        Some(d) => template.set_delay(d),
        None => template,
    };
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(template)
        .mount(&srv)
        .await;

    let (mut svc, mock) = mock::build();
    // 票 16：发送前置门要求同传箱麦克风已装（否则任何送出都被拦在虚拟麦门）。
    // e2e 夹具默认“已安装”；要测“未安装”的用例自己在 compose 前 `set_state(Missing)`。
    mock.vmic.set_state(ptt_platform::VmicState::Present {
        device_id: ptt_platform::DeviceId("vmic".into()),
    });
    if o.real_caps {
        svc.caps = ptt_app::platform::services().caps.clone();
    }
    if o.grant_mic {
        mock.perms
            .set_state(PermKind::Microphone, PermState::Granted);
    }
    if let Some(hook) = &o.before_compose_mock {
        hook(&mock);
    }
    if o.conflict_phrase_2 {
        svc.hotkey
            .register(
                HotkeyId(999),
                ptt_platform::hotkey_logic::quick_phrase_combo(2).unwrap(),
            )
            .unwrap();
    }
    // 全新安装用例给一个真实的（空）应用数据目录，行为与正式安装一致；其余用例沿用全内存装配。
    // 票 12：`config_dir` 给定时配置真实落盘（临时目录），用于首启写回/重启读回断言。
    let fresh = o.bare || o.config_dir.is_some();
    let tmp = fresh.then(|| tempfile::tempdir().unwrap());
    // 夹具也注入一份唯一模型根（与生产同一条解析：`PTT_MODELS_DIR` > 数据目录 > 开发缓存）。
    // 显式 `Opts.model_root` 时整份替换，供给/自测/横幅/TTS 共用这一份。
    let model_roots = match &o.model_root {
        Some(p) => ModelRoots::new(p.clone()),
        None => ptt_app::composition::model_roots::for_app(None, None),
    };
    let services = match (&o.config_dir, &tmp) {
        (Some(dir), _) => Services::with_model_roots(
            model_roots.clone(),
            ptt_app::composition::config_svc::ConfigService::open(dir)
                .expect("临时 config 目录应可打开"),
            Box::new(ptt_store::MemoryStore::new()),
            tmp.as_ref().map(|d| d.path().to_path_buf()),
            None,
        ),
        (None, Some(d)) => Services::with_model_roots(
            model_roots.clone(),
            ptt_app::composition::config_svc::ConfigService::memory(),
            Box::new(ptt_store::MemoryStore::new()),
            Some(d.path().to_path_buf()),
            None,
        ),
        (None, None) => Services::with_model_roots(
            model_roots.clone(),
            ptt_app::composition::config_svc::ConfigService::memory(),
            Box::new(ptt_store::MemoryStore::new()),
            None,
            None,
        ),
    };
    if !fresh {
        services
            .config
            .set_patch(&json!({
                "llm": {
                    "backends": {"mock": {
                        "kind": "openai_compat",
                        "base_url": format!("{}/v1/", srv.uri()),
                        "model": "m-1",
                        "api_key": "sk-test-not-a-real-key"
                    }},
                    "tasks": {
                        "translate": {"primary": "mock", "mode": "cloud"},
                        "minutes": {"enabled": false},
                        "background": {"enabled": false}
                    }
                },
                // 票 14：文字翻译按 `link.<dir>.scheme` 分派，schema 默认 `local`（纯本地，不碰 mock 云端接口）。
                // 这批 wiring 用例验证的是云端文字路由/翻译 mock 链路，显式选 `text` 才打到下面的假翻译接口；
                // 纯本地用例经 `Opts.patch` 自己改回 `local` 并配 `llm.local.*`。
                "link": {"listen": {"scheme": "text"}, "speak": {"scheme": "text"}},
                "speak": {"undo_window_ms": 0},
                "listen": {"output": "subtitle"}
            }))
            .unwrap();
    }
    // 原声直通（U7）默认 auto 会让会话期间麦克风常开；与直通无关的用例沿用“按住才开麦”的断言，
    // 所以夹具默认把它关掉。向导已完成（`onboarding.done=true`）：向导未完成时直通按 Off、旁听不起（F5），夹具模拟“用过之后”的常态。发言方式沿用“按键翻译”（全新安装默认是 off，V2 G01；要测 off 的用例经 `Opts.patch` 显式设回）。直通用例（e2e_wiring_passthrough.rs）经 `Opts.patch` 显式设回 auto/on。
    services
        .config
        .set_patch(
            &json!({"speak": {"passthrough": "off", "mode": "hold"}, "onboarding": {"done": true}}),
        )
        .unwrap();
    if !o.patch.as_object().is_none_or(serde_json::Map::is_empty) {
        services.config.set_patch(&o.patch).unwrap();
    }
    // 装配前最后一次初始化（票 23：术语表真值在会话库，云腿在 compose 时快照）。
    if let Some(hook) = &o.before_compose {
        hook(&services);
    }

    let writer = Arc::new(CollectWriter::default());
    let opener = Arc::new(CollectOpener {
        w: writer.clone(),
        opens: AtomicUsize::new(0),
        fail: AtomicBool::new(false),
    });
    let hp_writer = Arc::new(CollectWriter::default());
    let hp_opener = Arc::new(CollectOpener {
        w: hp_writer.clone(),
        opens: AtomicUsize::new(0),
        fail: AtomicBool::new(false),
    });
    let events: Arc<Mutex<Vec<Outbound>>> = Arc::new(Mutex::new(Vec::new()));
    let (e1, e2) = (events.clone(), events.clone());
    let output = Arc::clone(&svc.output);
    let default_in = Arc::clone(&mock.default_input);
    let root = compose(RootDeps {
        platform: &svc,
        engines: Engines {
            asr: o.asr.clone().unwrap_or_else(|| {
                Arc::new(ConstAsr {
                    text: o.asr_text,
                    lang: o.asr_lang,
                })
            }),
            vad: o.vad.clone().unwrap_or_else(|| Arc::new(EnergyVadFactory)),
            draft: o.draft.clone(),
            tune: o.tune.clone().unwrap_or_default(),
            tagger: o.tagger.clone(),
            listen_voice: None,
            vmic: opener.clone(),
            headphone: hp_opener.clone(),
            headphone_pref: Arc::new(std::sync::RwLock::new(Default::default())),
            cloud_connector: o.cloud_connector.clone(),
        },
        device_feed: DeviceFeed {
            inventory: Arc::new(move || {
                output.list_devices().ok().map(|devices| {
                    ptt_platform::device_events::DeviceInventory {
                        devices,
                        // 票 16：mock 的系统默认输入（测试可经 `before_compose_mock` / `mock` 播种）。
                        default_input: default_in.current(),
                        default_output: None,
                    }
                })
            }),
            rates: None,
        },
        tts: TtsLayout {
            resource_dir: None,
            data_dir: o.data_dir.clone(),
            model_roots: model_roots.clone(),
        },
        hardware: o.hardware,
        emit: Emit {
            applied: Arc::new(move |a| e1.lock().unwrap().extend(a.events.iter().cloned())),
            out: Arc::new(move |ev| e2.lock().unwrap().push(ev.clone())),
        },
        rt: tokio::runtime::Handle::current(),
        services,
    });
    if !o.auto_selftest {
        if let Some(t) = root.state.services().auto_selftest.get() {
            t.set_enabled(false);
        }
    }
    Rig {
        root,
        events,
        writer,
        opener,
        hp_writer,
        hp_opener,
        mock,
        srv,
        _svc: svc,
        _tmp: tmp,
    }
}

impl Rig {
    pub fn events(&self) -> Vec<Outbound> {
        self.events.lock().unwrap().clone()
    }

    pub fn has(&self, f: impl Fn(&Outbound) -> bool) -> bool {
        self.events.lock().unwrap().iter().any(f)
    }

    pub async fn wait(&self, f: impl Fn(&Outbound) -> bool) -> bool {
        wait_until(8, || self.has(&f)).await
    }

    pub fn speak_phase(&self, p: PhaseDto) -> impl Fn(&Outbound) -> bool {
        move |o| matches!(o, Outbound::State(e) if e.chain == ChainTag::Speak && e.data.state == p)
    }

    /// 发言链路最近一次相位事件。
    pub fn last_speak_phase(&self) -> Option<PhaseDto> {
        self.events().iter().rev().find_map(|o| match o {
            Outbound::State(e) if e.chain == ChainTag::Speak => Some(e.data.state),
            _ => None,
        })
    }

    /// 等发言链路**最近一次**相位回到空闲，再留出按键去抖间隔（避免紧接着的下一次按下被 PttTracker 当成抖动）。
    pub async fn settle_idle(&self) {
        assert!(
            wait_until(8, || self.last_speak_phase() == Some(PhaseDto::Idle)).await,
            "发言链路应回到空闲"
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    /// 经 mock 平台把音频当成“会议系统声音”送入（100ms 一帧）。
    pub async fn play_meeting(&self, samples: &[f32]) {
        for chunk in samples.chunks(1_600) {
            self.mock.capture.push_frame(AudioFrame {
                samples: Arc::from(chunk.to_vec()),
                sample_rate: 16_000,
                channels: 1,
                ts_mono_ns: 0,
                source: FrameSource::SystemMix,
            });
            tokio::task::yield_now().await;
        }
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    /// 同室收音（票 A2）：经 mock 平台把 16kHz 单声道音频当成“房间麦”送入。
    pub async fn play_room_meeting(&self, samples: &[f32]) {
        for chunk in samples.chunks(1_600) {
            let delivered = self.mock.room_mic.push_frame(AudioFrame {
                samples: Arc::from(chunk.to_vec()),
                sample_rate: 16_000,
                channels: 1,
                ts_mono_ns: 0,
                source: FrameSource::Mic,
            });
            assert!(delivered, "房间麦未开，帧被丢弃");
        }
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    /// 按住说话 `ms` 毫秒（真实时间）：热键按下 → 等发言 actor 进入录音 → 平台麦克风被打开（W8：按住才开）→
    /// 经 mock 麦克风持续出帧（走真实的 `MicPump` → `Input::MicFrame`）→ 松开 → 麦克风必须关闭。
    pub async fn hold_and_speak(&self, ms: u64) {
        self.hold_with_levels(&vec![0.3; usize::try_from(ms / 100).unwrap()])
            .await;
    }

    /// 同 `hold_and_speak`，但每 100ms 的麦克风电平由 `levels` 指定（0.3 = 说话，0.0 = 停顿）：用来造“说话—停顿—说话”的录音。
    pub async fn hold_with_levels(&self, levels: &[f32]) {
        assert!(!self.mock.mic.is_active(), "未按键不得开麦");
        let before = self
            .events()
            .iter()
            .filter(|o| matches!(o, Outbound::State(e) if e.chain == ChainTag::Speak && e.data.state == PhaseDto::Capturing))
            .count();
        assert!(self.mock.hotkey.press(HK_HOLD, 0), "⌃⌥Return 必须已注册");
        assert!(
            wait_until(5, || {
                self.events()
                    .iter()
                    .filter(|o| matches!(o, Outbound::State(e) if e.chain == ChainTag::Speak && e.data.state == PhaseDto::Capturing))
                    .count()
                    > before
            })
            .await,
            "按下后发言链路应进入录音"
        );
        assert!(
            wait_until(5, || self.mock.mic.is_active()).await,
            "进入录音后平台麦克风应被打开"
        );
        for level in levels {
            assert!(
                self.mock.mic.push_samples(vec![*level; 1_600]),
                "采集开着才有帧"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(self.mock.hotkey.release(HK_HOLD, 0));
        assert!(
            wait_until(5, || !self.mock.mic.is_active()).await,
            "松开后必须关麦"
        );
    }

    pub fn confirm_requests(&self) -> Vec<ptt_app::ipc_events::ConfirmRequestEvent> {
        self.events()
            .into_iter()
            .filter_map(|o| match o {
                Outbound::Ui(UiOut::ConfirmRequest(e)) => Some(e),
                _ => None,
            })
            .collect()
    }

    pub fn shutdown(&self) {
        self.root.shutdown();
    }
}

pub fn is_lock(locked: bool) -> impl Fn(&Outbound) -> bool {
    move |o| matches!(o, Outbound::OutputLock(e) if e.data.locked == locked)
}

// ═════════════════════════════════════════════════════════════════════════════════════════════
// P4：「整个 app 一打开就能用」端到端补强。每条用例的“能真失败”点写在用例注释里（改反哪条接线会变红）。
// ═════════════════════════════════════════════════════════════════════════════════════════════

impl Rig {
    /// 命令层会把 `Applied` 发给前端；测试里直接调 `AppState` 的方法，要手动补上这一步。
    pub fn emit_applied(&self, a: &Applied) {
        self.events.lock().unwrap().extend(a.events.iter().cloned());
    }

    pub fn finals(&self) -> Vec<ptt_app::ipc_events::SubtitleFinalData> {
        self.events()
            .into_iter()
            .filter_map(|o| match o {
                Outbound::Ui(UiOut::SubtitleFinal(e)) => Some(e.data),
                _ => None,
            })
            .collect()
    }

    pub fn listen_finals(&self) -> Vec<ptt_app::ipc_events::SubtitleFinalData> {
        self.finals()
            .into_iter()
            .filter(|f| f.chain == ChainTag::Listen)
            .collect()
    }

    pub fn patches(&self) -> Vec<ptt_app::ipc_events::SubtitlePatchData> {
        self.events()
            .into_iter()
            .filter_map(|o| match o {
                Outbound::Ui(UiOut::SubtitlePatch(e)) => Some(e.data),
                _ => None,
            })
            .collect()
    }

    /// 第 `from` 个事件之后出现的错误事件（`from` = 动作前的 `events().len()`，用来排除启动期的旧事件）。
    pub fn errors_since(&self, from: usize) -> Vec<ptt_app::ipc::AppErrorDto> {
        self.events()
            .into_iter()
            .skip(from)
            .filter_map(|o| match o {
                Outbound::Error(e) => Some(e.data),
                _ => None,
            })
            .collect()
    }

    pub fn has_error(&self, from: usize, code: &str) -> bool {
        self.errors_since(from).iter().any(|e| e.code == code)
    }

    /// 会话库里某链路的句子（原文，译文）。
    pub fn rows(&self, sid: u64, chain: ptt_store::ChainKind) -> Vec<(String, Option<String>)> {
        self.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(i64::try_from(sid).unwrap())
            .into_iter()
            .filter(|u| u.chain == chain)
            .map(|u| (u.raw, u.translated))
            .collect()
    }

    pub fn listen_phase(&self) -> PhaseDto {
        self.root.state.snapshot().state.listen
    }

    pub fn speak_phase_now(&self) -> PhaseDto {
        self.root.state.snapshot().state.speak
    }

    /// 开会并等采集真的起来。返回会话 id。
    pub async fn start_meeting(&self) -> u64 {
        let (sid, a) = self.root.state.session_start().unwrap();
        self.emit_applied(&a);
        assert!(
            wait_until(5, || self.mock.capture.is_active()).await,
            "开始旁听后采集应启动"
        );
        sid
    }

    /// 会议里“对方说了一句”。
    pub async fn peer_says_one_sentence(&self) {
        self.play_meeting(&tone_stream(1, 1000, 1000)).await;
    }
}

pub fn ok_json_reply(text: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(ok_body(text).into_bytes(), "application/json")
}
