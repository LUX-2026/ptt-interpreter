//! 电平与"检测到你的声音"（V2 G09 `audio_levels` + G49 `mic_voiced`，spec/ipc/15）。
//!
//! 一个 [`LevelMeter`] 同时服务两个事件，保证两者**同一后端判定**：
//! - `voiced_recent` = 最近 [`VOICED_HOLD_MS`]（2 秒）内有麦克风帧的 RMS ≥ [`VOICE_DBFS`]；前端不自算、不闩锁；
//! - `mic_voiced{voiced,at_ms}` 是 `voiced_recent` 的**边沿**：上沿在检测到声音的那一帧立即发，下沿 = 静默满 2 秒后由周期 `tick` 发；
//!   不依赖任何订阅（菜单头/悬浮球用）。
//!
//! 电平只来自两处：麦克风帧（[`LevelMeter::feed_mic`]，由 `PassEngine::on_frame` 喂）与虚拟麦的一切写入
//! （[`MeteredSink`] 包在唯一写入端外，直通原声与译音都经过它）。事件载荷只含 dBFS/布尔/枚举，**不含任何音频或文本内容**。
//! 订阅按窗口 label 计数（`levels_watch`），无订阅时 [`LevelsPump::poll`] 不产出帧；窗口销毁由 `windows::open` 的钩子调用
//! [`LevelMeter::drop_window`]。节流 ≤8Hz 在 [`LevelsPump`] 内实现（时钟可注入，便于虚拟时间测试）。

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use ptt_platform::OutFormat;

use super::ctrl::NowFn;
use super::logic::PassState;
use crate::speak::ports::{SpeakError, VirtualMicSink};

/// 电平下限（静音/无数据）。
pub const FLOOR_DBFS: f32 = -120.0;
/// 判定"有人声"的帧 RMS 门限（初值，待真机标定；办公室底噪通常 < -55）。
pub const VOICE_DBFS: f32 = -45.0;
/// `voiced_recent` 保持时长（07 §A0：最近 2 秒）。
pub const VOICED_HOLD_MS: u64 = 2_000;
/// 超过这个时长没有新电平数据 → 读作 `FLOOR_DBFS`（麦克风关了/没有帧）。
pub const STALE_MS: u64 = 400;
/// `audio_levels` 最小发送间隔（≤8Hz）。
pub const MIN_EMIT_GAP_MS: u64 = 125;

/// 帧 RMS（dBFS，限幅到 `[FLOOR_DBFS, 0]`；空/非有限 = 下限）。
pub fn rms_dbfs(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return FLOOR_DBFS;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    let rms = (sum / samples.len() as f64).sqrt();
    if !rms.is_finite() || rms <= 0.0 {
        return FLOOR_DBFS;
    }
    (20.0 * rms.log10()).clamp(f64::from(FLOOR_DBFS), 0.0) as f32
}

/// `sending`：当前送进虚拟麦的是什么（随直通/译音切换）。
pub const fn sending_of(s: PassState) -> &'static str {
    match s {
        PassState::Passing => "orig",
        PassState::Translating => "tr",
        PassState::Off(_) | PassState::Paused(_) => "none",
    }
}

/// 边沿回调：`voiced` 新值。在边沿锁内调用，**回调里不得再调用本表**。
pub type VoicedNotify = Arc<dyn Fn(bool) + Send + Sync>;

/// 一次 `audio_levels` 载荷（未加信封）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelsFrame {
    pub mic_dbfs: f32,
    pub out_dbfs: f32,
    pub voiced_recent: bool,
    pub sending: &'static str,
}

/// 排队中真实音频的最大估计毫秒（略大于虚拟麦写入端环缓冲 ≈ 0.5s，见 `platform-macos` `VmicWriter::new`）。
const MAX_QUEUED_MS: u64 = 600;

