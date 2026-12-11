//! 「我」的本地识别（G07 子项，D58⑤）：**记录开 + 不翻译（`speak.mode=off`）** 时，同传箱在原声直通之外旁路一份麦克风流进本地识别，
//! 以“我”并入历史/纪要/说话人；**记录关时不识别**（省资源、不留痕）。
//!
//! 隐私/性能：
//! - 本地识别（与发言共用的识别引擎），**不上云、不翻译**；日志只记计数，不含文本；
//! - 旁路异步：麦克风帧在直通引擎之后才到这里（`SpeakMicSink::frame`），本模块只做“有界通道投递”，满了就丢帧——
//!   直通延迟不受影响；切句与识别各占一个专用线程，识别慢不会堵住切句；
//! - 受“有效模式”与记录状态双重门控：`enabled = 记录开 ∧ 有效发言方式为不翻译`；任一不满足立即停止，并丢弃进行中的半句（不识别）。
//!
//! 落库：`ChainKind::Speak` + 说话人“我”，无译文；记录区间 = 库行（`session_marker`），记录结束后到达的识别结果直接丢弃。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};

use ptt_asr::AsrEngine;
use ptt_core::Config;
use ptt_platform::AudioFrame;
use ptt_store::{ChainKind, NewUtterance};

use super::pipeline::PipelineHandle;
use super::SharedStore;
use crate::speak::audio::{downmix_mono, StreamResampler};
use crate::speak::live::SentenceCutter;

/// 说话人标签（历史/纪要里的“我”）。
pub const SELF_LABEL: &str = "我";
const ASR_RATE: u32 = 16_000;
/// 帧通道容量（约 1s 的 10~20ms 帧）；满了丢帧，绝不拖慢上游。
const FRAMES: usize = 64;
/// 待识别整句通道容量；满了丢最新（识别跟不上时宁可少记，不堆内存）。
const SEGS: usize = 8;
/// 峰值低于此值视为静音，不送识别。
const SILENCE_PEAK: f32 = 1e-4;

/// 切句器工厂（生产 = `LazyCutter`，测试 = 能量切句）。
pub type CutterFactory = Box<dyn FnOnce() -> Box<dyn SentenceCutter> + Send>;

enum FrameJob {
    Frame {
        samples: Arc<[f32]>,
        rate: u32,
        channels: u16,
    },
    Shutdown,
}

/// 对外句柄：门控标志 + 帧入口。
pub struct SelfRecognizer {
    record_on: AtomicBool,
    mode_off: AtomicBool,
    /// `enabled` 的镜像（热路径只读它）。
    enabled: Arc<AtomicBool>,
    tx: SyncSender<FrameJob>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// 已识别并入库的句数（诊断/测试；不含文本）。
    saved: Arc<AtomicU64>,
    /// `perf.self_recognition`（默认开）。
    perf_on: AtomicBool,
    /// 发言正在进行（非 Idle）：「我」识别让位于发言，不抢识别引擎锁。
    speak_busy: Arc<AtomicBool>,
}

impl SelfRecognizer {
    pub fn new(
        cutter: CutterFactory,
        asr: Arc<Mutex<dyn AsrEngine + Send>>,
        store: Arc<SharedStore>,
        session_marker: Arc<AtomicU64>,
        now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        let enabled = Arc::new(AtomicBool::new(false));
        let saved = Arc::new(AtomicU64::new(0));
        let speak_busy = Arc::new(AtomicBool::new(false));
        let (tx, rx) = sync_channel::<FrameJob>(FRAMES);
        let (seg_tx, seg_rx) = sync_channel::<Vec<f32>>(SEGS);
        let mut threads = Vec::new();
        {
            let en = Arc::clone(&enabled);
            if let Ok(t) = std::thread::Builder::new()
                .name("ptt-selfrec-cut".into())
                .spawn(move || cut_loop(&rx, &en, cutter(), &seg_tx))
            {
                threads.push(t);
            }
        }
        {
            let saved = Arc::clone(&saved);
            let busy = Arc::clone(&speak_busy);
            if let Ok(t) = std::thread::Builder::new()
                .name("ptt-selfrec-asr".into())
                .spawn(move || {
                    asr_loop(
                        &seg_rx,
                        &asr,
                        &store,
                        &session_marker,
                        &*now_ms,
                        &saved,
                        &busy,
                    );
                })
            {
                threads.push(t);
            }
        }
        Arc::new(Self {
            record_on: AtomicBool::new(false),
            mode_off: AtomicBool::new(true),
            enabled,
            tx,
            threads: Mutex::new(threads),
            saved,
            perf_on: AtomicBool::new(true),
            speak_busy,
        })
    }

    fn recompute(&self) {
        self.enabled.store(
            self.record_on.load(Ordering::Acquire)
                && self.mode_off.load(Ordering::Acquire)
                && self.perf_on.load(Ordering::Acquire),
            Ordering::Release,
        );
    }

