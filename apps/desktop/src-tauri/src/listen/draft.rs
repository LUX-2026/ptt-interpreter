//! 草稿（流式）通道的专用线程与运行时调参（spec/audio-pipeline/01 §2a/§2b）。
//!
//! 设计要点：
//! - **专用 OS 线程**独占一个流式引擎实例（不与定稿引擎共锁）；输入是**有界 `sync_channel`**，actor 用 `try_send`：满了就丢帧，
//!   绝不阻塞 actor、不拖慢定稿（草稿可丢，定稿不丢）。
//! - 输出节流：≥ `throttle` 才取一次整段假设，文本没变不重复发；通过回调交回 actor（actor 再按 `gen` 过滤迟到结果）。
//! - 重置 = `gen + 1`（无需往队列里塞命令，队列满也不会丢重置）：线程发现 `gen` 变了先 `reset` 引擎再喂。
//! - 本模块只含时间戳/文本流转，不记日志文本。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use ptt_asr::StreamingAsr;

/// 草稿线程输入队列容量（块数；约 20ms 一块 ≈ 1.3s 音频）。
pub const DRAFT_QUEUE: usize = 64;
/// 草稿文本最小间隔。
pub const DRAFT_THROTTLE: Duration = Duration::from_millis(200);
const RATE: u32 = 16_000;

/// 一次草稿输出。
#[derive(Debug, Clone, PartialEq)]
pub struct DraftOut {
    pub gen: u64,
    /// 整段假设（含标点）；含用户语音内容：不得写日志。
    pub text: String,
    /// 假设里最后一个“后面还有内容”的句末终止符的时间（秒，距本流起点），给提前切句用。
    pub terminator_s: Option<f32>,
}

struct Chunk {
    gen: u64,
    pcm: Vec<f32>,
}

pub type DraftSink = Arc<dyn Fn(DraftOut) + Send + Sync>;

pub struct DraftWorker {
    tx: SyncSender<Chunk>,
    gen: u64,
    dropped: u64,
    /// 跨线程累计的丢帧数（`sys_stats.draft_drop_total`；与 `dropped` 同源增量）。
    drops: Arc<AtomicU64>,
}