pub struct LevelMeter {
    now: NowFn,
    mic_bits: AtomicU32,
    out_bits: AtomicU32,
    /// `毫秒 + 1`；0 = 从未。
    mic_at: AtomicU64,
    out_at: AtomicU64,
    /// 已写进虚拟麦、按时长折算“预计播到哪一刻”的墙钟毫秒（N-863：译音领先写入时，底噪线程不得插进去）。
    out_until: AtomicU64,
    voice_at: AtomicU64,
    /// 已发出的 voiced 边沿状态（与回调同锁，保证边沿顺序）。
    edge: Mutex<bool>,
    on_voiced: RwLock<Option<VoicedNotify>>,
    watchers: Mutex<BTreeSet<String>>,
}

impl LevelMeter {
    pub fn new(now: NowFn) -> Arc<Self> {
        Arc::new(Self {
            now,
            mic_bits: AtomicU32::new(FLOOR_DBFS.to_bits()),
            out_bits: AtomicU32::new(FLOOR_DBFS.to_bits()),
            mic_at: AtomicU64::new(0),
            out_at: AtomicU64::new(0),
            out_until: AtomicU64::new(0),
            voice_at: AtomicU64::new(0),
            edge: Mutex::new(false),
            on_voiced: RwLock::new(None),
            watchers: Mutex::new(BTreeSet::new()),
        })
    }

    /// 绑定 `mic_voiced` 边沿回调（组合根绑一次）。
    pub fn bind_voiced(&self, n: VoicedNotify) {
        *self
            .on_voiced
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(n);
    }

    /// 麦克风帧（任意线程，热路径：一次遍历 + 几个原子写）。
    pub fn feed_mic(&self, samples: &[f32]) {
        let now = (self.now)();
        let db = rms_dbfs(samples);
        self.mic_bits.store(db.to_bits(), Ordering::Release);
        self.mic_at.store(now.saturating_add(1), Ordering::Release);
        if db >= VOICE_DBFS {
            self.voice_at
                .store(now.saturating_add(1), Ordering::Release);
        }
        self.sync_edge();
    }

    /// 写进虚拟麦的样本（直通原声与译音共用，见 [`MeteredSink`]）。
    pub fn feed_out(&self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let now = (self.now)();
        self.out_bits
            .store(rms_dbfs(samples).to_bits(), Ordering::Release);
        self.out_at.store(now.saturating_add(1), Ordering::Release);
    }