    /// 发言相位变化：非 Idle 时「我」识别让位（丢弃待识别句，不抢识别引擎锁——发言识别优先，不能拖慢送出）。
    pub fn set_speak_busy(&self, busy: bool) {
        self.speak_busy.store(busy, Ordering::Release);
    }

    /// 当前是否需要麦克风流（仲裁开麦用）。
    pub fn wants_mic(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// 已入库的“我”的句数（测试/诊断）。
    pub fn saved(&self) -> u64 {
        self.saved.load(Ordering::Relaxed)
    }

    /// 麦克风帧入口（任意线程、不阻塞）。未启用直接返回，不拷贝。
    pub fn on_frame(&self, f: &AudioFrame) {
        if !self.enabled.load(Ordering::Acquire) {
            return;
        }
        let job = FrameJob::Frame {
            samples: Arc::clone(&f.samples),
            rate: f.sample_rate,
            channels: f.channels,
        };
        if let Err(TrySendError::Disconnected(_)) = self.tx.try_send(job) {
            tracing::warn!(target: "ptt::app", "self recognizer worker gone");
        }
    }

    pub fn shutdown(&self) {
        let _ = self.tx.try_send(FrameJob::Shutdown);
        for t in self
            .threads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
        {
            let _ = t.join();
        }
    }
}

impl Drop for SelfRecognizer {
    fn drop(&mut self) {
        let _ = self.tx.try_send(FrameJob::Shutdown);
    }
}

/// 把记录起止与配置（有效发言方式）喂给识别器。
impl PipelineHandle for SelfRecognizer {
    fn run_actions(&self, _chain: ptt_core::Chain, _actions: &[ptt_core::Action]) {}
    fn panic_stop(&self) {}
    fn session_started(&self, _session_id: u64) {
        self.record_on.store(true, Ordering::Release);
        self.recompute();
    }
    fn session_ended(&self, _session_id: u64) {
        self.record_on.store(false, Ordering::Release);
        self.recompute();
    }
    fn configure(&self, cfg: &Config) {
        self.mode_off.store(
            cfg.speak_mode() == ptt_core::SpeakMode::Off,
            Ordering::Release,
        );
        self.perf_on
            .store(cfg.feature_flags().self_recognition, Ordering::Release);
        self.recompute();
    }
}

fn cut_loop(
    rx: &Receiver<FrameJob>,
    enabled: &AtomicBool,
    mut cutter: Box<dyn SentenceCutter>,
    seg_tx: &SyncSender<Vec<f32>>,
) {
    let mut rs: Option<StreamResampler> = None;
    let mut was_on = false;
    let mut mono16: Vec<f32> = Vec::new();
    while let Ok(job) = rx.recv() {
        let FrameJob::Frame {
            samples,
            rate,
            channels,
        } = job
        else {
            break;
        };
        let on = enabled.load(Ordering::Acquire);
        if !on {
            if was_on {
                // 记录关/改成要翻译：进行中的半句直接丢弃（不识别），重采样尾巴作废。
                let _ = cutter.flush();
                rs = None;
                was_on = false;
            }
            continue;
        }
        was_on = true;
        let mono = downmix_mono(&samples, channels);
        let seg_in: &[f32] = if rate == ASR_RATE {
            &mono
        } else {
            if rs
                .as_ref()
                .is_none_or(|r| r.in_rate() != rate || r.out_rate() != ASR_RATE)
            {
                rs = StreamResampler::new(rate, ASR_RATE, 20).ok();
            }
            let Some(r) = rs.as_mut() else { continue };
            mono16.clear();
            r.process(&mono, &mut mono16);
            &mono16
        };
        for seg in cutter.push(seg_in) {
            // 满了丢最新：识别跟不上时不堆内存。
            if seg_tx.try_send(seg).is_err() {
                tracing::warn!(target: "ptt::app", "self recognizer backlog, sentence dropped");
            }
        }
    }
}

fn asr_loop(
    seg_rx: &Receiver<Vec<f32>>,
    asr: &Arc<Mutex<dyn AsrEngine + Send>>,
    store: &Arc<SharedStore>,
    session_marker: &AtomicU64,
    now_ms: &(dyn Fn() -> i64 + Send + Sync),
    saved: &AtomicU64,
    speak_busy: &AtomicBool,
) {
    while let Ok(seg) = seg_rx.recv() {
        if session_marker.load(Ordering::Relaxed) == 0 {
            continue; // 记录已结束：不识别
        }
        if speak_busy.load(Ordering::Acquire) {
            continue; // 发言优先：让位
        }
        let peak = seg.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        if seg.is_empty() || peak < SILENCE_PEAK {
            continue;
        }
        // `try_lock`：引擎正被发言识别占用时不排队等（让位于发言），丢弃这一句。
        let text = match asr.try_lock() {
            Ok(mut e) => match e.transcribe(&seg, ASR_RATE) {
                Ok(t) => t,
                Err(_) => {
                    tracing::warn!(target: "ptt::app", "self recognizer asr failed");
                    continue;
                }
            },
            Err(_) => continue,
        };
        let text = text.trim();
        // 识别期间记录可能已关：再看一眼，关了就不写。
        let sid = session_marker.load(Ordering::Relaxed);
        if text.is_empty() || sid == 0 {
            continue;
        }
        let sid = i64::try_from(sid).unwrap_or(0);
        let mut st = store.lock().unwrap_or_else(PoisonError::into_inner);
        let speaker = st.upsert_speaker(sid, SELF_LABEL).ok();
        let mut row = NewUtterance::new(sid, ChainKind::Speak, text, now_ms());
        row.speaker_id = speaker;
        match st.add_utterance(row) {
            Ok(_) => {
                saved.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                tracing::warn!(target: "ptt::app", err = %e, "self recognizer persist failed");
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::speak::live::EnergyCutter;
    use ptt_asr::AsrError;
    use ptt_store::{MemoryStore, NewSession, Store, Tier};
    use std::time::{Duration, Instant};

    struct FixedAsr(&'static str);
    impl AsrEngine for FixedAsr {
        fn transcribe(&mut self, _s: &[f32], _r: u32) -> Result<String, AsrError> {
            Ok(self.0.into())
        }
    }

    fn rig() -> (Arc<SelfRecognizer>, Arc<SharedStore>, Arc<AtomicU64>, i64) {
        let mut mem = MemoryStore::new();
        let sid = mem
            .create_session(NewSession {
                started_at: 1,
                preset: "careful".into(),
                tier: Tier::B,
                peer_lang: "en".into(),
                my_lang: "zh".into(),
                title: None,
                no_save: false,
            })
            .unwrap();
        let store: Arc<SharedStore> = Arc::new(Mutex::new(Box::new(mem)));
        let marker = Arc::new(AtomicU64::new(0));
        let asr: Arc<Mutex<dyn AsrEngine + Send>> = Arc::new(Mutex::new(FixedAsr("你好")));
        let r = SelfRecognizer::new(
            Box::new(|| Box::new(EnergyCutter::new(0.05, 200, 100))),
            asr,
            Arc::clone(&store),
            Arc::clone(&marker),
            Arc::new(|| 5),
        );
        (r, store, marker, sid)
    }

    fn frame(v: f32) -> AudioFrame {
        AudioFrame {
            samples: Arc::from(vec![v; 1_600]),
            sample_rate: 16_000,
            channels: 1,
            ts_mono_ns: 0,
            source: ptt_platform::FrameSource::Mic,
        }
    }

    fn say(r: &SelfRecognizer) {
        for _ in 0..4 {
            r.on_frame(&frame(0.3));
        }
        for _ in 0..4 {
            r.on_frame(&frame(0.0));
        }
    }

    fn wait(f: impl Fn() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(3) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn recognizes_only_when_recording_and_mode_is_off_and_saves_as_me() {
        let (r, store, marker, sid) = rig();
        // 记录关：不识别
        say(&r);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(r.saved(), 0);
        // 记录开（模式默认 off）
        marker.store(u64::try_from(sid).unwrap(), Ordering::Relaxed);
        r.session_started(1);
        assert!(r.wants_mic());
        say(&r);
        assert!(wait(|| r.saved() == 1));
        {
            let st = store.lock().unwrap();
            let u = st.list_utterances(sid);
            assert_eq!((u[0].raw.as_str(), u[0].chain), ("你好", ChainKind::Speak));
            assert!(u[0].translated.is_none());
            assert_eq!(st.list_speakers(sid)[0].label, SELF_LABEL);
        }
        // 改成翻译模式：停止
        let mut v = Config::default().as_value().clone();
        v["speak"]["mode"] = serde_json::json!("hold");
        r.configure(&Config::from_value(v).unwrap());
        assert!(!r.wants_mic());
        say(&r);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(r.saved(), 1);
        r.session_ended(1);
        marker.store(0, Ordering::Relaxed);
        assert!(!r.wants_mic());
        r.shutdown();
    }

    #[test]
    fn perf_switch_off_and_speak_busy_both_stop_recognition() {
        let (r, _store, marker, sid) = rig();
        marker.store(u64::try_from(sid).unwrap(), Ordering::Relaxed);
        r.session_started(1);
        // perf.self_recognition=false：记录开也不识别、不要麦
        let mut v = Config::default().as_value().clone();
        v["perf"]["self_recognition"] = serde_json::json!(false);
        r.configure(&Config::from_value(v).unwrap());
        assert!(!r.wants_mic());
        say(&r);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(r.saved(), 0);
        // 恢复默认(true)；发言忙时让位
        r.configure(&Config::default());
        assert!(r.wants_mic());
        r.set_speak_busy(true);
        say(&r);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(r.saved(), 0, "发言进行中让位");
        r.set_speak_busy(false);
        say(&r);
        assert!(wait(|| r.saved() == 1));
        r.shutdown();
    }
}