impl DraftWorker {
    /// `drops` 与 actor 的共享计数同源：队列满丢一块就 +1（ORD-5）。
    pub fn spawn(
        mut engine: Box<dyn StreamingAsr + Send>,
        out: DraftSink,
        throttle: Duration,
        drops: Arc<AtomicU64>,
    ) -> Self {
        let (tx, rx) = sync_channel::<Chunk>(DRAFT_QUEUE);
        let spawned = std::thread::Builder::new()
            .name("ptt-draft-asr".into())
            .spawn(move || {
                let mut cur = 0u64;
                let mut dirty = false;
                let mut last_text = String::new();
                let mut last_emit = Instant::now()
                    .checked_sub(throttle)
                    .unwrap_or_else(Instant::now);
                loop {
                    match rx.recv_timeout(throttle) {
                        Ok(c) => {
                            if c.gen != cur {
                                engine.reset();
                                cur = c.gen;
                                last_text.clear();
                                dirty = false;
                            }
                            if engine.accept(&c.pcm, RATE).is_ok() {
                                dirty = true;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    if dirty && last_emit.elapsed() >= throttle {
                        dirty = false;
                        last_emit = Instant::now();
                        if let Ok(t) = engine.partial() {
                            if !t.is_empty() && t != last_text {
                                last_text.clone_from(&t);
                                let terminator_s = engine.last_terminator_time_s().ok().flatten();
                                out(DraftOut {
                                    gen: cur,
                                    text: t,
                                    terminator_s,
                                });
                            }
                        }
                    }
                }
            });
        if spawned.is_err() {
            tracing::warn!(target: "ptt::listen", "draft worker thread spawn failed");
        }
        Self {
            tx,
            gen: 0,
            dropped: 0,
            drops,
        }
    }

    /// 非阻塞投递；队列满（线程跟不上）= 丢这一块，返回 `false`。
    pub fn feed(&mut self, pcm: &[f32]) -> bool {
        if pcm.is_empty() {
            return true;
        }
        match self.tx.try_send(Chunk {
            gen: self.gen,
            pcm: pcm.to_vec(),
        }) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.dropped += 1;
                self.drops.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// 重置流（句尾/切句/停止）：此后旧 `gen` 的输出全部作废。
    pub fn reset(&mut self) {
        self.gen += 1;
    }

    pub fn gen(&self) -> u64 {
        self.gen
    }

    /// 因队列满丢掉的块数（诊断）。
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

// ───────────── 运行时调参（识别线程数 / 草稿开关 / 发言识别预加载） ─────────────

/// 开始旁听时读取的一份调参快照（spec/audio-pipeline/01 §2a、§2b、§2c、§2d）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tune {
    /// 旁听定稿识别推理线程：A 档初始 4，预算不足时收缩、下限 2（`perf.threads` 为整数时取它）。
    pub asr_threads: i32,
    /// 发言整段识别推理线程：A/B 档 `clamp(核数/2,2,4)`，C 档 2；预算不足时收缩、下限 2（`perf.threads` 为整数时取它）。
    pub speak_asr_threads: i32,
    /// 本地 TTS 推理线程：初始 `clamp(核数,2,8)`，总预算不足时让到 4（下限，不再更低）；
    /// 显式 `perf.threads` 不参与预算。唯一消费方是装配时传给 `TtsHub` 的本地引擎构建（spec/audio-pipeline/01b §2b）。
    pub tts_threads: i32,
    /// 旁听识别固定语种（对方语言；`None` = auto：按句判语种/多语言/不支持的语言）。
    pub listen_lang: Option<&'static str>,
    /// 发言识别固定语种（我的语言；`None` = auto）。
    pub speak_lang: Option<&'static str>,
    /// 草稿通道是否启用（`listen.draft_asr` + 识别档位）。
    pub draft_enabled: bool,
    /// 发言侧识别是否应用启动后预加载（A/B 档；C 档改为按下发言键时预加载）。
    pub preload_speak_asr: bool,
    /// 省内存模式（§2d）：旁听与发言共用一个识别器 + 空闲卸载 + 按键预加载（`perf.asr_share`：C 档 auto 开）。
    pub asr_share: bool,
    /// 省内存模式下识别器空闲卸载分钟数（`perf.idle_unload_min`，0 = 不卸载）。
    pub idle_unload_min: u32,
    /// 发言增量识别（`speak.incremental_asr`，§2f）：on/off 直接取；auto = A/B 档且未开省内存共享。
    pub incremental_asr: bool,
    /// 定稿标点恢复（`listen.punctuation`）：识别线程内接 ct-transformer，失败降级原文。
    pub punctuation: bool,
    /// SenseVoice ITN（`listen.use_itn`）：引擎创建时读取。
    pub use_itn: bool,
}

impl Default for Tune {
    fn default() -> Self {
        Self {
            asr_threads: 2,
            speak_asr_threads: 2,
            tts_threads: 4,
            listen_lang: None,
            speak_lang: None,
            draft_enabled: false,
            preload_speak_asr: false,
            asr_share: false,
            idle_unload_min: 0,
            incremental_asr: false,
            punctuation: true,
            use_itn: true,
        }
    }
}

/// 会话级性能参数：`perf.asr_share` / `perf.idle_unload_min` 只在**开始会议时快照**，整场不变
/// （主窗口 §4.8「下一场会议生效」；会中改设置不应重载模型/换识别槽）。其余调参仍按 `Tune` 即时读取。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerfTune {
    pub asr_share: bool,
    pub idle_unload_min: u32,
}

impl PerfTune {
    fn of(t: &Tune) -> Self {
        Self {
            asr_share: t.asr_share,
            idle_unload_min: t.idle_unload_min,
        }
    }
}

/// 会话级性能键（单一真源）：`scripts/check-config-truth.sh` 据此校验 `applies="session"` 与文案时机。
/// 只有这里列出的键允许「下一场会议生效」；新增会话级键时同步 `PerfTune` 与 `AsrHub` 的读者。
pub const SESSION_TUNE_KEYS: &[&str] = &["perf.asr_share", "perf.idle_unload_min"];

/// 晚绑定的调参来源：引擎工厂在 `AppState` 建好之前就要构造，组合根装配完成后 `bind` 一个读配置/基准缓存/硬件的闭包；
/// 没绑定时给保守默认（2 线程、无草稿、不预加载）。
#[derive(Default)]
pub struct RuntimeTune {
    f: OnceLock<Arc<dyn Fn() -> Tune + Send + Sync>>,
    /// 会话开始时冻结的性能参数；`None` = 不在会议中，跟随当前配置。
    session_perf: RwLock<Option<PerfTune>>,
}

impl RuntimeTune {
    pub fn bind(&self, f: Arc<dyn Fn() -> Tune + Send + Sync>) {
        let _ = self.f.set(f);
    }

    pub fn get(&self) -> Tune {
        self.f.get().map_or_else(Tune::default, |f| f())
    }

    /// 会话（会议）开始：把 `perf.asr_share` / `perf.idle_unload_min` 冻结到本场结束。
    pub fn begin_session(&self) {
        let perf = PerfTune::of(&self.get());
        *self
            .session_perf
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(perf);
    }

    /// 会话（会议）结束：恢复跟随当前配置（下一场开始时重新快照）。
    pub fn end_session(&self) {
        *self
            .session_perf
            .write()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// 识别枢纽读取的性能参数：会议中读会话快照，否则读当前配置。
    /// **只有** `perf.asr_share` / `perf.idle_unload_min` 走这里；其它调参继续用 [`Self::get`]。
    pub fn perf(&self) -> PerfTune {
        let session = *self
            .session_perf
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        session.unwrap_or_else(|| PerfTune::of(&self.get()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use ptt_asr::AsrError;
    use std::sync::Mutex;

    /// 假流式引擎：每喂一块就把“已喂样本数”拼成文本；`slow` 让 accept 阻塞，用来测队列满丢帧。
    struct Fake {
        n: usize,
        slow: Duration,
        resets: Arc<Mutex<u32>>,
    }
    impl StreamingAsr for Fake {
        fn accept(&mut self, s: &[f32], _: u32) -> Result<(), AsrError> {
            std::thread::sleep(self.slow);
            self.n += s.len();
            Ok(())
        }
        fn partial(&mut self) -> Result<String, AsrError> {
            Ok(if self.n == 0 {
                String::new()
            } else {
                format!("w{}", self.n)
            })
        }
        fn reset(&mut self) {
            self.n = 0;
            *self.resets.lock().unwrap() += 1;
        }
    }

    fn collect() -> (DraftSink, Arc<Mutex<Vec<DraftOut>>>) {
        let v = Arc::new(Mutex::new(Vec::new()));
        let v2 = Arc::clone(&v);
        (Arc::new(move |o| v2.lock().unwrap().push(o)), v)
    }

    fn wait(v: &Arc<Mutex<Vec<DraftOut>>>, n: usize) -> bool {
        for _ in 0..200 {
            if v.lock().unwrap().len() >= n {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn emits_throttled_growing_text_and_reset_invalidates_old_gen() {
        let (sink, got) = collect();
        let resets = Arc::new(Mutex::new(0));
        let mut w = DraftWorker::spawn(
            Box::new(Fake {
                n: 0,
                slow: Duration::ZERO,
                resets: Arc::clone(&resets),
            }),
            sink,
            Duration::from_millis(20),
            Arc::new(AtomicU64::new(0)),
        );
        assert!(w.feed(&[0.0; 100]));
        assert!(wait(&got, 1));
        std::thread::sleep(Duration::from_millis(30));
        assert!(w.feed(&[0.0; 100]));
        assert!(wait(&got, 2));
        {
            let g = got.lock().unwrap();
            assert_eq!(g[0].text, "w100");
            assert_eq!(g[1].text, "w200");
            assert!(g.iter().all(|o| o.gen == 0));
        }
        w.reset();
        assert_eq!(w.gen(), 1);
        std::thread::sleep(Duration::from_millis(30));
        assert!(w.feed(&[0.0; 50]));
        assert!(wait(&got, 3));
        let g = got.lock().unwrap();
        assert_eq!((g[2].gen, g[2].text.as_str()), (1, "w50"), "重置后从头算");
        assert_eq!(*resets.lock().unwrap(), 1);
    }

    #[test]
    fn full_queue_drops_frames_without_blocking_the_caller() {
        let (sink, _got) = collect();
        let mut w = DraftWorker::spawn(
            Box::new(Fake {
                n: 0,
                slow: Duration::from_millis(200),
                resets: Arc::default(),
            }),
            sink,
            Duration::from_millis(20),
            Arc::new(AtomicU64::new(0)),
        );
        let t = Instant::now();
        let sent = (0..DRAFT_QUEUE * 3).filter(|_| w.feed(&[0.0; 320])).count();
        assert!(
            t.elapsed() < Duration::from_millis(100),
            "feed 不得阻塞（{:?}）",
            t.elapsed()
        );
        assert!(
            sent < DRAFT_QUEUE * 3 && w.dropped() > 0,
            "满了就丢：sent={sent} dropped={}",
            w.dropped()
        );
    }

    #[test]
    fn runtime_tune_defaults_until_bound_then_follows_the_closure() {
        let t = RuntimeTune::default();
        assert_eq!(t.get(), Tune::default());
        t.bind(Arc::new(|| Tune {
            asr_threads: 4,
            draft_enabled: true,
            preload_speak_asr: true,
            ..Tune::default()
        }));
        assert_eq!(t.get().asr_threads, 4);
        assert!(t.get().draft_enabled && t.get().preload_speak_asr);
    }

    /// 主窗口 §4.8：`perf.asr_share` / `perf.idle_unload_min` 只在开始会议时快照，会中改配置不换槽；
    /// 其它调参（语言/线程/草稿）仍即时跟随配置。
    #[test]
    fn session_snapshots_only_the_two_perf_keys_and_clears_on_end() {
        let share = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let idle = Arc::new(std::sync::atomic::AtomicU32::new(10));
        let t = RuntimeTune::default();
        let (s2, i2) = (Arc::clone(&share), Arc::clone(&idle));
        t.bind(Arc::new(move || Tune {
            asr_share: s2.load(std::sync::atomic::Ordering::SeqCst),
            idle_unload_min: i2.load(std::sync::atomic::Ordering::SeqCst),
            asr_threads: 2,
            ..Tune::default()
        }));
        assert!(!t.perf().asr_share);
        assert_eq!(t.perf().idle_unload_min, 10);

        // 开始会议：快照 asr_share=off / idle=10。
        t.begin_session();
        share.store(true, std::sync::atomic::Ordering::SeqCst);
        idle.store(0, std::sync::atomic::Ordering::SeqCst);
        assert!(!t.perf().asr_share, "会中改省内存模式不得换槽");
        assert_eq!(t.perf().idle_unload_min, 10, "会中改空闲释放窗口不生效");
        // 其它调参不属于会话级：仍即时跟随。
        assert!(t.get().asr_share);

        // 结束会议：下一场按新值快照。
        t.end_session();
        assert!(t.perf().asr_share);
        assert_eq!(t.perf().idle_unload_min, 0);
        t.begin_session();
        assert!(t.perf().asr_share, "下一场会议开始时重新快照");
        assert_eq!(t.perf().idle_unload_min, 0);
    }
}