    /// 同 [`Self::feed_out`]，并记入这段样本的播放时长 `dur_ms`：写入端领先播放头写入时（译音领先量，N-863），
    /// 已写入但尚未播完的部分由 [`Self::ms_queued`] 反映；底噪线程据此不往缓冲里插块。
    pub fn feed_out_dur(&self, samples: &[f32], dur_ms: u64) {
        if samples.is_empty() {
            return;
        }
        self.feed_out(samples);
        let now = (self.now)();
        let mut cur = self.out_until.load(Ordering::Acquire);
        loop {
            // 虚拟麦写入端环缓冲只有约 0.5s：写得再快，排队的真实音频也不可能超过它（多出的已被丢弃/拒收）。
            // 不封顶的话，一次性写入长音频（或写失败）会让底噪线程让路到“按总时长”那么久，空闲底噪迟迟不出（N-940）。
            let next = cur
                .max(now)
                .saturating_add(dur_ms)
                .min(now.saturating_add(MAX_QUEUED_MS));
            match self.out_until.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    /// 已写入虚拟麦、按时长估算尚未播完的毫秒数（0 = 缓冲里没有真实音频）。
    pub fn ms_queued(&self) -> u64 {
        self.out_until
            .load(Ordering::Acquire)
            .saturating_sub((self.now)())
    }

    /// 打断/清空写入端后：已排队的音频作废。
    pub fn clear_queued(&self) {
        self.out_until.store(0, Ordering::Release);
    }

    /// 麦克风电平（dBFS）；超过 [`STALE_MS`] 没有帧（麦克风没开）= `None`（与"数字全零 = -120"区分，自测阶段①用）。
    pub fn mic_fresh_dbfs(&self) -> Option<f32> {
        let t = self.mic_at.load(Ordering::Acquire);
        if t == 0 || (self.now)().saturating_sub(t - 1) > STALE_MS {
            None
        } else {
            Some(f32::from_bits(self.mic_bits.load(Ordering::Acquire)))
        }
    }

    /// 距最近一次**真实**写入虚拟麦（非空样本，经 [`MeteredSink`]）的毫秒；从未写过 = `None`。底噪线程据此判断"空闲"。
    pub fn ms_since_out(&self) -> Option<u64> {
        let t = self.out_at.load(Ordering::Acquire);
        (t != 0).then(|| (self.now)().saturating_sub(t - 1))
    }

    fn fresh_db(&self, bits: &AtomicU32, at: &AtomicU64, now: u64) -> f32 {
        let t = at.load(Ordering::Acquire);
        if t == 0 || now.saturating_sub(t - 1) > STALE_MS {
            FLOOR_DBFS
        } else {
            f32::from_bits(bits.load(Ordering::Acquire))
        }
    }

    /// 最近 2 秒内有人声（后端判定，唯一出处）。
    pub fn voiced_recent(&self) -> bool {
        let t = self.voice_at.load(Ordering::Acquire);
        t != 0 && (self.now)().saturating_sub(t - 1) < VOICED_HOLD_MS
    }

    /// 把当前判定与已发边沿对账，变了就回调一次（上沿/下沿同一入口，保证与 `voiced_recent` 一致）。
    pub fn sync_edge(&self) {
        let mut g = self.edge.lock().unwrap_or_else(PoisonError::into_inner);
        let v = self.voiced_recent();
        if v == *g {
            return;
        }
        *g = v;
        let cb = self
            .on_voiced
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(cb) = cb {
            cb(v);
        }
    }

    /// 周期推进（下沿靠它：静默满 2 秒后没有新帧来触发）。
    pub fn tick(&self) {
        self.sync_edge();
    }

    pub fn snapshot(&self, sending: &'static str) -> LevelsFrame {
        let now = (self.now)();
        LevelsFrame {
            mic_dbfs: self.fresh_db(&self.mic_bits, &self.mic_at, now),
            out_dbfs: self.fresh_db(&self.out_bits, &self.out_at, now),
            voiced_recent: self.voiced_recent(),
            sending,
        }
    }

    /// `levels_watch{on}`：按窗口 label 计数（同一窗口重复 on 只算一个）。
    pub fn watch(&self, label: &str, on: bool) {
        let mut g = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
        if on {
            g.insert(label.to_owned());
        } else {
            g.remove(label);
        }
    }

    /// 窗口关闭即自动 off。
    pub fn drop_window(&self, label: &str) {
        self.watch(label, false);
    }

    pub fn watchers(&self) -> usize {
        self.watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// `audio_levels` 的发送节流：只在有订阅者时产出，且 ≤8Hz。
pub struct LevelsPump {
    meter: Arc<LevelMeter>,
    last_emit: Mutex<Option<u64>>,
}

impl LevelsPump {
    pub fn new(meter: Arc<LevelMeter>) -> Self {
        Self {
            meter,
            last_emit: Mutex::new(None),
        }
    }

    /// 周期调用（组合根约每 130ms 一次）：先推进 voiced 下沿，再按需产出一帧。
    pub fn poll(&self, state: PassState) -> Option<LevelsFrame> {
        self.meter.tick();
        let mut last = self
            .last_emit
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.meter.watchers() == 0 {
            *last = None;
            return None;
        }
        let now = (self.meter.now)();
        if last.is_some_and(|t| now.saturating_sub(t) < MIN_EMIT_GAP_MS) {
            return None;
        }
        *last = Some(now);
        Some(self.meter.snapshot(sending_of(state)))
    }
}

/// 包在虚拟麦唯一写入端外的电平计：直通原声与译音出口共用它，`out_dbfs` 因此是"实际送进会议的"电平。
pub struct MeteredSink {
    inner: Arc<dyn VirtualMicSink>,
    meter: Arc<LevelMeter>,
}

impl MeteredSink {
    pub fn new(inner: Arc<dyn VirtualMicSink>, meter: Arc<LevelMeter>) -> Self {
        Self { inner, meter }
    }
}

impl VirtualMicSink for MeteredSink {
    fn format(&self) -> OutFormat {
        self.inner.format()
    }
    fn write(&self, interleaved: &[f32]) -> Result<(), SpeakError> {
        let f = self.inner.format();
        let frames = interleaved.len() / usize::from(f.channels.max(1));
        let dur_ms = frames as u64 * 1000 / u64::from(f.sample_rate.max(1));
        self.meter.feed_out_dur(interleaved, dur_ms);
        self.inner.write(interleaved)
    }
    fn clear(&self) {
        self.meter.clear_queued();
        self.inner.clear();
    }
    fn end_utterance(&self) {
        self.inner.end_utterance();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::speak::passthrough::PassReason;
    use std::sync::atomic::AtomicBool;

    fn clock() -> (Arc<AtomicU64>, NowFn) {
        let t = Arc::new(AtomicU64::new(1_000));
        let t2 = Arc::clone(&t);
        (t, Arc::new(move || t2.load(Ordering::SeqCst)))
    }

    const LOUD: [f32; 4] = [0.1, -0.1, 0.1, -0.1]; // -20 dBFS
    const QUIET: [f32; 4] = [0.0005, -0.0005, 0.0005, -0.0005]; // ≈ -66 dBFS

    #[test]
    fn rms_dbfs_levels_and_edge_cases() {
        assert!((rms_dbfs(&LOUD) + 20.0).abs() < 0.1);
        assert_eq!(rms_dbfs(&[]), FLOOR_DBFS);
        assert_eq!(rms_dbfs(&[0.0; 8]), FLOOR_DBFS);
        assert_eq!(rms_dbfs(&[f32::NAN]), FLOOR_DBFS);
        assert_eq!(rms_dbfs(&[1.0; 4]), 0.0);
    }

    #[test]
    fn sending_follows_pass_state() {
        assert_eq!(sending_of(PassState::Passing), "orig");
        assert_eq!(sending_of(PassState::Translating), "tr");
        assert_eq!(sending_of(PassState::Paused(PassReason::Muted)), "none");
        assert_eq!(sending_of(PassState::Off(None)), "none");
    }

    #[test]
    fn no_watcher_no_frames_then_at_most_8hz() {
        let (t, now) = clock();
        let m = LevelMeter::new(now);
        let p = LevelsPump::new(Arc::clone(&m));
        for _ in 0..50 {
            m.feed_mic(&LOUD);
            t.fetch_add(10, Ordering::SeqCst);
            assert_eq!(p.poll(PassState::Passing), None, "无订阅不发");
        }
        m.watch("overlay", true);
        m.watch("overlay", true); // 同窗口重复 on 只算一个
        assert_eq!(m.watchers(), 1);
        let mut n = 0;
        let start = t.load(Ordering::SeqCst);
        while t.load(Ordering::SeqCst) < start + 1_000 {
            m.feed_mic(&LOUD);
            if p.poll(PassState::Passing).is_some() {
                n += 1;
            }
            t.fetch_add(5, Ordering::SeqCst);
        }
        assert!((7..=8).contains(&n), "1 秒内 {n} 帧，应 ≤8Hz");
        // 窗口关闭即 off：不再发
        m.drop_window("overlay");
        t.fetch_add(500, Ordering::SeqCst);
        assert_eq!(p.poll(PassState::Passing), None);
        // 重新订阅后第一帧立即可发（不被旧节流时刻挡住）
        m.watch("main", true);
        assert!(p.poll(PassState::Translating).is_some());
    }

    #[test]
    fn frame_carries_levels_and_sending_only() {
        let (t, now) = clock();
        let m = LevelMeter::new(now);
        let p = LevelsPump::new(Arc::clone(&m));
        m.watch("w", true);
        m.feed_mic(&LOUD);
        m.feed_out(&LOUD);
        let f = p.poll(PassState::Translating).unwrap();
        assert!((f.mic_dbfs + 20.0).abs() < 0.1 && (f.out_dbfs + 20.0).abs() < 0.1);
        assert!(f.voiced_recent);
        assert_eq!(f.sending, "tr");
        // 数据过期（麦克风关了）→ 读作下限
        t.fetch_add(STALE_MS + 1, Ordering::SeqCst);
        let f = m.snapshot("none");
        assert_eq!((f.mic_dbfs, f.out_dbfs), (FLOOR_DBFS, FLOOR_DBFS));
    }

    #[test]
    fn voiced_recent_falls_back_after_2s_of_silence_and_edges_match() {
        let (t, now) = clock();
        let m = LevelMeter::new(now);
        let edges = Arc::new(Mutex::new(Vec::<(bool, u64)>::new()));
        let (e2, t2) = (Arc::clone(&edges), Arc::clone(&t));
        m.bind_voiced(Arc::new(move |v| {
            e2.lock().unwrap().push((v, t2.load(Ordering::SeqCst)));
        }));
        // 安静：不触发
        m.feed_mic(&QUIET);
        assert!(!m.voiced_recent());
        assert!(edges.lock().unwrap().is_empty());
        // 上沿：检测到的那一帧立即发，且无需任何订阅
        let t_voice = t.load(Ordering::SeqCst);
        m.feed_mic(&LOUD);
        assert!(m.voiced_recent());
        assert_eq!(*edges.lock().unwrap(), vec![(true, t_voice)]);
        // 继续说话不重复发上沿
        t.fetch_add(500, Ordering::SeqCst);
        m.feed_mic(&LOUD);
        let t_last = t.load(Ordering::SeqCst);
        assert_eq!(edges.lock().unwrap().len(), 1);
        // 静默：1.9 秒内仍 true，满 2 秒回 false，下沿恰发一次
        t.store(t_last + 1_900, Ordering::SeqCst);
        m.feed_mic(&QUIET);
        m.tick();
        assert!(m.voiced_recent());
        assert_eq!(edges.lock().unwrap().len(), 1);
        t.store(t_last + VOICED_HOLD_MS, Ordering::SeqCst);
        assert!(!m.voiced_recent(), "静默满 2 秒回 false");
        m.tick();
        m.tick();
        assert_eq!(
            *edges.lock().unwrap(),
            vec![(true, t_voice), (false, t_last + VOICED_HOLD_MS)]
        );
        // G09 与 G49 同一判定：任一时刻 snapshot.voiced_recent == 最近一次边沿
        assert!(!m.snapshot("none").voiced_recent);
    }

    struct Rec(AtomicBool, Mutex<Vec<f32>>);
    impl VirtualMicSink for Rec {
        fn format(&self) -> OutFormat {
            OutFormat {
                sample_rate: 24_000,
                channels: 1,
            }
        }
        fn write(&self, s: &[f32]) -> Result<(), SpeakError> {
            self.0.store(true, Ordering::SeqCst);
            self.1.lock().unwrap().extend_from_slice(s);
            Ok(())
        }
        fn clear(&self) {}
    }

    /// N-940：一次性写入远超环缓冲的音频（或写端拒收），排队估计也封顶在环缓冲量级，底噪不会被让路到“总时长”那么久。
    #[test]
    fn queued_estimate_is_capped_at_the_ring_size() {
        let (t, now) = clock();
        let m = LevelMeter::new(now);
        for _ in 0..100 {
            m.feed_out_dur(&LOUD, 100); // 共 10 s
        }
        assert!(m.ms_queued() <= MAX_QUEUED_MS, "{}", m.ms_queued());
        t.fetch_add(MAX_QUEUED_MS + 1, Ordering::SeqCst);
        assert_eq!(m.ms_queued(), 0, "一个环缓冲的时间后必然恢复空闲");
    }

    #[test]
    fn metered_sink_measures_writes_and_passes_them_through_unchanged() {
        let (_t, now) = clock();
        let m = LevelMeter::new(now);
        let inner = Arc::new(Rec(AtomicBool::new(false), Mutex::new(Vec::new())));
        let s = MeteredSink::new(
            Arc::clone(&inner) as Arc<dyn VirtualMicSink>,
            Arc::clone(&m),
        );
        s.write(&LOUD).unwrap();
        assert!((m.snapshot("orig").out_dbfs + 20.0).abs() < 0.1);
        assert_eq!(inner.1.lock().unwrap().as_slice(), &LOUD);
        // 空写（预热）不覆盖电平
        s.write(&[]).unwrap();
        assert!((m.snapshot("orig").out_dbfs + 20.0).abs() < 0.1);
    }
}
